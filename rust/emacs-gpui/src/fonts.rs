use std::collections::HashMap;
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
            resolve_family_name(names, requested_family)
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
            resolve_family_name(names, requested_family)
        };

        if let Some((bytes, face_index, db_mono)) =
            find_fontdb_face(self.ensure_fontdb(), &resolved, emacs_weight, emacs_slant)
            && let Some(font_ref) = swash::FontRef::from_index(&bytes, face_index as usize)
            && font_ref.charmap().map('m') == 0
        {
            let sw_metrics = font_ref.metrics(&[]).scale(size_px);
            let ascent = sw_metrics.ascent.ceil().max(1.0) as i32;
            let descent = sw_metrics.descent.abs().ceil().max(1.0) as i32;
            let height = (ascent + descent).max(1);

            let glyph_metrics = font_ref.glyph_metrics(&[]).scale(size_px);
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
                .glyph_metrics(&[])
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
        .glyph_metrics(&[])
        .scale(font_size)
        .advance_width(glyph_id);
    let advance = if adv <= 0.0 { font_size * 0.6 } else { adv };

    let safe_scale = scale_factor.max(1.0);
    let mut scaler = scale_ctx
        .builder(font_ref)
        .size(font_size * safe_scale)
        .hint(true)
        .build();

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
