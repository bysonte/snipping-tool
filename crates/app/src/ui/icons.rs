use snip_core::ports::CoreError;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_SOLID, D2D1_ELLIPSE, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiIcon {
    Select,
    Arrow,
    Rect,
    Ellipse,
    Line,
    Freehand,
    Highlighter,
    Text,
    StepBadge,
    Redaction,
    Crop,
    Undo,
    Redo,
    Copy,
    Path,
    Drag,
    Confirm,
    Shield,
    Check,
    Close,
    Trash,
    Folder,
    Edit,
    Refresh,
    Monitor,
    Window,
    WindowBorders,
    Timer,
    ClearCrop,
}

fn round_stroke(factory: &ID2D1Factory) -> Result<ID2D1StrokeStyle, CoreError> {
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_FLAT,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 4.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, None)
            .map_err(|e| CoreError::DeviceLost(format!("CreateStrokeStyle icon: {e:?}")))
    }
}

fn draw_poly(
    dc: &ID2D1DeviceContext,
    factory: &ID2D1Factory,
    pts: &[(f32, f32)],
    closed: bool,
    brush: &ID2D1SolidColorBrush,
    stroke_w: f32,
    style: &ID2D1StrokeStyle,
) -> Result<(), CoreError> {
    if pts.len() < 2 {
        return Ok(());
    }
    let geom: ID2D1PathGeometry = unsafe {
        factory
            .CreatePathGeometry()
            .map_err(|e| CoreError::DeviceLost(format!("icon CreatePathGeometry: {e:?}")))?
    };
    let sink = unsafe {
        geom.Open()
            .map_err(|e| CoreError::DeviceLost(format!("icon Open: {e:?}")))?
    };
    unsafe {
        sink.BeginFigure(
            D2D_POINT_2F {
                x: pts[0].0,
                y: pts[0].1,
            },
            D2D1_FIGURE_BEGIN_HOLLOW,
        );
        let rest: Vec<D2D_POINT_2F> = pts[1..]
            .iter()
            .map(|&(x, y)| D2D_POINT_2F { x, y })
            .collect();
        sink.AddLines(&rest);
        sink.EndFigure(if closed {
            D2D1_FIGURE_END_CLOSED
        } else {
            D2D1_FIGURE_END_OPEN
        });
        sink.Close()
            .map_err(|e| CoreError::DeviceLost(format!("icon Close: {e:?}")))?;
        dc.DrawGeometry(&geom, brush, stroke_w, style);
    }
    Ok(())
}

pub fn draw_icon(
    dc: &ID2D1DeviceContext,
    icon: UiIcon,
    cx: f32,
    cy: f32,
    size: f32,
    brush: &ID2D1SolidColorBrush,
) -> Result<(), CoreError> {
    let factory: ID2D1Factory = unsafe {
        dc.GetFactory()
            .map_err(|e| CoreError::DeviceLost(format!("icon GetFactory: {e:?}")))?
    };
    let style = round_stroke(&factory)?;
    let s = size / 16.0;
    let sw = (1.5 * s).max(1.2);
    let ox = cx - 8.0 * s;
    let oy = cy - 8.0 * s;
    let pt = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let p2f = |x: f32, y: f32| D2D_POINT_2F {
        x: ox + x * s,
        y: oy + y * s,
    };

    let line = |x1: f32, y1: f32, x2: f32, y2: f32, w: f32| unsafe {
        dc.DrawLine(p2f(x1, y1), p2f(x2, y2), brush, w, &style);
    };

    match icon {
        UiIcon::Select => {
            let pts = [
                pt(4.0, 2.5),
                pt(4.0, 12.8),
                pt(6.9, 10.1),
                pt(9.3, 13.8),
                pt(10.8, 13.0),
                pt(8.5, 9.3),
                pt(12.2, 9.0),
            ];
            draw_poly(dc, &factory, &pts, true, brush, sw, &style)?;
        }
        UiIcon::Arrow => {
            line(3.5, 12.5, 12.5, 3.5, sw);
            draw_poly(
                dc,
                &factory,
                &[pt(6.8, 3.5), pt(12.5, 3.5), pt(12.5, 9.2)],
                false,
                brush,
                sw,
                &style,
            )?;
        }
        UiIcon::Rect => unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.8 * s,
                        top: oy + 3.4 * s,
                        right: ox + 13.2 * s,
                        bottom: oy + 12.6 * s,
                    },
                    radiusX: 1.8 * s,
                    radiusY: 1.8 * s,
                },
                brush,
                sw,
                &style,
            );
        },
        UiIcon::Ellipse => unsafe {
            dc.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.3 * s,
                    radiusY: 5.3 * s,
                },
                brush,
                sw,
                &style,
            );
        },
        UiIcon::Line => {
            line(3.2, 12.8, 12.8, 3.2, sw);
        }
        UiIcon::Freehand => {
            let geom: ID2D1PathGeometry = unsafe {
                factory
                    .CreatePathGeometry()
                    .map_err(|e| CoreError::DeviceLost(format!("freehand geom: {e:?}")))?
            };
            let sink = unsafe {
                geom.Open()
                    .map_err(|e| CoreError::DeviceLost(format!("freehand open: {e:?}")))?
            };
            unsafe {
                sink.BeginFigure(p2f(2.8, 11.5), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: p2f(5.0, 3.5),
                    point2: p2f(10.5, 13.0),
                    point3: p2f(13.2, 4.5),
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()
                    .map_err(|e| CoreError::DeviceLost(format!("freehand close: {e:?}")))?;
                dc.DrawGeometry(&geom, brush, sw, &style);
            }
        }
        UiIcon::Highlighter => {
            draw_poly(
                dc,
                &factory,
                &[pt(9.8, 2.8), pt(13.2, 6.2), pt(7.2, 12.2), pt(3.8, 8.8)],
                true,
                brush,
                sw,
                &style,
            )?;
            line(2.8, 13.2, 6.6, 13.2, sw * 1.2);
        }
        UiIcon::Text => {
            line(3.8, 3.6, 12.2, 3.6, sw * 1.05);
            line(8.0, 3.6, 8.0, 12.8, sw * 1.05);
            line(6.2, 12.8, 9.8, 12.8, sw);
        }
        UiIcon::StepBadge => unsafe {
            dc.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.5 * s,
                    radiusY: 5.5 * s,
                },
                brush,
                sw,
                &style,
            );
            line(6.8, 6.2, 8.1, 5.2, sw);
            line(8.1, 5.2, 8.1, 10.8, sw);
            line(6.6, 10.8, 9.6, 10.8, sw);
        },
        UiIcon::Redaction => unsafe {
            let rects = [(3.2, 3.2, 7.2, 7.2), (8.8, 8.8, 12.8, 12.8)];
            for (l, t, r, b) in rects {
                dc.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: ox + l * s,
                            top: oy + t * s,
                            right: ox + r * s,
                            bottom: oy + b * s,
                        },
                        radiusX: 1.0 * s,
                        radiusY: 1.0 * s,
                    },
                    brush,
                );
            }
            for (l, t, r, b) in [(8.8, 3.2, 12.8, 7.2), (3.2, 8.8, 7.2, 12.8)] {
                dc.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: ox + l * s,
                            top: oy + t * s,
                            right: ox + r * s,
                            bottom: oy + b * s,
                        },
                        radiusX: 1.0 * s,
                        radiusY: 1.0 * s,
                    },
                    brush,
                    sw * 0.85,
                    &style,
                );
            }
        },
        UiIcon::Crop => {
            draw_poly(
                dc,
                &factory,
                &[pt(4.8, 2.4), pt(4.8, 11.2), pt(13.6, 11.2)],
                false,
                brush,
                sw,
                &style,
            )?;
            draw_poly(
                dc,
                &factory,
                &[pt(2.4, 4.8), pt(11.2, 4.8), pt(11.2, 13.6)],
                false,
                brush,
                sw,
                &style,
            )?;
        }
        UiIcon::Undo => {
            draw_poly(
                dc,
                &factory,
                &[pt(6.2, 4.0), pt(3.2, 6.8), pt(6.2, 9.6)],
                false,
                brush,
                sw,
                &style,
            )?;
            let geom: ID2D1PathGeometry = unsafe {
                factory
                    .CreatePathGeometry()
                    .map_err(|e| CoreError::DeviceLost(format!("undo geom: {e:?}")))?
            };
            let sink = unsafe {
                geom.Open()
                    .map_err(|e| CoreError::DeviceLost(format!("undo open: {e:?}")))?
            };
            unsafe {
                sink.BeginFigure(p2f(3.6, 6.8), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p2f(9.6, 6.8));
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p2f(9.6, 12.4),
                    size: D2D_SIZE_F {
                        width: 2.8 * s,
                        height: 2.8 * s,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(p2f(6.5, 12.4));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()
                    .map_err(|e| CoreError::DeviceLost(format!("undo close: {e:?}")))?;
                dc.DrawGeometry(&geom, brush, sw, &style);
            }
        }
        UiIcon::Redo => {
            draw_poly(
                dc,
                &factory,
                &[pt(9.8, 4.0), pt(12.8, 6.8), pt(9.8, 9.6)],
                false,
                brush,
                sw,
                &style,
            )?;
            let geom: ID2D1PathGeometry = unsafe {
                factory
                    .CreatePathGeometry()
                    .map_err(|e| CoreError::DeviceLost(format!("redo geom: {e:?}")))?
            };
            let sink = unsafe {
                geom.Open()
                    .map_err(|e| CoreError::DeviceLost(format!("redo open: {e:?}")))?
            };
            unsafe {
                sink.BeginFigure(p2f(12.4, 6.8), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddLine(p2f(6.4, 6.8));
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p2f(6.4, 12.4),
                    size: D2D_SIZE_F {
                        width: 2.8 * s,
                        height: 2.8 * s,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.AddLine(p2f(9.5, 12.4));
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()
                    .map_err(|e| CoreError::DeviceLost(format!("redo close: {e:?}")))?;
                dc.DrawGeometry(&geom, brush, sw, &style);
            }
        }
        UiIcon::Copy => unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 5.6 * s,
                        top: oy + 5.6 * s,
                        right: ox + 13.0 * s,
                        bottom: oy + 13.0 * s,
                    },
                    radiusX: 1.5 * s,
                    radiusY: 1.5 * s,
                },
                brush,
                sw,
                &style,
            );
            draw_poly(
                dc,
                &factory,
                &[
                    pt(10.4, 5.4),
                    pt(10.4, 3.4),
                    pt(3.0, 3.4),
                    pt(3.0, 10.8),
                    pt(5.4, 10.8),
                ],
                false,
                brush,
                sw,
                &style,
            )?;
        },
        UiIcon::Path => {
            draw_poly(
                dc,
                &factory,
                &[pt(3.2, 4.8), pt(6.6, 8.0), pt(3.2, 11.2)],
                false,
                brush,
                sw,
                &style,
            )?;
            line(7.8, 11.4, 12.8, 11.4, sw);
        }
        UiIcon::Drag => {
            line(8.0, 2.5, 8.0, 13.5, sw * 0.9);
            line(2.5, 8.0, 13.5, 8.0, sw * 0.9);
            draw_poly(
                dc,
                &factory,
                &[pt(5.8, 4.5), pt(8.0, 2.5), pt(10.2, 4.5)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
            draw_poly(
                dc,
                &factory,
                &[pt(5.8, 11.5), pt(8.0, 13.5), pt(10.2, 11.5)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
            draw_poly(
                dc,
                &factory,
                &[pt(4.5, 5.8), pt(2.5, 8.0), pt(4.5, 10.2)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
            draw_poly(
                dc,
                &factory,
                &[pt(11.5, 5.8), pt(13.5, 8.0), pt(11.5, 10.2)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
        }
        UiIcon::Confirm => unsafe {
            dc.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 5.5 * s,
                    radiusY: 5.5 * s,
                },
                brush,
                sw,
                &style,
            );
            draw_poly(
                dc,
                &factory,
                &[pt(5.5, 8.2), pt(7.3, 10.0), pt(10.7, 6.2)],
                false,
                brush,
                sw,
                &style,
            )?;
        },
        UiIcon::Shield => {
            draw_poly(
                dc,
                &factory,
                &[
                    pt(8.0, 2.4),
                    pt(12.8, 4.2),
                    pt(12.6, 8.4),
                    pt(8.0, 13.4),
                    pt(3.4, 8.4),
                    pt(3.2, 4.2),
                ],
                true,
                brush,
                sw,
                &style,
            )?;
        }
        UiIcon::Check => {
            draw_poly(
                dc,
                &factory,
                &[pt(3.4, 8.4), pt(6.6, 11.6), pt(12.8, 4.6)],
                false,
                brush,
                sw * 1.1,
                &style,
            )?;
        }
        UiIcon::Close => {
            line(4.2, 4.2, 11.8, 11.8, sw);
            line(11.8, 4.2, 4.2, 11.8, sw);
        }
        UiIcon::Trash => {
            line(3.2, 4.6, 12.8, 4.6, sw);
            line(6.2, 3.0, 9.8, 3.0, sw);
            draw_poly(
                dc,
                &factory,
                &[pt(4.6, 4.6), pt(5.2, 12.8), pt(10.8, 12.8), pt(11.4, 4.6)],
                false,
                brush,
                sw,
                &style,
            )?;
            line(6.9, 6.8, 7.1, 10.6, sw * 0.9);
            line(9.1, 6.8, 8.9, 10.6, sw * 0.9);
        }
        UiIcon::Folder => {
            draw_poly(
                dc,
                &factory,
                &[
                    pt(2.6, 4.2),
                    pt(6.4, 4.2),
                    pt(7.8, 5.8),
                    pt(13.4, 5.8),
                    pt(13.4, 12.4),
                    pt(2.6, 12.4),
                ],
                true,
                brush,
                sw,
                &style,
            )?;
        }
        UiIcon::Edit => {
            draw_poly(
                dc,
                &factory,
                &[
                    pt(3.2, 12.8),
                    pt(3.8, 9.8),
                    pt(10.8, 2.8),
                    pt(13.2, 5.2),
                    pt(6.2, 12.2),
                ],
                true,
                brush,
                sw,
                &style,
            )?;
            line(9.4, 4.2, 11.8, 6.6, sw * 0.9);
        }
        UiIcon::Refresh => {
            let geom: ID2D1PathGeometry = unsafe {
                factory
                    .CreatePathGeometry()
                    .map_err(|e| CoreError::DeviceLost(format!("refresh geom: {e:?}")))?
            };
            let sink = unsafe {
                geom.Open()
                    .map_err(|e| CoreError::DeviceLost(format!("refresh open: {e:?}")))?
            };
            unsafe {
                sink.BeginFigure(p2f(12.6, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p2f(11.8, 11.4),
                    size: D2D_SIZE_F {
                        width: 4.9 * s,
                        height: 4.9 * s,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                sink.Close()
                    .map_err(|e| CoreError::DeviceLost(format!("refresh close: {e:?}")))?;
                dc.DrawGeometry(&geom, brush, sw, &style);
            }
            draw_poly(
                dc,
                &factory,
                &[pt(9.8, 6.4), pt(12.8, 6.4), pt(12.8, 3.4)],
                false,
                brush,
                sw,
                &style,
            )?;
        }
        UiIcon::Monitor => unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.4 * s,
                        top: oy + 3.0 * s,
                        right: ox + 13.6 * s,
                        bottom: oy + 10.6 * s,
                    },
                    radiusX: 1.5 * s,
                    radiusY: 1.5 * s,
                },
                brush,
                sw,
                &style,
            );
            line(8.0, 10.6, 8.0, 13.0, sw);
            line(5.4, 13.0, 10.6, 13.0, sw);
        },
        UiIcon::Window => unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 2.6 * s,
                        top: oy + 3.2 * s,
                        right: ox + 13.4 * s,
                        bottom: oy + 12.8 * s,
                    },
                    radiusX: 1.6 * s,
                    radiusY: 1.6 * s,
                },
                brush,
                sw,
                &style,
            );
            line(2.8, 6.0, 13.2, 6.0, sw * 0.9);
        },
        UiIcon::WindowBorders => unsafe {
            dc.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: ox + 4.0 * s,
                        top: oy + 4.4 * s,
                        right: ox + 12.0 * s,
                        bottom: oy + 11.6 * s,
                    },
                    radiusX: 1.2 * s,
                    radiusY: 1.2 * s,
                },
                brush,
                sw,
                &style,
            );
            draw_poly(
                dc,
                &factory,
                &[pt(2.4, 5.0), pt(2.4, 2.8), pt(4.6, 2.8)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
            draw_poly(
                dc,
                &factory,
                &[pt(11.4, 13.2), pt(13.6, 13.2), pt(13.6, 11.0)],
                false,
                brush,
                sw * 0.9,
                &style,
            )?;
        },
        UiIcon::Timer => unsafe {
            dc.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy + 0.8 * s,
                    },
                    radiusX: 4.8 * s,
                    radiusY: 4.8 * s,
                },
                brush,
                sw,
                &style,
            );
            line(6.4, 2.4, 9.6, 2.4, sw);
            line(8.0, 2.4, 8.0, 4.0, sw);
            line(8.0, 8.8, 10.4, 6.8, sw);
        },
        UiIcon::ClearCrop => {
            draw_poly(
                dc,
                &factory,
                &[pt(4.2, 2.4), pt(4.2, 11.4), pt(13.2, 11.4)],
                false,
                brush,
                sw * 0.95,
                &style,
            )?;
            line(8.4, 3.6, 12.6, 7.8, sw);
            line(12.6, 3.6, 8.4, 7.8, sw);
        }
    }

    Ok(())
}
