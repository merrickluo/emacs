use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, Font, Pixels, RenderImage, TextRun,
    UnderlineStyle, Window, fill, point, px, quad, rgb, size, transparent_black,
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
        text: String,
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
}

impl WindowScene {
    pub fn apply_commit(&mut self, clear_all: bool, new_ops: Vec<SceneOp>) {
        if clear_all {
            let mut next = Vec::new();
            Self::apply_seq(&mut next, new_ops);
            self.ops = Rc::new(next);
            return;
        }
        if new_ops.is_empty() {
            return;
        }

        let existing = Rc::make_mut(&mut self.ops);
        Self::apply_seq(existing, new_ops);

        if existing.len() > 2500 {
            compact_occluded_ops(existing);
        }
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
        let fill_rects: Vec<(i32, i32, i32, i32)> = batch
            .iter()
            .filter_map(|op| match op {
                SceneOp::FillRect { .. } => {
                    let b = op.effective_bounds();
                    (b.2 > 0 && b.3 > 0).then_some(b)
                }
                _ => None,
            })
            .collect();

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

        let copied: Vec<SceneOp> = existing
            .iter()
            .filter_map(|op| op.translated_clipped(src, dx, dy))
            .collect();

        let dst_bounds = (dst_x, dst_y, w, h);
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

fn is_occluded_by_any(bounds: (i32, i32, i32, i32), fills: &[(i32, i32, i32, i32)]) -> bool {
    fills.iter().any(|&f| rect_contains(f, bounds))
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
            later_fills.push(bounds);
        }
    }

    let mut idx = 0usize;
    ops.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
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

pub fn paint_scene_offset(
    ops: &[SceneOp],
    ox: i32,
    oy: i32,
    outer_clip: Option<ClipRect>,
    window: &mut Window,
) {
    for op in ops {
        let op_clip = match op {
            SceneOp::FillRect { clip, .. }
            | SceneOp::StrokeRect { clip, .. }
            | SceneOp::TextRun { clip, .. }
            | SceneOp::Underline { clip, .. }
            | SceneOp::FringeBitmap { clip, .. }
            | SceneOp::Image { clip, .. } => *clip,
            SceneOp::CopyRect { .. } => None,
        };
        let shifted_clip = match (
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
        };
        if let Some(c) = shifted_clip
            && (c.w <= 0 || c.h <= 0)
        {
            continue;
        }
        let mask = shifted_clip.map(ClipRect::to_content_mask);
        window.with_content_mask(mask, |window| {
            paint_single_op(op, ox, oy, shifted_clip, window);
        });
    }
}

fn paint_single_op(
    op: &SceneOp,
    ox: i32,
    oy: i32,
    shifted_clip: Option<ClipRect>,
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
            text,
            ..
        } => {
            if text.is_empty() {
                return;
            }
            let color = gpui::Hsla::from(rgb(*color_rgb));
            let runs = [TextRun {
                len: text.len(),
                font: font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            let layout = window.text_system().layout_line(
                text.clone(),
                px(*font_size),
                &runs,
                force_width.map(px),
            );
            let origin_x = px((*x + ox) as f32);
            let base_y = px((*baseline_y + oy) as f32);
            for run in &layout.runs {
                for glyph in &run.glyphs {
                    let pos = point(origin_x + glyph.position.x, base_y + glyph.position.y);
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
                fill_op(0, 20, 200, 20, 0x111111),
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
                assert_eq!((*y0, *c0), (20, 0x111111));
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
}
