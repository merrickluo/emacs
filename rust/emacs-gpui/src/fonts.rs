use std::collections::HashMap;
use std::os::raw::c_char;
use std::sync::Arc;

use gpui::{Font, FontId, FontStyle, FontWeight, TextSystem, px};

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

#[derive(Clone, Copy, Debug)]
struct CachedCharMetric {
    width: i32,
    lbearing: i32,
    rbearing: i32,
    ascent: i32,
    descent: i32,
}

pub struct OpenedFont {
    pub gpui_font: Font,
    pub font_id: FontId,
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
        }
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
            gpui_font,
            font_id,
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

    pub fn get_paint_font(&self, handle: u32, text: &str) -> Option<(Font, f32, Option<f32>)> {
        let f = self.fonts.get(&handle)?;
        let force_width = force_width_for_text(f.is_monospace, f.space_width, text);
        Some((f.gpui_font.clone(), f.font_size, force_width))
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

    if ch == ' ' {
        return Some(CachedCharMetric {
            width: font.space_width,
            lbearing: 0,
            rbearing: font.space_width,
            ascent: font.ascent,
            descent: font.descent,
        });
    }

    let adv = match text_system.advance(font.font_id, sz, ch) {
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
    if weight <= 0 {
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
}
