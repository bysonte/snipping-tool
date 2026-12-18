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
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_INTERPOLATION_MODE_LINEAR,
    D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, ScreenToClient, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetCursor, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, GWL_USERDATA,
    IDC_ARROW, IDC_CROSS, IDC_HAND, SW_SHOW, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ui::icons::{draw_icon, UiIcon};
use crate::ui::{
    create_brush, create_text_format, draw_aligned_text, draw_glass_panel, draw_soft_shadow,
    draw_vertical_divider, measure_text_width, COLOR_ACCENT_BORDER, COLOR_ACCENT_BRIGHT,
    COLOR_ACCENT_TINT, COLOR_BG_ELEVATED, COLOR_BG_SURFACE, COLOR_BORDER_STRONG,
    COLOR_BORDER_SUBTLE, COLOR_DANGER, COLOR_DANGER_TINT, COLOR_GHOST_HOVER, COLOR_MASK,
    COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY, COLOR_WARNING, COLOR_WARNING_BORDER,
    COLOR_WARNING_TINT,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarButtonId {
    RectMode,
    WindowMode,
    WindowBorders,
    Fullscreen,
    Timer3s,
    Cancel,
}

#[derive(Default)]
struct SharedOverlayState {
    layouts: Vec<LogicalMonitorLayout>,
    mode: CaptureMode,
    include_window_borders: bool,
    capturable_windows: Vec<CapturableWindow>,
    hovered_window_idx: Option<usize>,
    hover_hit: Option<ToolbarButtonId>,
    cursor_dip: Option<LogicalPoint>,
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

struct ToolbarLayout {
    bar: D2D_RECT_F,
    div1_x: f32,
    div2_x: f32,
    buttons: Vec<(ToolbarButtonId, D2D_RECT_F)>,
}

impl MonitorOverlaySlot {
    fn toolbar_layout(&self) -> ToolbarLayout {
        let scale = self.dpi.max(96) as f32 / 96.0;
        let width_dip = self.width_px as f32 / scale;
        let is_win_mode = self.shared.borrow().mode == CaptureMode::Window;
        let extra_w = if is_win_mode { 122.0 } else { 0.0 };
        let bar_w = 508.0f32 + extra_w;
        let bar_h = 46.0f32;
        let left = ((width_dip - bar_w) * 0.5).max(12.0);
        let top = 20.0f32;
        let btn_t = top + 6.0;
        let btn_b = top + bar_h - 6.0;

        let bar = D2D_RECT_F {
            left,
            top,
            right: left + bar_w,
            bottom: top + bar_h,
        };

        let mut x = left + 8.0;
        let mut buttons = Vec::with_capacity(6);
        let add = |buttons: &mut Vec<(ToolbarButtonId, D2D_RECT_F)>,
                   x: &mut f32,
                   id: ToolbarButtonId,
                   w: f32| {
            buttons.push((
                id,
                D2D_RECT_F {
                    left: *x,
                    top: btn_t,
                    right: *x + w,
                    bottom: btn_b,
                },
            ));
            *x += w + 4.0;
        };

        add(&mut buttons, &mut x, ToolbarButtonId::RectMode, 110.0);
        add(&mut buttons, &mut x, ToolbarButtonId::WindowMode, 96.0);
        add(&mut buttons, &mut x, ToolbarButtonId::Fullscreen, 100.0);

        let div1_x = x + 3.0;
        x += 11.0;

        if is_win_mode {
            add(&mut buttons, &mut x, ToolbarButtonId::WindowBorders, 118.0);
        }
        add(&mut buttons, &mut x, ToolbarButtonId::Timer3s, 68.0);

        let div2_x = x + 3.0;
        x += 11.0;

        add(&mut buttons, &mut x, ToolbarButtonId::Cancel, 34.0);

        ToolbarLayout {
            bar,
            div1_x,
            div2_x,
            buttons,
        }
    }

    fn hit_test_toolbar_btn(&self, local_x_dip: f32, local_y_dip: f32) -> Option<ToolbarButtonId> {
        if !self.is_primary_bar {
            return None;
        }
        let tl = self.toolbar_layout();
        for (id, rect) in tl.buttons {
            if in_rect(local_x_dip, local_y_dip, rect) {
                return Some(id);
            }
        }
        None
    }

    fn is_over_toolbar_bar(&self, local_x_dip: f32, local_y_dip: f32) -> bool {
        if !self.is_primary_bar {
            return false;
        }
        in_rect(local_x_dip, local_y_dip, self.toolbar_layout().bar)
    }

    fn hit_test_toolbar(&self, local_x_dip: f32, local_y_dip: f32) -> Option<ToolbarHit> {
        let btn = self.hit_test_toolbar_btn(local_x_dip, local_y_dip)?;
        Some(match btn {
            ToolbarButtonId::RectMode => ToolbarHit::SetMode(CaptureMode::Rect),
            ToolbarButtonId::WindowMode => ToolbarHit::SetMode(CaptureMode::Window),
            ToolbarButtonId::WindowBorders => ToolbarHit::ToggleWindowBorders,
            ToolbarButtonId::Fullscreen => ToolbarHit::Outcome(OverlayOutcome::Fullscreen),
            ToolbarButtonId::Timer3s => {
                let st = self.shared.borrow();
                ToolbarHit::Outcome(OverlayOutcome::StartTimer {
                    seconds: 3,
                    mode: st.mode,
                    privacy: st.initial_privacy,
                })
            }
            ToolbarButtonId::Cancel => ToolbarHit::Outcome(OverlayOutcome::Cancelled),
        })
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

        let accent_bright = create_brush(&self.d2d_context, COLOR_ACCENT_BRIGHT)?;
        let accent_tint = create_brush(&self.d2d_context, COLOR_ACCENT_TINT)?;
        let accent_border = create_brush(&self.d2d_context, COLOR_ACCENT_BORDER)?;
        let ghost_hover = create_brush(&self.d2d_context, COLOR_GHOST_HOVER)?;
        let danger_tint = create_brush(&self.d2d_context, COLOR_DANGER_TINT)?;
        let danger_brush = create_brush(&self.d2d_context, COLOR_DANGER)?;
        let text_primary = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let text_secondary = create_brush(&self.d2d_context, COLOR_TEXT_SECONDARY)?;
        let mask_brush = create_brush(&self.d2d_context, COLOR_MASK)?;
        let contrast_brush = create_brush(
            &self.d2d_context,
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.45,
            },
        )?;
        let guide_brush = create_brush(
            &self.d2d_context,
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.22,
            },
        )?;
        let warning_brush = create_brush(&self.d2d_context, COLOR_WARNING)?;

        let btn_fmt = create_text_format(
            &self.dwrite,
            12.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let badge_fmt = create_text_format(
            &self.dwrite,
            12.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let priv_fmt = create_text_format(
            &self.dwrite,
            12.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;

        let (active_mode, include_borders, hover_hit, cursor_dip, initial_privacy, is_dragging) = {
            let st = self.shared.borrow();
            (
                st.mode,
                st.include_window_borders,
                st.hover_hit,
                st.cursor_dip,
                st.initial_privacy,
                st.is_dragging,
            )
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
                        left: l - 1.0,
                        top: t - 1.0,
                        right: r + 1.0,
                        bottom: b + 1.0,
                    },
                    &contrast_brush,
                    1.5,
                    None,
                );
                self.d2d_context.DrawRectangle(
                    &D2D_RECT_F {
                        left: l,
                        top: t,
                        right: r,
                        bottom: b,
                    },
                    &accent_bright,
                    1.5,
                    None,
                );

                let arm = 10.0f32.min((r - l) * 0.35).min((b - t) * 0.35);
                if arm >= 4.0 {
                    let corners = [
                        (l, t, 1.0f32, 1.0f32),
                        (r, t, -1.0, 1.0),
                        (l, b, 1.0, -1.0),
                        (r, b, -1.0, -1.0),
                    ];
                    for (cx, cy, dx, dy) in corners {
                        self.d2d_context.DrawLine(
                            D2D_POINT_2F { x: cx, y: cy },
                            D2D_POINT_2F {
                                x: cx + arm * dx,
                                y: cy,
                            },
                            &text_primary,
                            2.5,
                            None,
                        );
                        self.d2d_context.DrawLine(
                            D2D_POINT_2F { x: cx, y: cy },
                            D2D_POINT_2F {
                                x: cx,
                                y: cy + arm * dy,
                            },
                            &text_primary,
                            2.5,
                            None,
                        );
                    }
                }

                if let Some((gs, ref_dpi, win_title)) = highlight {
                    let ref_scale = ref_dpi.factor();
                    let w_px = (gs.width() * ref_scale).round() as i32;
                    let h_px = (gs.height() * ref_scale).round() as i32;
                    let text_str = match win_title {
                        Some(title) => {
                            let short: String = title.chars().take(42).collect();
                            format!("{w_px} × {h_px} px  ·  {short}")
                        }
                        None => format!("{w_px} × {h_px} px"),
                    };
                    let txt_w = measure_text_width(&self.dwrite, &text_str, &badge_fmt).ceil();
                    let pill_w = (txt_w + 20.0).clamp(96.0, (width_dip - 24.0).max(120.0));
                    let pill_h = 26.0f32;
                    let pill_x = l.clamp(8.0, (width_dip - pill_w - 8.0).max(8.0));
                    let pill_y = if t >= pill_h + 10.0 {
                        t - pill_h - 6.0
                    } else if b + pill_h + 10.0 <= height_dip {
                        b + 6.0
                    } else {
                        (t + 8.0).clamp(8.0, (height_dip - pill_h - 8.0).max(8.0))
                    };
                    let pill_rect = D2D_RECT_F {
                        left: pill_x,
                        top: pill_y,
                        right: pill_x + pill_w,
                        bottom: pill_y + pill_h,
                    };
                    let _ = draw_soft_shadow(&self.d2d_context, pill_rect, 7.0, 6.0);
                    let _ = draw_glass_panel(
                        &self.d2d_context,
                        pill_rect,
                        7.0,
                        COLOR_BG_SURFACE,
                        COLOR_BORDER_STRONG,
                    );
                    draw_aligned_text(
                        &self.d2d_context,
                        &self.dwrite,
                        &text_str,
                        &badge_fmt,
                        pill_rect,
                        &text_primary,
                    );
                }
            } else {
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: width_dip,
                        bottom: height_dip,
                    },
                    &mask_brush,
                );

                if active_mode == CaptureMode::Rect && !is_dragging {
                    if let Some(cp) = cursor_dip {
                        let lr = self.layout.logical_rect_dip;
                        if cp.x >= lr.left
                            && cp.x <= lr.right
                            && cp.y >= lr.top
                            && cp.y <= lr.bottom
                        {
                            let lx = cp.x - self.layout.logical_rect_dip.left;
                            let ly = cp.y - self.layout.logical_rect_dip.top;
                            if !self.is_over_toolbar_bar(lx, ly) {
                                self.d2d_context.DrawLine(
                                    D2D_POINT_2F { x: lx, y: 0.0 },
                                    D2D_POINT_2F {
                                        x: lx,
                                        y: height_dip,
                                    },
                                    &guide_brush,
                                    1.0,
                                    None,
                                );
                                self.d2d_context.DrawLine(
                                    D2D_POINT_2F { x: 0.0, y: ly },
                                    D2D_POINT_2F {
                                        x: width_dip,
                                        y: ly,
                                    },
                                    &guide_brush,
                                    1.0,
                                    None,
                                );
                            }
                        }
                    }
                }
            }

            if self.is_primary_bar {
                let tl = self.toolbar_layout();
                let _ = draw_soft_shadow(&self.d2d_context, tl.bar, 14.0, 14.0);
                let _ = draw_glass_panel(
                    &self.d2d_context,
                    tl.bar,
                    14.0,
                    COLOR_BG_SURFACE,
                    COLOR_BORDER_STRONG,
                );
                let _ = draw_vertical_divider(
                    &self.d2d_context,
                    tl.div1_x,
                    tl.bar.top + 10.0,
                    tl.bar.bottom - 10.0,
                );
                let _ = draw_vertical_divider(
                    &self.d2d_context,
                    tl.div2_x,
                    tl.bar.top + 10.0,
                    tl.bar.bottom - 10.0,
                );

                for (id, rect) in tl.buttons {
                    let is_active = match id {
                        ToolbarButtonId::RectMode => active_mode == CaptureMode::Rect,
                        ToolbarButtonId::WindowMode => active_mode == CaptureMode::Window,
                        ToolbarButtonId::WindowBorders => include_borders,
                        _ => false,
                    };
                    let is_hover = hover_hit == Some(id);
                    let is_cancel = id == ToolbarButtonId::Cancel;

                    let rr = D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 9.0,
                        radiusY: 9.0,
                    };

                    if is_cancel {
                        if is_hover {
                            self.d2d_context.FillRoundedRectangle(&rr, &danger_tint);
                        }
                    } else if is_active {
                        self.d2d_context.FillRoundedRectangle(&rr, &accent_tint);
                        self.d2d_context
                            .DrawRoundedRectangle(&rr, &accent_border, 1.0, None);
                    } else if is_hover {
                        self.d2d_context.FillRoundedRectangle(&rr, &ghost_hover);
                    }

                    let (icon, label_opt) = match id {
                        ToolbarButtonId::RectMode => (UiIcon::Crop, Some("Rectángulo")),
                        ToolbarButtonId::WindowMode => (UiIcon::Window, Some("Ventana")),
                        ToolbarButtonId::Fullscreen => (UiIcon::Monitor, Some("Pantalla")),
                        ToolbarButtonId::WindowBorders => (
                            UiIcon::WindowBorders,
                            Some(if include_borders {
                                "Con bordes"
                            } else {
                                "Sin sombras"
                            }),
                        ),
                        ToolbarButtonId::Timer3s => (UiIcon::Timer, Some("3 s")),
                        ToolbarButtonId::Cancel => (UiIcon::Close, None),
                    };

                    let icon_brush = if is_cancel {
                        if is_hover {
                            &danger_brush
                        } else {
                            &text_secondary
                        }
                    } else if is_active {
                        &accent_bright
                    } else if is_hover {
                        &text_primary
                    } else {
                        &text_secondary
                    };

                    let cy = (rect.top + rect.bottom) * 0.5;
                    if let Some(lbl) = label_opt {
                        let _ = draw_icon(
                            &self.d2d_context,
                            icon,
                            rect.left + 16.0,
                            cy,
                            15.0,
                            icon_brush,
                        );
                        let lbl_rect = D2D_RECT_F {
                            left: rect.left + 28.0,
                            top: rect.top,
                            right: rect.right - 6.0,
                            bottom: rect.bottom,
                        };
                        let txt_brush = if is_active || is_hover {
                            &text_primary
                        } else {
                            &text_secondary
                        };
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            lbl,
                            &btn_fmt,
                            lbl_rect,
                            txt_brush,
                        );
                    } else {
                        let cx = (rect.left + rect.right) * 0.5;
                        let _ = draw_icon(&self.d2d_context, icon, cx, cy, 15.0, icon_brush);
                    }
                }

                if initial_privacy == CapturePrivacy::PrivateDeferred {
                    let badge_txt = "Modo privado · censurá antes de copiar al portapapeles";
                    let tw = measure_text_width(&self.dwrite, badge_txt, &priv_fmt).ceil();
                    let badge_w = (tw + 44.0).min((width_dip - 24.0).max(200.0));
                    let badge_x = ((width_dip - badge_w) * 0.5).max(12.0);
                    let badge = D2D_RECT_F {
                        left: badge_x,
                        top: tl.bar.bottom + 10.0,
                        right: badge_x + badge_w,
                        bottom: tl.bar.bottom + 38.0,
                    };
                    let _ = draw_soft_shadow(&self.d2d_context, badge, 10.0, 8.0);
                    let _ = draw_glass_panel(
                        &self.d2d_context,
                        badge,
                        10.0,
                        COLOR_BG_SURFACE,
                        COLOR_WARNING_BORDER,
                    );
                    let tint_bg = create_brush(&self.d2d_context, COLOR_WARNING_TINT)?;
                    self.d2d_context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: badge,
                            radiusX: 10.0,
                            radiusY: 10.0,
                        },
                        &tint_bg,
                    );
                    let _ = draw_icon(
                        &self.d2d_context,
                        UiIcon::Shield,
                        badge.left + 18.0,
                        (badge.top + badge.bottom) * 0.5,
                        14.0,
                        &warning_brush,
                    );
                    draw_aligned_text(
                        &self.d2d_context,
                        &self.dwrite,
                        badge_txt,
                        &priv_fmt,
                        D2D_RECT_F {
                            left: badge.left + 32.0,
                            top: badge.top,
                            right: badge.right - 12.0,
                            bottom: badge.bottom,
                        },
                        &warning_brush,
                    );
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

        let _ = COLOR_BG_ELEVATED;
        let _ = COLOR_BORDER_SUBTLE;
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
            WM_SETCURSOR => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut local = pt;
                let _ = ScreenToClient(hwnd, &mut local);
                let (x_dip, y_dip) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (local.x as f32 / scale, local.y as f32 / scale)
                };
                let (btn_hit, over_bar, mode) = {
                    let s = slot_rc.borrow();
                    (
                        s.hit_test_toolbar_btn(x_dip, y_dip),
                        s.is_over_toolbar_bar(x_dip, y_dip),
                        shared.borrow().mode,
                    )
                };
                let cursor_id = if btn_hit.is_some() || (mode == CaptureMode::Window && !over_bar) {
                    IDC_HAND
                } else if over_bar {
                    IDC_ARROW
                } else {
                    IDC_CROSS
                };
                if let Ok(cur) = LoadCursorW(None, cursor_id) {
                    SetCursor(cur);
                }
                Some(LRESULT(1))
            }
            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (local_x_dip, local_y_dip) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale)
                };
                let next_btn_hit = slot_rc
                    .borrow()
                    .hit_test_toolbar_btn(local_x_dip, local_y_dip);
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);

                let (dragging, mode) = {
                    let st = shared.borrow();
                    (st.is_dragging, st.mode)
                };

                if dragging {
                    {
                        let mut st = shared.borrow_mut();
                        let cur_dip = st.screen_px_to_dip(pt);
                        st.drag_current_dip = Some(cur_dip);
                        st.cursor_dip = Some(cur_dip);
                        st.hover_hit = next_btn_hit;
                    }
                    shared.borrow().render_all();
                    Some(LRESULT(0))
                } else if mode == CaptureMode::Window {
                    let changed = {
                        let mut st = shared.borrow_mut();
                        let cur_dip = st.screen_px_to_dip(pt);
                        st.cursor_dip = Some(cur_dip);
                        let over_bar = slot_rc
                            .borrow()
                            .is_over_toolbar_bar(local_x_dip, local_y_dip);
                        let next_idx = if over_bar {
                            None
                        } else {
                            hit_test_window_with_bounds(
                                &st.capturable_windows,
                                pt.x,
                                pt.y,
                                st.include_window_borders,
                            )
                            .and_then(|w| {
                                st.capturable_windows
                                    .iter()
                                    .position(|c| c.hwnd_raw == w.hwnd_raw)
                            })
                        };
                        let hover_changed = next_btn_hit != st.hover_hit;
                        let win_changed = next_idx != st.hovered_window_idx;
                        st.hover_hit = next_btn_hit;
                        st.hovered_window_idx = next_idx;
                        hover_changed || win_changed
                    };
                    if changed {
                        shared.borrow().render_all();
                    }
                    Some(LRESULT(0))
                } else {
                    let need_redraw = {
                        let mut st = shared.borrow_mut();
                        let cur_dip = st.screen_px_to_dip(pt);
                        st.cursor_dip = Some(cur_dip);
                        st.hover_hit = next_btn_hit;
                        true
                    };
                    if need_redraw {
                        shared.borrow().render_all();
                    }
                    Some(LRESULT(0))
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
