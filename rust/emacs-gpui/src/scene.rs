use std::rc::Rc;

use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, Edges, Font, Pixels, TextRun, UnderlineStyle,
    Window, fill, point, px, quad, rgb, size, transparent_black,
};

pub const GPUI_OP_FILL_RECT: u32 = 1;
pub const GPUI_OP_STROKE_RECT: u32 = 2;
pub const GPUI_OP_TEXT_RUN: u32 = 3;
pub const GPUI_OP_UNDERLINE: u32 = 4;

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

    fn to_content_mask(self) -> ContentMask<Pixels> {
        ContentMask {
            bounds: Bounds::new(
                point(px(self.x as f32), px(self.y as f32)),
                size(px(self.w.max(0) as f32), px(self.h.max(0) as f32)),
            ),
        }
    }
}

#[derive(Clone, Debug)]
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
            } => (*x, *y, *w, *h, *clip),
            SceneOp::Underline {
                x,
                y,
                w,
                thickness,
                clip,
                ..
            } => (*x, *y, *w, (*thickness).max(2), *clip),
        };
        match clip {
            Some(c) => c.intersect_rect(x, y, w, h),
            None => (x, y, w.max(0), h.max(0)),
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
            self.ops = Rc::new(new_ops);
            return;
        }
        if new_ops.is_empty() {
            return;
        }

        let fill_rects: Vec<(i32, i32, i32, i32)> = new_ops
            .iter()
            .filter_map(|op| match op {
                SceneOp::FillRect { .. } => {
                    let b = op.effective_bounds();
                    (b.2 > 0 && b.3 > 0).then_some(b)
                }
                _ => None,
            })
            .collect();

        let existing = Rc::make_mut(&mut self.ops);
        if !fill_rects.is_empty() {
            existing.retain(|op| !is_occluded_by_any(op.effective_bounds(), &fill_rects));
        }
        existing.extend(new_ops);

        if existing.len() > 2500 {
            compact_occluded_ops(existing);
        }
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

pub fn paint_scene(ops: &[SceneOp], window: &mut Window) {
    for op in ops {
        let mask = match op {
            SceneOp::FillRect { clip, .. }
            | SceneOp::StrokeRect { clip, .. }
            | SceneOp::TextRun { clip, .. }
            | SceneOp::Underline { clip, .. } => clip.map(ClipRect::to_content_mask),
        };
        window.with_content_mask(mask, |window| paint_single_op(op, window));
    }
}

fn paint_single_op(op: &SceneOp, window: &mut Window) {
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
                point(px(*x as f32), px(*y as f32)),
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
                point(px(*x as f32), px(*y as f32)),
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
                    point(px(*x as f32), px(*y as f32)),
                    px(*w as f32),
                    &style,
                );
            } else {
                let bounds = Bounds::new(
                    point(px(*x as f32), px(*y as f32)),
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
            let origin_x = px(*x as f32);
            let base_y = px(*baseline_y as f32);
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
}
