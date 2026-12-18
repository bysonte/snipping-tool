use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::geometry::PhysicalRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CaptureId(pub Uuid);

impl CaptureId {
    pub fn new_v7() -> Self {
        Self(Uuid::now_v7())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AnnotationId(pub Uuid);

impl AnnotationId {
    pub fn new_v7() -> Self {
        Self(Uuid::now_v7())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorRgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba8 {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

pub const MIN_STROKE_PX: f32 = 1.0;
pub const MAX_STROKE_PX: f32 = 10.0;
pub const STROKE_STEP_PX: f32 = 0.5;
pub const DEFAULT_STROKE_PX: f32 = 2.5;

pub fn clamp_snap_stroke_px(px: f32) -> f32 {
    let clamped = px.clamp(MIN_STROKE_PX, MAX_STROKE_PX);
    (clamped / STROKE_STEP_PX).round() * STROKE_STEP_PX
}

pub fn highlighter_stroke_from_base(stroke_px: f32) -> f32 {
    (stroke_px * 3.6 + 5.0).clamp(8.0, 42.0)
}

pub fn step_badge_radius_from_stroke(stroke_px: f32) -> f32 {
    (9.0 + stroke_px * 1.35).clamp(10.0, 23.0)
}

pub fn text_font_size_from_stroke(stroke_px: f32) -> f32 {
    (12.0 + stroke_px * 1.8).clamp(13.0, 30.0)
}

pub const DEFAULT_TEXT_TRANSLUCENT_BG: ColorRgba8 = ColorRgba8::new(15, 18, 25, 112);

pub fn text_bg_for_color(color: ColorRgba8) -> TextBgStyle {
    TextBgStyle::Outline(color)
}

pub fn contrast_text_for_pill(bg: ColorRgba8) -> ColorRgba8 {
    let lum = 0.299 * f32::from(bg.r) + 0.587 * f32::from(bg.g) + 0.114 * f32::from(bg.b);
    if lum > 175.0 {
        ColorRgba8::new(15, 23, 42, 255)
    } else {
        ColorRgba8::new(255, 255, 255, 255)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextBgStyle {
    None,
    Pill(ColorRgba8),
    Outline(ColorRgba8),
    Translucent(ColorRgba8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RedactionStyle {
    Solid(ColorRgba8),
    Mosaic { block_px: u32 },
}

impl Default for RedactionStyle {
    fn default() -> Self {
        Self::Solid(ColorRgba8::new(15, 23, 42, 255))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointF {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RedactionRegion {
    pub id: AnnotationId,
    pub rect: PhysicalRect,
    pub style: RedactionStyle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Annotation {
    Text {
        id: AnnotationId,
        rect: RectF,
        content: String,
        font_size_px: f32,
        color: ColorRgba8,
        bg: TextBgStyle,
    },
    Arrow {
        id: AnnotationId,
        start: PointF,
        end: PointF,
        stroke_px: f32,
        color: ColorRgba8,
    },
    Shape {
        id: AnnotationId,
        kind: ShapeKind,
        bounds: RectF,
        stroke_px: f32,
        fill: Option<ColorRgba8>,
        color: ColorRgba8,
    },
    Freehand {
        id: AnnotationId,
        points: Vec<PointF>,
        stroke_px: f32,
        color: ColorRgba8,
    },
    Highlighter {
        id: AnnotationId,
        points: Vec<PointF>,
        stroke_px: f32,
        color: ColorRgba8,
    },
    StepBadge {
        id: AnnotationId,
        center: PointF,
        radius_px: f32,
        color: ColorRgba8,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Start,
    End,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    Radius,
}

impl Annotation {
    pub fn id(&self) -> AnnotationId {
        match self {
            Self::Text { id, .. }
            | Self::Arrow { id, .. }
            | Self::Shape { id, .. }
            | Self::Freehand { id, .. }
            | Self::Highlighter { id, .. }
            | Self::StepBadge { id, .. } => *id,
        }
    }

    pub fn bounding_box(&self) -> RectF {
        match self {
            Self::Text { rect, .. } => rect_normalized(*rect),
            Self::Arrow { start, end, .. } => RectF {
                left: start.x.min(end.x),
                top: start.y.min(end.y),
                right: start.x.max(end.x),
                bottom: start.y.max(end.y),
            },
            Self::Shape { bounds, .. } => rect_normalized(*bounds),
            Self::Freehand { points, .. } | Self::Highlighter { points, .. } => {
                if points.is_empty() {
                    return RectF {
                        left: 0.0,
                        top: 0.0,
                        right: 0.0,
                        bottom: 0.0,
                    };
                }
                let mut left = f32::INFINITY;
                let mut top = f32::INFINITY;
                let mut right = f32::NEG_INFINITY;
                let mut bottom = f32::NEG_INFINITY;
                for p in points {
                    left = left.min(p.x);
                    top = top.min(p.y);
                    right = right.max(p.x);
                    bottom = bottom.max(p.y);
                }
                RectF {
                    left,
                    top,
                    right,
                    bottom,
                }
            }
            Self::StepBadge {
                center, radius_px, ..
            } => RectF {
                left: center.x - *radius_px,
                top: center.y - *radius_px,
                right: center.x + *radius_px,
                bottom: center.y + *radius_px,
            },
        }
    }

    pub fn hit_test(&self, pt: PointF, tolerance: f32) -> bool {
        let tol = tolerance.max(0.0);
        match self {
            Self::Text { rect, .. } => {
                let r = rect_normalized(*rect);
                pt.x >= r.left - tol
                    && pt.x <= r.right + tol
                    && pt.y >= r.top - tol
                    && pt.y <= r.bottom + tol
            }
            Self::Arrow {
                start,
                end,
                stroke_px,
                ..
            } => {
                let band = (stroke_px * 0.5).max(4.0) + tol;
                point_to_segment_dist(pt, *start, *end) <= band
            }
            Self::Shape {
                kind: ShapeKind::Line,
                bounds,
                stroke_px,
                ..
            } => {
                let band = (stroke_px * 0.5).max(4.0) + tol;
                point_to_segment_dist(
                    pt,
                    PointF {
                        x: bounds.left,
                        y: bounds.top,
                    },
                    PointF {
                        x: bounds.right,
                        y: bounds.bottom,
                    },
                ) <= band
            }
            Self::Shape {
                kind: ShapeKind::Rect,
                bounds,
                stroke_px,
                fill,
                ..
            } => {
                let r = rect_normalized(*bounds);
                if fill.is_some() {
                    return pt.x >= r.left - tol
                        && pt.x <= r.right + tol
                        && pt.y >= r.top - tol
                        && pt.y <= r.bottom + tol;
                }
                let band = (stroke_px * 0.5).max(4.0) + tol;
                let inside_outer = pt.x >= r.left - band
                    && pt.x <= r.right + band
                    && pt.y >= r.top - band
                    && pt.y <= r.bottom + band;
                let inside_inner = r.width() > band * 2.0
                    && r.height() > band * 2.0
                    && pt.x > r.left + band
                    && pt.x < r.right - band
                    && pt.y > r.top + band
                    && pt.y < r.bottom - band;
                inside_outer && !inside_inner
            }
            Self::Shape {
                kind: ShapeKind::Ellipse,
                bounds,
                stroke_px,
                fill,
                ..
            } => {
                let r = rect_normalized(*bounds);
                let cx = (r.left + r.right) * 0.5;
                let cy = (r.top + r.bottom) * 0.5;
                let rx = (r.width() * 0.5).max(1.0);
                let ry = (r.height() * 0.5).max(1.0);
                let norm = ((pt.x - cx) / rx).hypot((pt.y - cy) / ry);
                let band = (stroke_px * 0.5).max(4.0) + tol;
                let min_r = rx.min(ry);
                if fill.is_some() {
                    norm <= 1.0 + tol / min_r
                } else {
                    (norm - 1.0).abs() * min_r <= band
                }
            }
            Self::Freehand {
                points, stroke_px, ..
            }
            | Self::Highlighter {
                points, stroke_px, ..
            } => {
                if points.is_empty() {
                    return false;
                }
                let band = (stroke_px * 0.5).max(4.0) + tol;
                if points.len() == 1 {
                    return (pt.x - points[0].x).hypot(pt.y - points[0].y) <= band;
                }
                points
                    .windows(2)
                    .any(|w| point_to_segment_dist(pt, w[0], w[1]) <= band)
            }
            Self::StepBadge {
                center, radius_px, ..
            } => (pt.x - center.x).hypot(pt.y - center.y) <= *radius_px + tol,
        }
    }

    pub fn translated(&self, dx: f32, dy: f32) -> Self {
        let mut out = self.clone();
        match &mut out {
            Self::Text { rect, .. } => {
                rect.left += dx;
                rect.right += dx;
                rect.top += dy;
                rect.bottom += dy;
            }
            Self::Arrow { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            Self::Shape { bounds, .. } => {
                bounds.left += dx;
                bounds.right += dx;
                bounds.top += dy;
                bounds.bottom += dy;
            }
            Self::Freehand { points, .. } | Self::Highlighter { points, .. } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            Self::StepBadge { center, .. } => {
                center.x += dx;
                center.y += dy;
            }
        }
        out
    }

    pub fn handles(&self) -> Vec<(ResizeHandle, PointF)> {
        match self {
            Self::Arrow { start, end, .. } => {
                vec![(ResizeHandle::Start, *start), (ResizeHandle::End, *end)]
            }
            Self::Shape {
                kind: ShapeKind::Line,
                bounds,
                ..
            } => vec![
                (
                    ResizeHandle::Start,
                    PointF {
                        x: bounds.left,
                        y: bounds.top,
                    },
                ),
                (
                    ResizeHandle::End,
                    PointF {
                        x: bounds.right,
                        y: bounds.bottom,
                    },
                ),
            ],
            Self::StepBadge {
                center, radius_px, ..
            } => vec![(
                ResizeHandle::Radius,
                PointF {
                    x: center.x + *radius_px,
                    y: center.y,
                },
            )],
            Self::Text { .. }
            | Self::Shape { .. }
            | Self::Freehand { .. }
            | Self::Highlighter { .. } => {
                let b = self.bounding_box();
                vec![
                    (
                        ResizeHandle::TopLeft,
                        PointF {
                            x: b.left,
                            y: b.top,
                        },
                    ),
                    (
                        ResizeHandle::TopRight,
                        PointF {
                            x: b.right,
                            y: b.top,
                        },
                    ),
                    (
                        ResizeHandle::BottomLeft,
                        PointF {
                            x: b.left,
                            y: b.bottom,
                        },
                    ),
                    (
                        ResizeHandle::BottomRight,
                        PointF {
                            x: b.right,
                            y: b.bottom,
                        },
                    ),
                ]
            }
        }
    }

    pub fn resized_with_handle(&self, handle: ResizeHandle, target: PointF) -> Self {
        let mut out = self.clone();
        match &mut out {
            Self::Arrow { start, end, .. } => match handle {
                ResizeHandle::Start => *start = target,
                ResizeHandle::End => *end = target,
                _ => {}
            },
            Self::Shape {
                kind: ShapeKind::Line,
                bounds,
                ..
            } => match handle {
                ResizeHandle::Start => {
                    bounds.left = target.x;
                    bounds.top = target.y;
                }
                ResizeHandle::End => {
                    bounds.right = target.x;
                    bounds.bottom = target.y;
                }
                _ => {}
            },
            Self::Text { rect, .. } => {
                *rect = resize_rect_handle(rect_normalized(*rect), handle, target, 24.0, 18.0);
            }
            Self::Shape { bounds, .. } => {
                *bounds = resize_rect_handle(rect_normalized(*bounds), handle, target, 4.0, 4.0);
            }
            Self::StepBadge {
                center, radius_px, ..
            } => {
                if handle == ResizeHandle::Radius {
                    *radius_px = (target.x - center.x)
                        .hypot(target.y - center.y)
                        .clamp(8.0, 48.0);
                }
            }
            Self::Freehand { points, .. } | Self::Highlighter { points, .. } => {
                let old_box = self.bounding_box();
                let new_box = resize_rect_handle(old_box, handle, target, 4.0, 4.0);
                let old_w = old_box.width().max(1.0);
                let old_h = old_box.height().max(1.0);
                let new_w = new_box.width();
                let new_h = new_box.height();
                for p in points {
                    let nx = (p.x - old_box.left) / old_w;
                    let ny = (p.y - old_box.top) / old_h;
                    p.x = new_box.left + nx * new_w;
                    p.y = new_box.top + ny * new_h;
                }
            }
        }
        out
    }

    pub fn with_color(&self, color: ColorRgba8) -> Self {
        let mut out = self.clone();
        match &mut out {
            Self::Text {
                color: text_color,
                bg,
                ..
            } => match bg {
                TextBgStyle::None | TextBgStyle::Translucent(_) => {
                    *text_color = color;
                }
                TextBgStyle::Pill(c) => {
                    *c = color;
                    *text_color = contrast_text_for_pill(color);
                }
                TextBgStyle::Outline(c) => {
                    *c = color;
                }
            },
            Self::Arrow { color: c, .. }
            | Self::Shape { color: c, .. }
            | Self::Freehand { color: c, .. }
            | Self::StepBadge { color: c, .. } => {
                *c = color;
            }
            Self::Highlighter { color: c, .. } => {
                *c = ColorRgba8::new(color.r, color.g, color.b, 110);
            }
        }
        out
    }

    pub fn with_stroke_px(&self, stroke_px: f32) -> Self {
        let mut out = self.clone();
        let s_px = clamp_snap_stroke_px(stroke_px);
        match &mut out {
            Self::Text { font_size_px, .. } => {
                *font_size_px = text_font_size_from_stroke(s_px);
            }
            Self::Arrow { stroke_px: s, .. }
            | Self::Shape { stroke_px: s, .. }
            | Self::Freehand { stroke_px: s, .. } => {
                *s = s_px;
            }
            Self::Highlighter { stroke_px: s, .. } => {
                *s = highlighter_stroke_from_base(s_px);
            }
            Self::StepBadge { radius_px, .. } => {
                *radius_px = step_badge_radius_from_stroke(s_px);
            }
        }
        out
    }
}

fn rect_normalized(r: RectF) -> RectF {
    RectF {
        left: r.left.min(r.right),
        top: r.top.min(r.bottom),
        right: r.left.max(r.right),
        bottom: r.top.max(r.bottom),
    }
}

fn resize_rect_handle(
    r: RectF,
    handle: ResizeHandle,
    target: PointF,
    min_w: f32,
    min_h: f32,
) -> RectF {
    match handle {
        ResizeHandle::TopLeft => RectF {
            left: target.x.min(r.right - min_w),
            top: target.y.min(r.bottom - min_h),
            right: r.right,
            bottom: r.bottom,
        },
        ResizeHandle::TopRight => RectF {
            left: r.left,
            top: target.y.min(r.bottom - min_h),
            right: target.x.max(r.left + min_w),
            bottom: r.bottom,
        },
        ResizeHandle::BottomLeft => RectF {
            left: target.x.min(r.right - min_w),
            top: r.top,
            right: r.right,
            bottom: target.y.max(r.top + min_h),
        },
        ResizeHandle::BottomRight => RectF {
            left: r.left,
            top: r.top,
            right: target.x.max(r.left + min_w),
            bottom: target.y.max(r.top + min_h),
        },
        _ => r,
    }
}

fn point_to_segment_dist(pt: PointF, a: PointF, b: PointF) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len2 = dx * dx + dy * dy;
    if len2 <= f32::EPSILON {
        return (pt.x - a.x).hypot(pt.y - a.y);
    }
    let t = (((pt.x - a.x) * dx + (pt.y - a.y) * dy) / len2).clamp(0.0, 1.0);
    let proj_x = a.x + t * dx;
    let proj_y = a.y + t * dy;
    (pt.x - proj_x).hypot(pt.y - proj_y)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaBuffer {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

impl RgbaBuffer {
    pub fn new_checked(width: u32, height: u32, bytes: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if bytes.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            bytes,
        })
    }

    pub fn from_bgra_opaque(width: u32, height: u32, bgra: &[u8]) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if bgra.len() != expected {
            return None;
        }
        let mut rgba = Vec::with_capacity(expected);
        for px in bgra.as_chunks::<4>().0 {
            rgba.push(px[2]);
            rgba.push(px[1]);
            rgba.push(px[0]);
            rgba.push(255);
        }
        Some(Self {
            width,
            height,
            bytes: rgba,
        })
    }

    pub fn to_bgra_opaque(&self) -> Vec<u8> {
        let mut bgra = Vec::with_capacity(self.bytes.len());
        for px in self.bytes.as_chunks::<4>().0 {
            bgra.push(px[2]);
            bgra.push(px[1]);
            bgra.push(px[0]);
            bgra.push(255);
        }
        bgra
    }
}

#[derive(Debug, Clone)]
pub struct Document {
    pub capture_id: CaptureId,
    pub base_image: Arc<RgbaBuffer>,
    pub crop_rect: Option<PhysicalRect>,
    pub redactions: Vec<RedactionRegion>,
    pub annotations: Vec<Annotation>,
}

impl Document {
    pub fn new(capture_id: CaptureId, base_image: Arc<RgbaBuffer>) -> Self {
        Self {
            capture_id,
            base_image,
            crop_rect: None,
            redactions: Vec::new(),
            annotations: Vec::new(),
        }
    }

    pub fn effective_dimensions(&self) -> (u32, u32) {
        match self.crop_rect {
            Some(c) if !c.is_empty() => (c.width() as u32, c.height() as u32),
            _ => (self.base_image.width, self.base_image.height),
        }
    }

    pub fn step_number(&self, target_id: AnnotationId) -> Option<u32> {
        let mut counter = 0u32;
        for ann in &self.annotations {
            if let Annotation::StepBadge { id, .. } = ann {
                counter += 1;
                if *id == target_id {
                    return Some(counter);
                }
            }
        }
        None
    }

    pub fn has_pending_redactions(&self) -> bool {
        !self.redactions.is_empty()
    }

    pub fn hit_test_annotation(&self, pt: PointF, tolerance: f32) -> Option<AnnotationId> {
        self.annotations
            .iter()
            .rev()
            .find(|ann| ann.hit_test(pt, tolerance))
            .map(Annotation::id)
    }
}

pub const ENTRY_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryMeta {
    pub id: CaptureId,
    pub created_at_rfc3339: String,
    pub exported_path: String,
    pub exported_sha256: String,
    pub width: u32,
    pub height: u32,
    pub has_burned_redactions: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntryPayload {
    pub schema_version: u32,
    pub meta: EntryMeta,
    pub crop_rect: Option<PhysicalRect>,
    pub annotations: Vec<Annotation>,
}
