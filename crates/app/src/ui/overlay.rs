use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::geometry::{
    build_logical_layout, DpiScale, LogicalMonitorLayout, LogicalPoint, LogicalRect,
    MonitorDescriptor, PhysicalRect,
};
use snip_core::ports::{CoreError, MonitorFrame};
use snip_core::state::{CaptureMode, CapturePrivacy};
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_platform_win::window_enum::{hit_test_window_with_bounds, CapturableWindow};
use windows::core::w;
use windows::core::HSTRING;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, GWL_USERDATA, IDC_CROSS,
    SW_SHOW, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ui::{
    create_brush, COLOR_ACCENT, COLOR_BG_ELEVATED, COLOR_BG_SURFACE, COLOR_BORDER_SUBTLE,
    COLOR_MASK, COLOR_TEXT_PRIMARY,
};

#[derive(Debug, Clone, PartialEq)]
pub enum OverlayOutcome {
    Selected {
        selection_dip: LogicalRect,
        ref_dpi: DpiScale,
        force_private_deferred: bool,
    },
    Fullscreen,
    StartTimer {
        seconds: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    },
    Cancelled,
}

#[derive(Default)]
struct SharedOverlayState {
    layouts: Vec<LogicalMonitorLayout>,
    mode: CaptureMode,
    include_window_borders: bool,
    capturable_windows: Vec<CapturableWindow>,
    hovered_window_idx: Option<usize>,
    is_dragging: bool,
    drag_start_dip: Option<LogicalPoint>,
    drag_current_dip: Option<LogicalPoint>,
    ref_dpi: DpiScale,
    initial_privacy: CapturePrivacy,
    outcome: Option<OverlayOutcome>,
    slots: Vec<Rc<RefCell<MonitorOverlaySlot>>>,
}

impl SharedOverlayState {
    fn current_selection_dip(&self) -> Option<LogicalRect> {
        let (a, b) = (self.drag_start_dip?, self.drag_current_dip?);
        let rect = LogicalRect::from_points(a, b);
        if rect.width() >= 2.0 && rect.height() >= 2.0 {
            Some(rect)
        } else {
            None
        }
    }

    fn current_highlight(&self) -> Option<(LogicalRect, DpiScale, Option<String>)> {
        match self.mode {
            CaptureMode::Window => {
                let idx = self.hovered_window_idx?;
                let win = self.capturable_windows.get(idx)?;
                let bounds = win.effective_bounds(self.include_window_borders);
                let (rect_dip, ref_dpi) = physical_rect_to_logical(bounds, &self.layouts)?;
                let label = win.display_label();
                let title = if label.is_empty() { None } else { Some(label) };
                Some((rect_dip, ref_dpi, title))
            }
            CaptureMode::Rect | CaptureMode::Fullscreen => self
                .current_selection_dip()
                .map(|r| (r, self.ref_dpi, None)),
        }
    }

    fn screen_px_to_dip(&self, pt: POINT) -> LogicalPoint {
        for layout in &self.layouts {
            let r = layout.physical_rect_px;
            if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                let s = layout.dpi.factor();
                return LogicalPoint {
                    x: layout.logical_rect_dip.left + (pt.x - r.left) as f32 / s,
                    y: layout.logical_rect_dip.top + (pt.y - r.top) as f32 / s,
                };
            }
        }
        if let Some(first) = self.layouts.first() {
            let s = first.dpi.factor();
            return LogicalPoint {
                x: first.logical_rect_dip.left + (pt.x - first.physical_rect_px.left) as f32 / s,
                y: first.logical_rect_dip.top + (pt.y - first.physical_rect_px.top) as f32 / s,
            };
        }
        LogicalPoint {
            x: pt.x as f32,
            y: pt.y as f32,
        }
    }

    fn dpi_at_screen_px(&self, pt: POINT) -> DpiScale {
        for layout in &self.layouts {
            let r = layout.physical_rect_px;
            if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                return layout.dpi;
            }
        }
        self.layouts.first().map(|l| l.dpi).unwrap_or_default()
    }

    fn render_all(&self) {
        let highlight = self.current_highlight();
        for slot in &self.slots {
            let _ = slot.borrow().render(highlight.as_ref());
        }
    }
}

pub fn physical_rect_to_logical(
    rect_px: PhysicalRect,
    layouts: &[LogicalMonitorLayout],
) -> Option<(LogicalRect, DpiScale)> {
    let mut best_area = 0i64;
    let mut best_dpi = layouts.first().map(|l| l.dpi).unwrap_or_default();
    let mut out_left = f32::INFINITY;
    let mut out_top = f32::INFINITY;
    let mut out_right = f32::NEG_INFINITY;
    let mut out_bottom = f32::NEG_INFINITY;
    let mut any = false;

    for layout in layouts {
        let Some(inter) = rect_px.intersect(layout.physical_rect_px) else {
            continue;
        };
        let area = i64::from(inter.width()) * i64::from(inter.height());
        if area > best_area {
            best_area = area;
            best_dpi = layout.dpi;
        }
        let s = layout.dpi.factor();
        let l =
            layout.logical_rect_dip.left + (inter.left - layout.physical_rect_px.left) as f32 / s;
        let t = layout.logical_rect_dip.top + (inter.top - layout.physical_rect_px.top) as f32 / s;
        let r =
            layout.logical_rect_dip.left + (inter.right - layout.physical_rect_px.left) as f32 / s;
        let b =
            layout.logical_rect_dip.top + (inter.bottom - layout.physical_rect_px.top) as f32 / s;
        out_left = out_left.min(l);
        out_top = out_top.min(t);
        out_right = out_right.max(r);
        out_bottom = out_bottom.max(b);
        any = true;
    }

    if !any {
        return None;
    }
    let logical = LogicalRect {
        left: out_left,
        top: out_top,
        right: out_right,
        bottom: out_bottom,
    };
    if logical.width() >= 2.0 && logical.height() >= 2.0 {
        Some((logical, best_dpi))
    } else {
        None
    }
}

enum ToolbarHit {
    SetMode(CaptureMode),
    ToggleWindowBorders,
    Outcome(OverlayOutcome),
}

struct MonitorOverlaySlot {
    hwnd: HWND,
    is_primary_bar: bool,
    layout: LogicalMonitorLayout,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    frame_bmp: ID2D1Bitmap1,
    dwrite: IDWriteFactory,
    shared: Rc<RefCell<SharedOverlayState>>,
}

impl MonitorOverlaySlot {
    fn toolbar_rects(&self) -> (D2D_RECT_F, [D2D_RECT_F; 5], Option<D2D_RECT_F>) {
        let scale = self.dpi.max(96) as f32 / 96.0;
        let width_dip = self.width_px as f32 / scale;
        let is_win_mode = self.shared.borrow().mode == CaptureMode::Window;
        let extra_w = if is_win_mode { 104.0 } else { 0.0 };
        let bar_w = 576.0f32 + extra_w;
        let bar_h = 38.0f32;
        let left = ((width_dip - bar_w) * 0.5).max(12.0);
        let top = 16.0f32;
        let bar = D2D_RECT_F {
            left,
            top,
            right: left + bar_w,
            bottom: top + bar_h,
        };
        let b_rect = D2D_RECT_F {
            left: left + 8.0,
            top: top + 5.0,
            right: left + 106.0,
            bottom: top + bar_h - 5.0,
        };
        let b_win = D2D_RECT_F {
            left: left + 114.0,
            top: top + 5.0,
            right: left + 196.0,
            bottom: top + bar_h - 5.0,
        };
        let (b_borders, right_cursor) = if is_win_mode {
            let r = D2D_RECT_F {
                left: left + 204.0,
                top: top + 5.0,
                right: left + 300.0,
                bottom: top + bar_h - 5.0,
            };
            (Some(r), left + 308.0)
        } else {
            (None, left + 204.0)
        };
        let b_full = D2D_RECT_F {
            left: right_cursor,
            top: top + 5.0,
            right: right_cursor + 152.0,
            bottom: top + bar_h - 5.0,
        };
        let b_timer = D2D_RECT_F {
            left: right_cursor + 160.0,
            top: top + 5.0,
            right: right_cursor + 248.0,
            bottom: top + bar_h - 5.0,
        };
        let b_cancel = D2D_RECT_F {
            left: right_cursor + 256.0,
            top: top + 5.0,
            right: left + bar_w - 8.0,
            bottom: top + bar_h - 5.0,
        };
        (bar, [b_rect, b_win, b_full, b_timer, b_cancel], b_borders)
    }

    fn hit_test_toolbar(&self, local_x_dip: f32, local_y_dip: f32) -> Option<ToolbarHit> {
        if !self.is_primary_bar {
            return None;
        }
        let (_, [b_rect, b_win, b_full, b_timer, b_cancel], b_borders) = self.toolbar_rects();
        if in_rect(local_x_dip, local_y_dip, b_rect) {
            return Some(ToolbarHit::SetMode(CaptureMode::Rect));
        }
        if in_rect(local_x_dip, local_y_dip, b_win) {
            return Some(ToolbarHit::SetMode(CaptureMode::Window));
        }
        if let Some(br) = b_borders {
            if in_rect(local_x_dip, local_y_dip, br) {
                return Some(ToolbarHit::ToggleWindowBorders);
            }
        }
        if in_rect(local_x_dip, local_y_dip, b_full) {
            return Some(ToolbarHit::Outcome(OverlayOutcome::Fullscreen));
        }
        if in_rect(local_x_dip, local_y_dip, b_timer) {
            let st = self.shared.borrow();
            return Some(ToolbarHit::Outcome(OverlayOutcome::StartTimer {
                seconds: 3,
                mode: st.mode,
                privacy: st.initial_privacy,
            }));
        }
        if in_rect(local_x_dip, local_y_dip, b_cancel) {
            return Some(ToolbarHit::Outcome(OverlayOutcome::Cancelled));
        }
        None
    }

    fn render(
        &self,
        highlight: Option<&(LogicalRect, DpiScale, Option<String>)>,
    ) -> Result<(), CoreError> {
        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("overlay GetBuffer: {e:?}")))?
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
                .map_err(|e| CoreError::DeviceLost(format!("CreateBitmapFromDxgiSurface: {e:?}")))?
        };

        let scale = self.dpi.max(96) as f32 / 96.0;
        let width_dip = self.width_px as f32 / scale;
        let height_dip = self.height_px as f32 / scale;

        let accent_brush = create_brush(&self.d2d_context, COLOR_ACCENT)?;
        let text_brush = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let surface_brush = create_brush(&self.d2d_context, COLOR_BG_SURFACE)?;
        let elevated_brush = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let border_brush = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let mask_brush = create_brush(&self.d2d_context, COLOR_MASK)?;

        let font: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("CreateTextFormat: {e:?}")))?
        };

        let global_sel_dip = highlight.map(|(r, _, _)| *r);
        let local_sel = global_sel_dip.and_then(|gs| gs.intersect(self.layout.logical_rect_dip));

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.DrawBitmap(
                &self.frame_bmp,
                Some(&D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: width_dip,
                    bottom: height_dip,
                }),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );

            if let Some(inter) = local_sel {
                let l = inter.left - self.layout.logical_rect_dip.left;
                let t = inter.top - self.layout.logical_rect_dip.top;
                let r = inter.right - self.layout.logical_rect_dip.left;
                let b = inter.bottom - self.layout.logical_rect_dip.top;

                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: width_dip,
                        bottom: t,
                    },
                    &mask_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: b,
                        right: width_dip,
                        bottom: height_dip,
                    },
                    &mask_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: t,
                        right: l,
                        bottom: b,
                    },
                    &mask_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: r,
                        top: t,
                        right: width_dip,
                        bottom: b,
                    },
                    &mask_brush,
                );
                self.d2d_context.DrawRectangle(
                    &D2D_RECT_F {
                        left: l,
                        top: t,
                        right: r,
                        bottom: b,
                    },
                    &accent_brush,
                    2.0,
                    None,
                );

                if let Some((gs, ref_dpi, win_title)) = highlight {
                    let ref_scale = ref_dpi.factor();
                    let w_px = (gs.width() * ref_scale).round() as i32;
                    let h_px = (gs.height() * ref_scale).round() as i32;
                    let text_str = match win_title {
                        Some(title) => {
                            let short: String = title.chars().take(44).collect();
                            format!("{w_px} x {h_px} px · {short}")
                        }
                        None => format!("{w_px} x {h_px} px"),
                    };
                    let pill_w = if win_title.is_some() {
                        380.0f32.min((width_dip - 16.0).max(160.0))
                    } else {
                        114.0
                    };
                    let label = HSTRING::from(text_str);
                    if let Ok(layout) =
                        self.dwrite
                            .CreateTextLayout(label.as_wide(), &font, pill_w - 14.0, 24.0)
                    {
                        let pill_y = if t >= 32.0 { t - 28.0 } else { b + 6.0 };
                        self.d2d_context.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: l,
                                    top: pill_y,
                                    right: l + pill_w,
                                    bottom: pill_y + 24.0,
                                },
                                radiusX: 6.0,
                                radiusY: 6.0,
                            },
                            &surface_brush,
                        );
                        self.d2d_context.DrawTextLayout(
                            D2D_POINT_2F {
                                x: l + 8.0,
                                y: pill_y + 3.0,
                            },
                            &layout,
                            &text_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            } else {
                // Dim inactive overlay slightly to make crosshairs stand out
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: width_dip,
                        bottom: height_dip,
                    },
                    &mask_brush,
                );
            }

            if self.is_primary_bar {
                let (active_mode, include_borders) = {
                    let st = self.shared.borrow();
                    (st.mode, st.include_window_borders)
                };
                let (bar, [b_rect, b_win, b_full, b_timer, b_cancel], b_borders) =
                    self.toolbar_rects();
                self.d2d_context.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: bar,
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &surface_brush,
                );
                self.d2d_context.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: bar,
                        radiusX: 10.0,
                        radiusY: 10.0,
                    },
                    &border_brush,
                    1.0,
                    None,
                );

                let mut draw_rects: Vec<(D2D_RECT_F, bool, &str)> = vec![
                    (b_rect, active_mode == CaptureMode::Rect, "Rectángulo"),
                    (b_win, active_mode == CaptureMode::Window, "Ventana"),
                ];
                if let Some(br) = b_borders {
                    draw_rects.push((
                        br,
                        include_borders,
                        if include_borders {
                            "Con bordes"
                        } else {
                            "Sin sombras"
                        },
                    ));
                }
                draw_rects.push((b_full, false, "Pantalla completa"));
                draw_rects.push((b_timer, false, "Temp. 3s"));
                draw_rects.push((b_cancel, false, "Cancelar (Esc)"));

                for (rect, is_active, txt) in draw_rects {
                    self.d2d_context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        &elevated_brush,
                    );
                    if is_active {
                        self.d2d_context.DrawRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect,
                                radiusX: 6.0,
                                radiusY: 6.0,
                            },
                            &accent_brush,
                            1.25,
                            None,
                        );
                    }
                    let h = HSTRING::from(txt);
                    if let Ok(tl) = self.dwrite.CreateTextLayout(
                        h.as_wide(),
                        &font,
                        (rect.right - rect.left - 8.0).max(20.0),
                        24.0,
                    ) {
                        self.d2d_context.DrawTextLayout(
                            D2D_POINT_2F {
                                x: rect.left + 10.0,
                                y: rect.top + 5.0,
                            },
                            &tl,
                            &text_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }

                if self.shared.borrow().initial_privacy == CapturePrivacy::PrivateDeferred {
                    let badge = D2D_RECT_F {
                        left: bar.left,
                        top: bar.bottom + 8.0,
                        right: bar.right,
                        bottom: bar.bottom + 34.0,
                    };
                    self.d2d_context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: badge,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &surface_brush,
                    );
                    let priv_txt = HSTRING::from(
                        "Modo privado: censura/edita antes de copiar al portapapeles",
                    );
                    if let Ok(tl) = self.dwrite.CreateTextLayout(
                        priv_txt.as_wide(),
                        &font,
                        (badge.right - badge.left - 16.0).max(40.0),
                        22.0,
                    ) {
                        self.d2d_context.DrawTextLayout(
                            D2D_POINT_2F {
                                x: badge.left + 12.0,
                                y: badge.top + 4.0,
                            },
                            &tl,
                            &accent_brush,
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }
                }
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("overlay EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("overlay Present: {e:?}")))?;
        }

        Ok(())
    }
}

pub struct OverlayController {
    shared: Rc<RefCell<SharedOverlayState>>,
}

impl OverlayController {
    pub fn open(
        bundle: &AdapterBundle,
        monitors: &[MonitorDescriptor],
        frames: &[MonitorFrame],
        initial_mode: CaptureMode,
        initial_privacy: CapturePrivacy,
        capturable_windows: Vec<CapturableWindow>,
    ) -> Result<Self, CoreError> {
        register_overlay_class();

        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("DWriteCreateFactory: {e:?}")))?
        };
        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let layouts = build_logical_layout(monitors);
        let initial_hover = if initial_mode == CaptureMode::Window {
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            hit_test_window_with_bounds(&capturable_windows, pt.x, pt.y, false).and_then(|w| {
                capturable_windows
                    .iter()
                    .position(|c| c.hwnd_raw == w.hwnd_raw)
            })
        } else {
            None
        };
        let shared = Rc::new(RefCell::new(SharedOverlayState {
            layouts: layouts.clone(),
            mode: initial_mode,
            capturable_windows,
            hovered_window_idx: initial_hover,
            ref_dpi: monitors.first().map(|m| m.dpi_scale()).unwrap_or_default(),
            initial_privacy,
            ..Default::default()
        }));

        for (idx, mon) in monitors.iter().enumerate() {
            let frame = frames
                .iter()
                .find(|f| f.monitor_id == mon.id)
                .or_else(|| frames.first())
                .ok_or_else(|| CoreError::CaptureUnsupported("missing monitor frame".into()))?;
            let layout = layouts
                .iter()
                .find(|l| l.monitor_id == mon.id)
                .cloned()
                .ok_or_else(|| CoreError::CaptureUnsupported("missing monitor layout".into()))?;

            let w_px = mon.rect_px.width().max(1) as u32;
            let h_px = mon.rect_px.height().max(1) as u32;

            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                    w!("SnipAppOverlayClass"),
                    w!("Snipping Overlay"),
                    WS_POPUP,
                    mon.rect_px.left,
                    mon.rect_px.top,
                    w_px as i32,
                    h_px as i32,
                    None,
                    None,
                    hinstance,
                    None,
                )
                .map_err(|e| {
                    CoreError::CaptureUnsupported(format!("CreateWindowExW overlay: {e:?}"))
                })?
            };

            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(mon.dpi_x).max(96);
            let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w_px,
                Height: h_px,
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
                    .map_err(|e| CoreError::DeviceLost(format!("CreateSwapChainForHwnd: {e:?}")))?
            };
            let d2d_dc: ID2D1DeviceContext = unsafe {
                bundle
                    .d2d_device
                    .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                    .map_err(|e| CoreError::DeviceLost(format!("CreateDeviceContext: {e:?}")))?
            };

            let bmp_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: dpi as f32,
                dpiY: dpi as f32,
                ..Default::default()
            };
            let frame_bmp = unsafe {
                d2d_dc
                    .CreateBitmap(
                        D2D_SIZE_U {
                            width: frame.width,
                            height: frame.height,
                        },
                        Some(frame.bgra_bytes.as_ptr().cast()),
                        frame.width * 4,
                        &bmp_props,
                    )
                    .map_err(|e| CoreError::DeviceLost(format!("overlay CreateBitmap: {e:?}")))?
            };

            let slot = Rc::new(RefCell::new(MonitorOverlaySlot {
                hwnd,
                is_primary_bar: idx == 0,
                layout,
                dpi,
                width_px: w_px,
                height_px: h_px,
                swapchain,
                d2d_context: d2d_dc,
                frame_bmp,
                dwrite: dwrite.clone(),
                shared: Rc::clone(&shared),
            }));

            let raw_ptr = Rc::into_raw(Rc::clone(&slot));
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_USERDATA, raw_ptr as isize);
                let _ = ShowWindow(hwnd, SW_SHOW);
                if idx == 0 {
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(hwnd);
                }
            }
            let init_hl = shared.borrow().current_highlight();
            slot.borrow().render(init_hl.as_ref())?;
            shared.borrow_mut().slots.push(slot);
        }

        Ok(Self { shared })
    }

    pub fn take_outcome(&self) -> Option<OverlayOutcome> {
        self.shared.borrow_mut().outcome.take()
    }
}

impl Drop for OverlayController {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let slots: Vec<Rc<RefCell<MonitorOverlaySlot>>> = {
            let mut st = self.shared.borrow_mut();
            std::mem::take(&mut st.slots)
        };
        for slot in slots {
            let hwnd = slot.borrow().hwnd;
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
                drop(slot);
                if ptr != 0 {
                    drop(Rc::from_raw(ptr as *const RefCell<MonitorOverlaySlot>));
                }
            }
        }
    }
}

fn in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn register_overlay_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: w!("SnipAppOverlayClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        return LRESULT(0);
    }

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<MonitorOverlaySlot>;
    if !slot_ptr.is_null() {
        let slot_rc = Rc::from_raw(slot_ptr);
        let shared = Rc::clone(&slot_rc.borrow().shared);

        let handled = match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let hl = shared.borrow().current_highlight();
                let _ = slot_rc.borrow().render(hl.as_ref());
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let toolbar_hit = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    s.hit_test_toolbar(x_px / scale, y_px / scale)
                };
                if let Some(hit) = toolbar_hit {
                    match hit {
                        ToolbarHit::Outcome(outcome) => {
                            shared.borrow_mut().outcome = Some(outcome);
                        }
                        ToolbarHit::SetMode(next_mode) => {
                            {
                                let mut st = shared.borrow_mut();
                                st.mode = next_mode;
                                st.is_dragging = false;
                                st.drag_start_dip = None;
                                st.drag_current_dip = None;
                                if next_mode == CaptureMode::Window {
                                    let mut pt = POINT::default();
                                    let _ = GetCursorPos(&mut pt);
                                    st.hovered_window_idx = hit_test_window_with_bounds(
                                        &st.capturable_windows,
                                        pt.x,
                                        pt.y,
                                        st.include_window_borders,
                                    )
                                    .and_then(|w| {
                                        st.capturable_windows
                                            .iter()
                                            .position(|c| c.hwnd_raw == w.hwnd_raw)
                                    });
                                } else {
                                    st.hovered_window_idx = None;
                                }
                            }
                            shared.borrow().render_all();
                        }
                        ToolbarHit::ToggleWindowBorders => {
                            {
                                let mut st = shared.borrow_mut();
                                st.include_window_borders = !st.include_window_borders;
                                if st.mode == CaptureMode::Window {
                                    let mut pt = POINT::default();
                                    let _ = GetCursorPos(&mut pt);
                                    st.hovered_window_idx = hit_test_window_with_bounds(
                                        &st.capturable_windows,
                                        pt.x,
                                        pt.y,
                                        st.include_window_borders,
                                    )
                                    .and_then(|w| {
                                        st.capturable_windows
                                            .iter()
                                            .position(|c| c.hwnd_raw == w.hwnd_raw)
                                    });
                                }
                            }
                            shared.borrow().render_all();
                        }
                    }
                    Some(LRESULT(0))
                } else if shared.borrow().mode == CaptureMode::Window {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let mut st = shared.borrow_mut();
                    let inc_borders = st.include_window_borders;
                    let hit_bounds = hit_test_window_with_bounds(
                        &st.capturable_windows,
                        pt.x,
                        pt.y,
                        inc_borders,
                    )
                    .map(|w| w.effective_bounds(inc_borders))
                    .or_else(|| {
                        st.hovered_window_idx
                            .and_then(|i| st.capturable_windows.get(i))
                            .map(|w| w.effective_bounds(inc_borders))
                    });
                    if let Some(bounds_px) = hit_bounds {
                        if let Some((selection_dip, ref_dpi)) =
                            physical_rect_to_logical(bounds_px, &st.layouts)
                        {
                            let shift_held =
                                (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                            let force_private_deferred =
                                shift_held || st.initial_privacy == CapturePrivacy::PrivateDeferred;
                            st.outcome = Some(OverlayOutcome::Selected {
                                selection_dip,
                                ref_dpi,
                                force_private_deferred,
                            });
                        }
                    }
                    Some(LRESULT(0))
                } else {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    {
                        let mut st = shared.borrow_mut();
                        let start_dip = st.screen_px_to_dip(pt);
                        st.ref_dpi = st.dpi_at_screen_px(pt);
                        st.drag_start_dip = Some(start_dip);
                        st.drag_current_dip = Some(start_dip);
                        st.is_dragging = true;
                    }
                    let _ = SetCapture(hwnd);
                    let _ = SetFocus(hwnd);
                    Some(LRESULT(0))
                }
            }
            WM_MOUSEMOVE => {
                let (dragging, mode) = {
                    let st = shared.borrow();
                    (st.is_dragging, st.mode)
                };
                if dragging {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    {
                        let mut st = shared.borrow_mut();
                        let cur_dip = st.screen_px_to_dip(pt);
                        st.drag_current_dip = Some(cur_dip);
                    }
                    shared.borrow().render_all();
                    Some(LRESULT(0))
                } else if mode == CaptureMode::Window {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let changed = {
                        let mut st = shared.borrow_mut();
                        let next_idx = hit_test_window_with_bounds(
                            &st.capturable_windows,
                            pt.x,
                            pt.y,
                            st.include_window_borders,
                        )
                        .and_then(|w| {
                            st.capturable_windows
                                .iter()
                                .position(|c| c.hwnd_raw == w.hwnd_raw)
                        });
                        if next_idx != st.hovered_window_idx {
                            st.hovered_window_idx = next_idx;
                            true
                        } else {
                            false
                        }
                    };
                    if changed {
                        shared.borrow().render_all();
                    }
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_LBUTTONUP => {
                let was_dragging = {
                    let mut st = shared.borrow_mut();
                    let was = st.is_dragging;
                    st.is_dragging = false;
                    was
                };
                if was_dragging {
                    let _ = ReleaseCapture();
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let final_sel = {
                        let mut st = shared.borrow_mut();
                        let cur_dip = st.screen_px_to_dip(pt);
                        st.drag_current_dip = Some(cur_dip);
                        let sel = st.current_selection_dip();
                        let ref_dpi = st.ref_dpi;
                        let shift_held = (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                        let force_private_deferred =
                            shift_held || st.initial_privacy == CapturePrivacy::PrivateDeferred;
                        if let Some(r) = sel {
                            if r.width() >= 4.0 && r.height() >= 4.0 {
                                st.outcome = Some(OverlayOutcome::Selected {
                                    selection_dip: r,
                                    ref_dpi,
                                    force_private_deferred,
                                });
                            } else {
                                st.drag_start_dip = None;
                                st.drag_current_dip = None;
                            }
                        } else {
                            st.drag_start_dip = None;
                            st.drag_current_dip = None;
                        }
                        st.outcome.is_none()
                    };
                    if final_sel {
                        shared.borrow().render_all();
                    }
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_RBUTTONDOWN | WM_CLOSE => {
                shared.borrow_mut().outcome = Some(OverlayOutcome::Cancelled);
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                if wparam.0 == VK_ESCAPE.0 as usize {
                    shared.borrow_mut().outcome = Some(OverlayOutcome::Cancelled);
                    Some(LRESULT(0))
                } else if wparam.0 == b'R' as usize {
                    {
                        let mut st = shared.borrow_mut();
                        st.mode = CaptureMode::Rect;
                        st.hovered_window_idx = None;
                    }
                    shared.borrow().render_all();
                    Some(LRESULT(0))
                } else if wparam.0 == b'W' as usize {
                    {
                        let mut st = shared.borrow_mut();
                        st.mode = CaptureMode::Window;
                        st.is_dragging = false;
                        st.drag_start_dip = None;
                        st.drag_current_dip = None;
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        st.hovered_window_idx = hit_test_window_with_bounds(
                            &st.capturable_windows,
                            pt.x,
                            pt.y,
                            st.include_window_borders,
                        )
                        .and_then(|w| {
                            st.capturable_windows
                                .iter()
                                .position(|c| c.hwnd_raw == w.hwnd_raw)
                        });
                    }
                    shared.borrow().render_all();
                    Some(LRESULT(0))
                } else if wparam.0 == b'B' as usize && shared.borrow().mode == CaptureMode::Window {
                    {
                        let mut st = shared.borrow_mut();
                        st.include_window_borders = !st.include_window_borders;
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        st.hovered_window_idx = hit_test_window_with_bounds(
                            &st.capturable_windows,
                            pt.x,
                            pt.y,
                            st.include_window_borders,
                        )
                        .and_then(|w| {
                            st.capturable_windows
                                .iter()
                                .position(|c| c.hwnd_raw == w.hwnd_raw)
                        });
                    }
                    shared.borrow().render_all();
                    Some(LRESULT(0))
                } else {
                    None
                }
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
