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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextBgStyle {
    None,
    Pill(ColorRgba8),
    Outline(ColorRgba8),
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
