#![forbid(unsafe_code)]

use rune::color::hex;
use rune::{
    Color, Cursor, Drag, El, Image, LineCap, Phase, Shape, SurfaceFit, Tx, canvas_with, col, el,
    icon, row, text,
};
use rune_codecs::DecodeLimits;
use rune_kit::{ButtonVariant, Kit};

use crate::app::AppState;
use crate::ui::theme::{
    ICON_CLOSE, ICON_PEN, ICON_TRASH, ICON_UNDO, count_label, icon_tile, is_dark, small_button,
    v_rule,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnotationTool {
    Pen,
    Arrow,
    Rect,
    Highlight,
}

impl AnnotationTool {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pen => "Pen",
            Self::Arrow => "Arrow",
            Self::Rect => "Rect",
            Self::Highlight => "Highlight",
        }
    }
}

pub const ANNOTATION_PALETTE: &[(&str, [u8; 4])] = &[
    ("Red", [239, 68, 68, 255]),
    ("Amber", [245, 158, 11, 255]),
    ("Green", [34, 197, 94, 255]),
    ("Blue", [59, 130, 246, 255]),
    ("White", [255, 255, 255, 255]),
];

#[derive(Clone, Debug)]
pub struct AnnotationStroke {
    pub tool: AnnotationTool,
    pub rgba: [u8; 4],
    /// Stroke radius as a fraction of the image's shortest side.
    pub width_norm: f32,
    /// Normalized `[0.0..=1.0, 0.0..=1.0]` coordinates across the image canvas.
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug)]
pub struct ImageAnnotationSession {
    pub local_id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub base_rgba: Vec<u8>,
    pub preview: Image,
    pub tool: AnnotationTool,
    pub color_idx: usize,
    pub strokes: Vec<AnnotationStroke>,
    pub active_stroke: Option<AnnotationStroke>,
}

/// How far, in points, the pointer has to travel for a press to leave a mark.
const MIN_DRAG: f32 = 3.0;

/// Where `image` lies in a box of `size` it is fitted into: `[x, y, w, h]`.
fn fitted_rect(image: [u32; 2], size: [f32; 2]) -> [f32; 4] {
    let [iw, ih] = image.map(|side| side.max(1) as f32);
    let scale = (size[0] / iw).min(size[1] / ih);
    let (w, h) = (iw * scale, ih * scale);
    [(size[0] - w) * 0.5, (size[1] - h) * 0.5, w, h]
}

impl ImageAnnotationSession {
    pub fn from_png_bytes(
        local_id: String,
        name: String,
        png_bytes: &[u8],
        preview: Image,
    ) -> Result<Self, String> {
        let decoded = rune_codecs::png::decode_rgba8(png_bytes, DecodeLimits::default())
            .map_err(|e| format!("Could not decode PNG for annotation: {e:?}"))?;
        if decoded.info.width == 0 || decoded.info.height == 0 {
            return Err("Image has zero dimensions.".to_owned());
        }
        Ok(Self {
            local_id,
            name,
            width: decoded.info.width,
            height: decoded.info.height,
            base_rgba: decoded.pixels,
            preview,
            tool: AnnotationTool::Pen,
            color_idx: 0,
            strokes: Vec::new(),
            active_stroke: None,
        })
    }

    pub fn current_rgba(&self) -> [u8; 4] {
        let mut rgba = ANNOTATION_PALETTE
            .get(self.color_idx)
            .map(|(_, c)| *c)
            .unwrap_or([239, 68, 68, 255]);
        if self.tool == AnnotationTool::Highlight {
            rgba[3] = 110;
        }
        rgba
    }

    pub fn handle_drag(&mut self, drag: &Drag) {
        if drag.w <= 1.0 || drag.h <= 1.0 {
            return;
        }
        let [left, top, w, h] = fitted_rect([self.width, self.height], [drag.w, drag.h]);
        let nx = ((drag.x - left) / w).clamp(0.0, 1.0);
        let ny = ((drag.y - top) / h).clamp(0.0, 1.0);
        match drag.phase {
            Phase::Down => {
                let width_norm = match self.tool {
                    AnnotationTool::Highlight => 0.028,
                    AnnotationTool::Pen => 0.007,
                    AnnotationTool::Arrow | AnnotationTool::Rect => 0.006,
                };
                self.active_stroke = Some(AnnotationStroke {
                    tool: self.tool,
                    rgba: self.current_rgba(),
                    width_norm,
                    points: vec![[nx, ny]],
                });
            }
            Phase::Move => {
                if let Some(stroke) = self.active_stroke.as_mut() {
                    match stroke.tool {
                        AnnotationTool::Pen | AnnotationTool::Highlight => {
                            if stroke.points.last().is_none_or(|p| {
                                (p[0] - nx).hypot(p[1] - ny) >= 0.003
                            }) {
                                stroke.points.push([nx, ny]);
                            }
                        }
                        AnnotationTool::Arrow | AnnotationTool::Rect => {
                            if stroke.points.len() == 1 {
                                stroke.points.push([nx, ny]);
                            } else if let Some(last) = stroke.points.last_mut() {
                                *last = [nx, ny];
                            }
                        }
                    }
                }
            }
            Phase::Up => {
                if let Some(mut stroke) = self.active_stroke.take() {
                    if stroke.points.len() == 1 {
                        stroke.points.push([nx, ny]);
                    }
                    // A click is no mark. A loop may end where it began, so every point counts.
                    let [x, y] = stroke.points[0];
                    let travelled =
                        stroke.points.iter().any(|p| ((p[0] - x) * w).hypot((p[1] - y) * h) >= MIN_DRAG);
                    if travelled {
                        self.strokes.push(stroke);
                    }
                }
            }
        }
    }

    pub fn undo(&mut self) {
        if self.active_stroke.is_some() {
            self.active_stroke = None;
        } else {
            self.strokes.pop();
        }
    }

    pub fn clear(&mut self) {
        self.active_stroke = None;
        self.strokes.clear();
    }

    /// Rasterizes all annotation strokes directly onto the image's RGBA buffer and encodes PNG.
    pub fn bake_png(&self) -> Result<Vec<u8>, String> {
        let mut rgba = self.base_rgba.clone();
        let w = self.width;
        let h = self.height;
        let min_dim = (w.min(h) as f32).max(1.0);
        for stroke in &self.strokes {
            rasterize_stroke(&mut rgba, w, h, min_dim, stroke);
        }
        rune_codecs::png::encode_rgba8(w, h, &rgba)
            .map_err(|e| format!("Failed to encode annotated PNG: {e:?}"))
    }
}

fn color_from_rgba(rgba: [u8; 4]) -> Color {
    Color::srgba_u8(rgba[0], rgba[1], rgba[2], rgba[3])
}

fn arrow_head_points(a: [f32; 2], b: [f32; 2], head_len: f32) -> ([f32; 2], [f32; 2]) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy).max(1e-4);
    let ux = dx / len;
    let uy = dy / len;
    let angle = 0.48f32;
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let p1 = [
        b[0] - head_len * (ux * cos_a - uy * sin_a),
        b[1] - head_len * (uy * cos_a + ux * sin_a),
    ];
    let p2 = [
        b[0] - head_len * (ux * cos_a + uy * sin_a),
        b[1] - head_len * (uy * cos_a - ux * sin_a),
    ];
    (p1, p2)
}

fn arrow_segments(
    a: [f32; 2],
    b: [f32; 2],
    stroke_width: f32,
    min_head: f32,
) -> [([f32; 2], [f32; 2]); 3] {
    let head_len = (stroke_width * 4.2).max(min_head);
    let (h1, h2) = arrow_head_points(a, b, head_len);
    [(a, b), (b, h1), (b, h2)]
}

fn rect_corners(a: [f32; 2], b: [f32; 2]) -> [[f32; 2]; 4] {
    [a, [b[0], a[1]], b, [a[0], b[1]]]
}

/// Draws `stroke` on an image shown at `rect`.
fn append_stroke_to_shape(mut shape: Shape, stroke: &AnnotationStroke, rect: [f32; 4]) -> Shape {
    let [left, top, w, h] = rect;
    let (Some(&first), Some(&last)) = (stroke.points.first(), stroke.points.last()) else {
        return shape;
    };
    if w <= 1.0 || h <= 1.0 {
        return shape;
    }
    let min_dim = w.min(h).max(1.0);
    let px_w = (stroke.width_norm * min_dim).clamp(2.0, 28.0);
    let col = color_from_rgba(stroke.rgba);
    let map = |p: [f32; 2]| [left + p[0] * w, top + p[1] * h];
    let (a, b) = (map(first), map(last));

    match stroke.tool {
        AnnotationTool::Pen | AnnotationTool::Highlight => {
            let pts: Vec<[f32; 2]> = stroke.points.iter().copied().map(map).collect();
            if pts.len() >= 2 {
                shape = shape.stroke(pts, px_w, col);
            } else {
                shape = shape.segment(a, [a[0] + 0.5, a[1] + 0.5], px_w, LineCap::Round, col);
            }
        }
        AnnotationTool::Arrow => {
            for (p0, p1) in arrow_segments(a, b, px_w, 12.0) {
                shape = shape.segment(p0, p1, px_w, LineCap::Round, col);
            }
        }
        AnnotationTool::Rect => {
            shape = shape.stroke_with(rect_corners(a, b).to_vec(), true, px_w, LineCap::Round, col);
        }
    }
    shape
}

fn blend_pixel(px: &mut [u8; 4], rgba: [u8; 4], cov: f32) {
    let alpha = (rgba[3] as f32 / 255.0) * cov.clamp(0.0, 1.0);
    if alpha <= 0.001 {
        return;
    }
    let inv = 1.0 - alpha;
    for (channel, ink) in px.iter_mut().zip(&rgba[..3]) {
        *channel = (f32::from(*ink) * alpha + f32::from(*channel) * inv).round() as u8;
    }
    let out_a = alpha + (px[3] as f32 / 255.0) * inv;
    px[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
}

/// How much of each pixel a stroke covers. The parts of a stroke overlap at every joint, and
/// blending each on its own would darken a see-through one there.
struct StrokeMask {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    coverage: Vec<u8>,
}

impl StrokeMask {
    /// Covers the lines between `parts`, as far as they are inside an image of `size`.
    fn new(parts: &[([f32; 2], [f32; 2])], radius: f32, size: [u32; 2]) -> Self {
        let reach = radius + 1.0;
        let bounds = |axis: usize| {
            let ends = parts.iter().flat_map(|(a, b)| [a[axis], b[axis]]);
            let (lo, hi) = ends.fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
            let limit = size[axis] as f32;
            let from = (lo - reach).floor().clamp(0.0, limit) as usize;
            let to = (hi + reach).ceil().clamp(0.0, limit) as usize;
            (from, to.saturating_sub(from))
        };
        let ((x, w), (y, h)) = (bounds(0), bounds(1));
        let mut mask = Self { x, y, w, h, coverage: vec![0; w * h] };
        for &(a, b) in parts {
            mask.cover_line(a, b, radius);
        }
        mask
    }

    fn cover_line(&mut self, a: [f32; 2], b: [f32; 2], radius: f32) {
        let reach = radius + 1.0;
        let span = |axis: usize, from: usize, len: usize| {
            let lo = (a[axis].min(b[axis]) - reach).floor() - from as f32;
            let hi = (a[axis].max(b[axis]) + reach).ceil() - from as f32;
            lo.clamp(0.0, len as f32) as usize..hi.clamp(0.0, len as f32) as usize
        };
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len_sq = dx * dx + dy * dy;
        for row in span(1, self.y, self.h) {
            let py = (self.y + row) as f32 + 0.5;
            for col in span(0, self.x, self.w) {
                let px = (self.x + col) as f32 + 0.5;
                let t = if len_sq <= 1e-4 {
                    0.0
                } else {
                    (((px - a[0]) * dx + (py - a[1]) * dy) / len_sq).clamp(0.0, 1.0)
                };
                let dist = (px - (a[0] + t * dx)).hypot(py - (a[1] + t * dy));
                let covered = ((radius + 0.5 - dist).clamp(0.0, 1.0) * 255.0).round() as u8;
                let slot = &mut self.coverage[row * self.w + col];
                *slot = (*slot).max(covered);
            }
        }
    }

    fn blend_onto(&self, buf: &mut [u8], image_w: u32, rgba: [u8; 4]) {
        for (row, coverage) in self.coverage.chunks_exact(self.w.max(1)).enumerate() {
            let start = ((self.y + row) * image_w as usize + self.x) * 4;
            let Some(pixels) = buf.get_mut(start..start + self.w * 4) else {
                return;
            };
            for (px, &cov) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(coverage) {
                if cov != 0 {
                    blend_pixel(px, rgba, f32::from(cov) / 255.0);
                }
            }
        }
    }
}

fn rasterize_stroke(
    buf: &mut [u8],
    w: u32,
    h: u32,
    min_dim: f32,
    stroke: &AnnotationStroke,
) {
    let (Some(&first), Some(&last)) = (stroke.points.first(), stroke.points.last()) else {
        return;
    };
    let radius = (stroke.width_norm * min_dim * 0.5).clamp(1.25, 24.0);
    let map = |p: [f32; 2]| [p[0] * (w as f32), p[1] * (h as f32)];
    let (a, b) = (map(first), map(last));
    let parts = match stroke.tool {
        AnnotationTool::Pen | AnnotationTool::Highlight if stroke.points.len() == 1 => {
            vec![(a, a)]
        }
        AnnotationTool::Pen | AnnotationTool::Highlight => {
            stroke.points.windows(2).map(|p| (map(p[0]), map(p[1]))).collect()
        }
        AnnotationTool::Arrow => arrow_segments(a, b, radius * 2.0, 16.0).to_vec(),
        AnnotationTool::Rect => {
            let [c0, c1, c2, c3] = rect_corners(a, b);
            vec![(c0, c1), (c1, c2), (c2, c3), (c3, c0)]
        }
    };
    StrokeMask::new(&parts, radius, [w, h]).blend_onto(buf, w, stroke.rgba);
}

pub fn mount_annotate_modal(s: &AppState, window: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let Some(sess) = s.annotating_image.as_ref() else {
        return;
    };
    let c = &k.c;
    let dark = is_dark(k);

    // Allow the tool groups to wrap at large text sizes. Keep the image's
    // fitted rectangle identical for drawing, pointer mapping and export.
    let card_w = (window.0 - 32.0).clamp(1.0, 1600.0);
    let stage_w = (card_w - 36.0).max(1.0);
    let compact = stage_w < 370.0 + k.ty.small_medium.size * 32.0;
    let tool_h = (k.ty.small_medium.size + 12.0).max(28.0);
    let chrome = 116.0 + tool_h * if compact { 2.0 } else { 1.0 };
    let stage_h = (window.1 - chrome - 32.0).clamp(40.0, 1100.0);

    let mut strokes_for_paint = sess.strokes.clone();
    if let Some(active) = sess.active_stroke.clone() {
        strokes_for_paint.push(active);
    }

    let image_size = [sess.width, sess.height];
    let overlay_canvas = canvas_with(move |size, _scale| {
        let rect = fitted_rect(image_size, size);
        let mut shape = Shape::new();
        for st in &strokes_for_paint {
            shape = append_stroke_to_shape(shape, st, rect);
        }
        shape
    })
    .key("annotate-canvas")
    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    .cursor(Cursor::Crosshair)
    .on_drag(|s: &mut AppState, drag: &mut Drag, _| {
        if let Some(sess) = s.annotating_image.as_mut() {
            sess.handle_drag(drag);
        }
    });

    let stage = col()
        .key("annotate-stage")
        .size(stage_w, stage_h)
        .radius(8.0)
        .clip_rounded(8.0)
        .border(1.0, c.border_base)
        .fill(hex("#09090b").unwrap_or(c.bg_deep))
        .child(
            el().key("annotate-base-image")
                .size(stage_w, stage_h)
                .pixels_fit(sess.preview.pixels(), SurfaceFit::Fit),
        )
        .child(overlay_canvas);

    let mut tools_row = row().key("annotate-tools").gap(4.0).center_y().flex_wrap();
    for tool in [
        AnnotationTool::Pen,
        AnnotationTool::Arrow,
        AnnotationTool::Rect,
        AnnotationTool::Highlight,
    ] {
        let active = sess.tool == tool;
        tools_row = tools_row.child(
            row()
                .key(format!("annotate-tool-{:?}", tool))
                .role("button")
                .label(tool.label())
                .h(tool_h)
                .px(9.0)
                .radius(7.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if active { c.bg_accent } else { c.layer_02 })
                .on_press(move |s: &mut AppState| {
                    if let Some(sess) = s.annotating_image.as_mut() {
                        sess.tool = tool;
                    }
                })
                .child(
                    text(tool.label())
                        .font(k.ty.small_medium)
                        .color(if active { Color::WHITE } else { c.text_base }),
                ),
        );
    }

    let mut colors_row = row().key("annotate-colors").gap(6.0).center_y();
    for (idx, (name, rgba)) in ANNOTATION_PALETTE.iter().enumerate() {
        let selected = sess.color_idx == idx;
        colors_row = colors_row.child(
            row()
                .key(format!("annotate-color-{idx}"))
                .role("button")
                .label(format!("Color {name}"))
                .size(22.0, 22.0)
                .radius(11.0)
                .center()
                .cursor(Cursor::Pointer)
                .border(
                    if selected { 2.0 } else { 1.0 },
                    if selected {
                        c.text_strong
                    } else {
                        c.border_base
                    },
                )
                .on_press(move |s: &mut AppState| {
                    if let Some(sess) = s.annotating_image.as_mut() {
                        sess.color_idx = idx;
                    }
                })
                .child(el().size(14.0, 14.0).radius(7.0).fill(color_from_rgba(*rgba))),
        );
    }

    let has_strokes = !sess.strokes.is_empty();
    let stroke_action = |key: &'static str,
                         label: &'static str,
                         glyph: &'static rune::Icon,
                         action: fn(&mut ImageAnnotationSession)| {
        let color = if has_strokes { c.text_base } else { c.text_faint.alpha(0.45) };
        icon_tile(28.0, 7.0, label, glyph, 13.0, color, k)
            .key(key)
            .fill(c.layer_02)
            .cursor(if has_strokes { Cursor::Pointer } else { Cursor::Default })
            .hover_fill(if has_strokes { c.layer_03 } else { Color::TRANSPARENT })
            .on_press(move |s: &mut AppState| {
                if let Some(sess) = s.annotating_image.as_mut() {
                    action(sess);
                }
            })
    };
    let title = row()
        .key("annotate-title")
        .gap(8.0)
        .center_y()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(icon(&ICON_PEN, 14.0).color(c.bg_accent))
        .child(
            text(format!("Annotate {}", sess.name))
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .min_w(0.0)
                .shrink()
                .truncate(),
        );
    let toolbar = row()
        .key("annotate-toolbar")
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .children((!compact).then_some(title))
        .child(tools_row)
        .child(v_rule(k).h(18.0))
        .child(colors_row)
        .child(el().key("annotate-colors-div").w(1.0).h(18.0).fill(c.border_weak))
        .child(stroke_action(
            "annotate-undo",
            "Undo last stroke (⌘Z)",
            &ICON_UNDO,
            ImageAnnotationSession::undo,
        ))
        .child(stroke_action(
            "annotate-clear",
            "Clear annotations",
            &ICON_TRASH,
            ImageAnnotationSession::clear,
        ))
        .child(
            icon_tile(28.0, 7.0, "Close annotation editor", &ICON_CLOSE, 13.0, c.text_faint, k)
                .key("annotate-close")
                .on_press(|s: &mut AppState| s.cancel_image_annotation()),
        );

    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(format!(
                "{} × {} · {} · drag on image to draw",
                sess.width,
                sess.height,
                count_label(sess.strokes.len(), "mark", "marks"),
            ))
            .font(k.ty.small)
            .shrink()
            .min_w(0.0)
            .truncate()
            .color(c.text_faint),
        )
        .child(el().grow(1.0))
        .child(
            small_button("annotate-cancel-btn", "Cancel", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| s.cancel_image_annotation())
                .build(k),
        )
        .child(
            small_button("annotate-save-btn", "Save annotation", ButtonVariant::Contrast)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.save_image_annotation();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k),
        );

    let card = col()
        .key("annotate-modal-card")
        .role("dialog")
        .label("Annotate image")
        .modal(false, AppState::cancel_image_annotation)
        .w(card_w)
        .max_h((window.1 - 24.0).max(1.0))
        .scroll(rune::ScrollSpec::default())
        .px(16.0)
        .py(16.0)
        .gap(12.0)
        .radius(14.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .drop_shadow(
            0.0,
            16.0,
            40.0,
            Color::BLACK.alpha(if dark { 0.62 } else { 0.25 }),
        )
        .items_center()
        .child(toolbar)
        .child(stage)
        .child(footer);

    layer.push(
        col()
            .key("annotate-modal-scrim")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(Color::BLACK.alpha(if dark { 0.62 } else { 0.35 }))
            .child(card),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: [u8; 4] = [245, 158, 11, 110];

    /// The pixels of a white image `size` in size after `points` are drawn over it.
    fn drawn(tool: AnnotationTool, size: [u32; 2], points: &[[f32; 2]]) -> Vec<[u8; 4]> {
        let [w, h] = size;
        let mut rgba = vec![255; (w * h * 4) as usize];
        let stroke =
            AnnotationStroke { tool, rgba: INK, width_norm: 0.1, points: points.to_vec() };
        rasterize_stroke(&mut rgba, w, h, w.min(h) as f32, &stroke);
        rgba.as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn a_highlight_is_as_light_where_it_crosses_itself() {
        let mut once = [255; 4];
        blend_pixel(&mut once, INK, 1.0);
        // Many short steps, then back over the same line and across it.
        let mut points: Vec<[f32; 2]> = (0..=40).map(|i| [0.1 + i as f32 * 0.02, 0.5]).collect();
        points.extend([[0.1, 0.5], [0.5, 0.1], [0.5, 0.9]]);
        let pixels = drawn(AnnotationTool::Highlight, [100, 100], &points);
        assert_eq!(pixels[50 * 100 + 50], once);
        assert_eq!(pixels[50 * 100 + 30], once);
        for px in &pixels {
            assert!((0..3).all(|i| px[i] >= once[i]), "{px:?} was blended more than once");
        }
        assert_eq!(pixels[0], [255; 4]);
        // The corners of a box are joints too.
        let pixels = drawn(AnnotationTool::Rect, [100, 100], &[[0.2, 0.2], [0.8, 0.8]]);
        assert_eq!(pixels[20 * 100 + 20], once);
    }

    #[test]
    fn a_stroke_past_the_edge_is_cut_off_there() {
        let pixels = drawn(AnnotationTool::Highlight, [40, 10], &[[0.0, 0.0], [1.0, 1.0]]);
        assert_ne!(pixels[0], [255; 4]);
        assert_ne!(pixels[399], [255; 4]);
        assert_eq!(pixels[39], [255; 4]);
    }

    #[test]
    fn an_image_is_fitted_without_stretching() {
        assert_eq!(fitted_rect([400, 100], [200.0, 200.0]), [0.0, 75.0, 200.0, 50.0]);
        assert_eq!(fitted_rect([100, 400], [200.0, 200.0]), [75.0, 0.0, 50.0, 200.0]);
        assert_eq!(fitted_rect([10, 10], [200.0, 200.0]), [0.0, 0.0, 200.0, 200.0]);
    }
}
