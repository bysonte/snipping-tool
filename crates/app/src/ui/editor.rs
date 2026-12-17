use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::commands::{CommandStack, EditCommand};
use snip_core::document::{
    Annotation, AnnotationId, ColorRgba8, Document, PointF, RectF, RedactionRegion, ShapeKind,
    TextBgStyle,
};
use snip_core::geometry::PhysicalRect;
use snip_core::ports::CoreError;
use snip_core::state::ActiveTool;
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_render::scene::{build_base_bitmap, render_document, RenderMode};
use snip_storage::config::RedactionPreset;
use windows::core::{w, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    InvalidateRect, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, FF_SWISS, HBRUSH, HFONT,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETMARGINS;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow,
    RegisterClassExW, SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, SystemParametersInfoW, CW_USEDEFAULT, EC_LEFTMARGIN, EC_RIGHTMARGIN,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, GWL_USERDATA, IDC_ARROW, SPI_GETWORKAREA, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_CREATE,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT,
    WM_SIZE, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::coordinator::ActiveEditorSession;
use crate::ui::{
    create_brush, enable_rounded_corners_if_supported, COLOR_ACCENT, COLOR_BG_ELEVATED,
    COLOR_BG_ELEVATED_HOVER, COLOR_BG_SURFACE, COLOR_BORDER_SUBTLE, COLOR_DANGER, COLOR_TEXT_MUTED,
    COLOR_TEXT_PRIMARY,
};

const TOOLBAR_HEIGHT_DIP: f32 = 54.0;
const STATUSBAR_HEIGHT_DIP: f32 = 26.0;
const CANVAS_PAD_DIP: f32 = 16.0;
const EDIT_CTRL_ID: isize = 2001;

const PALETTE: [ColorRgba8; 5] = [
    ColorRgba8::new(239, 68, 68, 255),   // Red
    ColorRgba8::new(56, 189, 248, 255),  // Cyan
    ColorRgba8::new(250, 204, 21, 255),  // Yellow
    ColorRgba8::new(34, 197, 94, 255),   // Green
    ColorRgba8::new(248, 250, 252, 255), // White
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorEvent {
    WindowDeactivated,
    CopyImage,
    CopyPath,
    ConfirmPrivate,
    RequestClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarItem {
    Tool(ActiveTool),
    Color(usize),
    Stroke(u8),
    Undo,
    Redo,
    CopyImage,
    CopyPath,
    ConfirmPrivate,
}

struct EditorActiveEdit {
    host_hwnd: HWND,
    edit_hwnd: HWND,
    hfont: HFONT,
    doc_point: PointF,
    doc_box_w: f32,
    doc_box_h: f32,
    font_size_doc: f32,
    color: ColorRgba8,
    editing_existing: Option<Annotation>,
}

struct EditHostState {
    bg_brush: HBRUSH,
}

struct EditSubclassState {
    editor_hwnd: HWND,
    orig_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
}

enum DragDraft {
    TwoPoint {
        tool: ActiveTool,
        start: PointF,
        end: PointF,
    },
    Poly {
        tool: ActiveTool,
        points: Vec<PointF>,
    },
}

struct EditorSlot {
    hwnd: HWND,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    doc: Document,
    commands: CommandStack,
    private_deferred: bool,
    redaction_preset: RedactionPreset,
    active_tool: ActiveTool,
    color_idx: usize,
    stroke_px: f32,
    cached_base_bmp: Option<ID2D1Bitmap1>,
    base_bmp_dirty: bool,
    drag: Option<DragDraft>,
    active_edit: Option<EditorActiveEdit>,
    edit_bg_brush: HBRUSH,
    hover_item: Option<ToolbarItem>,
    status_hint: String,
    pending_events: Vec<EditorEvent>,
}

impl EditorSlot {
    fn canvas_transform(&self) -> (f32, f32, f32) {
        let scale = self.dpi.max(96) as f32 / 96.0;
        let win_w = (self.width_px as f32 / scale).max(200.0);
        let win_h = (self.height_px as f32 / scale).max(200.0);
        let avail_w = (win_w - CANVAS_PAD_DIP * 2.0).max(40.0);
        let avail_h =
            (win_h - TOOLBAR_HEIGHT_DIP - STATUSBAR_HEIGHT_DIP - CANVAS_PAD_DIP * 2.0).max(40.0);
        let doc_w = self.doc.base_image.width.max(1) as f32;
        let doc_h = self.doc.base_image.height.max(1) as f32;
        let zoom = (avail_w / doc_w).min(avail_h / doc_h).clamp(0.1, 4.0);
        let drawn_w = doc_w * zoom;
        let drawn_h = doc_h * zoom;
        let ox = ((win_w - drawn_w) * 0.5).max(CANVAS_PAD_DIP);
        let oy = TOOLBAR_HEIGHT_DIP + ((avail_h - drawn_h) * 0.5 + CANVAS_PAD_DIP);
        (ox, oy, zoom)
    }

    fn dip_to_doc(&self, x_dip: f32, y_dip: f32) -> Option<PointF> {
        if y_dip < TOOLBAR_HEIGHT_DIP {
            return None;
        }
        let (ox, oy, zoom) = self.canvas_transform();
        let doc_w = self.doc.base_image.width as f32;
        let doc_h = self.doc.base_image.height as f32;
        let dx = ((x_dip - ox) / zoom).clamp(0.0, doc_w);
        let dy = ((y_dip - oy) / zoom).clamp(0.0, doc_h);
        Some(PointF { x: dx, y: dy })
    }

    fn toolbar_buttons(&self) -> Vec<(ToolbarItem, &'static str, D2D_RECT_F)> {
        let mut items = Vec::new();
        let tools = [
            (ActiveTool::Text, "T Texto"),
            (ActiveTool::Arrow, "A Flecha"),
            (ActiveTool::Rect, "R Rect"),
            (ActiveTool::Ellipse, "O Elipse"),
            (ActiveTool::Line, "L Línea"),
            (ActiveTool::Freehand, "P Lápiz"),
            (ActiveTool::Highlighter, "H Resalt"),
            (ActiveTool::StepBadge, "N Pasos"),
            (ActiveTool::Redaction, "B Censura"),
            (ActiveTool::Crop, "C Crop"),
        ];

        let mut x = 10.0f32;
        let top = 10.0f32;
        let h = 32.0f32;
        for (tool, label) in tools {
            let w = match tool {
                ActiveTool::Redaction | ActiveTool::Highlighter => 72.0,
                _ => 62.0,
            };
            items.push((
                ToolbarItem::Tool(tool),
                label,
                D2D_RECT_F {
                    left: x,
                    top,
                    right: x + w,
                    bottom: top + h,
                },
            ));
            x += w + 4.0;
        }

        // Color swatches
        x += 6.0;
        for (idx, _) in PALETTE.iter().enumerate() {
            items.push((
                ToolbarItem::Color(idx),
                "",
                D2D_RECT_F {
                    left: x,
                    top: top + 6.0,
                    right: x + 20.0,
                    bottom: top + 26.0,
                },
            ));
            x += 23.0;
        }

        // Stroke selector
        x += 4.0;
        for (idx, label) in [(3u8, "3px"), (5u8, "5px"), (8u8, "8px")] {
            items.push((
                ToolbarItem::Stroke(idx),
                label,
                D2D_RECT_F {
                    left: x,
                    top,
                    right: x + 36.0,
                    bottom: top + h,
                },
            ));
            x += 39.0;
        }

        // Actions
        x += 8.0;
        let mut add_btn = |item: ToolbarItem, label: &'static str, w: f32| {
            items.push((
                item,
                label,
                D2D_RECT_F {
                    left: x,
                    top,
                    right: x + w,
                    bottom: top + h,
                },
            ));
            x += w + 4.0;
        };
        add_btn(ToolbarItem::Undo, "↶", 30.0);
        add_btn(ToolbarItem::Redo, "↷", 30.0);
        add_btn(ToolbarItem::CopyImage, "Copiar", 56.0);
        add_btn(ToolbarItem::CopyPath, "Ruta", 44.0);
        if self.private_deferred || self.doc.has_pending_redactions() {
            add_btn(ToolbarItem::ConfirmPrivate, "Confirmar", 78.0);
        }

        items
    }

    fn hit_test_toolbar(&self, x_dip: f32, y_dip: f32) -> Option<ToolbarItem> {
        if y_dip > TOOLBAR_HEIGHT_DIP {
            return None;
        }
        for (item, _, rect) in self.toolbar_buttons() {
            if x_dip >= rect.left
                && x_dip <= rect.right
                && y_dip >= rect.top
                && y_dip <= rect.bottom
            {
                return Some(item);
            }
        }
        None
    }

    fn ensure_base_bitmap(&mut self, preview_doc: &Document) -> Result<&ID2D1Bitmap1, CoreError> {
        if self.base_bmp_dirty || self.cached_base_bmp.is_none() {
            let bmp = build_base_bitmap(&self.d2d_context, preview_doc, true)?;
            self.cached_base_bmp = Some(bmp);
            self.base_bmp_dirty = false;
        }
        Ok(self.cached_base_bmp.as_ref().expect("cached base bitmap"))
    }

    fn build_preview_document(&self) -> Document {
        let mut doc = self.doc.clone();
        if let Some(ref draft) = self.drag {
            let color = PALETTE[self.color_idx];
            match draft {
                DragDraft::TwoPoint { tool, start, end } => match tool {
                    ActiveTool::Arrow => doc.annotations.push(Annotation::Arrow {
                        id: AnnotationId::new_v7(),
                        start: *start,
                        end: *end,
                        stroke_px: self.stroke_px,
                        color,
                    }),
                    ActiveTool::Rect | ActiveTool::Ellipse | ActiveTool::Line => {
                        let kind = match tool {
                            ActiveTool::Rect => ShapeKind::Rect,
                            ActiveTool::Ellipse => ShapeKind::Ellipse,
                            _ => ShapeKind::Line,
                        };
                        doc.annotations.push(Annotation::Shape {
                            id: AnnotationId::new_v7(),
                            kind,
                            bounds: RectF {
                                left: start.x,
                                top: start.y,
                                right: end.x,
                                bottom: end.y,
                            },
                            stroke_px: self.stroke_px,
                            fill: None,
                            color,
                        });
                    }
                    ActiveTool::Redaction => {
                        doc.redactions.push(RedactionRegion {
                            id: AnnotationId::new_v7(),
                            rect: PhysicalRect {
                                left: start.x.min(end.x).round() as i32,
                                top: start.y.min(end.y).round() as i32,
                                right: start.x.max(end.x).round() as i32,
                                bottom: start.y.max(end.y).round() as i32,
                            },
                            style: self.redaction_preset.to_style(),
                        });
                    }
                    ActiveTool::Crop => {
                        let l = start.x.min(end.x).round() as i32;
                        let t = start.y.min(end.y).round() as i32;
                        let r = start.x.max(end.x).round() as i32;
                        let b = start.y.max(end.y).round() as i32;
                        if r - l >= 4 && b - t >= 4 {
                            doc.crop_rect = Some(PhysicalRect {
                                left: l,
                                top: t,
                                right: r,
                                bottom: b,
                            });
                        }
                    }
                    _ => {}
                },
                DragDraft::Poly { tool, points } => {
                    if *tool == ActiveTool::Highlighter {
                        doc.annotations.push(Annotation::Highlighter {
                            id: AnnotationId::new_v7(),
                            points: points.clone(),
                            stroke_px: (self.stroke_px * 3.8).max(16.0),
                            color: ColorRgba8::new(color.r, color.g, color.b, 110),
                        });
                    } else {
                        doc.annotations.push(Annotation::Freehand {
                            id: AnnotationId::new_v7(),
                            points: points.clone(),
                            stroke_px: self.stroke_px,
                            color,
                        });
                    }
                }
            }
        }
        doc
    }

    fn render(&mut self) -> Result<(), CoreError> {
        let preview_doc = self.build_preview_document();
        let force_redaction_preview = !preview_doc.redactions.is_empty();
        if force_redaction_preview {
            self.base_bmp_dirty = true;
        }
        let _ = self.ensure_base_bitmap(&preview_doc)?;
        let base_bmp = self.cached_base_bmp.clone().expect("base bmp");
        if force_redaction_preview
            && matches!(
                self.drag,
                Some(DragDraft::TwoPoint {
                    tool: ActiveTool::Redaction,
                    ..
                })
            )
        {
            // Ensure final redaction clears dirty flag after drag finishes
            self.base_bmp_dirty = true;
        }

        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("editor GetBuffer: {e:?}")))?
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let target_bmp = unsafe {
            self.d2d_context
                .CreateBitmapFromDxgiSurface(&back_buffer, Some(&target_props))
                .map_err(|e| CoreError::DeviceLost(format!("editor CreateBitmap: {e:?}")))?
        };

        let scale = self.dpi.max(96) as f32 / 96.0;
        let win_w = self.width_px as f32 / scale;
        let win_h = self.height_px as f32 / scale;
        let (ox, oy, zoom) = self.canvas_transform();

        let bg_brush = create_brush(&self.d2d_context, COLOR_BG_SURFACE)?;
        let elev_brush = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let hover_brush = create_brush(&self.d2d_context, COLOR_BG_ELEVATED_HOVER)?;
        let accent_brush = create_brush(&self.d2d_context, COLOR_ACCENT)?;
        let border_brush = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let text_brush = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let muted_brush = create_brush(&self.d2d_context, COLOR_TEXT_MUTED)?;
        let danger_brush = create_brush(&self.d2d_context, COLOR_DANGER)?;

        let btn_font: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("editor btn font: {e:?}")))?
        };
        let status_font: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    11.5,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("editor status font: {e:?}")))?
        };

        let doc_transform = Matrix3x2 {
            M11: zoom,
            M12: 0.0,
            M21: 0.0,
            M22: zoom,
            M31: ox,
            M32: oy,
        };
        let identity = Matrix3x2::identity();

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(
                &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                    r: 0.05,
                    g: 0.06,
                    b: 0.08,
                    a: 1.0,
                },
            ));

            // Canvas document in fitted zoom
            self.d2d_context.SetTransform(&doc_transform);
            let render_res = render_document(
                &self.d2d_context,
                &self.dwrite,
                &base_bmp,
                &preview_doc,
                RenderMode::Interactive,
            );
            self.d2d_context.SetTransform(&identity);
            render_res?;

            // Top Toolbar
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: win_w,
                    bottom: TOOLBAR_HEIGHT_DIP,
                },
                &bg_brush,
            );
            self.d2d_context.DrawLine(
                D2D_POINT_2F {
                    x: 0.0,
                    y: TOOLBAR_HEIGHT_DIP,
                },
                D2D_POINT_2F {
                    x: win_w,
                    y: TOOLBAR_HEIGHT_DIP,
                },
                &border_brush,
                1.0,
                None,
            );

            for (item, label, rect) in self.toolbar_buttons() {
                match item {
                    ToolbarItem::Color(idx) => {
                        let c = PALETTE[idx];
                        let sw_brush = create_brush(
                            &self.d2d_context,
                            windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                                r: f32::from(c.r) / 255.0,
                                g: f32::from(c.g) / 255.0,
                                b: f32::from(c.b) / 255.0,
                                a: 1.0,
                            },
                        )?;
                        self.d2d_context.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect,
                                radiusX: 4.0,
                                radiusY: 4.0,
                            },
                            &sw_brush,
                        );
                        if self.color_idx == idx {
                            self.d2d_context.DrawRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect,
                                    radiusX: 4.0,
                                    radiusY: 4.0,
                                },
                                &accent_brush,
                                2.0,
                                None,
                            );
                        }
                    }
                    _ => {
                        let active = match item {
                            ToolbarItem::Tool(t) => t == self.active_tool,
                            ToolbarItem::Stroke(s) => (self.stroke_px.round() as u8) == s,
                            ToolbarItem::ConfirmPrivate => true,
                            _ => false,
                        };
                        let hovered = self.hover_item == Some(item);
                        let fill = if hovered { &hover_brush } else { &elev_brush };
                        self.d2d_context.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect,
                                radiusX: 6.0,
                                radiusY: 6.0,
                            },
                            fill,
                        );
                        if active {
                            self.d2d_context.DrawRoundedRectangle(
                                &D2D1_ROUNDED_RECT {
                                    rect,
                                    radiusX: 6.0,
                                    radiusY: 6.0,
                                },
                                if item == ToolbarItem::ConfirmPrivate {
                                    &danger_brush
                                } else {
                                    &accent_brush
                                },
                                1.5,
                                None,
                            );
                        }
                        let txt_h = HSTRING::from(label);
                        if let Ok(tl) = self.dwrite.CreateTextLayout(
                            txt_h.as_wide(),
                            &btn_font,
                            (rect.right - rect.left - 4.0).max(16.0),
                            24.0,
                        ) {
                            self.d2d_context.DrawTextLayout(
                                D2D_POINT_2F {
                                    x: rect.left + 7.0,
                                    y: rect.top + 8.0,
                                },
                                &tl,
                                &text_brush,
                                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                        }
                    }
                }
            }

            // Bottom status strip
            let status_top = win_h - STATUSBAR_HEIGHT_DIP;
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: status_top,
                    right: win_w,
                    bottom: win_h,
                },
                &bg_brush,
            );
            let banner = if self.private_deferred {
                format!(
                    "MODO PRIVADO (sin copiar todavía): editá/censurá y pulsá Confirmar (Enter) o Ctrl+C | Esc: descartar | {}",
                    self.status_hint
                )
            } else if self.doc.has_pending_redactions() {
                format!(
                    "Censuras pendientes: auto-copia pausada hasta confirmar (Enter o Ctrl+C) | {}",
                    self.status_hint
                )
            } else {
                format!(
                    "T texto · A flecha · R/O/L formas · P lápiz · H resaltar · N pasos · B censura · C recorte · Ctrl+Z/Y | {}",
                    self.status_hint
                )
            };
            let banner_h = HSTRING::from(banner);
            if let Ok(tl) = self.dwrite.CreateTextLayout(
                banner_h.as_wide(),
                &status_font,
                (win_w - 24.0).max(40.0),
                22.0,
            ) {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F {
                        x: 12.0,
                        y: status_top + 4.0,
                    },
                    &tl,
                    if self.private_deferred || self.doc.has_pending_redactions() {
                        &accent_brush
                    } else {
                        &muted_brush
                    },
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("editor EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("editor Present: {e:?}")))?;
        }
        Ok(())
    }

    fn apply_command(&mut self, cmd: EditCommand) {
        let touches_redaction = cmd.involves_redaction();
        self.commands.apply(&mut self.doc, cmd);
        if touches_redaction {
            self.base_bmp_dirty = true;
        }
    }
}

impl Drop for EditorSlot {
    fn drop(&mut self) {
        if let Some(edit) = self.active_edit.take() {
            cleanup_editor_edit(edit, false, HWND::default());
        }
        unsafe {
            if !self.edit_bg_brush.is_invalid() {
                let _ = DeleteObject(self.edit_bg_brush);
            }
        }
    }
}

pub struct EditorWindow {
    slot: Rc<RefCell<EditorSlot>>,
}

impl EditorWindow {
    pub fn open(
        bundle: &AdapterBundle,
        session: &ActiveEditorSession,
        redaction_preset: RedactionPreset,
    ) -> Result<Self, CoreError> {
        register_editor_class();
        register_edit_host_class();

        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;

        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        let max_w_dip = ((work.right - work.left) as f32 / scale - 48.0).max(860.0);
        let max_h_dip = ((work.bottom - work.top) as f32 / scale - 48.0).max(560.0);

        let desired_w_dip =
            (session.document.base_image.width as f32 + 64.0).clamp(940.0, max_w_dip);
        let desired_h_dip = (session.document.base_image.height as f32
            + TOOLBAR_HEIGHT_DIP
            + STATUSBAR_HEIGHT_DIP
            + 64.0)
            .clamp(580.0, max_h_dip);

        let w_px = (desired_w_dip * scale).round() as i32;
        let h_px = (desired_h_dip * scale).round() as i32;
        let x_px = work.left + ((work.right - work.left - w_px) / 2).max(0);
        let y_px = work.top + ((work.bottom - work.top - h_px) / 2).max(0);

        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let title = if session.private_deferred {
            w!("Snipping Tool Rust — Editor (Modo privado)")
        } else {
            w!("Snipping Tool Rust — Editor")
        };

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("SnipAppEditorClass"),
                title,
                WS_OVERLAPPEDWINDOW,
                x_px,
                y_px,
                w_px,
                h_px,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW editor: {e:?}")))?
        };
        enable_rounded_corners_if_supported(hwnd);

        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut client);
        }
        let cw = (client.right - client.left).max(1) as u32;
        let ch = (client.bottom - client.top).max(1) as u32;
        let win_dpi = unsafe { GetDpiForWindow(hwnd) }.max(dpi).max(96);

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: cw,
            Height: ch,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };

        let swapchain = unsafe {
            bundle
                .dxgi_factory
                .CreateSwapChainForHwnd(&bundle.d3d_device, hwnd, &swap_desc, None, None)
                .map_err(|e| CoreError::DeviceLost(format!("editor swapchain: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            bundle
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("editor dc: {e:?}")))?
        };
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("editor dwrite: {e:?}")))?
        };

        let initial_tool = if session.private_deferred {
            ActiveTool::Redaction
        } else {
            ActiveTool::Arrow
        };

        let slot = Rc::new(RefCell::new(EditorSlot {
            hwnd,
            dpi: win_dpi,
            width_px: cw,
            height_px: ch,
            swapchain,
            d2d_context: d2d_dc,
            dwrite,
            doc: session.document.clone(),
            commands: CommandStack::new(),
            private_deferred: session.private_deferred,
            redaction_preset,
            active_tool: initial_tool,
            color_idx: 0,
            stroke_px: 4.0,
            cached_base_bmp: None,
            base_bmp_dirty: true,
            drag: None,
            active_edit: None,
            edit_bg_brush: unsafe { CreateSolidBrush(COLORREF(0x0024_1E1A)) },
            hover_item: None,
            status_hint: format!(
                "{}x{} px",
                session.document.base_image.width, session.document.base_image.height
            ),
            pending_events: Vec::new(),
        }));

        let raw = Rc::into_raw(Rc::clone(&slot));
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, raw as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
        }
        slot.borrow_mut().render()?;

        Ok(Self { slot })
    }

    pub fn push_into_session(&self, session: &mut ActiveEditorSession) {
        let s = self.slot.borrow();
        session.document.crop_rect = s.doc.crop_rect;
        session.document.redactions = s.doc.redactions.clone();
        session.document.annotations = s.doc.annotations.clone();
        session.document.base_image = s.doc.base_image.clone();
        if s.commands.is_dirty() {
            // Mirror dirty state into coordinator's CommandStack without rewriting history vector
            session.commands.apply(
                &mut Document::new(s.doc.capture_id, s.doc.base_image.clone()),
                EditCommand::SetCrop(s.doc.crop_rect),
            );
        }
    }

    pub fn pull_after_publish(&self, session: &ActiveEditorSession) {
        let mut s = self.slot.borrow_mut();
        s.private_deferred = session.private_deferred;
        s.doc.base_image = session.document.base_image.clone();
        if s.doc.redactions.len() != session.document.redactions.len() {
            s.doc.redactions = session.document.redactions.clone();
            s.commands.clear_redaction_history_on_burn();
            s.base_bmp_dirty = true;
        }
        s.commands.mark_saved();
        let _ = s.render();
    }

    pub fn set_status_hint(&self, hint: impl Into<String>) {
        let mut s = self.slot.borrow_mut();
        s.status_hint = hint.into();
        let _ = s.render();
    }

    pub fn set_redaction_preset(&self, preset: RedactionPreset) {
        self.slot.borrow_mut().redaction_preset = preset;
    }

    pub fn drain_events(&self) -> Vec<EditorEvent> {
        let mut s = self.slot.borrow_mut();
        std::mem::take(&mut s.pending_events)
    }

    pub fn commit_open_text_if_any(&self) {
        commit_active_edit_slot(&self.slot, true, false);
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if ptr != 0 {
                drop(Rc::from_raw(ptr as *const RefCell<EditorSlot>));
            }
        }
    }
}

enum TextEditCommit {
    None,
    Add(Annotation),
    Replace {
        before: Annotation,
        after: Annotation,
    },
    Remove(Annotation),
}

fn cleanup_editor_edit(edit: EditorActiveEdit, commit: bool, refocus_hwnd: HWND) -> TextEditCommit {
    unsafe {
        let state_ptr =
            SetWindowLongPtrW(edit.edit_hwnd, GWL_USERDATA, 0) as *mut EditSubclassState;
        if !state_ptr.is_null() {
            let state = Box::from_raw(state_ptr);
            if let Some(orig) = state.orig_proc {
                SetWindowLongPtrW(
                    edit.edit_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                    orig as usize as isize,
                );
            }
        }
    }

    let result = if commit {
        let content = read_window_text(edit.edit_hwnd).replace("\r\n", "\n");
        let non_empty = !content.trim().is_empty();
        match edit.editing_existing {
            Some(before) => {
                if non_empty {
                    if let Annotation::Text {
                        id,
                        rect,
                        font_size_px,
                        color,
                        bg,
                        ..
                    } = &before
                    {
                        let after = Annotation::Text {
                            id: *id,
                            rect: *rect,
                            content,
                            font_size_px: *font_size_px,
                            color: *color,
                            bg: *bg,
                        };
                        if after != before {
                            TextEditCommit::Replace { before, after }
                        } else {
                            TextEditCommit::None
                        }
                    } else {
                        TextEditCommit::None
                    }
                } else {
                    TextEditCommit::Remove(before)
                }
            }
            None if non_empty => TextEditCommit::Add(Annotation::Text {
                id: AnnotationId::new_v7(),
                rect: RectF {
                    left: edit.doc_point.x,
                    top: edit.doc_point.y,
                    right: edit.doc_point.x + edit.doc_box_w,
                    bottom: edit.doc_point.y + edit.doc_box_h,
                },
                content,
                font_size_px: edit.font_size_doc,
                color: ColorRgba8::new(255, 255, 255, 255),
                bg: TextBgStyle::Pill(ColorRgba8::new(
                    (edit.color.r / 4).max(12),
                    (edit.color.g / 4).max(16),
                    (edit.color.b / 4).max(24),
                    225,
                )),
            }),
            None => TextEditCommit::None,
        }
    } else {
        TextEditCommit::None
    };

    unsafe {
        let host_ptr = SetWindowLongPtrW(edit.host_hwnd, GWL_USERDATA, 0) as *mut EditHostState;
        let _ = DestroyWindow(edit.edit_hwnd);
        let _ = DestroyWindow(edit.host_hwnd);
        if !host_ptr.is_null() {
            drop(Box::from_raw(host_ptr));
        }
        if !edit.hfont.is_invalid() {
            let _ = DeleteObject(edit.hfont);
        }
        if !refocus_hwnd.0.is_null() {
            let _ = SetFocus(refocus_hwnd);
            let _ = InvalidateRect(refocus_hwnd, None, false);
        }
    }

    result
}

fn commit_active_edit_slot(slot_rc: &Rc<RefCell<EditorSlot>>, commit: bool, restore_focus: bool) {
    let (taken, editor_hwnd) = {
        let mut s = slot_rc.borrow_mut();
        (s.active_edit.take(), s.hwnd)
    };
    if let Some(edit) = taken {
        let target = if restore_focus {
            editor_hwnd
        } else {
            HWND::default()
        };
        match cleanup_editor_edit(edit, commit, target) {
            TextEditCommit::Add(ann) => {
                slot_rc
                    .borrow_mut()
                    .apply_command(EditCommand::AddAnnotation(ann));
            }
            TextEditCommit::Replace { before, after } => {
                slot_rc
                    .borrow_mut()
                    .apply_command(EditCommand::ReplaceAnnotation { before, after });
            }
            TextEditCommit::Remove(before) => {
                let mut s = slot_rc.borrow_mut();
                if let Some((index, _)) = CommandStack::find_annotation(&s.doc, before.id()) {
                    s.apply_command(EditCommand::RemoveAnnotation {
                        index,
                        annotation: before,
                    });
                }
            }
            TextEditCommit::None => {}
        }
        let _ = slot_rc.borrow_mut().render();
    }
}

fn find_text_annotation_at(doc: &Document, pt: PointF) -> Option<Annotation> {
    doc.annotations.iter().rev().find_map(|ann| match ann {
        Annotation::Text { rect, .. }
            if pt.x >= rect.left - 8.0
                && pt.x <= rect.right + 8.0
                && pt.y >= rect.top - 8.0
                && pt.y <= rect.bottom + 8.0 =>
        {
            Some(ann.clone())
        }
        _ => None,
    })
}

fn spawn_editor_text(
    slot_rc: &Rc<RefCell<EditorSlot>>,
    doc_point: PointF,
    existing: Option<Annotation>,
) -> Result<(), CoreError> {
    commit_active_edit_slot(slot_rc, true, false);
    register_edit_host_class();

    let (editor_hwnd, dpi, ox, oy, zoom, bg_brush, palette_color) = {
        let s = slot_rc.borrow();
        let (ox, oy, zoom) = s.canvas_transform();
        (
            s.hwnd,
            s.dpi,
            ox,
            oy,
            zoom,
            s.edit_bg_brush,
            PALETTE[s.color_idx],
        )
    };

    let (anchor, doc_box_w, doc_box_h, font_size_doc, initial_text, color) = match &existing {
        Some(Annotation::Text {
            rect,
            content,
            font_size_px,
            color,
            ..
        }) => (
            PointF {
                x: rect.left,
                y: rect.top,
            },
            (rect.right - rect.left).max(200.0),
            (rect.bottom - rect.top).max(60.0),
            *font_size_px,
            content.clone(),
            *color,
        ),
        _ => (
            doc_point,
            240.0f32,
            68.0f32,
            18.0f32,
            String::new(),
            palette_color,
        ),
    };

    let scale = dpi.max(96) as f32 / 96.0;
    let canvas_x_dip = ox + anchor.x * zoom;
    let canvas_y_dip = oy + anchor.y * zoom;
    let x_px = (canvas_x_dip * scale).round() as i32;
    let y_px = (canvas_y_dip * scale).round() as i32;
    let w_px = (doc_box_w * zoom * scale).round().clamp(140.0, 520.0) as i32;
    let h_px = (doc_box_h * zoom * scale).round().clamp(44.0, 240.0) as i32;
    let font_height = -((font_size_doc * zoom * scale).round().clamp(12.0, 48.0) as i32);

    let mut screen_tl = POINT { x: x_px, y: y_px };
    unsafe {
        let _ = ClientToScreen(editor_hwnd, &mut screen_tl);
    }

    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
    }
    .into();

    let host_state = Box::into_raw(Box::new(EditHostState { bg_brush }));
    let host_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SnipEditorEditHostClass"),
            w!(""),
            WS_POPUP | WS_VISIBLE,
            screen_tl.x,
            screen_tl.y,
            w_px,
            h_px,
            editor_hwnd,
            None,
            hinstance,
            Some(host_state.cast()),
        )
        .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW edit host: {e:?}")))?
    };
    unsafe {
        SetWindowLongPtrW(host_hwnd, GWL_USERDATA, host_state as isize);
    }

    let edit_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                ),
            0,
            0,
            w_px,
            h_px,
            host_hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(EDIT_CTRL_ID as *mut c_void),
            hinstance,
            None,
        )
        .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW EDIT: {e:?}")))?
    };

    let hfont = unsafe {
        CreateFontW(
            font_height,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            DEFAULT_QUALITY.0 as u32,
            FF_SWISS.0 as u32,
            w!("Segoe UI"),
        )
    };
    unsafe {
        SendMessageW(
            edit_hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(hfont.0 as usize),
            LPARAM(1),
        );
        SendMessageW(
            edit_hwnd,
            EM_SETMARGINS,
            WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
            LPARAM(6),
        );
        if !initial_text.is_empty() {
            let win_text = initial_text.replace("\r\n", "\n").replace('\n', "\r\n");
            let hstr = HSTRING::from(win_text);
            let _ = SetWindowTextW(edit_hwnd, &hstr);
        }
        let _ = MoveWindow(edit_hwnd, 0, 0, w_px, h_px, true);
    }

    let orig_ptr = unsafe {
        SetWindowLongPtrW(
            edit_hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
            editor_edit_subclass_proc as *const () as usize as isize,
        )
    };
    let orig_proc = if orig_ptr != 0 {
        Some(unsafe {
            std::mem::transmute::<
                isize,
                unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            >(orig_ptr)
        })
    } else {
        None
    };

    let sub_state = Box::into_raw(Box::new(EditSubclassState {
        editor_hwnd,
        orig_proc,
    }));
    unsafe {
        SetWindowLongPtrW(edit_hwnd, GWL_USERDATA, sub_state as isize);
        let _ = SetFocus(edit_hwnd);
    }

    slot_rc.borrow_mut().active_edit = Some(EditorActiveEdit {
        host_hwnd,
        edit_hwnd,
        hfont,
        doc_point: anchor,
        doc_box_w,
        doc_box_h,
        font_size_doc,
        color,
        editing_existing: existing,
    });

    Ok(())
}

fn read_window_text(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

fn register_editor_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(editor_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("SnipAppEditorClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

fn register_edit_host_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(editor_edit_host_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("SnipEditorEditHostClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn editor_edit_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CTLCOLOREDIT {
        let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut c_void);
        windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(0x00FB_F8F4));
        windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(0x0024_1E1A));
        let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditHostState;
        if !ptr.is_null() {
            return LRESULT((*ptr).bg_brush.0 as isize);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn editor_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditSubclassState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;
    let editor_hwnd = state.editor_hwnd;
    let orig_proc = state.orig_proc;

    if msg == WM_KEYDOWN {
        let key = wparam.0 as u16;
        let ctrl_down = (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
        if (key == VK_RETURN.0 && ctrl_down) || key == VK_ESCAPE.0 {
            let slot_ptr =
                GetWindowLongPtrW(editor_hwnd, GWL_USERDATA) as *const RefCell<EditorSlot>;
            if !slot_ptr.is_null() {
                let slot_rc = Rc::from_raw(slot_ptr);
                commit_active_edit_slot(&slot_rc, key == VK_RETURN.0, true);
                let _ = Rc::into_raw(slot_rc);
                return LRESULT(0);
            }
        }
    }

    if msg == WM_CHAR && wparam.0 == 0x0A {
        return LRESULT(0);
    }

    if let Some(orig) = orig_proc {
        return CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn editor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        return LRESULT(0);
    }

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<EditorSlot>;
    if !slot_ptr.is_null() {
        let slot_rc = Rc::from_raw(slot_ptr);
        let handled = match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = slot_rc.borrow_mut().render();
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_SIZE => {
                let nw = (lparam.0 & 0xffff) as u16 as u32;
                let nh = ((lparam.0 >> 16) & 0xffff) as u16 as u32;
                if nw > 0 && nh > 0 {
                    let mut s = slot_rc.borrow_mut();
                    s.width_px = nw;
                    s.height_px = nh;
                    s.dpi = GetDpiForWindow(hwnd).max(s.dpi).max(96);
                    s.d2d_context.SetTarget(None);
                    let _ = s.swapchain.ResizeBuffers(
                        2,
                        nw,
                        nh,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    );
                    let _ = s.render();
                }
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                let state = (wparam.0 & 0xffff) as u32;
                if state == WA_INACTIVE {
                    let other_hwnd = lparam.0;
                    let is_own_edit = {
                        let s = slot_rc.borrow();
                        s.active_edit.as_ref().is_some_and(|e| {
                            e.host_hwnd.0 as isize == other_hwnd
                                || e.edit_hwnd.0 as isize == other_hwnd
                        })
                    };
                    if !is_own_edit {
                        commit_active_edit_slot(&slot_rc, true, false);
                        slot_rc
                            .borrow_mut()
                            .pending_events
                            .push(EditorEvent::WindowDeactivated);
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                // Clicking inside canvas commits any open EDIT text first
                let has_edit = slot_rc.borrow().active_edit.is_some();
                if has_edit {
                    commit_active_edit_slot(&slot_rc, true, true);
                }

                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (x_dip, y_dip) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale)
                };

                let toolbar_hit = slot_rc.borrow().hit_test_toolbar(x_dip, y_dip);
                if let Some(item) = toolbar_hit {
                    handle_toolbar_click(&slot_rc, item);
                    Some(LRESULT(0))
                } else {
                    let (tool, doc_pt, color, stroke) = {
                        let s = slot_rc.borrow();
                        (
                            s.active_tool,
                            s.dip_to_doc(x_dip, y_dip),
                            PALETTE[s.color_idx],
                            s.stroke_px,
                        )
                    };
                    if let Some(pt) = doc_pt {
                        match tool {
                            ActiveTool::Text => {
                                let existing = find_text_annotation_at(&slot_rc.borrow().doc, pt);
                                let _ = spawn_editor_text(&slot_rc, pt, existing);
                            }
                            ActiveTool::StepBadge => {
                                let mut s = slot_rc.borrow_mut();
                                s.apply_command(EditCommand::AddAnnotation(
                                    Annotation::StepBadge {
                                        id: AnnotationId::new_v7(),
                                        center: pt,
                                        radius_px: (11.0 + stroke * 0.8).max(13.0),
                                        color,
                                    },
                                ));
                                let _ = s.render();
                            }
                            ActiveTool::Freehand | ActiveTool::Highlighter => {
                                slot_rc.borrow_mut().drag = Some(DragDraft::Poly {
                                    tool,
                                    points: vec![pt],
                                });
                                let _ = SetCapture(hwnd);
                            }
                            _ => {
                                slot_rc.borrow_mut().drag = Some(DragDraft::TwoPoint {
                                    tool,
                                    start: pt,
                                    end: pt,
                                });
                                let _ = SetCapture(hwnd);
                            }
                        }
                    }
                    let _ = SetFocus(hwnd);
                    Some(LRESULT(0))
                }
            }
            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (x_dip, y_dip, is_dragging) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale, s.drag.is_some())
                };
                if is_dragging {
                    let doc_pt = slot_rc.borrow().dip_to_doc(x_dip, y_dip);
                    if let Some(pt) = doc_pt {
                        let mut s = slot_rc.borrow_mut();
                        if let Some(ref mut draft) = s.drag {
                            match draft {
                                DragDraft::TwoPoint { end, .. } => *end = pt,
                                DragDraft::Poly { points, .. } => {
                                    if let Some(last) = points.last() {
                                        let dist2 =
                                            (pt.x - last.x).powi(2) + (pt.y - last.y).powi(2);
                                        if dist2 >= 4.0 {
                                            points.push(pt);
                                        }
                                    } else {
                                        points.push(pt);
                                    }
                                }
                            }
                        }
                        let _ = s.render();
                    }
                } else {
                    let hit = slot_rc.borrow().hit_test_toolbar(x_dip, y_dip);
                    let mut s = slot_rc.borrow_mut();
                    if hit != s.hover_item {
                        s.hover_item = hit;
                        let _ = s.render();
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let taken_drag = slot_rc.borrow_mut().drag.take();
                if let Some(draft) = taken_drag {
                    let _ = ReleaseCapture();
                    let mut s = slot_rc.borrow_mut();
                    commit_drag_draft(&mut s, draft);
                    let _ = s.render();
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_KEYDOWN => {
                let has_edit = slot_rc.borrow().active_edit.is_some();
                if has_edit {
                    None
                } else {
                    handle_editor_keydown(&slot_rc, wparam.0 as u16)
                }
            }
            WM_CLOSE => {
                commit_active_edit_slot(&slot_rc, true, false);
                slot_rc
                    .borrow_mut()
                    .pending_events
                    .push(EditorEvent::RequestClose);
                Some(LRESULT(0))
            }
            WM_DESTROY => Some(LRESULT(0)),
            _ => None,
        };
        let _ = Rc::into_raw(slot_rc);
        if let Some(res) = handled {
            return res;
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn handle_toolbar_click(slot_rc: &Rc<RefCell<EditorSlot>>, item: ToolbarItem) {
    let mut s = slot_rc.borrow_mut();
    match item {
        ToolbarItem::Tool(t) => s.active_tool = t,
        ToolbarItem::Color(idx) => s.color_idx = idx.min(PALETTE.len() - 1),
        ToolbarItem::Stroke(px) => s.stroke_px = f32::from(px),
        ToolbarItem::Undo => {
            let mut doc_clone = s.doc.clone();
            if s.commands.undo(&mut doc_clone) {
                s.doc = doc_clone;
                s.base_bmp_dirty = true;
            }
        }
        ToolbarItem::Redo => {
            let mut doc_clone = s.doc.clone();
            if s.commands.redo(&mut doc_clone) {
                s.doc = doc_clone;
                s.base_bmp_dirty = true;
            }
        }
        ToolbarItem::CopyImage => s.pending_events.push(EditorEvent::CopyImage),
        ToolbarItem::CopyPath => s.pending_events.push(EditorEvent::CopyPath),
        ToolbarItem::ConfirmPrivate => s.pending_events.push(EditorEvent::ConfirmPrivate),
    }
    let _ = s.render();
}

fn commit_drag_draft(s: &mut EditorSlot, draft: DragDraft) {
    let color = PALETTE[s.color_idx];
    let stroke = s.stroke_px;
    let preset = s.redaction_preset;

    match draft {
        DragDraft::TwoPoint { tool, start, end } => {
            let dx = (end.x - start.x).abs();
            let dy = (end.y - start.y).abs();
            if dx < 3.0 && dy < 3.0 {
                return;
            }
            match tool {
                ActiveTool::Arrow => {
                    s.apply_command(EditCommand::AddAnnotation(Annotation::Arrow {
                        id: AnnotationId::new_v7(),
                        start,
                        end,
                        stroke_px: stroke,
                        color,
                    }));
                }
                ActiveTool::Rect | ActiveTool::Ellipse | ActiveTool::Line => {
                    let kind = match tool {
                        ActiveTool::Rect => ShapeKind::Rect,
                        ActiveTool::Ellipse => ShapeKind::Ellipse,
                        _ => ShapeKind::Line,
                    };
                    s.apply_command(EditCommand::AddAnnotation(Annotation::Shape {
                        id: AnnotationId::new_v7(),
                        kind,
                        bounds: RectF {
                            left: start.x,
                            top: start.y,
                            right: end.x,
                            bottom: end.y,
                        },
                        stroke_px: stroke,
                        fill: None,
                        color,
                    }));
                }
                ActiveTool::Redaction => {
                    s.apply_command(EditCommand::AddRedaction(RedactionRegion {
                        id: AnnotationId::new_v7(),
                        rect: PhysicalRect {
                            left: start.x.min(end.x).round() as i32,
                            top: start.y.min(end.y).round() as i32,
                            right: start.x.max(end.x).round() as i32,
                            bottom: start.y.max(end.y).round() as i32,
                        },
                        style: preset.to_style(),
                    }));
                }
                ActiveTool::Crop => {
                    let l = start.x.min(end.x).round() as i32;
                    let t = start.y.min(end.y).round() as i32;
                    let r = start.x.max(end.x).round() as i32;
                    let b = start.y.max(end.y).round() as i32;
                    if r - l >= 8 && b - t >= 8 {
                        s.apply_command(EditCommand::SetCrop(Some(PhysicalRect {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        })));
                    }
                }
                _ => {}
            }
        }
        DragDraft::Poly { tool, points } => {
            if points.len() < 2 {
                return;
            }
            if tool == ActiveTool::Highlighter {
                s.apply_command(EditCommand::AddAnnotation(Annotation::Highlighter {
                    id: AnnotationId::new_v7(),
                    points,
                    stroke_px: (stroke * 3.8).max(16.0),
                    color: ColorRgba8::new(color.r, color.g, color.b, 110),
                }));
            } else {
                s.apply_command(EditCommand::AddAnnotation(Annotation::Freehand {
                    id: AnnotationId::new_v7(),
                    points,
                    stroke_px: stroke,
                    color,
                }));
            }
        }
    }
}

fn handle_editor_keydown(slot_rc: &Rc<RefCell<EditorSlot>>, key: u16) -> Option<LRESULT> {
    let ctrl_down = unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 };
    let shift_down = unsafe { (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 };
    let mut s = slot_rc.borrow_mut();

    if ctrl_down {
        match key {
            k if k == b'Z' as u16 => {
                let mut doc_clone = s.doc.clone();
                let changed = if shift_down {
                    s.commands.redo(&mut doc_clone)
                } else {
                    s.commands.undo(&mut doc_clone)
                };
                if changed {
                    s.doc = doc_clone;
                    s.base_bmp_dirty = true;
                    let _ = s.render();
                }
                return Some(LRESULT(0));
            }
            k if k == b'Y' as u16 => {
                let mut doc_clone = s.doc.clone();
                if s.commands.redo(&mut doc_clone) {
                    s.doc = doc_clone;
                    s.base_bmp_dirty = true;
                    let _ = s.render();
                }
                return Some(LRESULT(0));
            }
            k if k == b'C' as u16 => {
                s.pending_events.push(EditorEvent::CopyImage);
                return Some(LRESULT(0));
            }
            _ => {}
        }
    }

    match key {
        k if k == VK_ESCAPE.0 => {
            if s.drag.is_some() {
                s.drag = None;
                let _ = s.render();
            } else {
                s.pending_events.push(EditorEvent::RequestClose);
            }
            Some(LRESULT(0))
        }
        k if k == VK_RETURN.0 && (s.private_deferred || s.doc.has_pending_redactions()) => {
            s.pending_events.push(EditorEvent::ConfirmPrivate);
            Some(LRESULT(0))
        }
        k if k == b'T' as u16 => {
            s.active_tool = ActiveTool::Text;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'A' as u16 => {
            s.active_tool = ActiveTool::Arrow;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'R' as u16 => {
            s.active_tool = ActiveTool::Rect;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'O' as u16 => {
            s.active_tool = ActiveTool::Ellipse;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'L' as u16 => {
            s.active_tool = ActiveTool::Line;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'P' as u16 => {
            s.active_tool = ActiveTool::Freehand;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'H' as u16 => {
            s.active_tool = ActiveTool::Highlighter;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'N' as u16 => {
            s.active_tool = ActiveTool::StepBadge;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'B' as u16 => {
            s.active_tool = ActiveTool::Redaction;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'C' as u16 => {
            s.active_tool = ActiveTool::Crop;
            let _ = s.render();
            Some(LRESULT(0))
        }
        _ => None,
    }
}

#[allow(dead_code)]
fn _keep_cw_used() -> i32 {
    CW_USEDEFAULT
}
