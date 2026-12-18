use std::f32::consts::PI;

use snip_core::document::{
    Annotation, ColorRgba8, Document, PointF, RectF, ShapeKind, TextBgStyle,
};
use snip_core::ports::CoreError;
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry, ID2D1RenderTarget,
    ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_FLAT,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
    D2D1_ELLIPSE, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES,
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

    let bgra = buf.to_bgra_opaque();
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
            D2D_SIZE_U {
                width: buf.width.max(1),
                height: buf.height.max(1),
            },
            Some(bgra.as_ptr().cast()),
            buf.width.max(1) * 4,
            &props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap base scene failed: {e:?}")))
    }
}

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
                    let brush = make_brush(dc, c)?;
                    draw_polyline(
                        dc,
                        &factory,
                        points,
                        &brush,
                        stroke_px.max(6.0),
                        &round_stroke,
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
                    let brush = make_brush(dc, *color)?;
                    draw_polyline(
                        dc,
                        &factory,
                        points,
                        &brush,
                        stroke_px.max(1.5),
                        &round_stroke,
                    )?;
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
                draw_shape(dc, *kind, *bounds, *stroke_px, *fill, *color, &round_stroke)?;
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
                    &round_stroke,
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

fn draw_polyline(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory,
    points: &[PointF],
    brush: &ID2D1SolidColorBrush,
    stroke_px: f32,
    stroke_style: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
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
        let rest: Vec<D2D_POINT_2F> = points[1..]
            .iter()
            .map(|p| D2D_POINT_2F { x: p.x, y: p.y })
            .collect();
        sink.AddLines(&rest);
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()
            .map_err(|e| CoreError::DeviceLost(format!("PathGeometry Close: {e:?}")))?;
        dc.DrawGeometry(&geom, brush, stroke_px, stroke_style);
    }
    Ok(())
}

fn draw_shape(
    dc: &ID2D1DeviceContext,
    kind: ShapeKind,
    bounds: RectF,
    stroke_px: f32,
    fill: Option<ColorRgba8>,
    color: ColorRgba8,
    stroke_style: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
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
            unsafe {
                if let Some(ref fb) = fill_brush {
                    dc.FillRectangle(&rect, fb);
                }
                dc.DrawRectangle(&rect, &stroke_brush, stroke_px.max(1.5), stroke_style);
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
            unsafe {
                if let Some(ref fb) = fill_brush {
                    dc.FillEllipse(&ellipse, fb);
                }
                dc.DrawEllipse(&ellipse, &stroke_brush, stroke_px.max(1.5), stroke_style);
            }
        }
        ShapeKind::Line => unsafe {
            dc.DrawLine(
                D2D_POINT_2F {
                    x: bounds.left,
                    y: bounds.top,
                },
                D2D_POINT_2F {
                    x: bounds.right,
                    y: bounds.bottom,
                },
                &stroke_brush,
                stroke_px.max(1.5),
                stroke_style,
            );
        },
    }
    Ok(())
}

fn draw_arrow(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory,
    start: PointF,
    end: PointF,
    stroke_px: f32,
    color: ColorRgba8,
    stroke_style: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1.0 {
        return Ok(());
    }

    let brush = make_brush(dc, color)?;
    let head_len = (stroke_px * 3.8).clamp(11.0, 26.0).min(len * 0.65);
    let angle = dy.atan2(dx);
    let wing = 26.0 * (PI / 180.0);

    let shaft_end = D2D_POINT_2F {
        x: end.x - (head_len * 0.55) * angle.cos(),
        y: end.y - (head_len * 0.55) * angle.sin(),
    };
    let left_pt = D2D_POINT_2F {
        x: end.x - head_len * (angle - wing).cos(),
        y: end.y - head_len * (angle - wing).sin(),
    };
    let right_pt = D2D_POINT_2F {
        x: end.x - head_len * (angle + wing).cos(),
        y: end.y - head_len * (angle + wing).sin(),
    };

    let head_geom: ID2D1PathGeometry = unsafe {
        factory
            .CreatePathGeometry()
            .map_err(|e| CoreError::DeviceLost(format!("CreatePathGeometry arrow: {e:?}")))?
    };
    let sink = unsafe {
        head_geom
            .Open()
            .map_err(|e| CoreError::DeviceLost(format!("Arrow Open: {e:?}")))?
    };
    unsafe {
        sink.BeginFigure(
            D2D_POINT_2F { x: end.x, y: end.y },
            D2D1_FIGURE_BEGIN_FILLED,
        );
        sink.AddLines(&[left_pt, right_pt]);
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| CoreError::DeviceLost(format!("Arrow Close: {e:?}")))?;

        dc.DrawLine(
            D2D_POINT_2F {
                x: start.x,
                y: start.y,
            },
            shaft_end,
            &brush,
            stroke_px.max(1.5),
            stroke_style,
        );
        dc.FillGeometry(&head_geom, &brush, None);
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
    let r = radius_px.max(11.0);
    let shadow_brush = make_brush(dc, ColorRgba8::new(0, 0, 0, 72))?;
    let fill_brush = make_brush(dc, color)?;
    let border_brush = make_brush(dc, ColorRgba8::new(255, 255, 255, 245))?;
    let text_brush = make_brush(dc, ColorRgba8::new(255, 255, 255, 255))?;

    let shadow_ellipse = D2D1_ELLIPSE {
        point: D2D_POINT_2F {
            x: center.x,
            y: center.y + 2.0,
        },
        radiusX: r + 1.5,
        radiusY: r + 1.5,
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
                (r * 1.05).max(11.0),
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
        dc.FillEllipse(&shadow_ellipse, &shadow_brush);
        dc.FillEllipse(&ellipse, &fill_brush);
        dc.DrawEllipse(&ellipse, &border_brush, 2.0, None);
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
    let layout = build_text_layout(
        dwrite,
        content,
        font_size_px,
        rect.width().max(80.0),
        rect.height().max(font_size_px * 1.6),
    )?;
    let mut metrics = DWRITE_TEXT_METRICS::default();
    unsafe {
        layout
            .GetMetrics(&mut metrics)
            .map_err(|e| CoreError::DeviceLost(format!("GetMetrics text: {e:?}")))?;
    }
    let pad_x = 10.0f32;
    let pad_y = 5.0f32;
    let box_rect = D2D_RECT_F {
        left: rect.left,
        top: rect.top,
        right: rect.left + metrics.width.max(20.0) + pad_x * 2.0,
        bottom: rect.top + metrics.height.max(font_size_px) + pad_y * 2.0,
    };

    match bg {
        TextBgStyle::None => {}
        TextBgStyle::Pill(c) => {
            let bg_brush = make_brush(dc, c)?;
            unsafe {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: box_rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &bg_brush,
                );
            }
        }
        TextBgStyle::Outline(c) => {
            let fill = make_brush(dc, ColorRgba8::new(20, 21, 24, 232))?;
            let border = make_brush(dc, c)?;
            unsafe {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: box_rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &fill,
                );
                dc.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: box_rect,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &border,
                    1.5,
                    None,
                );
            }
        }
    }

    let text_brush = make_brush(dc, color)?;
    unsafe {
        dc.DrawTextLayout(
            D2D_POINT_2F {
                x: rect.left + pad_x,
                y: rect.top + pad_y,
            },
            &layout,
            &text_brush,
            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
        );
    }
    Ok(())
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
