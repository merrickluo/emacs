use std::collections::{HashMap, HashSet};
use std::os::raw::c_char;
use std::sync::Arc;

use gpui::{Font, FontId, FontStyle, FontWeight, RenderImage, TextSystem, px};
use swash::scale::ScaleContext;
use swash::scale::image::Content as SwashContent;
use swash::scale::{Render as SwashRender, Source as SwashSource, StrikeWith};
use swash::zeno::Format as ZenoFormat;

#[derive(Clone)]
pub struct SwashFace {
    pub data: Arc<Vec<u8>>,
    pub face_index: u32,
    pub coords: Arc<[i16]>,
}

#[derive(Clone)]
pub enum PaintFont {
    Gpui {
        font: Font,
        font_size: f32,
        force_width: Option<f32>,
        char_x: Option<Arc<[(usize, f32)]>>,
    },
    Swash {
        font_handle: u32,
        face: SwashFace,
        font_size: f32,
    },
}

enum FontBackend {
    Gpui {
        gpui_font: Font,
        font_id: FontId,
    },
    Swash(SwashFace),
}

#[derive(Clone)]
pub struct RasterizedSwashGlyph {
    pub image: Option<Arc<RenderImage>>,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub advance: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GpuiFontMetrics {
    pub font_handle: u32,
    pub ascent: i32,
    pub descent: i32,
    pub height: i32,
    pub space_width: i32,
    pub average_width: i32,
    pub min_width: i32,
    pub max_width: i32,
    pub underline_position: i32,
    pub underline_thickness: i32,
    pub is_monospace: u8,
    pub _pad: [u8; 3],
    pub resolved_family: [c_char; 128],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuiGlyphExtents {
    pub width: i32,
    pub lbearing: i32,
    pub rbearing: i32,
    pub ascent: i32,
    pub descent: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuiFontFaceInfo {
    pub weight: i32,
    pub slant: i32,
    pub width: i32,
    pub is_monospace: u8,
    pub _pad: [u8; 3],
}

#[derive(Clone, Copy, Debug)]
struct CachedCharMetric {
    width: i32,
    lbearing: i32,
    rbearing: i32,
    ascent: i32,
    descent: i32,
}

pub struct OpenedFont {
    backend: FontBackend,
    pub font_size: f32,
    pub ascent: i32,
    pub descent: i32,
    pub space_width: i32,
    pub is_monospace: bool,
    ascii_cache: [Option<Option<CachedCharMetric>>; 128],
    extra_cache: HashMap<u32, Option<CachedCharMetric>>,
}

pub struct FontRegistry {
    next_handle: u32,
    fonts: HashMap<u32, OpenedFont>,
    families: Vec<String>,
    families_loaded: bool,
    fontdb: Option<fontdb::Database>,
    faces_cache: HashMap<String, Vec<GpuiFontFaceInfo>>,
    family_ids: HashMap<String, usize>,
    family_names: Vec<String>,
    family_chars: Vec<HashMap<u32, bool>>,
    #[cfg(target_os = "linux")]
    fc_charsets: Vec<Option<Option<linux_fontconfig::CachedFcCharSet>>>,
    #[cfg(target_os = "macos")]
    ct_charsets: Vec<Option<Option<macos_coretext::CachedCfCharSet>>>,
}

impl Default for FontRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl FontRegistry {
    pub fn new() -> Self {
        Self {
            next_handle: 1,
            fonts: HashMap::new(),
            families: Vec::new(),
            families_loaded: false,
            fontdb: None,
            faces_cache: HashMap::new(),
            family_ids: HashMap::new(),
            family_names: Vec::new(),
            family_chars: Vec::new(),
            #[cfg(target_os = "linux")]
            fc_charsets: Vec::new(),
            #[cfg(target_os = "macos")]
            ct_charsets: Vec::new(),
        }
    }

    fn ensure_fontdb(&mut self) -> &fontdb::Database {
        self.fontdb.get_or_insert_with(|| {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            db
        })
    }

    pub fn ensure_families(&mut self, text_system: &Arc<TextSystem>) -> &[String] {
        if !self.families_loaded {
            self.families = text_system.all_font_names();
            self.families_loaded = true;
        }
        &self.families
    }

    pub fn family_count(&mut self, text_system: &Arc<TextSystem>) -> usize {
        self.ensure_families(text_system).len()
    }

    pub fn family_name(&mut self, text_system: &Arc<TextSystem>, index: usize) -> Option<&str> {
        self.ensure_families(text_system)
            .get(index)
            .map(String::as_str)
    }

    pub fn list_faces(
        &mut self,
        text_system: &Arc<TextSystem>,
        requested_family: &str,
    ) -> &[GpuiFontFaceInfo] {
        let resolved = {
            let names = self.ensure_families(text_system);
            resolve_family_name_system(names, requested_family)
        };
        let key = resolved.to_ascii_lowercase();
        if !self.faces_cache.contains_key(&key) {
            let mut faces = {
                let db = self.ensure_fontdb();
                collect_faces_for_family(db, &resolved)
            };
            if faces.is_empty() {
                faces = vec![
                    GpuiFontFaceInfo {
                        weight: 80,
                        slant: 100,
                        width: 100,
                        is_monospace: 0,
                        _pad: [0; 3],
                    },
                    GpuiFontFaceInfo {
                        weight: 200,
                        slant: 100,
                        width: 100,
                        is_monospace: 0,
                        _pad: [0; 3],
                    },
                    GpuiFontFaceInfo {
                        weight: 80,
                        slant: 200,
                        width: 100,
                        is_monospace: 0,
                        _pad: [0; 3],
                    },
                    GpuiFontFaceInfo {
                        weight: 200,
                        slant: 200,
                        width: 100,
                        is_monospace: 0,
                        _pad: [0; 3],
                    },
                ];
            }
            self.faces_cache.insert(key.clone(), faces);
        }
        self.faces_cache
            .get(&key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn open_font(
        &mut self,
        text_system: &Arc<TextSystem>,
        requested_family: &str,
        emacs_weight: i32,
        emacs_slant: i32,
        pixel_size: f32,
    ) -> Option<GpuiFontMetrics> {
        let size_px = if pixel_size > 1.0 { pixel_size } else { 14.0 };
        let resolved = {
            let names = self.ensure_families(text_system);
            resolve_family_name_system(names, requested_family)
        };

        if let Some((bytes, face_index, db_mono)) =
            find_fontdb_face(self.ensure_fontdb(), &resolved, emacs_weight, emacs_slant)
            && let Some(font_ref) = swash::FontRef::from_index(&bytes, face_index as usize)
        {
            let variable_coords = swash_weight_coords(&font_ref, emacs_weight);
            if font_ref.charmap().map('m') == 0 || variable_coords.is_some() {
                let coords = variable_coords.unwrap_or_default();
                let sw_metrics = font_ref.metrics(&coords).scale(size_px);
                let ascent = sw_metrics.ascent.ceil().max(1.0) as i32;
                let descent = sw_metrics.descent.abs().ceil().max(1.0) as i32;
                let height = (ascent + descent).max(1);

                let glyph_metrics = font_ref.glyph_metrics(&coords).scale(size_px);
                let space_gid = font_ref.charmap().map(' ');
                let space_adv = if space_gid != 0 {
                    let adv = glyph_metrics.advance_width(space_gid);
                    if adv > 0.0 {
                        adv
                    } else {
                        (size_px * 0.6).max(4.0)
                    }
                } else if sw_metrics.average_width > 0.0 {
                    sw_metrics.average_width
                } else {
                    (size_px * 0.6).max(4.0)
                };

                let is_monospace = db_mono || sw_metrics.is_monospace;
                let space_width = space_adv.round().max(1.0) as i32;
                let avg_width = if sw_metrics.average_width > 0.0 {
                    sw_metrics.average_width.round().max(1.0) as i32
                } else {
                    space_width
                };
                let max_width = if sw_metrics.max_width > 0.0 {
                    (sw_metrics.max_width.round() as i32).max(space_width)
                } else {
                    space_width
                };
                let underline_position = if sw_metrics.underline_offset != 0.0 {
                    (sw_metrics.underline_offset.abs().round() as i32).max(1)
                } else {
                    (descent / 2).max(1)
                };
                let underline_thickness = if sw_metrics.stroke_size > 0.0 {
                    (sw_metrics.stroke_size.round() as i32).max(1)
                } else {
                    1
                };

                let handle = self.next_handle;
                self.next_handle = self.next_handle.wrapping_add(1).max(1);
                let opened = OpenedFont {
                    backend: FontBackend::Swash(SwashFace {
                        data: Arc::new(bytes),
                        face_index,
                        coords,
                    }),
                    font_size: size_px,
                    ascent,
                    descent,
                    space_width,
                    is_monospace,
                    ascii_cache: [None; 128],
                    extra_cache: HashMap::new(),
                };
                self.fonts.insert(handle, opened);

                let mut out = GpuiFontMetrics {
                    font_handle: handle,
                    ascent,
                    descent,
                    height,
                    space_width,
                    average_width: avg_width,
                    min_width: space_width,
                    max_width,
                    underline_position,
                    underline_thickness,
                    is_monospace: u8::from(is_monospace),
                    _pad: [0; 3],
                    resolved_family: [0; 128],
                };
                write_cstr_buf(&mut out.resolved_family, &resolved);
                return Some(out);
            }
        }

        let mut gpui_font = gpui::font(resolved.clone());
        gpui_font.weight = map_emacs_weight(emacs_weight);
        gpui_font.style = map_emacs_slant(emacs_slant);

        let font_id = text_system.resolve_font(&gpui_font);
        let sz = px(size_px);

        let raw_ascent = f32::from(text_system.ascent(font_id, sz));
        let raw_descent = f32::from(text_system.descent(font_id, sz)).abs();
        let ascent = raw_ascent.ceil().max(1.0) as i32;
        let descent = raw_descent.ceil().max(1.0) as i32;
        let height = (ascent + descent).max(1);

        let space_adv = text_system
            .advance(font_id, sz, ' ')
            .or_else(|_| text_system.advance(font_id, sz, '0'))
            .or_else(|_| text_system.advance(font_id, sz, 'm'))
            .map(|s| f32::from(s.width))
            .unwrap_or_else(|_| (size_px * 0.6).max(4.0));

        let adv_i = text_system
            .advance(font_id, sz, 'i')
            .map(|s| f32::from(s.width))
            .unwrap_or(space_adv);
        let adv_m = text_system
            .advance(font_id, sz, 'M')
            .map(|s| f32::from(s.width))
            .unwrap_or(space_adv);
        let adv_0 = text_system
            .advance(font_id, sz, '0')
            .map(|s| f32::from(s.width))
            .unwrap_or(space_adv);

        let is_monospace = (adv_i - adv_m).abs() <= 0.5 && (adv_0 - adv_m).abs() <= 0.5;
        let space_width = if is_monospace {
            adv_0.round().max(1.0) as i32
        } else {
            space_adv.round().max(1.0) as i32
        };
        let avg_width = if is_monospace {
            space_width
        } else {
            text_system
                .advance(font_id, sz, 'x')
                .map(|s| f32::from(s.width).round().max(1.0) as i32)
                .unwrap_or(space_width)
        };
        let min_width = space_width.min(adv_i.round().max(1.0) as i32);
        let max_width = space_width.max(adv_m.round().max(1.0) as i32);

        let handle = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1).max(1);

        let opened = OpenedFont {
            backend: FontBackend::Gpui { gpui_font, font_id },
            font_size: size_px,
            ascent,
            descent,
            space_width,
            is_monospace,
            ascii_cache: [None; 128],
            extra_cache: HashMap::new(),
        };
        self.fonts.insert(handle, opened);

        let mut out = GpuiFontMetrics {
            font_handle: handle,
            ascent,
            descent,
            height,
            space_width,
            average_width: avg_width,
            min_width,
            max_width,
            underline_position: (descent / 2).max(1),
            underline_thickness: 1,
            is_monospace: u8::from(is_monospace),
            _pad: [0; 3],
            resolved_family: [0; 128],
        };
        write_cstr_buf(&mut out.resolved_family, &resolved);
        Some(out)
    }

    pub fn close_font(&mut self, handle: u32) {
        self.fonts.remove(&handle);
    }

    pub fn get_paint_font(
        &mut self,
        text_system: Option<&Arc<TextSystem>>,
        handle: u32,
        text: &str,
    ) -> Option<PaintFont> {
        let f = self.fonts.get(&handle)?;
        match &f.backend {
            FontBackend::Gpui { gpui_font, .. } => {
                let font = gpui_font.clone();
                let font_size = f.font_size;
                let fallback_w = f.space_width;
                let force_width = force_width_for_text(f.is_monospace, f.space_width, text);
                let char_x = if force_width.is_none()
                    && text.chars().nth(1).is_some()
                    && let Some(ts) = text_system
                {
                    let mut offsets = Vec::new();
                    let mut pen_x = 0i32;
                    for (byte_idx, ch) in text.char_indices() {
                        offsets.push((byte_idx, pen_x as f32));
                        pen_x += self
                            .lookup_char_metric(ts, handle, ch as u32)
                            .map(|m| m.width)
                            .unwrap_or(fallback_w);
                    }
                    Some(Arc::from(offsets))
                } else {
                    None
                };
                Some(PaintFont::Gpui {
                    font,
                    font_size,
                    force_width,
                    char_x,
                })
            }
            FontBackend::Swash(face) => Some(PaintFont::Swash {
                font_handle: handle,
                face: face.clone(),
                font_size: f.font_size,
            }),
        }
    }

    pub fn has_char(&mut self, text_system: &Arc<TextSystem>, handle: u32, codepoint: u32) -> bool {
        self.lookup_char_metric(text_system, handle, codepoint).is_some()
    }

    fn family_id_for_resolved(&mut self, resolved: &str) -> usize {
        if let Some(&id) = self.family_ids.get(resolved) {
            return id;
        }
        let id = self.family_names.len();
        self.family_names.push(resolved.to_string());
        self.family_chars.push(HashMap::new());
        #[cfg(target_os = "linux")]
        self.fc_charsets.push(None);
        #[cfg(target_os = "macos")]
        self.ct_charsets.push(None);
        self.family_ids.insert(resolved.to_string(), id);
        id
    }

    fn family_has_char_cached(&mut self, id: usize, codepoint: u32) -> bool {
        if char::from_u32(codepoint).is_none() {
            return false;
        }
        if let Some(&cached) = self.family_chars[id].get(&codepoint) {
            return cached;
        }
        let resolved = self.family_names[id].clone();

        let mut os_hit: Option<bool> = None;

        #[cfg(target_os = "linux")]
        {
            if self.fc_charsets[id].is_none() {
                let cs = linux_fontconfig::family_charset(&resolved);
                self.fc_charsets[id] = Some(cs);
            }
            if let Some(Some(cs)) = self.fc_charsets[id].as_ref() {
                os_hit = Some(cs.has_char(codepoint));
            }
        }

        #[cfg(target_os = "macos")]
        {
            if self.ct_charsets[id].is_none() {
                let cs = macos_coretext::family_charset(&resolved);
                self.ct_charsets[id] = Some(cs);
            }
            if let Some(Some(cs)) = self.ct_charsets[id].as_ref() {
                os_hit = Some(cs.has_char(codepoint));
            }
        }

        let found = os_hit.unwrap_or_else(|| {
            let db = self.ensure_fontdb();
            fontdb_family_has_char(db, &resolved, codepoint)
        });
        self.family_chars[id].insert(codepoint, found);
        found
    }

    pub fn family_has_char(
        &mut self,
        text_system: &Arc<TextSystem>,
        requested_family: &str,
        codepoint: u32,
    ) -> bool {
        let id = if let Some(&id) = self.family_ids.get(requested_family) {
            id
        } else {
            let resolved = {
                let names = self.ensure_families(text_system);
                resolve_family_name_system(names, requested_family)
            };
            let id = self.family_id_for_resolved(&resolved);
            self.family_ids.insert(requested_family.to_string(), id);
            id
        };
        self.family_has_char_cached(id, codepoint)
    }

    fn family_has_char_resolved(&mut self, resolved: &str, codepoint: u32) -> bool {
        let id = self.family_id_for_resolved(resolved);
        self.family_has_char_cached(id, codepoint)
    }

    fn family_satisfies_chars(
        &mut self,
        resolved: &str,
        required_chars: &[u32],
        any_char: bool,
    ) -> bool {
        if required_chars.is_empty() {
            return true;
        }
        if any_char {
            required_chars
                .iter()
                .any(|&cp| self.family_has_char_resolved(resolved, cp))
        } else {
            required_chars
                .iter()
                .all(|&cp| self.family_has_char_resolved(resolved, cp))
        }
    }

    pub fn match_families(
        &mut self,
        text_system: &Arc<TextSystem>,
        family: Option<&str>,
        lang: Option<&str>,
        required_chars: &[u32],
        any_char: bool,
    ) -> Vec<String> {
        let all_names = self.ensure_families(text_system).to_vec();
        let mut seen = HashSet::new();
        let mut out = Vec::new();

        let try_push = |reg: &mut FontRegistry,
                        seen: &mut HashSet<String>,
                        out: &mut Vec<String>,
                        cand: &str| {
            let Some(canon) = canonicalize_family_name(&all_names, cand) else {
                return;
            };
            let lower = canon.to_ascii_lowercase();
            if seen.contains(&lower) {
                return;
            }
            if reg.family_satisfies_chars(&canon, required_chars, any_char) {
                seen.insert(lower);
                out.push(canon);
            }
        };

        #[cfg(target_os = "linux")]
        {
            for cand in linux_fontconfig::match_families(family, lang, required_chars, any_char) {
                try_push(self, &mut seen, &mut out, &cand);
            }
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(fam) = family {
                try_push(self, &mut seen, &mut out, fam);
            } else {
                for cand in macos_coretext::cascade_families(lang) {
                    try_push(self, &mut seen, &mut out, &cand);
                }
            }
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        if let Some(fam) = family {
            try_push(self, &mut seen, &mut out, fam);
        }

        if let Some(fam) = family {
            try_push(self, &mut seen, &mut out, fam);
        } else {
            for name in &all_names {
                try_push(self, &mut seen, &mut out, name);
            }
        }

        out
    }

    pub fn text_extents(
        &mut self,
        text_system: &Arc<TextSystem>,
        handle: u32,
        codepoints: &[u32],
    ) -> GpuiGlyphExtents {
        let Some((fallback_ascent, fallback_descent, fallback_w)) = self
            .fonts
            .get(&handle)
            .map(|f| (f.ascent, f.descent, f.space_width))
        else {
            return GpuiGlyphExtents {
                width: 8,
                lbearing: 0,
                rbearing: 8,
                ascent: 12,
                descent: 4,
            };
        };

        let mut total_width = 0i32;
        let mut lbearing = i32::MAX;
        let mut rbearing = i32::MIN;
        let mut max_ascent = 0i32;
        let mut max_descent = 0i32;

        for &cp in codepoints {
            let metric = self
                .lookup_char_metric(text_system, handle, cp)
                .unwrap_or(CachedCharMetric {
                    width: fallback_w,
                    lbearing: 0,
                    rbearing: fallback_w,
                    ascent: fallback_ascent,
                    descent: fallback_descent,
                });

            lbearing = lbearing.min(total_width + metric.lbearing);
            rbearing = rbearing.max(total_width + metric.rbearing);
            max_ascent = max_ascent.max(metric.ascent);
            max_descent = max_descent.max(metric.descent);
            total_width += metric.width;
        }

        if codepoints.is_empty() {
            return GpuiGlyphExtents {
                width: 0,
                lbearing: 0,
                rbearing: 0,
                ascent: fallback_ascent,
                descent: fallback_descent,
            };
        }

        GpuiGlyphExtents {
            width: total_width,
            lbearing: if lbearing == i32::MAX { 0 } else { lbearing },
            rbearing: if rbearing == i32::MIN {
                total_width
            } else {
                rbearing
            },
            ascent: max_ascent.max(fallback_ascent),
            descent: max_descent.max(fallback_descent),
        }
    }

    fn lookup_char_metric(
        &mut self,
        text_system: &Arc<TextSystem>,
        handle: u32,
        codepoint: u32,
    ) -> Option<CachedCharMetric> {
        let font = self.fonts.get_mut(&handle)?;

        if codepoint < 128
            && let Some(cached) = font.ascii_cache[codepoint as usize]
        {
            return cached;
        }
        if codepoint >= 128
            && let Some(&cached) = font.extra_cache.get(&codepoint)
        {
            return cached;
        }

        let metric = compute_char_metric(font, text_system, codepoint);
        if codepoint < 128 {
            font.ascii_cache[codepoint as usize] = Some(metric);
        } else {
            font.extra_cache.insert(codepoint, metric);
        }
        metric
    }
}

fn compute_char_metric(
    font: &OpenedFont,
    text_system: &Arc<TextSystem>,
    codepoint: u32,
) -> Option<CachedCharMetric> {
    let ch = char::from_u32(codepoint)?;
    let sz = px(font.font_size);

    match &font.backend {
        FontBackend::Gpui { font_id, .. } => {
            if ch == ' ' {
                return Some(CachedCharMetric {
                    width: font.space_width,
                    lbearing: 0,
                    rbearing: font.space_width,
                    ascent: font.ascent,
                    descent: font.descent,
                });
            }

            let adv = match text_system.advance(*font_id, sz, ch) {
                Ok(size) => f32::from(size.width),
                Err(_) => return None,
            };

            let width = if font.is_monospace && adv <= (font.space_width as f32) * 1.15 {
                font.space_width
            } else if adv <= 0.0 {
                0
            } else {
                adv.round().max(1.0) as i32
            };

            Some(CachedCharMetric {
                width,
                lbearing: 0,
                rbearing: width,
                ascent: font.ascent,
                descent: font.descent,
            })
        }
        FontBackend::Swash(face) => {
            let font_ref = swash::FontRef::from_index(&face.data, face.face_index as usize)?;
            let glyph_id = font_ref.charmap().map(ch);
            if glyph_id == 0 {
                return None;
            }
            let adv = font_ref
                .glyph_metrics(&face.coords)
                .scale(font.font_size)
                .advance_width(glyph_id);
            let width = if adv <= 0.0 {
                font.space_width
            } else {
                adv.round().max(1.0) as i32
            };
            Some(CachedCharMetric {
                width,
                lbearing: 0,
                rbearing: width,
                ascent: font.ascent,
                descent: font.descent,
            })
        }
    }
}

pub fn bgra_from_swash_mask(alpha_mask: &[u8], color_rgb: u32) -> Vec<u8> {
    let r = ((color_rgb >> 16) & 0xff) as u8;
    let g = ((color_rgb >> 8) & 0xff) as u8;
    let b = (color_rgb & 0xff) as u8;
    let mut bgra = Vec::with_capacity(alpha_mask.len() * 4);
    for &a in alpha_mask {
        bgra.extend_from_slice(&[b, g, r, a]);
    }
    bgra
}

pub fn bgra_from_swash_color(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    bgra
}

pub fn rasterize_swash_glyph(
    scale_ctx: &mut ScaleContext,
    face: &SwashFace,
    ch: char,
    font_size: f32,
    scale_factor: f32,
    color_rgb: u32,
) -> Option<RasterizedSwashGlyph> {
    let font_ref = swash::FontRef::from_index(&face.data, face.face_index as usize)?;
    let glyph_id = font_ref.charmap().map(ch);
    if glyph_id == 0 {
        return None;
    }

    let adv = font_ref
        .glyph_metrics(&face.coords)
        .scale(font_size)
        .advance_width(glyph_id);
    let advance = if adv <= 0.0 { font_size * 0.6 } else { adv };

    let safe_scale = scale_factor.max(1.0);
    let mut builder = scale_ctx
        .builder(font_ref)
        .size(font_size * safe_scale)
        .hint(true);
    if !face.coords.is_empty() {
        builder = builder.normalized_coords(face.coords.iter().copied());
    }
    let mut scaler = builder.build();

    let rendered = SwashRender::new(&[
        SwashSource::ColorOutline(0),
        SwashSource::ColorBitmap(StrikeWith::BestFit),
        SwashSource::Bitmap(StrikeWith::ExactSize),
        SwashSource::Outline,
    ])
    .format(ZenoFormat::Alpha)
    .render(&mut scaler, glyph_id);

    let Some(img_data) = rendered else {
        return Some(RasterizedSwashGlyph {
            image: None,
            left: 0.0,
            top: 0.0,
            width: 0.0,
            height: 0.0,
            advance,
        });
    };

    let pw = img_data.placement.width;
    let ph = img_data.placement.height;
    let image = if pw > 0 && ph > 0 {
        let bgra = match img_data.content {
            SwashContent::Color | SwashContent::SubpixelMask => {
                bgra_from_swash_color(&img_data.data)
            }
            SwashContent::Mask => bgra_from_swash_mask(&img_data.data, color_rgb),
        };
        image::RgbaImage::from_raw(pw, ph, bgra)
            .map(image::Frame::new)
            .map(|frame| Arc::new(RenderImage::new(vec![frame])))
    } else {
        None
    };

    Some(RasterizedSwashGlyph {
        image,
        left: img_data.placement.left as f32 / safe_scale,
        top: img_data.placement.top as f32 / safe_scale,
        width: pw as f32 / safe_scale,
        height: ph as f32 / safe_scale,
        advance,
    })
}

fn swash_weight_coords(
    font_ref: &swash::FontRef<'_>,
    emacs_weight: i32,
) -> Option<Arc<[i16]>> {
    let wght = swash::Tag::from_be_bytes(*b"wght");
    font_ref.variations().find_by_tag(wght)?;
    let target = f32::from(map_emacs_weight_u16(emacs_weight));
    Some(
        font_ref
            .variations()
            .normalized_coords([(wght, target)])
            .collect::<Vec<_>>()
            .into(),
    )
}

fn map_emacs_weight_u16(weight: i32) -> u16 {
    if weight < 0 {
        400
    } else if weight <= 20 {
        100
    } else if weight <= 45 {
        200
    } else if weight <= 65 {
        300
    } else if weight <= 90 {
        400
    } else if weight <= 140 {
        500
    } else if weight <= 190 {
        600
    } else if weight <= 202 {
        700
    } else if weight <= 208 {
        800
    } else {
        900
    }
}

fn css_weight_to_emacs(w: u16) -> i32 {
    if w <= 150 {
        0
    } else if w <= 250 {
        40
    } else if w <= 350 {
        50
    } else if w <= 450 {
        80
    } else if w <= 550 {
        100
    } else if w <= 650 {
        180
    } else if w <= 750 {
        200
    } else if w <= 850 {
        205
    } else {
        210
    }
}

fn fontdb_style_to_emacs(style: fontdb::Style) -> i32 {
    match style {
        fontdb::Style::Normal => 100,
        fontdb::Style::Italic => 200,
        fontdb::Style::Oblique => 210,
    }
}

fn fontdb_stretch_to_emacs(stretch: fontdb::Stretch) -> i32 {
    match stretch {
        fontdb::Stretch::UltraCondensed => 50,
        fontdb::Stretch::ExtraCondensed => 63,
        fontdb::Stretch::Condensed => 75,
        fontdb::Stretch::SemiCondensed => 87,
        fontdb::Stretch::Normal => 100,
        fontdb::Stretch::SemiExpanded => 113,
        fontdb::Stretch::Expanded => 125,
        fontdb::Stretch::ExtraExpanded => 150,
        fontdb::Stretch::UltraExpanded => 200,
    }
}

fn collect_faces_for_family(db: &fontdb::Database, family: &str) -> Vec<GpuiFontFaceInfo> {
    let mut matched_ids = Vec::new();
    let mut faces = Vec::new();

    for face in db.faces() {
        if face
            .families
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(family))
        {
            let info = GpuiFontFaceInfo {
                weight: css_weight_to_emacs(face.weight.0),
                slant: fontdb_style_to_emacs(face.style),
                width: fontdb_stretch_to_emacs(face.stretch),
                is_monospace: u8::from(face.monospaced),
                _pad: [0; 3],
            };
            matched_ids.push((face.id, info));
            faces.push(info);
        }
    }

    if !matched_ids.is_empty() {
        let mut distinct_weights: Vec<i32> = faces.iter().map(|f| f.weight).collect();
        distinct_weights.sort_unstable();
        distinct_weights.dedup();
        if distinct_weights.len() == 1 {
            let wght_tag = swash::Tag::from_be_bytes(*b"wght");
            for (id, base_info) in matched_ids {
                let range = db
                    .with_face_data(id, |data, index| {
                        let font_ref = swash::FontRef::from_index(data, index as usize)?;
                        let axis = font_ref.variations().find_by_tag(wght_tag)?;
                        Some((axis.min_value(), axis.max_value()))
                    })
                    .flatten();
                if let Some((min_w, max_w)) = range
                    && max_w > min_w
                {
                    for std_w in [100u16, 200, 300, 400, 500, 600, 700, 800, 900] {
                        let fw = f32::from(std_w);
                        if fw >= min_w && fw <= max_w {
                            faces.push(GpuiFontFaceInfo {
                                weight: css_weight_to_emacs(std_w),
                                slant: base_info.slant,
                                width: base_info.width,
                                is_monospace: base_info.is_monospace,
                                _pad: [0; 3],
                            });
                        }
                    }
                }
            }
        }
    }

    faces.sort_by_key(|f| (f.width != 100, f.slant, f.weight, f.width));
    faces.dedup_by_key(|f| (f.weight, f.slant, f.width));
    faces
}

fn find_fontdb_face(
    db: &fontdb::Database,
    family: &str,
    emacs_weight: i32,
    emacs_slant: i32,
) -> Option<(Vec<u8>, u32, bool)> {
    let target_style = match map_emacs_slant(emacs_slant) {
        FontStyle::Italic => fontdb::Style::Italic,
        FontStyle::Oblique => fontdb::Style::Oblique,
        _ => fontdb::Style::Normal,
    };
    let target_weight = map_emacs_weight_u16(emacs_weight);

    let best = db
        .faces()
        .filter(|face| {
            face.families
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case(family))
        })
        .min_by_key(|face| {
            let style_mismatch = if face.style == target_style { 0u8 } else { 1u8 };
            let weight_diff = face.weight.0.abs_diff(target_weight);
            (style_mismatch, weight_diff, face.index)
        })?;

    let mono = best.monospaced;
    let id = best.id;
    db.with_face_data(id, |data, index| (data.to_vec(), index, mono))
}

pub fn force_width_for_text(is_monospace: bool, space_width: i32, text: &str) -> Option<f32> {
    if is_monospace && text.is_ascii() {
        Some(space_width as f32)
    } else {
        None
    }
}

fn fontdb_family_has_char(db: &fontdb::Database, family: &str, codepoint: u32) -> bool {
    let Some(ch) = char::from_u32(codepoint) else {
        return false;
    };
    for face in db.faces() {
        if face
            .families
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case(family))
        {
            let has = db
                .with_face_data(face.id, |data, index| {
                    swash::FontRef::from_index(data, index as usize)
                        .map(|fr| fr.charmap().map(ch) != 0)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if has {
                return true;
            }
        }
    }
    false
}

#[allow(dead_code)]
fn normalize_apple_lang_tag(lang: &str) -> &str {
    match lang.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh_cn" | "zh-hans" | "zh-sg" | "zh_sg" => "zh-Hans",
        "zh-tw" | "zh_tw" | "zh-hk" | "zh_hk" | "zh-hant" | "zh-mo" | "zh_mo" => "zh-Hant",
        "ja" | "jp" | "ja-jp" | "ja_jp" => "ja",
        "ko" | "kr" | "ko-kr" | "ko_kr" => "ko",
        other if other.starts_with("zh-hans") => "zh-Hans",
        other if other.starts_with("zh-hant") => "zh-Hant",
        other if other.starts_with("zh") => "zh-Hans",
        other if other.starts_with("ja") => "ja",
        other if other.starts_with("ko") => "ko",
        _ => lang.trim(),
    }
}

pub fn canonicalize_family_name(all_names: &[String], candidate: &str) -> Option<String> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = all_names.iter().find(|n| n.as_str() == trimmed) {
        return Some(exact.clone());
    }
    if let Some(ci) = all_names.iter().find(|n| n.eq_ignore_ascii_case(trimmed)) {
        return Some(ci.clone());
    }
    let stripped = trimmed.trim_start_matches('.');
    all_names
        .iter()
        .find(|n| n.trim_start_matches('.').eq_ignore_ascii_case(stripped))
        .cloned()
}

#[cfg(target_os = "linux")]
mod linux_fontconfig {
    use std::collections::HashSet;
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::ptr;

    #[repr(C)]
    struct FcConfig {
        _unused: [u8; 0],
    }
    #[repr(C)]
    struct FcPattern {
        _unused: [u8; 0],
    }
    #[repr(C)]
    struct FcObjectSet {
        _unused: [u8; 0],
    }
    #[repr(C)]
    pub struct FcCharSet {
        _unused: [u8; 0],
    }
    #[repr(C)]
    struct FcLangSet {
        _unused: [u8; 0],
    }

    #[repr(C)]
    struct FcFontSet {
        nfont: c_int,
        sfont: c_int,
        fonts: *mut *mut FcPattern,
    }

    const FC_TRUE: c_int = 1;
    const FC_FALSE: c_int = 0;
    const FC_MATCH_PATTERN: c_int = 0;
    const FC_RESULT_MATCH: c_int = 0;

    const FC_FAMILY: &[u8] = b"family\0";
    const FC_LANG: &[u8] = b"lang\0";
    const FC_CHARSET: &[u8] = b"charset\0";
    const FC_SCALABLE: &[u8] = b"scalable\0";

    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcInit() -> c_int;
        fn FcConfigGetCurrent() -> *mut FcConfig;
        fn FcPatternCreate() -> *mut FcPattern;
        fn FcPatternDestroy(p: *mut FcPattern);
        fn FcPatternAddString(p: *mut FcPattern, object: *const c_char, s: *const u8) -> c_int;
        fn FcPatternAddBool(p: *mut FcPattern, object: *const c_char, b: c_int) -> c_int;
        fn FcPatternAddLangSet(
            p: *mut FcPattern,
            object: *const c_char,
            ls: *const FcLangSet,
        ) -> c_int;
        fn FcPatternAddCharSet(
            p: *mut FcPattern,
            object: *const c_char,
            c: *const FcCharSet,
        ) -> c_int;
        fn FcPatternGetString(
            p: *const FcPattern,
            object: *const c_char,
            n: c_int,
            s: *mut *mut u8,
        ) -> c_int;
        fn FcPatternGetCharSet(
            p: *const FcPattern,
            object: *const c_char,
            n: c_int,
            c: *mut *mut FcCharSet,
        ) -> c_int;
        fn FcLangSetCreate() -> *mut FcLangSet;
        fn FcLangSetDestroy(ls: *mut FcLangSet);
        fn FcLangSetAdd(ls: *mut FcLangSet, lang: *const u8) -> c_int;
        fn FcCharSetCreate() -> *mut FcCharSet;
        fn FcCharSetDestroy(fcs: *mut FcCharSet);
        fn FcCharSetAddChar(fcs: *mut FcCharSet, ucs4: u32) -> c_int;
        fn FcCharSetHasChar(fcs: *const FcCharSet, ucs4: u32) -> c_int;
        fn FcCharSetUnion(a: *const FcCharSet, b: *const FcCharSet) -> *mut FcCharSet;
        fn FcObjectSetCreate() -> *mut FcObjectSet;
        fn FcObjectSetAdd(os: *mut FcObjectSet, object: *const c_char) -> c_int;
        fn FcObjectSetDestroy(os: *mut FcObjectSet);
        fn FcConfigSubstitute(config: *mut FcConfig, p: *mut FcPattern, kind: c_int) -> c_int;
        fn FcDefaultSubstitute(pattern: *mut FcPattern);
        fn FcFontMatch(
            config: *mut FcConfig,
            p: *mut FcPattern,
            result: *mut c_int,
        ) -> *mut FcPattern;
        fn FcFontSort(
            config: *mut FcConfig,
            p: *mut FcPattern,
            trim: c_int,
            csp: *mut *mut FcCharSet,
            result: *mut c_int,
        ) -> *mut FcFontSet;
        fn FcFontList(
            config: *mut FcConfig,
            p: *mut FcPattern,
            os: *mut FcObjectSet,
        ) -> *mut FcFontSet;
        fn FcFontSetDestroy(s: *mut FcFontSet);
    }

    pub struct CachedFcCharSet(*mut FcCharSet);

    unsafe impl Send for CachedFcCharSet {}

    impl Drop for CachedFcCharSet {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { FcCharSetDestroy(self.0) };
            }
        }
    }

    impl CachedFcCharSet {
        pub fn has_char(&self, codepoint: u32) -> bool {
            !self.0.is_null() && unsafe { FcCharSetHasChar(self.0, codepoint) == FC_TRUE }
        }
    }

    fn current_config() -> *mut FcConfig {
        unsafe {
            let cfg = FcConfigGetCurrent();
            if !cfg.is_null() {
                return cfg;
            }
            FcInit();
            FcConfigGetCurrent()
        }
    }

    unsafe fn pattern_get_string(pat: *const FcPattern, key: &[u8], idx: c_int) -> Option<String> {
        let mut s: *mut u8 = ptr::null_mut();
        let rc = unsafe { FcPatternGetString(pat, key.as_ptr().cast(), idx, &mut s) };
        if rc == FC_RESULT_MATCH && !s.is_null() {
            let cstr = unsafe { CStr::from_ptr(s.cast()) };
            cstr.to_str().ok().map(str::to_string)
        } else {
            None
        }
    }

    pub fn family_charset(family: &str) -> Option<CachedFcCharSet> {
        let c_family = CString::new(family).ok()?;
        let cfg = current_config();
        if cfg.is_null() {
            return None;
        }
        unsafe {
            let pat = FcPatternCreate();
            if pat.is_null() {
                return None;
            }
            FcPatternAddString(pat, FC_FAMILY.as_ptr().cast(), c_family.as_ptr().cast());
            let os = FcObjectSetCreate();
            if os.is_null() {
                FcPatternDestroy(pat);
                return None;
            }
            FcObjectSetAdd(os, FC_CHARSET.as_ptr().cast());
            let fs = FcFontList(cfg, pat, os);
            FcObjectSetDestroy(os);
            FcPatternDestroy(pat);

            if fs.is_null() {
                return None;
            }
            let nfont = (*fs).nfont.max(0) as usize;
            let mut acc: *mut FcCharSet = ptr::null_mut();
            if nfont > 0 && !(*fs).fonts.is_null() {
                let fonts = std::slice::from_raw_parts((*fs).fonts, nfont);
                for &fp in fonts {
                    if fp.is_null() {
                        continue;
                    }
                    let mut cs: *mut FcCharSet = ptr::null_mut();
                    if FcPatternGetCharSet(fp, FC_CHARSET.as_ptr().cast(), 0, &mut cs)
                        == FC_RESULT_MATCH
                        && !cs.is_null()
                    {
                        if acc.is_null() {
                            let empty = FcCharSetCreate();
                            if !empty.is_null() {
                                acc = FcCharSetUnion(empty, cs);
                                FcCharSetDestroy(empty);
                            }
                        } else {
                            let merged = FcCharSetUnion(acc, cs);
                            FcCharSetDestroy(acc);
                            acc = merged;
                        }
                    }
                }
            }
            FcFontSetDestroy(fs);
            if acc.is_null() {
                None
            } else {
                Some(CachedFcCharSet(acc))
            }
        }
    }

    pub fn resolve_generic_alias(alias: &str) -> Option<String> {
        let c_alias = CString::new(alias).ok()?;
        let cfg = current_config();
        if cfg.is_null() {
            return None;
        }
        unsafe {
            let pat = FcPatternCreate();
            if pat.is_null() {
                return None;
            }
            FcPatternAddString(pat, FC_FAMILY.as_ptr().cast(), c_alias.as_ptr().cast());
            FcPatternAddBool(pat, FC_SCALABLE.as_ptr().cast(), FC_TRUE);
            FcConfigSubstitute(cfg, pat, FC_MATCH_PATTERN);

            // Only trust fontconfig alias resolution if fontconfig actually
            // rewrote or augmented the generic family name via an <alias> rule;
            // minimal sandbox configs without aliases match an arbitrary font.
            let first = pattern_get_string(pat, FC_FAMILY, 0);
            let second = pattern_get_string(pat, FC_FAMILY, 1);
            let has_alias = first
                .as_deref()
                .is_some_and(|f| !f.eq_ignore_ascii_case(alias))
                || second.is_some();
            if !has_alias {
                FcPatternDestroy(pat);
                return None;
            }

            FcDefaultSubstitute(pat);
            let mut result: c_int = 0;
            let matched = FcFontMatch(cfg, pat, &mut result);
            FcPatternDestroy(pat);
            if matched.is_null() {
                return None;
            }
            let out = pattern_get_string(matched, FC_FAMILY, 0);
            FcPatternDestroy(matched);
            out
        }
    }

    pub fn match_families(
        family: Option<&str>,
        lang: Option<&str>,
        required_chars: &[u32],
        any_char: bool,
    ) -> Vec<String> {
        let cfg = current_config();
        if cfg.is_null() {
            return Vec::new();
        }
        unsafe {
            let pat = FcPatternCreate();
            if pat.is_null() {
                return Vec::new();
            }

            if let Some(fam) = family
                && let Ok(c_fam) = CString::new(fam)
            {
                FcPatternAddString(pat, FC_FAMILY.as_ptr().cast(), c_fam.as_ptr().cast());
            }

            let mut ls: *mut FcLangSet = ptr::null_mut();
            if let Some(lang_str) = lang
                && let Ok(c_lang) = CString::new(lang_str)
            {
                ls = FcLangSetCreate();
                if !ls.is_null() && FcLangSetAdd(ls, c_lang.as_ptr().cast()) == FC_TRUE {
                    FcPatternAddLangSet(pat, FC_LANG.as_ptr().cast(), ls);
                }
            }

            let mut req_cs: *mut FcCharSet = ptr::null_mut();
            if !any_char && !required_chars.is_empty() {
                req_cs = FcCharSetCreate();
                if !req_cs.is_null() {
                    for &cp in required_chars {
                        if char::from_u32(cp).is_some() {
                            FcCharSetAddChar(req_cs, cp);
                        }
                    }
                    FcPatternAddCharSet(pat, FC_CHARSET.as_ptr().cast(), req_cs);
                }
            }

            FcPatternAddBool(pat, FC_SCALABLE.as_ptr().cast(), FC_TRUE);
            FcConfigSubstitute(cfg, pat, FC_MATCH_PATTERN);
            FcDefaultSubstitute(pat);

            let mut result: c_int = 0;
            // trim=FcFalse keeps Pan-CJK OTC variants (SC/TC/HK/KR/JP) after the top match.
            let fs = FcFontSort(cfg, pat, FC_FALSE, ptr::null_mut(), &mut result);

            let mut out = Vec::new();
            let mut seen = HashSet::new();
            if !fs.is_null() {
                let nfont = (*fs).nfont.max(0) as usize;
                if nfont > 0 && !(*fs).fonts.is_null() {
                    let fonts = std::slice::from_raw_parts((*fs).fonts, nfont);
                    for &fp in fonts {
                        if fp.is_null() {
                            continue;
                        }
                        if !required_chars.is_empty() {
                            let mut fcs: *mut FcCharSet = ptr::null_mut();
                            if FcPatternGetCharSet(fp, FC_CHARSET.as_ptr().cast(), 0, &mut fcs)
                                != FC_RESULT_MATCH
                                || fcs.is_null()
                            {
                                continue;
                            }
                            let ok = if any_char {
                                required_chars
                                    .iter()
                                    .any(|&cp| FcCharSetHasChar(fcs, cp) == FC_TRUE)
                            } else {
                                required_chars
                                    .iter()
                                    .all(|&cp| FcCharSetHasChar(fcs, cp) == FC_TRUE)
                            };
                            if !ok {
                                continue;
                            }
                        }
                        if let Some(fam) = pattern_get_string(fp, FC_FAMILY, 0) {
                            let lower = fam.to_ascii_lowercase();
                            if seen.insert(lower) {
                                out.push(fam);
                            }
                        }
                    }
                }
                FcFontSetDestroy(fs);
            }

            if !req_cs.is_null() {
                FcCharSetDestroy(req_cs);
            }
            if !ls.is_null() {
                FcLangSetDestroy(ls);
            }
            FcPatternDestroy(pat);
            out
        }
    }
}

#[cfg(target_os = "macos")]
mod macos_coretext {
    use super::normalize_apple_lang_tag;
    use std::collections::HashSet;
    use std::ffi::{CStr, c_char, c_void};
    use std::ptr;

    type CFIndex = isize;
    type CFStringEncoding = u32;
    type CFTypeRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFCharacterSetRef = *const c_void;
    type CTFontDescriptorRef = *const c_void;
    type CTFontRef = *const c_void;

    const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
    const K_CT_FONT_UI_FONT_USER_FIXED_PITCH: u32 = 1;
    const K_CT_FONT_UI_FONT_SYSTEM: u32 = 2;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeArrayCallBacks: c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;

        fn CFStringCreateWithBytes(
            alloc: CFTypeRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: CFStringEncoding,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFStringGetCString(
            the_string: CFStringRef,
            buffer: *mut c_char,
            buffer_size: CFIndex,
            encoding: CFStringEncoding,
        ) -> u8;
        fn CFRelease(cf: CFTypeRef);
        fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;
        fn CFArrayCreate(
            allocator: CFTypeRef,
            values: *const *const c_void,
            num_values: CFIndex,
            callbacks: *const c_void,
        ) -> CFArrayRef;
        fn CFDictionaryCreate(
            allocator: CFTypeRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFLocaleCopyPreferredLanguages() -> CFArrayRef;
        fn CFCharacterSetIsLongCharacterMember(the_set: CFCharacterSetRef, the_char: u32) -> u8;
    }

    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        static kCTFontFamilyNameAttribute: CFStringRef;

        fn CTFontDescriptorCreateWithAttributes(attributes: CFDictionaryRef) -> CTFontDescriptorRef;
        fn CTFontDescriptorCopyAttribute(
            descriptor: CTFontDescriptorRef,
            attribute: CFStringRef,
        ) -> CFTypeRef;
        fn CTFontCreateWithFontDescriptor(
            descriptor: CTFontDescriptorRef,
            size: f64,
            matrix: *const c_void,
        ) -> CTFontRef;
        fn CTFontCopyCharacterSet(font: CTFontRef) -> CFCharacterSetRef;
        fn CTFontCopyFamilyName(font: CTFontRef) -> CFStringRef;
        fn CTFontCreateUIFontForLanguage(
            ui_type: u32,
            size: f64,
            language: CFStringRef,
        ) -> CTFontRef;
        fn CTFontCopyDefaultCascadeListForLanguages(
            font: CTFontRef,
            language_pref_list: CFArrayRef,
        ) -> CFArrayRef;
    }

    pub struct CachedCfCharSet(CFCharacterSetRef);

    unsafe impl Send for CachedCfCharSet {}

    impl Drop for CachedCfCharSet {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    impl CachedCfCharSet {
        pub fn has_char(&self, codepoint: u32) -> bool {
            !self.0.is_null()
                && unsafe { CFCharacterSetIsLongCharacterMember(self.0, codepoint) != 0 }
        }
    }

    unsafe fn cfstring_new(s: &str) -> CFStringRef {
        unsafe {
            CFStringCreateWithBytes(
                ptr::null(),
                s.as_ptr(),
                s.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        }
    }

    unsafe fn cfstring_to_string(s: CFStringRef) -> Option<String> {
        if s.is_null() {
            return None;
        }
        let mut buf = [0 as c_char; 512];
        let ok = unsafe {
            CFStringGetCString(
                s,
                buf.as_mut_ptr(),
                buf.len() as CFIndex,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok != 0 {
            let cstr = unsafe { CStr::from_ptr(buf.as_ptr()) };
            cstr.to_str().ok().map(str::to_string)
        } else {
            None
        }
    }

    pub fn family_charset(family: &str) -> Option<CachedCfCharSet> {
        unsafe {
            let cf_fam = cfstring_new(family);
            if cf_fam.is_null() {
                return None;
            }
            let keys = [kCTFontFamilyNameAttribute as CFTypeRef];
            let vals = [cf_fam as CFTypeRef];
            let attrs = CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            );
            CFRelease(cf_fam);
            if attrs.is_null() {
                return None;
            }
            let desc = CTFontDescriptorCreateWithAttributes(attrs);
            CFRelease(attrs);
            if desc.is_null() {
                return None;
            }
            let font = CTFontCreateWithFontDescriptor(desc, 12.0, ptr::null());
            CFRelease(desc);
            if font.is_null() {
                return None;
            }
            // CoreText substitutes Helvetica silently when a family doesn't exist;
            // verify the resolved family name before trusting its character set.
            let actual_cf = CTFontCopyFamilyName(font);
            let actual = cfstring_to_string(actual_cf);
            if !actual_cf.is_null() {
                CFRelease(actual_cf);
            }
            let req_stripped = family.trim().trim_start_matches('.');
            let matches = actual
                .as_deref()
                .is_some_and(|a| a.trim_start_matches('.').eq_ignore_ascii_case(req_stripped));
            if !matches {
                CFRelease(font);
                return None;
            }
            let cset = CTFontCopyCharacterSet(font);
            CFRelease(font);
            if cset.is_null() {
                None
            } else {
                Some(CachedCfCharSet(cset))
            }
        }
    }

    pub fn default_monospace_family() -> Option<String> {
        unsafe {
            let font = CTFontCreateUIFontForLanguage(
                K_CT_FONT_UI_FONT_USER_FIXED_PITCH,
                12.0,
                ptr::null(),
            );
            if font.is_null() {
                return None;
            }
            let cf_name = CTFontCopyFamilyName(font);
            let name = cfstring_to_string(cf_name);
            if !cf_name.is_null() {
                CFRelease(cf_name);
            }
            CFRelease(font);
            name
        }
    }

    pub fn cascade_families(lang: Option<&str>) -> Vec<String> {
        unsafe {
            let mut base_font = CTFontCreateUIFontForLanguage(
                K_CT_FONT_UI_FONT_USER_FIXED_PITCH,
                12.0,
                ptr::null(),
            );
            if base_font.is_null() {
                base_font =
                    CTFontCreateUIFontForLanguage(K_CT_FONT_UI_FONT_SYSTEM, 12.0, ptr::null());
            }
            if base_font.is_null() {
                return Vec::new();
            }

            let mut owned_lang_cf: Vec<CFStringRef> = Vec::new();
            let mut lang_vals: Vec<CFTypeRef> = Vec::new();
            if let Some(l) = lang {
                let normalized = normalize_apple_lang_tag(l);
                if !normalized.is_empty() {
                    let cf = cfstring_new(normalized);
                    if !cf.is_null() {
                        owned_lang_cf.push(cf);
                        lang_vals.push(cf);
                    }
                }
            }
            let preferred = CFLocaleCopyPreferredLanguages();
            if !preferred.is_null() {
                let count = CFArrayGetCount(preferred);
                for i in 0..count {
                    lang_vals.push(CFArrayGetValueAtIndex(preferred, i));
                }
            }

            let lang_array = if lang_vals.is_empty() {
                ptr::null()
            } else {
                CFArrayCreate(
                    ptr::null(),
                    lang_vals.as_ptr(),
                    lang_vals.len() as CFIndex,
                    &kCFTypeArrayCallBacks,
                )
            };

            let cascade = CTFontCopyDefaultCascadeListForLanguages(base_font, lang_array);

            if !lang_array.is_null() {
                CFRelease(lang_array);
            }
            if !preferred.is_null() {
                CFRelease(preferred);
            }
            for cf in owned_lang_cf {
                CFRelease(cf);
            }
            CFRelease(base_font);

            let mut out = Vec::new();
            let mut seen = HashSet::new();
            if !cascade.is_null() {
                let count = CFArrayGetCount(cascade);
                for i in 0..count {
                    let desc = CFArrayGetValueAtIndex(cascade, i) as CTFontDescriptorRef;
                    if desc.is_null() {
                        continue;
                    }
                    let fam_cf = CTFontDescriptorCopyAttribute(desc, kCTFontFamilyNameAttribute);
                    if let Some(fam) = cfstring_to_string(fam_cf) {
                        let lower = fam.to_ascii_lowercase();
                        if seen.insert(lower) {
                            out.push(fam);
                        }
                    }
                    if !fam_cf.is_null() {
                        CFRelease(fam_cf);
                    }
                }
                CFRelease(cascade);
            }
            out
        }
    }
}

pub fn resolve_family_name_system(all_names: &[String], requested: &str) -> String {
    let trimmed = requested.trim();
    let lower = trimmed.to_ascii_lowercase();

    let is_mono_alias = lower.is_empty()
        || lower == "monospace"
        || lower == "fixed"
        || lower == "mono"
        || lower == "default";
    let is_sans_alias = lower == "sans-serif" || lower == "sans" || lower == "variable-pitch";
    let is_serif_alias = lower == "serif";

    if !is_mono_alias && !is_sans_alias && !is_serif_alias {
        if let Some(canon) = canonicalize_family_name(all_names, trimmed) {
            return canon;
        }
        #[cfg(target_os = "macos")]
        if macos_coretext::family_charset(trimmed).is_some() {
            return trimmed.to_string();
        }
    }

    #[cfg(target_os = "linux")]
    if is_mono_alias || is_sans_alias || is_serif_alias {
        let generic = if is_sans_alias {
            "sans-serif"
        } else if is_serif_alias {
            "serif"
        } else {
            "monospace"
        };
        if let Some(resolved) = linux_fontconfig::resolve_generic_alias(generic)
            && let Some(canon) = canonicalize_family_name(all_names, &resolved)
        {
            return canon;
        }
    }

    #[cfg(target_os = "macos")]
    if is_mono_alias
        && let Some(resolved) = macos_coretext::default_monospace_family()
        && let Some(canon) = canonicalize_family_name(all_names, &resolved)
    {
        return canon;
    }

    resolve_family_name(all_names, requested)
}

fn write_cstr_buf(buf: &mut [c_char; 128], value: &str) {
    buf.fill(0);
    let bytes = value.as_bytes();
    let len = bytes.len().min(buf.len() - 1);
    for i in 0..len {
        buf[i] = bytes[i] as c_char;
    }
}

pub fn map_emacs_weight(weight: i32) -> FontWeight {
    if weight < 0 {
        FontWeight::NORMAL
    } else if weight <= 20 {
        FontWeight::THIN
    } else if weight <= 45 {
        FontWeight::EXTRA_LIGHT
    } else if weight <= 65 {
        FontWeight::LIGHT
    } else if weight <= 90 {
        FontWeight::NORMAL
    } else if weight <= 140 {
        FontWeight::MEDIUM
    } else if weight <= 190 {
        FontWeight::SEMIBOLD
    } else if weight <= 202 {
        FontWeight::BOLD
    } else if weight <= 208 {
        FontWeight::EXTRA_BOLD
    } else {
        FontWeight::BLACK
    }
}

pub fn map_emacs_slant(slant: i32) -> FontStyle {
    if slant >= 210 {
        FontStyle::Oblique
    } else if slant >= 190 {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }
}

pub fn resolve_family_name(all_names: &[String], requested: &str) -> String {
    let trimmed = requested.trim();
    let lower = trimmed.to_ascii_lowercase();

    let is_mono_alias = lower.is_empty()
        || lower == "monospace"
        || lower == "fixed"
        || lower == "mono"
        || lower == "default";
    let is_sans_alias = lower == "sans-serif" || lower == "sans" || lower == "variable-pitch";
    let is_serif_alias = lower == "serif";

    if !is_mono_alias && !is_sans_alias && !is_serif_alias {
        if let Some(exact) = all_names.iter().find(|n| n.as_str() == trimmed) {
            return exact.clone();
        }
        if let Some(ci) = all_names.iter().find(|n| n.eq_ignore_ascii_case(trimmed)) {
            return ci.clone();
        }
    }

    if is_sans_alias {
        const SANS_CANDIDATES: &[&str] = &[
            "DejaVu Sans",
            "Noto Sans",
            "Liberation Sans",
            "Ubuntu",
            "Cantarell",
            "Inter",
            "Adwaita Sans",
            "Helvetica Neue",
            "Helvetica",
            "Arial",
        ];
        for cand in SANS_CANDIDATES {
            if let Some(found) = all_names.iter().find(|n| n.eq_ignore_ascii_case(cand)) {
                return found.clone();
            }
        }
        if let Some(non_mono) = all_names
            .iter()
            .find(|n| !n.to_ascii_lowercase().contains("mono"))
        {
            return non_mono.clone();
        }
    }

    if is_serif_alias {
        const SERIF_CANDIDATES: &[&str] = &[
            "DejaVu Serif",
            "Noto Serif",
            "Liberation Serif",
            "Georgia",
            "Times New Roman",
            "Times",
        ];
        for cand in SERIF_CANDIDATES {
            if let Some(found) = all_names.iter().find(|n| n.eq_ignore_ascii_case(cand)) {
                return found.clone();
            }
        }
        if let Some(serif) = all_names
            .iter()
            .find(|n| n.to_ascii_lowercase().contains("serif"))
        {
            return serif.clone();
        }
    }

    const MONO_CANDIDATES: &[&str] = &[
        "DejaVu Sans Mono",
        "JetBrains Mono",
        "Iosevka",
        "Fira Code",
        "Liberation Mono",
        "Noto Sans Mono",
        "Ubuntu Mono",
        "Hack",
        "Source Code Pro",
        "Cascadia Mono",
        "Inconsolata",
        "Menlo",
        "SF Mono",
        "Monaco",
        "Courier New",
    ];
    for cand in MONO_CANDIDATES {
        if let Some(found) = all_names.iter().find(|n| n.eq_ignore_ascii_case(cand)) {
            return found.clone();
        }
    }
    if let Some(any_mono) = all_names
        .iter()
        .find(|n| n.to_ascii_lowercase().contains("mono"))
    {
        return any_mono.clone();
    }
    if let Some(first) = all_names.first() {
        return first.clone();
    }
    ".SystemUIFont".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_aliases_and_case_insensitive_families() {
        let available = vec![
            "DejaVu Sans".to_string(),
            "DejaVu Sans Mono".to_string(),
            "DejaVu Serif".to_string(),
        ];
        assert_eq!(resolve_family_name(&available, "monospace"), "DejaVu Sans Mono");
        assert_eq!(resolve_family_name(&available, "fixed"), "DejaVu Sans Mono");
        assert_eq!(resolve_family_name(&available, "sans-serif"), "DejaVu Sans");
        assert_eq!(resolve_family_name(&available, "serif"), "DejaVu Serif");
        assert_eq!(
            resolve_family_name(&available, "dejavu sans mono"),
            "DejaVu Sans Mono"
        );
        assert_eq!(resolve_family_name(&available, "unknown-font"), "DejaVu Sans Mono");
    }

    #[test]
    fn resolves_macos_default_font_candidates() {
        let available = vec![
            "Helvetica Neue".to_string(),
            "Menlo".to_string(),
            "Times".to_string(),
        ];
        assert_eq!(resolve_family_name(&available, "monospace"), "Menlo");
        assert_eq!(resolve_family_name(&available, "sans-serif"), "Helvetica Neue");
        assert_eq!(resolve_family_name(&available, "serif"), "Times");
    }

    #[test]
    fn maps_emacs_weights_and_slants() {
        assert_eq!(map_emacs_weight(80), FontWeight::NORMAL);
        assert_eq!(map_emacs_weight(100), FontWeight::MEDIUM);
        assert_eq!(map_emacs_weight(200), FontWeight::BOLD);
        assert_eq!(map_emacs_slant(100), FontStyle::Normal);
        assert_eq!(map_emacs_slant(200), FontStyle::Italic);
        assert_eq!(map_emacs_slant(210), FontStyle::Oblique);
    }

    #[test]
    fn disables_force_width_for_non_ascii_text() {
        assert_eq!(force_width_for_text(true, 8, "hello 123"), Some(8.0));
        assert_eq!(force_width_for_text(true, 8, "每月定投"), None);
        assert_eq!(force_width_for_text(true, 8, "a每b"), None);
        assert_eq!(force_width_for_text(false, 8, "hello"), None);
    }

    #[test]
    fn encodes_swash_masks_and_color_pixels_as_bgra() {
        assert_eq!(
            bgra_from_swash_mask(&[0, 128, 255], 0x112233),
            vec![0x33, 0x22, 0x11, 0, 0x33, 0x22, 0x11, 128, 0x33, 0x22, 0x11, 255]
        );
        assert_eq!(
            bgra_from_swash_color(&[10, 20, 30, 200]),
            vec![30, 20, 10, 200]
        );
    }

    #[test]
    fn maps_emacs_weights_to_css_numeric_weights() {
        assert_eq!(map_emacs_weight_u16(-1), 400);
        assert_eq!(map_emacs_weight_u16(0), 100);
        assert_eq!(map_emacs_weight_u16(20), 100);
        assert_eq!(map_emacs_weight_u16(80), 400);
        assert_eq!(map_emacs_weight_u16(100), 500);
        assert_eq!(map_emacs_weight_u16(200), 700);
        assert_eq!(map_emacs_weight(0), FontWeight::THIN);
        assert_eq!(map_emacs_weight(-1), FontWeight::NORMAL);
    }

    #[test]
    fn normalizes_apple_lang_tags_and_dotted_family_names() {
        assert_eq!(normalize_apple_lang_tag("zh_CN"), "zh-Hans");
        assert_eq!(normalize_apple_lang_tag("zh-tw"), "zh-Hant");
        assert_eq!(normalize_apple_lang_tag("zh-Hant-HK"), "zh-Hant");
        assert_eq!(normalize_apple_lang_tag("ja_JP"), "ja");
        assert_eq!(normalize_apple_lang_tag("ko-KR"), "ko");
        assert_eq!(normalize_apple_lang_tag("en_US"), "en_US");

        let available = vec![
            ".SystemUIFont".to_string(),
            "Noto Sans CJK SC".to_string(),
            "PingFang SC".to_string(),
        ];
        assert_eq!(
            canonicalize_family_name(&available, "SystemUIFont").as_deref(),
            Some(".SystemUIFont")
        );
        assert_eq!(
            canonicalize_family_name(&available, "noto sans cjk sc").as_deref(),
            Some("Noto Sans CJK SC")
        );
        assert_eq!(
            canonicalize_family_name(&available, ".PingFang SC").as_deref(),
            Some("PingFang SC")
        );
        assert_eq!(canonicalize_family_name(&available, "Missing"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fontconfig_matches_cjk_families_when_available() {
        let matches = linux_fontconfig::match_families(None, Some("zh-cn"), &[0x5B57], false);
        if matches.is_empty() {
            return;
        }
        for family in &matches {
            assert!(
                linux_fontconfig::family_charset(family)
                    .is_some_and(|charset| charset.has_char(0x5B57)),
                "{family} lacks the required CJK character"
            );
        }
        assert!(
            matches.iter().any(|family| {
                let lower = family.to_ascii_lowercase();
                lower.contains("cjk")
                    || lower.contains("noto")
                    || lower.contains("source han")
                    || lower.contains("wenquanyi")
            }),
            "expected a CJK family in fontconfig matches: {matches:?}"
        );
    }

    fn variable_test_font() -> Option<(Vec<u8>, u32)> {
        for path in [
            "/run/current-system/sw/share/X11/fonts/NotoSansCJK-VF.otf.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-VF.otf.ttc",
        ] {
            let Ok(data) = std::fs::read(path) else {
                continue;
            };
            for face_index in 0..5u32 {
                let Some(font_ref) =
                    swash::FontRef::from_index(&data, face_index as usize)
                else {
                    continue;
                };
                let has_weight = font_ref
                    .variations()
                    .find_by_tag(swash::Tag::from_be_bytes(*b"wght"))
                    .is_some();
                if has_weight && font_ref.charmap().map('香') != 0 {
                    return Some((data, face_index));
                }
            }
        }
        None
    }

    fn swash_glyph_ink(face: &SwashFace, ch: char) -> u64 {
        let mut scale_ctx = ScaleContext::new();
        let glyph = rasterize_swash_glyph(&mut scale_ctx, face, ch, 32.0, 1.0, 0xffffff)
            .expect("rasterized glyph");
        let image = glyph.image.expect("glyph image");
        image
            .as_bytes(0)
            .expect("glyph pixels")
            .chunks_exact(4)
            .map(|pixel| u64::from(pixel[3]))
            .sum()
    }

    #[test]
    fn variable_font_weight_coords_render_bold_heavier_than_regular() {
        let Some((data, face_index)) = variable_test_font() else {
            return;
        };
        let data = Arc::new(data);
        let font_ref = swash::FontRef::from_index(&data, face_index as usize).unwrap();
        let regular_coords = swash_weight_coords(&font_ref, 80).expect("regular wght coords");
        let bold_coords = swash_weight_coords(&font_ref, 200).expect("bold wght coords");
        assert_ne!(regular_coords, bold_coords);

        let regular_face = SwashFace {
            data: Arc::clone(&data),
            face_index,
            coords: regular_coords,
        };
        let bold_face = SwashFace {
            data,
            face_index,
            coords: bold_coords,
        };
        let regular_ink = swash_glyph_ink(&regular_face, '香');
        let bold_ink = swash_glyph_ink(&bold_face, '香');
        assert!(regular_ink > 0);
        assert!(
            bold_ink > regular_ink * 5 / 4,
            "bold ink {bold_ink} should exceed regular ink {regular_ink}"
        );
    }

    #[test]
    fn swash_color_bitmap_emoji_renders_pixels() {
        let Ok(data) = std::fs::read("/run/current-system/sw/share/X11/fonts/NotoColorEmoji.ttf")
        else {
            return;
        };
        let face = SwashFace {
            data: Arc::new(data),
            face_index: 0,
            coords: Arc::from([]),
        };
        let mut scale_ctx = ScaleContext::new();
        let glyph = rasterize_swash_glyph(&mut scale_ctx, &face, '😀', 19.0, 1.0, 0xffffff)
            .expect("glyph");
        let image = glyph.image.expect("color emoji image");
        let alpha_sum: u64 = image
            .as_bytes(0)
            .expect("pixels")
            .chunks_exact(4)
            .map(|pixel| u64::from(pixel[3]))
            .sum();
        assert!(alpha_sum > 0, "emoji alpha is empty");
    }

    #[test]
    fn maps_css_and_fontdb_style_values_to_emacs() {
        assert_eq!(css_weight_to_emacs(100), 0);
        assert_eq!(css_weight_to_emacs(400), 80);
        assert_eq!(css_weight_to_emacs(700), 200);
        assert_eq!(css_weight_to_emacs(900), 210);
        assert_eq!(fontdb_style_to_emacs(fontdb::Style::Normal), 100);
        assert_eq!(fontdb_style_to_emacs(fontdb::Style::Italic), 200);
        assert_eq!(fontdb_style_to_emacs(fontdb::Style::Oblique), 210);
        assert_eq!(fontdb_stretch_to_emacs(fontdb::Stretch::Condensed), 75);
        assert_eq!(fontdb_stretch_to_emacs(fontdb::Stretch::Normal), 100);
        assert_eq!(fontdb_stretch_to_emacs(fontdb::Stretch::Expanded), 125);
    }
}
