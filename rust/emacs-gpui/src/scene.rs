use std::borrow::Borrow;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, Font, LineLayout, Pixels, RenderImage,
    SharedString, TextRun, UnderlineStyle, Window, fill, point, px, quad, rgb, size,
    transparent_black,
};

pub const GPUI_OP_FILL_RECT: u32 = 1;
pub const GPUI_OP_STROKE_RECT: u32 = 2;
pub const GPUI_OP_TEXT_RUN: u32 = 3;
pub const GPUI_OP_UNDERLINE: u32 = 4;
pub const GPUI_OP_COPY_RECT: u32 = 5;
pub const GPUI_OP_FRINGE: u32 = 6;
pub const GPUI_OP_IMAGE: u32 = 7;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GpuiDrawOp {
    pub kind: u32,
    pub color_rgb: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub baseline_y: i32,
    pub src_x: i32,
    pub src_y: i32,
    pub clip_x: i32,
    pub clip_y: i32,
    pub clip_w: i32,
    pub clip_h: i32,
    pub font_handle: u32,
    pub text_offset: u32,
    pub text_len: u32,
    pub thickness: i32,
    pub has_clip: u8,
    pub wavy: u8,
    pub _pad: u16,
    pub image_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ClipRect {
    fn intersect_rect(self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        let x0 = x.max(self.x);
        let y0 = y.max(self.y);
        let x1 = (x + w).min(self.x + self.w);
        let y1 = (y + h).min(self.y + self.h);
        (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }

    fn intersect(self, other: ClipRect) -> ClipRect {
        let (x, y, w, h) = self.intersect_rect(other.x, other.y, other.w, other.h);
        ClipRect { x, y, w, h }
    }

    fn to_content_mask(self) -> ContentMask<Pixels> {
        ContentMask {
            bounds: Bounds::new(
                point(px(self.x as f32), px(self.y as f32)),
                size(px(self.w.max(0) as f32), px(self.h.max(0) as f32)),
            ),
        }
    }
}

#[derive(Clone)]
pub enum SceneOp {
    FillRect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color_rgb: u32,
        clip: Option<ClipRect>,
    },
    StrokeRect {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        thickness: i32,
        color_rgb: u32,
        clip: Option<ClipRect>,
    },
    TextRun {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        baseline_y: i32,
        color_rgb: u32,
        font: Font,
        font_size: f32,
        force_width: Option<f32>,
        char_x: Option<Arc<[(usize, f32)]>>,
        text: String,
        clip: Option<ClipRect>,
    },
    SwashTextRun {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        baseline_y: i32,
        color_rgb: u32,
        font_handle: u32,
        face: crate::fonts::SwashFace,
        font_size: f32,
        text: SharedString,
        clip: Option<ClipRect>,
    },
    Underline {
        x: i32,
        y: i32,
        w: i32,
        thickness: i32,
        color_rgb: u32,
        wavy: bool,
        clip: Option<ClipRect>,
    },
    CopyRect {
        src_x: i32,
        src_y: i32,
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        bg_rgb: u32,
    },
    FringeBitmap {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color_rgb: u32,
        rows: Arc<[u16]>,
        clip: Option<ClipRect>,
    },
    Image {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        image: Arc<RenderImage>,
        clip: Option<ClipRect>,
    },
}

impl SceneOp {
    fn effective_bounds(&self) -> (i32, i32, i32, i32) {
        let (x, y, w, h, clip) = match self {
            SceneOp::FillRect {
                x, y, w, h, clip, ..
            }
            | SceneOp::StrokeRect {
                x, y, w, h, clip, ..
            }
            | SceneOp::TextRun {
                x, y, w, h, clip, ..
            }
            | SceneOp::SwashTextRun {
                x, y, w, h, clip, ..
            }
            | SceneOp::FringeBitmap {
                x, y, w, h, clip, ..
            }
            | SceneOp::Image {
                x, y, w, h, clip, ..
            } => (*x, *y, *w, *h, *clip),
            SceneOp::Underline {
                x,
                y,
                w,
                thickness,
                clip,
                ..
            } => (*x, *y, *w, (*thickness).max(2), *clip),
            SceneOp::CopyRect {
                dst_x, dst_y, w, h, ..
            } => (*dst_x, *dst_y, *w, *h, None),
        };
        match clip {
            Some(c) => c.intersect_rect(x, y, w, h),
            None => (x, y, w.max(0), h.max(0)),
        }
    }

    fn translated_clipped(&self, src: ClipRect, dx: i32, dy: i32) -> Option<SceneOp> {
        let eb = self.effective_bounds();
        let (_, _, iw, ih) = src.intersect_rect(eb.0, eb.1, eb.2, eb.3);
        if iw <= 0 || ih <= 0 {
            return None;
        }
        let merge_clip = |orig: Option<ClipRect>| {
            let c = match orig {
                Some(c) => c.intersect(src),
                None => src,
            };
            Some(ClipRect {
                x: c.x + dx,
                y: c.y + dy,
                w: c.w,
                h: c.h,
            })
        };
        match self {
            SceneOp::FillRect {
                x,
                y,
                w,
                h,
                color_rgb,
                clip,
            } => Some(SceneOp::FillRect {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                color_rgb: *color_rgb,
                clip: merge_clip(*clip),
            }),
            SceneOp::StrokeRect {
                x,
                y,
                w,
                h,
                thickness,
                color_rgb,
                clip,
            } => Some(SceneOp::StrokeRect {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                thickness: *thickness,
                color_rgb: *color_rgb,
                clip: merge_clip(*clip),
            }),
            SceneOp::TextRun {
                x,
                y,
                w,
                h,
                baseline_y,
                color_rgb,
                font,
                font_size,
                force_width,
                char_x,
                text,
                clip,
            } => Some(SceneOp::TextRun {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                baseline_y: baseline_y + dy,
                color_rgb: *color_rgb,
                font: font.clone(),
                font_size: *font_size,
                force_width: *force_width,
                char_x: char_x.clone(),
                text: text.clone(),
                clip: merge_clip(*clip),
            }),
            SceneOp::SwashTextRun {
                x,
                y,
                w,
                h,
                baseline_y,
                color_rgb,
                font_handle,
                face,
                font_size,
                text,
                clip,
            } => Some(SceneOp::SwashTextRun {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                baseline_y: baseline_y + dy,
                color_rgb: *color_rgb,
                font_handle: *font_handle,
                face: face.clone(),
                font_size: *font_size,
                text: text.clone(),
                clip: merge_clip(*clip),
            }),
            SceneOp::Underline {
                x,
                y,
                w,
                thickness,
                color_rgb,
                wavy,
                clip,
            } => Some(SceneOp::Underline {
                x: x + dx,
                y: y + dy,
                w: *w,
                thickness: *thickness,
                color_rgb: *color_rgb,
                wavy: *wavy,
                clip: merge_clip(*clip),
            }),
            SceneOp::FringeBitmap {
                x,
                y,
                w,
                h,
                color_rgb,
                rows,
                clip,
            } => Some(SceneOp::FringeBitmap {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                color_rgb: *color_rgb,
                rows: rows.clone(),
                clip: merge_clip(*clip),
            }),
            SceneOp::Image {
                x,
                y,
                w,
                h,
                image,
                clip,
            } => Some(SceneOp::Image {
                x: x + dx,
                y: y + dy,
                w: *w,
                h: *h,
                image: image.clone(),
                clip: merge_clip(*clip),
            }),
            SceneOp::CopyRect { .. } => None,
        }
    }
}

#[derive(Clone, Default)]
pub struct WindowScene {
    pub ops: Rc<Vec<SceneOp>>,
    commits_since_compact: u32,
}

impl WindowScene {
    pub fn apply_commit(&mut self, clear_all: bool, new_ops: Vec<SceneOp>) -> u64 {
        if clear_all {
            let mut next = Vec::new();
            Self::apply_seq(&mut next, new_ops);
            let merged = compact_fills(&mut next);
            self.ops = Rc::new(next);
            self.commits_since_compact = 0;
            return merged;
        }
        if new_ops.is_empty() {
            return 0;
        }

        let had_copy = new_ops
            .iter()
            .any(|op| matches!(op, SceneOp::CopyRect { .. }));
        let existing = Rc::make_mut(&mut self.ops);
        Self::apply_seq(existing, new_ops);
        self.commits_since_compact = self.commits_since_compact.saturating_add(1);

        if self.commits_since_compact >= 8
            && (existing.len() > 300 || (had_copy && existing.len() > 120))
        {
            compact_occluded_ops(existing);
            self.commits_since_compact = 0;
        }
        compact_fills(existing)
    }

    fn apply_seq(existing: &mut Vec<SceneOp>, new_ops: Vec<SceneOp>) {
        let mut batch: Vec<SceneOp> = Vec::new();
        for op in new_ops {
            match op {
                SceneOp::CopyRect {
                    src_x,
                    src_y,
                    dst_x,
                    dst_y,
                    w,
                    h,
                    bg_rgb,
                } => {
                    Self::flush_batch(existing, &mut batch);
                    Self::apply_copy_rect(existing, src_x, src_y, dst_x, dst_y, w, h, bg_rgb);
                }
                other => batch.push(other),
            }
        }
        Self::flush_batch(existing, &mut batch);
    }

    fn flush_batch(existing: &mut Vec<SceneOp>, batch: &mut Vec<SceneOp>) {
        if batch.is_empty() {
            return;
        }
        let mut fill_rects: Vec<(i32, i32, i32, i32)> = Vec::new();
        for op in batch.iter() {
            if matches!(op, SceneOp::FillRect { .. }) {
                push_coverage_rect(&mut fill_rects, op.effective_bounds());
            }
        }

        if !fill_rects.is_empty() {
            existing.retain(|op| !is_occluded_by_any(op.effective_bounds(), &fill_rects));
        }
        existing.append(batch);
    }

    fn apply_copy_rect(
        existing: &mut Vec<SceneOp>,
        src_x: i32,
        src_y: i32,
        dst_x: i32,
        dst_y: i32,
        w: i32,
        h: i32,
        bg_rgb: u32,
    ) {
        if w <= 0 || h <= 0 || (src_x == dst_x && src_y == dst_y) {
            return;
        }

        let src = ClipRect {
            x: src_x,
            y: src_y,
            w,
            h,
        };
        let dst = ClipRect {
            x: dst_x,
            y: dst_y,
            w,
            h,
        };
        let dx = dst_x - src_x;
        let dy = dst_y - src_y;

        let dst_bounds = (dst_x, dst_y, w, h);
        let mut copied: Vec<SceneOp> = Vec::new();
        let mut copied_bounds: Vec<(i32, i32, i32, i32)> = Vec::new();
        for op in existing.iter() {
            let Some(translated) = op.translated_clipped(src, dx, dy) else {
                continue;
            };
            let tb = translated.effective_bounds();
            if let SceneOp::FillRect { color_rgb, .. } = &translated
                && *color_rgb == bg_rgb
                && rect_contains(dst_bounds, tb)
                && !copied_bounds.iter().any(|&prev| rects_intersect(prev, tb))
            {
                continue;
            }
            copied_bounds.push(tb);
            copied.push(translated);
        }

        existing.retain(|op| !rect_contains(dst_bounds, op.effective_bounds()));
        existing.push(SceneOp::FillRect {
            x: dst_x,
            y: dst_y,
            w,
            h,
            color_rgb: bg_rgb,
            clip: Some(dst),
        });
        existing.extend(copied);
    }
}

fn rect_contains(outer: (i32, i32, i32, i32), inner: (i32, i32, i32, i32)) -> bool {
    if outer.2 <= 0 || outer.3 <= 0 || inner.2 <= 0 || inner.3 <= 0 {
        return false;
    }
    inner.0 >= outer.0
        && inner.1 >= outer.1
        && inner.0 + inner.2 <= outer.0 + outer.2
        && inner.1 + inner.3 <= outer.1 + outer.3
}

fn rects_intersect(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.2 > 0
        && a.3 > 0
        && b.2 > 0
        && b.3 > 0
        && a.0 < b.0 + b.2
        && b.0 < a.0 + a.2
        && a.1 < b.1 + b.3
        && b.1 < a.1 + a.3
}

fn try_union_rect(
    a: (i32, i32, i32, i32),
    b: (i32, i32, i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    if a.2 <= 0 || a.3 <= 0 || b.2 <= 0 || b.3 <= 0 {
        return None;
    }
    if a.1 == b.1 && a.3 == b.3 && a.0 <= b.0 + b.2 && b.0 <= a.0 + a.2 {
        let x0 = a.0.min(b.0);
        let x1 = (a.0 + a.2).max(b.0 + b.2);
        return Some((x0, a.1, x1 - x0, a.3));
    }
    if a.0 == b.0 && a.2 == b.2 && a.1 <= b.1 + b.3 && b.1 <= a.1 + a.3 {
        let y0 = a.1.min(b.1);
        let y1 = (a.1 + a.3).max(b.1 + b.3);
        return Some((a.0, y0, a.2, y1 - y0));
    }
    None
}

fn push_coverage_rect(rects: &mut Vec<(i32, i32, i32, i32)>, mut r: (i32, i32, i32, i32)) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    loop {
        let mut merged_idx = None;
        for (i, &existing) in rects.iter().enumerate() {
            if let Some(u) = try_union_rect(existing, r) {
                r = u;
                merged_idx = Some(i);
                break;
            }
        }
        if let Some(i) = merged_idx {
            rects.swap_remove(i);
        } else {
            rects.push(r);
            break;
        }
    }
}

fn is_occluded_by_any(bounds: (i32, i32, i32, i32), fills: &[(i32, i32, i32, i32)]) -> bool {
    if fills.iter().any(|&f| rect_contains(f, bounds)) {
        return true;
    }
    if bounds.2 <= 0 || bounds.3 <= 0 || fills.len() < 2 {
        return false;
    }
    let x0 = bounds.0;
    let y0 = bounds.1;
    let x1 = bounds.0 + bounds.2;
    let y1 = bounds.1 + bounds.3;
    let mut covered_until = x0;
    loop {
        let mut extended = covered_until;
        for &f in fills {
            if f.2 > 0 && f.3 > 0 && f.1 <= y0 && f.1 + f.3 >= y1 && f.0 <= covered_until {
                extended = extended.max(f.0 + f.2);
            }
        }
        if extended >= x1 {
            return true;
        }
        if extended <= covered_until {
            return false;
        }
        covered_until = extended;
    }
}

fn compact_occluded_ops(ops: &mut Vec<SceneOp>) {
    let mut later_fills: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut keep = vec![true; ops.len()];

    for i in (0..ops.len()).rev() {
        let bounds = ops[i].effective_bounds();
        if is_occluded_by_any(bounds, &later_fills) {
            keep[i] = false;
            continue;
        }
        if matches!(ops[i], SceneOp::FillRect { .. }) && bounds.2 > 0 && bounds.3 > 0 {
            push_coverage_rect(&mut later_fills, bounds);
        }
    }

    let mut idx = 0usize;
    ops.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
}

fn try_merge_fill(prev: &mut SceneOp, cur: &SceneOp) -> bool {
    let SceneOp::FillRect {
        x: px,
        y: py,
        w: pw,
        h: ph,
        color_rgb: pc,
        clip: pclip,
    } = prev
    else {
        return false;
    };
    let SceneOp::FillRect {
        x: cx,
        y: cy,
        w: cw,
        h: ch,
        color_rgb: cc,
        clip: cclip,
    } = cur
    else {
        return false;
    };
    if *pc != *cc || *pclip != *cclip || *pw <= 0 || *ph <= 0 || *cw <= 0 || *ch <= 0 {
        return false;
    }
    if *py == *cy && *ph == *ch && (*px + *pw == *cx || *cx + *cw == *px) {
        let min_x = (*px).min(*cx);
        let max_x2 = (*px + *pw).max(*cx + *cw);
        *px = min_x;
        *pw = max_x2 - min_x;
        return true;
    }
    if *px == *cx && *pw == *cw && (*py + *ph == *cy || *cy + *ch == *py) {
        let min_y = (*py).min(*cy);
        let max_y2 = (*py + *ph).max(*cy + *ch);
        *py = min_y;
        *ph = max_y2 - min_y;
        return true;
    }
    false
}

/// Merge adjacent contiguous `FillRect` ops that share color and clip while preserving draw order.
pub fn compact_fills(ops: &mut Vec<SceneOp>) -> u64 {
    if ops.len() < 2 {
        return 0;
    }
    let mut out = Vec::with_capacity(ops.len());
    let mut merged = 0u64;
    for op in ops.drain(..) {
        if let Some(prev) = out.last_mut()
            && try_merge_fill(prev, &op)
        {
            merged += 1;
            continue;
        }
        out.push(op);
    }
    *ops = out;
    merged
}

pub const MAX_GLYPH_CACHE_ENTRIES: usize = 4096;
const MAX_SWASH_GLYPH_ENTRIES: usize = 512;

#[derive(Default)]
struct SwashGlyphCache {
    scale_ctx: swash::scale::ScaleContext,
    entries: HashMap<(u32, char, u32, u32, u32), Option<crate::fonts::RasterizedSwashGlyph>>,
}

impl SwashGlyphCache {
    fn get_or_rasterize(
        &mut self,
        window: &mut Window,
        font_handle: u32,
        face: &crate::fonts::SwashFace,
        ch: char,
        font_size: f32,
        scale_factor: f32,
        color_rgb: u32,
    ) -> Option<crate::fonts::RasterizedSwashGlyph> {
        let key = (
            font_handle,
            ch,
            font_size.to_bits(),
            scale_factor.to_bits(),
            color_rgb,
        );
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        if self.entries.len() >= MAX_SWASH_GLYPH_ENTRIES {
            for (_, val) in self.entries.drain() {
                if let Some(img) = val.and_then(|g| g.image) {
                    let _ = window.drop_image(img);
                }
            }
        }
        let glyph = crate::fonts::rasterize_swash_glyph(
            &mut self.scale_ctx,
            face,
            ch,
            font_size,
            scale_factor,
            color_rgb,
        );
        self.entries.insert(key, glyph.clone());
        glyph
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphRunKey {
    pub font: Font,
    pub font_size_bits: u32,
    pub force_width_bits: Option<u32>,
    pub text: String,
}

trait GlyphRunLookup {
    fn key_tuple(&self) -> (&Font, u32, Option<u32>, &str);
}

impl GlyphRunLookup for GlyphRunKey {
    fn key_tuple(&self) -> (&Font, u32, Option<u32>, &str) {
        (
            &self.font,
            self.font_size_bits,
            self.force_width_bits,
            &self.text,
        )
    }
}

struct GlyphRunKeyRef<'a> {
    font: &'a Font,
    font_size_bits: u32,
    force_width_bits: Option<u32>,
    text: &'a str,
}

impl<'a> GlyphRunLookup for GlyphRunKeyRef<'a> {
    fn key_tuple(&self) -> (&Font, u32, Option<u32>, &str) {
        (
            self.font,
            self.font_size_bits,
            self.force_width_bits,
            self.text,
        )
    }
}

impl<'a> Borrow<dyn GlyphRunLookup + 'a> for GlyphRunKey {
    fn borrow(&self) -> &(dyn GlyphRunLookup + 'a) {
        self
    }
}

impl PartialEq for dyn GlyphRunLookup + '_ {
    fn eq(&self, other: &Self) -> bool {
        self.key_tuple() == other.key_tuple()
    }
}

impl Eq for dyn GlyphRunLookup + '_ {}

impl Hash for dyn GlyphRunLookup + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key_tuple().hash(state);
    }
}

/// Bounded FIFO cache for shaped GPUI `LineLayout` runs, keyed without foreground color.
pub struct GlyphRunCache<V = Arc<LineLayout>> {
    map: HashMap<GlyphRunKey, V>,
    order: VecDeque<GlyphRunKey>,
    max_entries: usize,
    hits: u64,
    misses: u64,
    swash: SwashGlyphCache,
}

impl<V> Default for GlyphRunCache<V> {
    fn default() -> Self {
        Self::new(MAX_GLYPH_CACHE_ENTRIES)
    }
}

impl<V> GlyphRunCache<V> {
    pub fn new(max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            max_entries,
            hits: 0,
            misses: 0,
            swash: SwashGlyphCache::default(),
        }
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        (self.hits, self.misses, self.map.len() as u64)
    }
}

impl GlyphRunCache<Arc<LineLayout>> {
    fn get_or_rasterize_swash(
        &mut self,
        window: &mut Window,
        font_handle: u32,
        face: &crate::fonts::SwashFace,
        ch: char,
        font_size: f32,
        scale_factor: f32,
        color_rgb: u32,
    ) -> Option<crate::fonts::RasterizedSwashGlyph> {
        self.swash.get_or_rasterize(
            window,
            font_handle,
            face,
            ch,
            font_size,
            scale_factor,
            color_rgb,
        )
    }
}

impl<V: Clone> GlyphRunCache<V> {
    pub fn get_or_insert_with_ref<F: FnOnce() -> V>(
        &mut self,
        font: &Font,
        font_size_bits: u32,
        force_width_bits: Option<u32>,
        text: &str,
        build: F,
    ) -> V {
        let probe = GlyphRunKeyRef {
            font,
            font_size_bits,
            force_width_bits,
            text,
        };
        if let Some(cached) = self.map.get(&probe as &dyn GlyphRunLookup) {
            self.hits += 1;
            return cached.clone();
        }
        self.misses += 1;
        let value = build();
        if self.max_entries > 0 {
            let key = GlyphRunKey {
                font: font.clone(),
                font_size_bits,
                force_width_bits,
                text: text.to_string(),
            };
            while self.map.len() >= self.max_entries {
                if let Some(evicted) = self.order.pop_front() {
                    self.map.remove(&evicted);
                } else {
                    break;
                }
            }
            self.order.push_back(key.clone());
            self.map.insert(key, value.clone());
        }
        value
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn get_or_insert_with<F: FnOnce() -> V>(&mut self, key: GlyphRunKey, build: F) -> V {
        self.get_or_insert_with_ref(
            &key.font,
            key.font_size_bits,
            key.force_width_bits,
            &key.text,
            build,
        )
    }
}

pub fn sanitize_line_text(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    if s.contains(['\n', '\r']) {
        s.chars()
            .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
            .collect()
    } else {
        s.into_owned()
    }
}

fn op_shifted_clip(op: &SceneOp, ox: i32, oy: i32, outer_clip: Option<ClipRect>) -> Option<ClipRect> {
    let op_clip = match op {
        SceneOp::FillRect { clip, .. }
        | SceneOp::StrokeRect { clip, .. }
        | SceneOp::TextRun { clip, .. }
        | SceneOp::SwashTextRun { clip, .. }
        | SceneOp::Underline { clip, .. }
        | SceneOp::FringeBitmap { clip, .. }
        | SceneOp::Image { clip, .. } => *clip,
        SceneOp::CopyRect { .. } => None,
    };
    match (
        op_clip.map(|c| ClipRect {
            x: c.x + ox,
            y: c.y + oy,
            w: c.w,
            h: c.h,
        }),
        outer_clip,
    ) {
        (Some(c), Some(o)) => Some(c.intersect(o)),
        (Some(c), None) => Some(c),
        (None, Some(o)) => Some(o),
        (None, None) => None,
    }
}

pub fn paint_scene_offset(
    ops: &[SceneOp],
    ox: i32,
    oy: i32,
    outer_clip: Option<ClipRect>,
    glyph_cache: &mut GlyphRunCache,
    window: &mut Window,
) {
    let mut i = 0;
    while i < ops.len() {
        let shifted_clip = op_shifted_clip(&ops[i], ox, oy, outer_clip);
        if let Some(c) = shifted_clip
            && (c.w <= 0 || c.h <= 0)
        {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < ops.len() && op_shifted_clip(&ops[end], ox, oy, outer_clip) == shifted_clip {
            end += 1;
        }
        let mask = shifted_clip.map(ClipRect::to_content_mask);
        window.with_content_mask(mask, |window| {
            for op in &ops[i..end] {
                paint_single_op(op, ox, oy, shifted_clip, glyph_cache, window);
            }
        });
        i = end;
    }
}

fn snapped_glyph_x(
    char_x: &[(usize, f32)],
    glyph_index: usize,
    orig_x: f32,
    cluster: &mut Option<(usize, f32, f32)>,
) -> f32 {
    if let Some((idx, base_orig_x, base_target_x)) = *cluster
        && idx == glyph_index
    {
        return base_target_x + (orig_x - base_orig_x);
    }
    let target_x = match char_x.binary_search_by_key(&glyph_index, |&(b, _)| b) {
        Ok(pos) => char_x[pos].1,
        Err(pos) if pos > 0 => char_x[pos - 1].1,
        Err(_) => orig_x,
    };
    *cluster = Some((glyph_index, orig_x, target_x));
    target_x
}

fn paint_single_op(
    op: &SceneOp,
    ox: i32,
    oy: i32,
    shifted_clip: Option<ClipRect>,
    glyph_cache: &mut GlyphRunCache,
    window: &mut Window,
) {
    match op {
        SceneOp::FillRect {
            x,
            y,
            w,
            h,
            color_rgb,
            ..
        } => {
            if *w <= 0 || *h <= 0 {
                return;
            }
            let bounds = Bounds::new(
                point(px((*x + ox) as f32), px((*y + oy) as f32)),
                size(px(*w as f32), px(*h as f32)),
            );
            window.paint_quad(fill(bounds, rgb(*color_rgb)));
        }
        SceneOp::StrokeRect {
            x,
            y,
            w,
            h,
            thickness,
            color_rgb,
            ..
        } => {
            if *w <= 0 || *h <= 0 {
                return;
            }
            let bounds = Bounds::new(
                point(px((*x + ox) as f32), px((*y + oy) as f32)),
                size(px(*w as f32), px(*h as f32)),
            );
            let t = px((*thickness).max(1) as f32);
            window.paint_quad(quad(
                bounds,
                Corners::default(),
                transparent_black(),
                Edges::all(t),
                rgb(*color_rgb),
                BorderStyle::Solid,
            ));
        }
        SceneOp::Underline {
            x,
            y,
            w,
            thickness,
            color_rgb,
            wavy,
            ..
        } => {
            if *w <= 0 {
                return;
            }
            let t = (*thickness).max(1) as f32;
            if *wavy {
                let style = UnderlineStyle {
                    color: Some(rgb(*color_rgb).into()),
                    thickness: px(t),
                    wavy: true,
                };
                window.paint_underline(
                    point(px((*x + ox) as f32), px((*y + oy) as f32)),
                    px(*w as f32),
                    &style,
                );
            } else {
                let bounds = Bounds::new(
                    point(px((*x + ox) as f32), px((*y + oy) as f32)),
                    size(px(*w as f32), px(t)),
                );
                window.paint_quad(fill(bounds, rgb(*color_rgb)));
            }
        }
        SceneOp::TextRun {
            x,
            baseline_y,
            color_rgb,
            font,
            font_size,
            force_width,
            char_x,
            text,
            ..
        } => {
            if text.is_empty() {
                return;
            }
            let color = gpui::Hsla::from(rgb(*color_rgb));
            let layout = glyph_cache.get_or_insert_with_ref(
                font,
                font_size.to_bits(),
                force_width.map(f32::to_bits),
                text,
                || {
                    let runs = [TextRun {
                        len: text.len(),
                        font: font.clone(),
                        color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }];
                    window.text_system().layout_line(
                        text.clone(),
                        px(*font_size),
                        &runs,
                        force_width.map(px),
                    )
                },
            );
            let origin_x = px((*x + ox) as f32);
            let base_y = px((*baseline_y + oy) as f32);
            let bytes = text.as_bytes();
            for run in &layout.runs {
                let mut cluster: Option<(usize, f32, f32)> = None;
                for glyph in &run.glyphs {
                    if bytes
                        .get(glyph.index)
                        .is_some_and(|b| b.is_ascii_whitespace())
                    {
                        continue;
                    }
                    let gx = match char_x.as_deref() {
                        Some(xs) => px(snapped_glyph_x(
                            xs,
                            glyph.index,
                            f32::from(glyph.position.x),
                            &mut cluster,
                        )),
                        None => glyph.position.x,
                    };
                    let pos = point(origin_x + gx, base_y + glyph.position.y);
                    if glyph.is_emoji {
                        let _ = window.paint_emoji(pos, run.font_id, glyph.id, layout.font_size);
                    } else {
                        let _ = window.paint_glyph(
                            pos,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                            color,
                        );
                    }
                }
            }
        }
        SceneOp::SwashTextRun {
            x,
            baseline_y,
            color_rgb,
            font_handle,
            face,
            font_size,
            text,
            ..
        } => {
            if text.is_empty() {
                return;
            }
            let scale = window.scale_factor().max(1.0);
            let mut pen_x = (*x + ox) as f32;
            let base_y = (*baseline_y + oy) as f32;
            for ch in text.chars() {
                if let Some(glyph) = glyph_cache.get_or_rasterize_swash(
                    window,
                    *font_handle,
                    face,
                    ch,
                    *font_size,
                    scale,
                    *color_rgb,
                ) {
                    if let Some(ref img) = glyph.image {
                        let image_bounds = Bounds::new(
                            point(px(pen_x + glyph.left), px(base_y - glyph.top)),
                            size(px(glyph.width), px(glyph.height)),
                        );
                        let _ = window.paint_image(
                            image_bounds,
                            image_bounds,
                            Corners::default(),
                            img.clone(),
                            0,
                            false,
                        );
                    }
                    pen_x += glyph.advance;
                }
            }
        }
        SceneOp::FringeBitmap {
            x,
            y,
            w,
            h,
            color_rgb,
            rows,
            ..
        } => {
            let width = (*w).clamp(0, 16) as usize;
            let height = (*h).max(0) as usize;
            if width == 0 || height == 0 {
                return;
            }
            let color = rgb(*color_rgb);
            for (r_idx, &bits) in rows.iter().take(height).enumerate() {
                let mut cx = 0usize;
                while cx < width {
                    let on = ((bits >> (width - 1 - cx)) & 1) != 0;
                    if !on {
                        cx += 1;
                        continue;
                    }
                    let start = cx;
                    while cx < width && ((bits >> (width - 1 - cx)) & 1) != 0 {
                        cx += 1;
                    }
                    let bounds = Bounds::new(
                        point(
                            px((*x + ox + start as i32) as f32),
                            px((*y + oy + r_idx as i32) as f32),
                        ),
                        size(px((cx - start) as f32), px(1.0)),
                    );
                    window.paint_quad(fill(bounds, color));
                }
            }
        }
        SceneOp::Image {
            x,
            y,
            w,
            h,
            image,
            ..
        } => {
            if *w <= 0 || *h <= 0 {
                return;
            }
            let image_bounds = Bounds::new(
                point(px((*x + ox) as f32), px((*y + oy) as f32)),
                size(px(*w as f32), px(*h as f32)),
            );
            let bounds = shifted_clip
                .map(|c| {
                    Bounds::new(
                        point(px(c.x as f32), px(c.y as f32)),
                        size(px(c.w.max(0) as f32), px(c.h.max(0) as f32)),
                    )
                })
                .unwrap_or(image_bounds);
            let _ = window.paint_image(
                bounds,
                image_bounds,
                Corners::default(),
                image.clone(),
                0,
                false,
            );
        }
        SceneOp::CopyRect { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill_op(x: i32, y: i32, w: i32, h: i32, color_rgb: u32) -> SceneOp {
        SceneOp::FillRect {
            x,
            y,
            w,
            h,
            color_rgb,
            clip: None,
        }
    }

    #[test]
    fn clear_all_replaces_existing_ops() {
        let mut scene = WindowScene::default();
        scene.apply_commit(false, vec![fill_op(0, 0, 100, 100, 0x111111)]);
        assert_eq!(scene.ops.len(), 1);

        scene.apply_commit(true, vec![fill_op(0, 0, 10, 10, 0x222222)]);
        assert_eq!(scene.ops.len(), 1);
        match scene.ops[0] {
            SceneOp::FillRect { color_rgb, .. } => assert_eq!(color_rgb, 0x222222),
            _ => panic!("expected FillRect"),
        }
    }

    #[test]
    fn incoming_fill_prunes_occluded_ops() {
        let mut scene = WindowScene::default();
        scene.apply_commit(
            false,
            vec![
                fill_op(0, 0, 200, 20, 0x111111),
                fill_op(0, 20, 200, 20, 0x222222),
            ],
        );
        // Redrawing row 0 prunes only row 0's prior FillRect.
        scene.apply_commit(false, vec![fill_op(0, 0, 200, 20, 0x333333)]);
        assert_eq!(scene.ops.len(), 2);
        match (&scene.ops[0], &scene.ops[1]) {
            (
                SceneOp::FillRect { y: y0, color_rgb: c0, .. },
                SceneOp::FillRect { y: y1, color_rgb: c1, .. },
            ) => {
                assert_eq!((*y0, *c0), (20, 0x222222));
                assert_eq!((*y1, *c1), (0, 0x333333));
            }
            _ => panic!("unexpected op variants"),
        }
    }

    #[test]
    fn copy_rect_translates_and_clips_ops() {
        let mut scene = WindowScene::default();
        scene.apply_commit(
            false,
            vec![
                fill_op(0, 20, 100, 20, 0xffffff),
                SceneOp::TextRun {
                    x: 10,
                    y: 20,
                    w: 80,
                    h: 20,
                    baseline_y: 35,
                    color_rgb: 0x000000,
                    font: gpui::font("DejaVu Sans Mono"),
                    font_size: 14.0,
                    force_width: Some(8.0),
                    char_x: None,
                    text: "hello".to_string(),
                    clip: None,
                },
                // Old op in destination area that should be overwritten/pruned.
                fill_op(0, 40, 100, 20, 0xabcdef),
            ],
        );

        scene.apply_commit(
            false,
            vec![SceneOp::CopyRect {
                src_x: 0,
                src_y: 20,
                dst_x: 0,
                dst_y: 40,
                w: 100,
                h: 20,
                bg_rgb: 0xffffff,
            }],
        );

        let moved_text = scene.ops.iter().find_map(|op| match op {
            SceneOp::TextRun {
                x,
                y,
                baseline_y,
                clip,
                text,
                ..
            } if *y == 40 => Some((*x, *y, *baseline_y, *clip, text.as_str())),
            _ => None,
        });
        assert_eq!(
            moved_text,
            Some((
                10,
                40,
                55,
                Some(ClipRect {
                    x: 0,
                    y: 40,
                    w: 100,
                    h: 20
                }),
                "hello"
            ))
        );
        // Old destination FillRect 0xabcdef should have been pruned.
        assert!(!scene.ops.iter().any(|op| matches!(
            op,
            SceneOp::FillRect {
                color_rgb: 0xabcdef,
                ..
            }
        )));
    }

    #[test]
    fn copy_rect_translates_fringe_and_image_ops() {
        let mut scene = WindowScene::default();
        let rows: Arc<[u16]> = Arc::from([0b11110000u16, 0b00001111u16]);
        scene.apply_commit(
            false,
            vec![SceneOp::FringeBitmap {
                x: 2,
                y: 20,
                w: 8,
                h: 2,
                color_rgb: 0x445566,
                rows,
                clip: None,
            }],
        );
        scene.apply_commit(
            false,
            vec![SceneOp::CopyRect {
                src_x: 0,
                src_y: 20,
                dst_x: 0,
                dst_y: 40,
                w: 16,
                h: 20,
                bg_rgb: 0xffffff,
            }],
        );
        let moved = scene.ops.iter().find_map(|op| match op {
            SceneOp::FringeBitmap {
                x, y, w, h, clip, ..
            } if *y == 40 => Some((*x, *y, *w, *h, *clip)),
            _ => None,
        });
        assert_eq!(
            moved,
            Some((
                2,
                40,
                8,
                2,
                Some(ClipRect {
                    x: 0,
                    y: 40,
                    w: 16,
                    h: 20
                })
            ))
        );
    }

    #[test]
    fn compact_fills_merges_contiguous_same_color_and_preserves_order() {
        let clip_a = Some(ClipRect {
            x: 0,
            y: 0,
            w: 200,
            h: 200,
        });
        let clip_b = Some(ClipRect {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        });
        let mut ops = vec![
            SceneOp::FillRect {
                x: 0,
                y: 0,
                w: 40,
                h: 20,
                color_rgb: 0x112233,
                clip: clip_a,
            },
            SceneOp::FillRect {
                x: 40,
                y: 0,
                w: 60,
                h: 20,
                color_rgb: 0x112233,
                clip: clip_a,
            },
            SceneOp::FillRect {
                x: 0,
                y: 20,
                w: 100,
                h: 20,
                color_rgb: 0x112233,
                clip: clip_a,
            },
            SceneOp::FillRect {
                x: 0,
                y: 40,
                w: 100,
                h: 20,
                color_rgb: 0x445566,
                clip: clip_a,
            },
            SceneOp::FillRect {
                x: 0,
                y: 60,
                w: 100,
                h: 20,
                color_rgb: 0x445566,
                clip: clip_b,
            },
            SceneOp::Underline {
                x: 0,
                y: 18,
                w: 50,
                thickness: 1,
                color_rgb: 0xffffff,
                wavy: false,
                clip: clip_a,
            },
            SceneOp::FillRect {
                x: 0,
                y: 80,
                w: 100,
                h: 20,
                color_rgb: 0x445566,
                clip: clip_b,
            },
        ];

        let merged = compact_fills(&mut ops);
        assert_eq!(merged, 2);
        assert_eq!(ops.len(), 5);
        match ops[0] {
            SceneOp::FillRect {
                x,
                y,
                w,
                h,
                color_rgb,
                ..
            } => assert_eq!((x, y, w, h, color_rgb), (0, 0, 100, 40, 0x112233)),
            _ => panic!("expected merged FillRect at index 0"),
        }
    }

    #[test]
    fn glyph_run_cache_bounds_entries_and_tracks_hits_misses() {
        let mut cache = GlyphRunCache::<u32>::new(2);
        let font = gpui::font("DejaVu Sans Mono");
        let mk_key = |text: &str| GlyphRunKey {
            font: font.clone(),
            font_size_bits: 14.0f32.to_bits(),
            force_width_bits: None,
            text: text.to_string(),
        };

        assert_eq!(cache.get_or_insert_with(mk_key("a"), || 1), 1);
        assert_eq!(cache.get_or_insert_with(mk_key("a"), || 99), 1);
        assert_eq!(cache.get_or_insert_with(mk_key("b"), || 2), 2);
        assert_eq!(cache.get_or_insert_with(mk_key("c"), || 3), 3);

        // "a" should have been evicted when "c" was inserted at capacity 2.
        assert_eq!(cache.get_or_insert_with(mk_key("a"), || 4), 4);
        assert_eq!(cache.stats(), (1, 4, 2));
    }

    #[test]
    fn repeated_copy_rect_scrolls_do_not_stack_background_fills() {
        let mut scene = WindowScene::default();
        let font = gpui::font("DejaVu Sans Mono");
        let rows = 20i32;
        let row_h = 20i32;
        let initial: Vec<SceneOp> = (0..rows)
            .flat_map(|r| {
                [
                    fill_op(0, r * row_h, 400, row_h, 0xffffff),
                    SceneOp::TextRun {
                        x: 8,
                        y: r * row_h,
                        w: 120,
                        h: row_h,
                        baseline_y: r * row_h + 15,
                        color_rgb: 0x000000,
                        font: font.clone(),
                        font_size: 14.0,
                        force_width: Some(8.0),
                        char_x: None,
                        text: format!("line {r}"),
                        clip: None,
                    },
                ]
            })
            .collect();
        scene.apply_commit(true, initial);

        for step in 0..30 {
            let new_y = (rows - 1) * row_h;
            scene.apply_commit(
                false,
                vec![
                    SceneOp::CopyRect {
                        src_x: 0,
                        src_y: row_h,
                        dst_x: 0,
                        dst_y: 0,
                        w: 400,
                        h: (rows - 1) * row_h,
                        bg_rgb: 0xffffff,
                    },
                    fill_op(0, new_y, 400, row_h, 0xffffff),
                    SceneOp::TextRun {
                        x: 8,
                        y: new_y,
                        w: 120,
                        h: row_h,
                        baseline_y: new_y + 15,
                        color_rgb: 0x000000,
                        font: font.clone(),
                        font_size: 14.0,
                        force_width: Some(8.0),
                        char_x: None,
                        text: format!("scrolled {step}"),
                        clip: None,
                    },
                ],
            );
        }

        assert!(
            scene.ops.len() < 150,
            "expected bounded scene ops after 30 scrolls, got {}",
            scene.ops.len()
        );
    }

    #[test]
    fn flush_batch_prunes_wide_text_covered_by_split_row_fills() {
        let mut scene = WindowScene::default();
        let font = gpui::font("DejaVu Sans Mono");
        scene.apply_commit(
            false,
            vec![SceneOp::TextRun {
                x: 10,
                y: 20,
                w: 490,
                h: 20,
                baseline_y: 35,
                color_rgb: 0x000000,
                font,
                font_size: 14.0,
                force_width: Some(8.0),
                char_x: None,
                text: "wide old C function signature spanning split fills".to_string(),
                clip: None,
            }],
        );
        scene.apply_commit(
            false,
            vec![
                fill_op(0, 20, 250, 20, 0xffffff),
                fill_op(250, 20, 350, 20, 0xffffff),
            ],
        );
        assert!(
            !scene
                .ops
                .iter()
                .any(|op| matches!(op, SceneOp::TextRun { .. })),
            "split FillRects covering row should prune spanned old TextRun"
        );
    }

    #[test]
    fn copy_rect_preserves_bg_fill_that_erases_earlier_op() {
        let mut scene = WindowScene::default();
        let font = gpui::font("DejaVu Sans Mono");
        scene.apply_commit(
            false,
            vec![
                SceneOp::TextRun {
                    x: 10,
                    y: 20,
                    w: 90,
                    h: 24,
                    baseline_y: 38,
                    color_rgb: 0xff0000,
                    font,
                    font_size: 14.0,
                    force_width: Some(8.0),
                    char_x: None,
                    text: "old".to_string(),
                    clip: None,
                },
                // Shorter height (20 < 24) so flush_batch does not prune the TextRun,
                // yet it still sits on top of the TextRun in draw order.
                fill_op(0, 22, 200, 20, 0xffffff),
            ],
        );

        scene.apply_commit(
            false,
            vec![SceneOp::CopyRect {
                src_x: 0,
                src_y: 20,
                dst_x: 0,
                dst_y: 60,
                w: 300,
                h: 40,
                bg_rgb: 0xffffff,
            }],
        );

        let text_idx = scene
            .ops
            .iter()
            .position(|op| matches!(op, SceneOp::TextRun { .. }));
        let eraser_idx = scene.ops.iter().rposition(|op| {
            matches!(
                op,
                SceneOp::FillRect {
                    x: 0,
                    y: 62,
                    w: 200,
                    h: 20,
                    color_rgb: 0xffffff,
                    ..
                }
            )
        });
        assert!(
            matches!((text_idx, eraser_idx), (Some(ti), Some(ei)) if ei > ti),
            "erasing FillRect over earlier TextRun must remain after CopyRect"
        );
    }

    #[test]
    fn snapped_glyph_x_aligns_drifting_proportional_runs_and_preserves_marks() {
        // Cumulative Emacs integer positions: ASCII bytes at 0, 1, 2; 3-byte char at 2, next at 5.
        let char_x = [(0usize, 0.0f32), (1, 9.0), (2, 18.0), (5, 36.0)];
        let mut cluster = None;

        // First glyph at byte 0 snaps to 0.0 (even if shaper gave 0.2).
        assert_eq!(snapped_glyph_x(&char_x, 0, 0.2, &mut cluster), 0.0);
        // Drifting proportional advance at byte 1 (e.g. 9.45 -> snapped to 9.0).
        assert_eq!(snapped_glyph_x(&char_x, 1, 9.45, &mut cluster), 9.0);
        // Multi-byte UTF-8 cluster starting at byte 2 (shaper at 18.9 -> snapped to 18.0).
        assert_eq!(snapped_glyph_x(&char_x, 2, 18.9, &mut cluster), 18.0);
        // Combining mark sharing glyph_index 2 preserves its relative sub-cluster offset (+1.5).
        assert!((snapped_glyph_x(&char_x, 2, 20.4, &mut cluster) - 19.5).abs() < 1e-4);
        // Next character at byte 5 snaps back to Emacs column 36.0 (shaper was 37.3).
        assert_eq!(snapped_glyph_x(&char_x, 5, 37.3, &mut cluster), 36.0);
    }

    #[test]
    fn flush_batch_prunes_text_covered_by_split_fills_of_differing_heights() {
        let mut scene = WindowScene::default();
        let font = gpui::font("DejaVu Sans Mono");
        scene.apply_commit(
            false,
            vec![SceneOp::TextRun {
                x: 16,
                y: 1336,
                w: 400,
                h: 22,
                baseline_y: 1351,
                color_rgb: 0x000000,
                font: font.clone(),
                font_size: 14.0,
                force_width: Some(8.0),
                char_x: None,
                text: "old minibuffer prompt".to_string(),
                clip: None,
            }],
        );

        // First, a shorter fill (h=20 < 22) must NOT prune the TextRun.
        scene.apply_commit(
            false,
            vec![fill_op(0, 1336, 200, 20, 0xffffff), fill_op(200, 1336, 300, 26, 0xffffff)],
        );
        assert!(
            scene.ops.iter().any(|op| matches!(op, SceneOp::TextRun { .. })),
            "shorter FillRect (h=20) must not prune taller TextRun (h=22)"
        );

        // Adjacent fills of differing heights (h=22 and h=26) that both cover [1336, 1358) MUST prune it.
        scene.apply_commit(
            false,
            vec![
                fill_op(0, 1336, 200, 22, 0xffffff),
                fill_op(200, 1336, 300, 26, 0xffffff),
            ],
        );
        assert!(
            !scene.ops.iter().any(|op| matches!(op, SceneOp::TextRun { .. })),
            "split FillRects of differing heights covering full span should prune TextRun"
        );
    }
}
