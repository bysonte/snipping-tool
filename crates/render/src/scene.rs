use snip_core::document::{
    Annotation, ColorRgba8, Document, PointF, RectF, ShapeKind, TextBgStyle,
};
use snip_core::ports::CoreError;
use windows::core::{w, Interface, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1Brush, ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry,
    ID2D1RenderTarget, ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_SMALL, D2D1_BITMAP_BRUSH_PROPERTIES1, D2D1_BITMAP_PROPERTIES1,
    D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_LINE_JOIN_MITER, D2D1_LINE_JOIN_ROUND, D2D1_PRIMITIVE_BLEND, D2D1_PRIMITIVE_BLEND_MAX,
    D2D1_PRIMITIVE_BLEND_MIN, D2D1_PRIMITIVE_BLEND_SOURCE_OVER, D2D1_QUADRATIC_BEZIER_SEGMENT,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::export::burn_redactions;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    Interactive,
    Export,
}

pub fn build_base_bitmap(
    dc: &ID2D1DeviceContext,
    doc: &Document,
    apply_redactions: bool,
) -> Result<ID2D1Bitmap1, CoreError> {
    let sanitized;
    let buf = if apply_redactions && !doc.redactions.is_empty() {
        sanitized = burn_redactions(&doc.base_image, &doc.redactions);
        &sanitized
    } else {
        doc.base_image.as_ref()
    };

    create_bgra_bitmap(dc, buf.width, buf.height, &buf.to_bgra_opaque())
}

fn create_bgra_bitmap(
    dc: &ID2D1DeviceContext,
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Result<ID2D1Bitmap1, CoreError> {
    let pitch = width
        .checked_mul(4)
        .ok_or_else(|| CoreError::InvalidSchema("Bitmap too wide".into()))?;
    if bgra.is_empty() || u64::from(pitch) * u64::from(height) != bgra.len() as u64 {
        return Err(CoreError::InvalidSchema("Invalid bitmap dimensions".into()));
    }
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(bgra.as_ptr().cast()),
            pitch,
            &props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap failed: {e:?}")))
    }
}

pub const TEXT_PAD_X: f32 = 10.0;
pub const TEXT_PAD_Y: f32 = 5.0;
pub const TEXT_CORNER_RADIUS: f32 = 7.0;

pub fn build_text_layout(
    dwrite: &IDWriteFactory,
    content: &str,
    font_size_px: f32,
    max_width: f32,
    max_height: f32,
) -> Result<IDWriteTextLayout, CoreError> {
    let format: IDWriteTextFormat = unsafe {
        dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                font_size_px.max(8.0),
                w!("es-ES"),
            )
            .map_err(|e| CoreError::DeviceLost(format!("CreateTextFormat failed: {e:?}")))?
    };
    let wide = HSTRING::from(content);
    unsafe {
        dwrite
            .CreateTextLayout(
                wide.as_wide(),
                &format,
                max_width.max(24.0),
                max_height.max(16.0),
            )
            .map_err(|e| CoreError::DeviceLost(format!("CreateTextLayout failed: {e:?}")))
    }
}

pub fn measure_text_layout(
    dwrite: &IDWriteFactory,
    content: &str,
    font_size_px: f32,
    wrap_width: Option<f32>,
) -> Result<(IDWriteTextLayout, DWRITE_TEXT_METRICS), CoreError> {
    let max_w = wrap_width.unwrap_or(10_000.0).max(24.0);
    let layout = build_text_layout(dwrite, content, font_size_px, max_w, 10_000.0)?;
    let mut metrics = DWRITE_TEXT_METRICS::default();
    unsafe {
        layout
            .GetMetrics(&mut metrics)
            .map_err(|e| CoreError::DeviceLost(format!("GetMetrics text: {e:?}")))?;
    }
    Ok((layout, metrics))
}

pub fn render_document(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    base_bmp: &ID2D1Bitmap1,
    doc: &Document,
    mode: RenderMode,
) -> Result<(), CoreError> {
    let base_w = doc.base_image.width as f32;
    let base_h = doc.base_image.height as f32;

    let factory: ID2D1Factory = unsafe {
        dc.GetFactory()
            .map_err(|e| CoreError::DeviceLost(format!("dc.GetFactory failed: {e:?}")))?
    };
    let round_stroke = create_round_stroke_style(&factory)?;
    let miter_stroke = create_miter_stroke_style(&factory)?;

    // 1. BaseImage
    unsafe {
        dc.DrawBitmap(
            base_bmp,
            Some(&D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: base_w,
                bottom: base_h,
            }),
            1.0,
            D2D1_INTERPOLATION_MODE_LINEAR,
            None,
            None,
        );
    }

    // 2. Redaction outlines (interactive indicator only; pixels already preview-burned into base_bmp)
    if mode == RenderMode::Interactive && !doc.redactions.is_empty() {
        let outline_brush = make_brush(dc, ColorRgba8::new(56, 189, 248, 210))?;
        for reg in &doc.redactions {
            let rect = D2D_RECT_F {
                left: reg.rect.left as f32,
                top: reg.rect.top as f32,
                right: reg.rect.right as f32,
                bottom: reg.rect.bottom as f32,
            };
            unsafe {
                dc.DrawRectangle(&rect, &outline_brush, 1.5, None);
            }
        }
    }

    // 3. Annotations in z-order
    for ann in &doc.annotations {
        match ann {
            Annotation::Highlighter {
                points,
                stroke_px,
                color,
                ..
            } => {
                if points.len() >= 2 {
                    let mut c = *color;
                    if c.a > 140 {
                        c.a = 110;
                    }
                    let geom = build_smooth_polyline(&factory, points)?;
                    let width = stroke_px.max(6.0);
                    draw_highlight_regions(
                        dc,
                        doc,
                        ann.bounding_box(),
                        width,
                        c,
                        |brush, blend| unsafe {
                            let previous = dc.GetPrimitiveBlend();
                            dc.SetPrimitiveBlend(blend);
                            dc.DrawGeometry(&geom, brush, width, &round_stroke);
                            dc.SetPrimitiveBlend(previous);
                        },
                    )?;
                }
            }
            Annotation::Freehand {
                points,
                stroke_px,
                color,
                ..
            } => {
                if points.len() >= 2 {
                    let w = stroke_px.max(1.0);
                    let geom = build_smooth_polyline(&factory, points)?;
                    for (dy, extra_w, alpha) in stroke_shadow_layers(w) {
                        let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
                        with_doc_offset(dc, 0.0, dy, || {
                            unsafe {
                                dc.DrawGeometry(&geom, &shadow_brush, w + extra_w, &round_stroke);
                            }
                            Ok(())
                        })?;
                    }
                    let key_brush = make_brush(dc, keyline_color(*color))?;
                    let main_brush = make_brush(dc, *color)?;
                    unsafe {
                        dc.DrawGeometry(
                            &geom,
                            &key_brush,
                            w + keyline_extra_width(w),
                            &round_stroke,
                        );
                        dc.DrawGeometry(&geom, &main_brush, w, &round_stroke);
                    }
                }
            }
            Annotation::Shape {
                kind,
                bounds,
                stroke_px,
                fill,
                color,
                ..
            } => {
                draw_shape(
                    dc,
                    *kind,
                    *bounds,
                    *stroke_px,
                    *fill,
                    *color,
                    &round_stroke,
                    &miter_stroke,
                )?;
            }
            Annotation::Arrow {
                start,
                end,
                stroke_px,
                color,
                ..
            } => {
                draw_arrow(
                    dc,
                    &factory,
                    *start,
                    *end,
                    *stroke_px,
                    *color,
                    &miter_stroke,
                )?;
            }
            Annotation::StepBadge {
                id,
                center,
                radius_px,
                color,
            } => {
                let step = doc.step_number(*id).unwrap_or(1);
                draw_step_badge(dc, dwrite, *center, *radius_px, *color, step)?;
            }
            Annotation::Text {
                rect,
                content,
                font_size_px,
                color,
                bg,
                ..
            } => {
                draw_text_annotation(dc, dwrite, *rect, content, *font_size_px, *color, *bg)?;
            }
        }
    }

    // 4. Non-destructive CropRect overlay in Interactive mode
    if mode == RenderMode::Interactive {
        if let Some(crop) = doc.crop_rect {
            if !crop.is_empty() {
                let mask_brush = make_brush(dc, ColorRgba8::new(6, 10, 16, 145))?;
                let border_brush = make_brush(dc, ColorRgba8::new(56, 189, 248, 255))?;
                let l = (crop.left as f32).clamp(0.0, base_w);
                let t = (crop.top as f32).clamp(0.0, base_h);
                let r = (crop.right as f32).clamp(l, base_w);
                let b = (crop.bottom as f32).clamp(t, base_h);
                unsafe {
                    dc.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: 0.0,
                            right: base_w,
                            bottom: t,
                        },
                        &mask_brush,
                    );
                    dc.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: b,
                            right: base_w,
                            bottom: base_h,
                        },
                        &mask_brush,
                    );
                    dc.FillRectangle(
                        &D2D_RECT_F {
                            left: 0.0,
                            top: t,
                            right: l,
                            bottom: b,
                        },
                        &mask_brush,
                    );
                    dc.FillRectangle(
                        &D2D_RECT_F {
                            left: r,
                            top: t,
                            right: base_w,
                            bottom: b,
                        },
                        &mask_brush,
                    );
                    dc.DrawRectangle(
                        &D2D_RECT_F {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        },
                        &border_brush,
                        2.0,
                        None,
                    );
                }
            }
        }
    }

    Ok(())
}

fn create_round_stroke_style(factory: &ID2D1Factory) -> Result<ID2D1StrokeStyle, CoreError> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_FLAT,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 10.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, None)
            .map_err(|e| CoreError::DeviceLost(format!("CreateStrokeStyle failed: {e:?}")))
    }
}

fn create_miter_stroke_style(factory: &ID2D1Factory) -> Result<ID2D1StrokeStyle, CoreError> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_FLAT,
        endCap: D2D1_CAP_STYLE_FLAT,
        dashCap: D2D1_CAP_STYLE_FLAT,
        lineJoin: D2D1_LINE_JOIN_MITER,
        miterLimit: 4.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, None)
            .map_err(|e| CoreError::DeviceLost(format!("CreateStrokeStyle miter failed: {e:?}")))
    }
}

fn with_doc_offset<F>(dc: &ID2D1DeviceContext, dx: f32, dy: f32, draw: F) -> Result<(), CoreError>
where
    F: FnOnce() -> Result<(), CoreError>,
{
    let mut orig = Matrix3x2::identity();
    unsafe {
        dc.GetTransform(&mut orig);
    }
    let shifted = Matrix3x2 {
        M11: orig.M11,
        M12: orig.M12,
        M21: orig.M21,
        M22: orig.M22,
        M31: orig.M31 + dx * orig.M11 + dy * orig.M21,
        M32: orig.M32 + dx * orig.M12 + dy * orig.M22,
    };
    unsafe {
        dc.SetTransform(&shifted);
    }
    let res = draw();
    unsafe {
        dc.SetTransform(&orig);
    }
    res
}

fn color_luminance(c: ColorRgba8) -> f32 {
    0.299 * f32::from(c.r) + 0.587 * f32::from(c.g) + 0.114 * f32::from(c.b)
}

// Sample three tiles across and stagger the columns on each row. A regular grid
// can land on every stem of a word and mistake the ink for the background.
fn highlight_blend(doc: &Document, x: i32, y: i32) -> D2D1_PRIMITIVE_BLEND {
    const RADIUS: i32 = 12;
    let image = &doc.base_image;
    let mut dark = 0;
    let mut light = 0;
    let mut samples = 0;
    let rows = (y - RADIUS + 1).max(0)..(y + RADIUS).min(image.height as i32);
    let columns = (x - RADIUS).max(0)..(x + RADIUS).min(image.width as i32);
    for (row, sy) in rows.step_by(3).enumerate() {
        let start = columns.start + (row % 3) as i32;
        for sx in (start..columns.end).step_by(3) {
            // Never let hidden pixels influence the exported stroke.
            if doc.redactions.iter().any(|r| {
                (r.rect.left..r.rect.right).contains(&sx)
                    && (r.rect.top..r.rect.bottom).contains(&sy)
            }) {
                continue;
            }
            let i = (sy as usize * image.width as usize + sx as usize) * 4;
            let rgb = &image.bytes[i..i + 3];
            let luma = color_luminance(ColorRgba8::new(rgb[0], rgb[1], rgb[2], 255));
            dark += i32::from(luma < 80.0);
            light += i32::from(luma > 175.0);
            samples += 1;
        }
    }
    if dark * 2 > samples {
        D2D1_PRIMITIVE_BLEND_MAX
    } else if light * 2 > samples {
        D2D1_PRIMITIVE_BLEND_MIN
    } else {
        // On midtones both min and max can leave the background unchanged.
        D2D1_PRIMITIVE_BLEND_SOURCE_OVER
    }
}

fn draw_highlight_regions(
    dc: &ID2D1DeviceContext,
    doc: &Document,
    bounds: RectF,
    width: f32,
    color: ColorRgba8,
    mut draw: impl FnMut(&ID2D1Brush, D2D1_PRIMITIVE_BLEND),
) -> Result<(), CoreError> {
    const TILE: u32 = 8;
    let radius = width * 0.5;
    let left = (bounds.left - radius) as u32 / TILE;
    let top = (bounds.top - radius) as u32 / TILE;
    let right = ((bounds.right + radius).ceil() as u32)
        .min(doc.base_image.width)
        .div_ceil(TILE);
    let bottom = ((bounds.bottom + radius).ceil() as u32)
        .min(doc.base_image.height)
        .div_ceil(TILE);
    if left >= right || top >= bottom {
        return Ok(());
    }
    let center = |tile: u32| (tile * TILE + TILE / 2) as i32;
    let mut blends = Vec::with_capacity((right - left) as usize * (bottom - top) as usize);
    for y in top..bottom {
        for x in left..right {
            blends.push(highlight_blend(doc, center(x), center(y)));
        }
    }
    if blends.iter().all(|&b| b == blends[0]) {
        let brush = make_brush(dc, color)?;
        draw(&brush, blends[0]);
        return Ok(());
    }

    // Anchor a small mask per blend in document space. This bounds the number of
    // geometry draws even when a long stroke crosses many different backgrounds.
    let transform = Matrix3x2 {
        M11: TILE as f32,
        M22: TILE as f32,
        M31: (left * TILE) as f32,
        M32: (top * TILE) as f32,
        ..Default::default()
    };
    for blend in [
        D2D1_PRIMITIVE_BLEND_MAX,
        D2D1_PRIMITIVE_BLEND_MIN,
        D2D1_PRIMITIVE_BLEND_SOURCE_OVER,
    ] {
        if !blends.contains(&blend) {
            continue;
        }
        let mask: Vec<u8> = blends
            .iter()
            .flat_map(|&b| {
                if b == blend {
                    [color.b, color.g, color.r, 255]
                } else {
                    [0; 4]
                }
            })
            .collect();
        let bitmap = create_bgra_bitmap(dc, right - left, bottom - top, &mask)?;
        unsafe {
            let brush = dc
                .CreateBitmapBrush(
                    &bitmap,
                    Some(&D2D1_BITMAP_BRUSH_PROPERTIES1::default()),
                    None,
                )
                .map_err(|e| {
                    CoreError::DeviceLost(format!("CreateBitmapBrush highlighter: {e:?}"))
                })?;
            brush.SetTransform(&transform);
            brush.SetOpacity(f32::from(color.a) / 255.0);
            draw(&brush, blend);
        }
    }
    Ok(())
}

fn keyline_color(c: ColorRgba8) -> ColorRgba8 {
    if color_luminance(c) > 185.0 {
        ColorRgba8::new(12, 16, 24, 122)
    } else {
        ColorRgba8::new(10, 12, 18, 96)
    }
}

fn stroke_shadow_layers(stroke_px: f32) -> [(f32, f32, u8); 3] {
    let s = (0.78 + stroke_px * 0.08).clamp(0.82, 1.35);
    [
        (2.6 * s, 3.8 * s, 14),
        (1.6 * s, 2.1 * s, 28),
        (0.8 * s, 0.9 * s, 44),
    ]
}

fn keyline_extra_width(stroke_px: f32) -> f32 {
    (0.95 + stroke_px * 0.07).clamp(1.0, 1.6)
}

fn build_smooth_polyline(
    factory: &ID2D1Factory,
    points: &[PointF],
) -> Result<ID2D1PathGeometry, CoreError> {
    let geom: ID2D1PathGeometry = unsafe {
        factory
            .CreatePathGeometry()
            .map_err(|e| CoreError::DeviceLost(format!("CreatePathGeometry polyline: {e:?}")))?
    };
    let sink = unsafe {
        geom.Open()
            .map_err(|e| CoreError::DeviceLost(format!("PathGeometry Open: {e:?}")))?
    };
    unsafe {
        sink.BeginFigure(
            D2D_POINT_2F {
                x: points[0].x,
                y: points[0].y,
            },
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        if points.len() == 2 {
            sink.AddLine(D2D_POINT_2F {
                x: points[1].x,
                y: points[1].y,
            });
        } else {
            let first_mid = D2D_POINT_2F {
                x: (points[0].x + points[1].x) * 0.5,
                y: (points[0].y + points[1].y) * 0.5,
            };
            sink.AddLine(first_mid);
            for i in 1..(points.len() - 1) {
                let mid = D2D_POINT_2F {
                    x: (points[i].x + points[i + 1].x) * 0.5,
                    y: (points[i].y + points[i + 1].y) * 0.5,
                };
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
                    point1: D2D_POINT_2F {
                        x: points[i].x,
                        y: points[i].y,
                    },
                    point2: mid,
                });
            }
            let last = points[points.len() - 1];
            sink.AddLine(D2D_POINT_2F {
                x: last.x,
                y: last.y,
            });
        }
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| CoreError::DeviceLost(format!("PathGeometry Close: {e:?}")))?;
    }
    Ok(geom)
}

#[allow(clippy::too_many_arguments)]
fn draw_shape(
    dc: &ID2D1DeviceContext,
    kind: ShapeKind,
    bounds: RectF,
    stroke_px: f32,
    fill: Option<ColorRgba8>,
    color: ColorRgba8,
    round_stroke: &ID2D1StrokeStyle,
    miter_stroke: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
    let w = stroke_px.max(1.0);
    let key_extra = keyline_extra_width(w);
    let key_brush = make_brush(dc, keyline_color(color))?;
    let stroke_brush = make_brush(dc, color)?;
    let fill_brush = fill.map(|c| make_brush(dc, c)).transpose()?;
    let l = bounds.left.min(bounds.right);
    let r = bounds.left.max(bounds.right);
    let t = bounds.top.min(bounds.bottom);
    let b = bounds.top.max(bounds.bottom);

    match kind {
        ShapeKind::Rect => {
            let rect = D2D_RECT_F {
                left: l,
                top: t,
                right: r,
                bottom: b,
            };
            for (dy, extra_w, alpha) in stroke_shadow_layers(w) {
                let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
                with_doc_offset(dc, 0.0, dy, || {
                    unsafe {
                        dc.DrawRectangle(&rect, &shadow_brush, w + extra_w, miter_stroke);
                    }
                    Ok(())
                })?;
            }
            unsafe {
                if let Some(ref fb) = fill_brush {
                    dc.FillRectangle(&rect, fb);
                }
                dc.DrawRectangle(&rect, &key_brush, w + key_extra, miter_stroke);
                dc.DrawRectangle(&rect, &stroke_brush, w, miter_stroke);
            }
        }
        ShapeKind::Ellipse => {
            let ellipse = D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: (l + r) * 0.5,
                    y: (t + b) * 0.5,
                },
                radiusX: ((r - l) * 0.5).max(1.0),
                radiusY: ((b - t) * 0.5).max(1.0),
            };
            for (dy, extra_w, alpha) in stroke_shadow_layers(w) {
                let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
                with_doc_offset(dc, 0.0, dy, || {
                    unsafe {
                        dc.DrawEllipse(&ellipse, &shadow_brush, w + extra_w, round_stroke);
                    }
                    Ok(())
                })?;
            }
            unsafe {
                if let Some(ref fb) = fill_brush {
                    dc.FillEllipse(&ellipse, fb);
                }
                dc.DrawEllipse(&ellipse, &key_brush, w + key_extra, round_stroke);
                dc.DrawEllipse(&ellipse, &stroke_brush, w, round_stroke);
            }
        }
        ShapeKind::Line => {
            let p1 = D2D_POINT_2F {
                x: bounds.left,
                y: bounds.top,
            };
            let p2 = D2D_POINT_2F {
                x: bounds.right,
                y: bounds.bottom,
            };
            for (dy, extra_w, alpha) in stroke_shadow_layers(w) {
                let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
                with_doc_offset(dc, 0.0, dy, || {
                    unsafe {
                        dc.DrawLine(p1, p2, &shadow_brush, w + extra_w, round_stroke);
                    }
                    Ok(())
                })?;
            }
            unsafe {
                dc.DrawLine(p1, p2, &key_brush, w + key_extra, round_stroke);
                dc.DrawLine(p1, p2, &stroke_brush, w, round_stroke);
            }
        }
    }
    Ok(())
}

fn build_arrow_geometry(
    factory: &ID2D1Factory,
    start: PointF,
    end: PointF,
    w: f32,
    expand_px: f32,
) -> Result<ID2D1PathGeometry, CoreError> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let ux = dx / len;
    let uy = dy / len;
    let nx = -uy;
    let ny = ux;

    let head_len = (6.0 + w * 2.5).clamp(8.5, 30.0).min(len * 0.68);
    let neck_back = (head_len * 0.76).min(len * 0.60);

    let tail_half_w = (w * 0.36).max(0.45) + expand_px;
    let neck_half_w = (w * 0.52).max(0.60) + expand_px;
    let head_half_w = (head_len * 0.44).max(w * 1.45) + expand_px * 1.15;

    let neck_dist = (neck_back - expand_px * 0.35).max(0.0);
    let wing_dist = head_len + expand_px * 0.75;

    let pt = |x: f32, y: f32| D2D_POINT_2F { x, y };
    let tail_a = pt(start.x + nx * tail_half_w, start.y + ny * tail_half_w);
    let tail_b = pt(start.x - nx * tail_half_w, start.y - ny * tail_half_w);

    let neck_cx = end.x - ux * neck_dist;
    let neck_cy = end.y - uy * neck_dist;
    let neck_a = pt(neck_cx + nx * neck_half_w, neck_cy + ny * neck_half_w);
    let neck_b = pt(neck_cx - nx * neck_half_w, neck_cy - ny * neck_half_w);

    let wing_cx = end.x - ux * wing_dist;
    let wing_cy = end.y - uy * wing_dist;
    let wing_a = pt(wing_cx + nx * head_half_w, wing_cy + ny * head_half_w);
    let wing_b = pt(wing_cx - nx * head_half_w, wing_cy - ny * head_half_w);

    let tip = pt(
        end.x + ux * (expand_px * 1.3),
        end.y + uy * (expand_px * 1.3),
    );

    let geom: ID2D1PathGeometry = unsafe {
        factory
            .CreatePathGeometry()
            .map_err(|e| CoreError::DeviceLost(format!("CreatePathGeometry arrow: {e:?}")))?
    };
    let sink = unsafe {
        geom.Open()
            .map_err(|e| CoreError::DeviceLost(format!("Arrow Open: {e:?}")))?
    };
    unsafe {
        sink.BeginFigure(tail_a, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLines(&[neck_a, wing_a, tip, wing_b, neck_b, tail_b]);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: tail_a,
            size: D2D_SIZE_F {
                width: tail_half_w,
                height: tail_half_w,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: D2D1_ARC_SIZE_SMALL,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| CoreError::DeviceLost(format!("Arrow Close: {e:?}")))?;
    }
    Ok(geom)
}

fn draw_arrow(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory,
    start: PointF,
    end: PointF,
    stroke_px: f32,
    color: ColorRgba8,
    miter_stroke: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return Ok(());
    }

    let w = stroke_px.max(1.0);
    let s = (0.78 + w * 0.08).clamp(0.82, 1.35);
    for (dy_off, expand_px, alpha) in [
        (2.6 * s, 1.9 * s, 14),
        (1.6 * s, 1.0 * s, 28),
        (0.8 * s, 0.4 * s, 44),
    ] {
        let shadow_geom = build_arrow_geometry(factory, start, end, w, expand_px)?;
        let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
        with_doc_offset(dc, 0.0, dy_off, || {
            unsafe {
                dc.FillGeometry(&shadow_geom, &shadow_brush, None);
            }
            Ok(())
        })?;
    }

    let main_geom = build_arrow_geometry(factory, start, end, w, 0.0)?;
    let key_brush = make_brush(dc, keyline_color(color))?;
    let main_brush = make_brush(dc, color)?;
    unsafe {
        dc.DrawGeometry(&main_geom, &key_brush, keyline_extra_width(w), miter_stroke);
        dc.FillGeometry(&main_geom, &main_brush, None);
    }
    Ok(())
}

fn draw_step_badge(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    center: PointF,
    radius_px: f32,
    color: ColorRgba8,
    step: u32,
) -> Result<(), CoreError> {
    let r = radius_px.max(9.0);
    let rim_brush = make_brush(dc, ColorRgba8::new(8, 10, 16, 110))?;
    let fill_brush = make_brush(dc, color)?;
    let border_brush = make_brush(dc, ColorRgba8::new(255, 255, 255, 248))?;
    let border_w = (r * 0.14).clamp(1.5, 2.25);

    let bright_bg = color_luminance(color) > 175.0;
    let text_color = if bright_bg {
        ColorRgba8::new(15, 23, 42, 255)
    } else {
        ColorRgba8::new(255, 255, 255, 255)
    };
    let text_brush = make_brush(dc, text_color)?;
    let text_shadow_brush = (!bright_bg)
        .then(|| make_brush(dc, ColorRgba8::new(0, 0, 0, 90)))
        .transpose()?;

    for (dy, dr, alpha) in [(3.0, 3.2, 18), (1.8, 1.8, 38), (0.9, 0.7, 62)] {
        let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
        let shadow_ellipse = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: center.x,
                y: center.y + dy,
            },
            radiusX: r + dr,
            radiusY: r + dr,
        };
        unsafe {
            dc.FillEllipse(&shadow_ellipse, &shadow_brush);
        }
    }

    let rim_ellipse = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: center.x,
            y: center.y,
        },
        radiusX: r + 1.0,
        radiusY: r + 1.0,
    };
    let ellipse = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: center.x,
            y: center.y,
        },
        radiusX: r,
        radiusY: r,
    };

    let format: IDWriteTextFormat = unsafe {
        dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                (r * 1.05).max(9.5),
                w!("es-ES"),
            )
            .map_err(|e| CoreError::DeviceLost(format!("StepBadge CreateTextFormat: {e:?}")))?
    };
    let label = HSTRING::from(step.to_string());
    let layout: IDWriteTextLayout = unsafe {
        let l = dwrite
            .CreateTextLayout(label.as_wide(), &format, r * 2.0, r * 2.0)
            .map_err(|e| CoreError::DeviceLost(format!("StepBadge CreateTextLayout: {e:?}")))?;
        let _ = l.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        l
    };

    unsafe {
        dc.FillEllipse(&rim_ellipse, &rim_brush);
        dc.FillEllipse(&ellipse, &fill_brush);
        dc.DrawEllipse(&ellipse, &border_brush, border_w, None);
        if let Some(ref ts_brush) = text_shadow_brush {
            dc.DrawTextLayout(
                D2D_POINT_2F {
                    x: center.x - r,
                    y: center.y - r + 0.75,
                },
                &layout,
                ts_brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
        dc.DrawTextLayout(
            D2D_POINT_2F {
                x: center.x - r,
                y: center.y - r,
            },
            &layout,
            &text_brush,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
        );
    }
    Ok(())
}

pub fn draw_text_backdrop(
    dc: &ID2D1DeviceContext,
    box_rect: D2D_RECT_F,
    bg: TextBgStyle,
    editing_hint: bool,
) -> Result<(), CoreError> {
    let corner_r = TEXT_CORNER_RADIUS;
    let draw_box_shadow_and_hairline = |dc: &ID2D1DeviceContext| -> Result<(), CoreError> {
        for (pad, dy, alpha) in [(4.5f32, 3.0f32, 16u8), (2.5, 1.8, 34), (1.0, 0.8, 54)] {
            let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
            let sr = D2D_RECT_F {
                left: box_rect.left - pad,
                top: box_rect.top - pad * 0.3 + dy,
                right: box_rect.right + pad,
                bottom: box_rect.bottom + pad * 0.7 + dy,
            };
            unsafe {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: sr,
                        radiusX: corner_r + pad * 0.45,
                        radiusY: corner_r + pad * 0.45,
                    },
                    &shadow_brush,
                );
            }
        }
        let hairline = make_brush(dc, ColorRgba8::new(0, 0, 0, 115))?;
        let hr = D2D_RECT_F {
            left: box_rect.left - 0.5,
            top: box_rect.top - 0.5,
            right: box_rect.right + 0.5,
            bottom: box_rect.bottom + 0.5,
        };
        unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: hr,
                    radiusX: corner_r + 0.5,
                    radiusY: corner_r + 0.5,
                },
                &hairline,
                1.0,
                None,
            );
        }
        Ok(())
    };

    match bg {
        TextBgStyle::None => {
            if editing_hint {
                let veil = make_brush(dc, ColorRgba8::new(15, 18, 25, 48))?;
                let rr = D2D1_ROUNDED_RECT {
                    rect: box_rect,
                    radiusX: corner_r,
                    radiusY: corner_r,
                };
                unsafe {
                    dc.FillRoundedRectangle(&rr, &veil);
                }
            }
        }
        TextBgStyle::Translucent(bg_c) => {
            let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, 28))?;
            let sr = D2D_RECT_F {
                left: box_rect.left - 1.5,
                top: box_rect.top + 1.0,
                right: box_rect.right + 1.5,
                bottom: box_rect.bottom + 2.5,
            };
            let fill = make_brush(dc, bg_c)?;
            let rim = make_brush(dc, ColorRgba8::new(255, 255, 255, 42))?;
            let rr = D2D1_ROUNDED_RECT {
                rect: box_rect,
                radiusX: corner_r,
                radiusY: corner_r,
            };
            unsafe {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: sr,
                        radiusX: corner_r + 1.0,
                        radiusY: corner_r + 1.0,
                    },
                    &shadow_brush,
                );
                dc.FillRoundedRectangle(&rr, &fill);
                dc.DrawRoundedRectangle(&rr, &rim, 1.0, None);
            }
        }
        TextBgStyle::Pill(c) => {
            draw_box_shadow_and_hairline(dc)?;
            let bg_brush = make_brush(dc, c)?;
            let inner_rim = make_brush(dc, ColorRgba8::new(255, 255, 255, 58))?;
            let rr = D2D1_ROUNDED_RECT {
                rect: box_rect,
                radiusX: corner_r,
                radiusY: corner_r,
            };
            unsafe {
                dc.FillRoundedRectangle(&rr, &bg_brush);
                dc.DrawRoundedRectangle(&rr, &inner_rim, 1.0, None);
            }
        }
        TextBgStyle::Outline(c) => {
            draw_box_shadow_and_hairline(dc)?;
            let fill = make_brush(dc, ColorRgba8::new(16, 18, 24, 242))?;
            let border = make_brush(dc, c)?;
            let rr = D2D1_ROUNDED_RECT {
                rect: box_rect,
                radiusX: corner_r,
                radiusY: corner_r,
            };
            unsafe {
                dc.FillRoundedRectangle(&rr, &fill);
                dc.DrawRoundedRectangle(&rr, &border, 1.75, None);
            }
        }
    }
    Ok(())
}

pub fn draw_text_layout_with_shadow(
    dc: &ID2D1DeviceContext,
    layout: &IDWriteTextLayout,
    origin: D2D_POINT_2F,
    color: ColorRgba8,
    bg: TextBgStyle,
) -> Result<(), CoreError> {
    match bg {
        TextBgStyle::None => {
            if color_luminance(color) > 190.0 {
                let outline_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, 95))?;
                for (dx, dy) in [(-0.7f32, 0.0f32), (0.7, 0.0), (0.0, -0.7)] {
                    unsafe {
                        dc.DrawTextLayout(
                            D2D_POINT_2F {
                                x: origin.x + dx,
                                y: origin.y + dy,
                            },
                            layout,
                            &outline_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }
            for (dy, alpha) in [(1.5f32, 55u8), (0.8, 125)] {
                let ts_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, alpha))?;
                unsafe {
                    dc.DrawTextLayout(
                        D2D_POINT_2F {
                            x: origin.x,
                            y: origin.y + dy,
                        },
                        layout,
                        &ts_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            }
        }
        TextBgStyle::Translucent(_) | TextBgStyle::Pill(_) | TextBgStyle::Outline(_) => {
            let ts_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, 95))?;
            unsafe {
                dc.DrawTextLayout(
                    D2D_POINT_2F {
                        x: origin.x,
                        y: origin.y + 0.75,
                    },
                    layout,
                    &ts_brush,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
        }
    }

    let text_brush = make_brush(dc, color)?;
    unsafe {
        dc.DrawTextLayout(
            origin,
            layout,
            &text_brush,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
        );
    }
    Ok(())
}

fn draw_text_annotation(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    rect: RectF,
    content: &str,
    font_size_px: f32,
    color: ColorRgba8,
    bg: TextBgStyle,
) -> Result<(), CoreError> {
    if content.is_empty() {
        return Ok(());
    }
    let wrap_w = (rect.width() - TEXT_PAD_X * 2.0).max(24.0);
    let (layout, metrics) = measure_text_layout(dwrite, content, font_size_px, Some(wrap_w))?;
    let box_rect = D2D_RECT_F {
        left: rect.left,
        top: rect.top,
        right: rect.left + metrics.width.max(20.0) + TEXT_PAD_X * 2.0,
        bottom: rect.top + metrics.height.max(font_size_px) + TEXT_PAD_Y * 2.0,
    };

    draw_text_backdrop(dc, box_rect, bg, false)?;
    let origin = D2D_POINT_2F {
        x: rect.left + TEXT_PAD_X,
        y: rect.top + TEXT_PAD_Y,
    };
    draw_text_layout_with_shadow(dc, &layout, origin, color, bg)
}

fn make_brush(dc: &ID2D1DeviceContext, c: ColorRgba8) -> Result<ID2D1SolidColorBrush, CoreError> {
    let rt: ID2D1RenderTarget = dc
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1RenderTarget: {e:?}")))?;
    let color = D2D1_COLOR_F {
        r: f32::from(c.r) / 255.0,
        g: f32::from(c.g) / 255.0,
        b: f32::from(c.b) / 255.0,
        a: f32::from(c.a) / 255.0,
    };
    unsafe {
        rt.CreateSolidColorBrush(&color, None)
            .map_err(|e| CoreError::DeviceLost(format!("CreateSolidColorBrush: {e:?}")))
    }
}
