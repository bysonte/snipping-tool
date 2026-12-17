use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_LINEAR,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint,
    InvalidateRect, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_QUALITY, FF_SWISS, HBRUSH, HFONT,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETMARGINS;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    MoveWindow, PeekMessageW, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, CW_USEDEFAULT, EC_LEFTMARGIN, EC_RIGHTMARGIN,
    ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, GWL_USERDATA, IDC_CROSS, MSG, PM_REMOVE, SW_SHOW,
    SW_SHOWNA, WM_CHAR, WM_CLOSE, WM_CREATE, WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSEXW, WS_BORDER,
    WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

use crate::dxgi_hdr::{AdapterContext, CapturedFrame};
use crate::metrics::ResourceTracker;
use crate::topology::MonitorInfo;

const EDIT_CTRL_ID: isize = 1001;

#[derive(Debug, Clone)]
pub struct CommittedText {
    pub x_dip: f32,
    pub y_dip: f32,
    pub w_dip: f32,
    pub h_dip: f32,
    pub text: String,
}

struct WindowSlot {
    hwnd: HWND,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    frame_bmp: ID2D1Bitmap1,
    dwrite: IDWriteFactory,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    edit_bg_brush: HBRUSH,
    committed_texts: Vec<CommittedText>,
    active_edit: Option<ActiveEdit>,
    drag_origin_px: Option<(i32, i32)>,
    drag_current_px: Option<(i32, i32)>,
    is_dragging: bool,
    last_selection_px: Option<RECT>,
    interactive: bool,
    tracker: Arc<ResourceTracker>,
    close_requested: bool,
}

struct ActiveEdit {
    host_hwnd: HWND,
    edit_hwnd: HWND,
    hfont: HFONT,
    rect_dip: (f32, f32, f32, f32),
}

struct EditSubclassState {
    parent_overlay_hwnd: HWND,
    orig_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
}

struct EditHostState {
    bg_brush: HBRUSH,
}

impl WindowSlot {
    fn active_selection_rect_px(&self) -> Option<RECT> {
        if let (Some((x0, y0)), Some((x1, y1))) = (self.drag_origin_px, self.drag_current_px) {
            let left = x0.min(x1).max(0);
            let top = y0.min(y1).max(0);
            let right = x0.max(x1).min(self.width_px as i32);
            let bottom = y0.max(y1).min(self.height_px as i32);
            if right - left >= 2 && bottom - top >= 2 {
                return Some(RECT {
                    left,
                    top,
                    right,
                    bottom,
                });
            }
        }
        self.last_selection_px
    }

    fn render(&self) -> windows::core::Result<()> {
        let back_buffer: IDXGISurface = unsafe { self.swapchain.GetBuffer(0)? };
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
                .CreateBitmapFromDxgiSurface(&back_buffer, Some(&target_props))?
        };

        let scale = self.dpi.max(96) as f32 / 96.0;
        let width_dip = self.width_px as f32 / scale;
        let height_dip = self.height_px as f32 / scale;

        let rt: ID2D1RenderTarget = self.d2d_context.cast()?;

        let accent_brush: ID2D1SolidColorBrush = unsafe {
            rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.22,
                    g: 0.74,
                    b: 0.97,
                    a: 1.0,
                },
                None,
            )?
        };
        let text_brush: ID2D1SolidColorBrush = unsafe {
            rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.97,
                    g: 0.98,
                    b: 0.99,
                    a: 1.0,
                },
                None,
            )?
        };
        let pill_brush: ID2D1SolidColorBrush = unsafe {
            rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.08,
                    g: 0.09,
                    b: 0.12,
                    a: 0.88,
                },
                None,
            )?
        };
        let dim_brush: ID2D1SolidColorBrush = unsafe {
            rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.04,
                    g: 0.05,
                    b: 0.07,
                    a: 0.48,
                },
                None,
            )?
        };

        let text_format: IDWriteTextFormat = unsafe {
            self.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                15.0,
                w!("es-ES"),
            )?
        };

        let banner = HSTRING::from(format!(
            "poc_gate | DPI={} ({:.0}%) | Arrastrar: seleccionar | Clic o T: EDIT | Ctrl+Enter: fijar | Esc / Clic der: cerrar",
            self.dpi,
            scale * 100.0
        ));
        let banner_layout: IDWriteTextLayout = unsafe {
            self.dwrite.CreateTextLayout(
                banner.as_wide(),
                &text_format,
                (width_dip - 48.0).max(100.0),
                44.0,
            )?
        };

        let sel_px = self.active_selection_rect_px();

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

            if let Some(sel) = sel_px {
                let l = sel.left as f32 / scale;
                let t = sel.top as f32 / scale;
                let r = sel.right as f32 / scale;
                let b = sel.bottom as f32 / scale;

                // Darken outside selection using 4 non-overlapping bands
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: width_dip,
                        bottom: t,
                    },
                    &dim_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: b,
                        right: width_dip,
                        bottom: height_dip,
                    },
                    &dim_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: 0.0,
                        top: t,
                        right: l,
                        bottom: b,
                    },
                    &dim_brush,
                );
                self.d2d_context.FillRectangle(
                    &D2D_RECT_F {
                        left: r,
                        top: t,
                        right: width_dip,
                        bottom: b,
                    },
                    &dim_brush,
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

                let dim_text = HSTRING::from(format!(
                    "{} x {} px",
                    sel.right - sel.left,
                    sel.bottom - sel.top
                ));
                if let Ok(dim_layout) =
                    self.dwrite
                        .CreateTextLayout(dim_text.as_wide(), &text_format, 180.0, 28.0)
                {
                    let pill_y = if t >= 34.0 { t - 30.0 } else { b + 6.0 };
                    self.d2d_context.FillRectangle(
                        &D2D_RECT_F {
                            left: l,
                            top: pill_y,
                            right: l + 130.0,
                            bottom: pill_y + 26.0,
                        },
                        &pill_brush,
                    );
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F {
                            x: l + 8.0,
                            y: pill_y + 3.0,
                        },
                        &dim_layout,
                        &text_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            } else {
                self.d2d_context.DrawRectangle(
                    &D2D_RECT_F {
                        left: 1.0,
                        top: 1.0,
                        right: width_dip - 1.0,
                        bottom: height_dip - 1.0,
                    },
                    &accent_brush,
                    2.0,
                    None,
                );
            }

            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 16.0,
                    top: 16.0,
                    right: (width_dip - 16.0).min(860.0),
                    bottom: 50.0,
                },
                &pill_brush,
            );
            self.d2d_context.DrawTextLayout(
                D2D_POINT_2F { x: 26.0, y: 22.0 },
                &banner_layout,
                &text_brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );

            for item in &self.committed_texts {
                let wide = HSTRING::from(item.text.as_str());
                if let Ok(layout) = self.dwrite.CreateTextLayout(
                    wide.as_wide(),
                    &text_format,
                    item.w_dip.max(40.0),
                    item.h_dip.max(24.0),
                ) {
                    self.d2d_context.FillRectangle(
                        &D2D_RECT_F {
                            left: item.x_dip - 4.0,
                            top: item.y_dip - 2.0,
                            right: item.x_dip + item.w_dip + 4.0,
                            bottom: item.y_dip + item.h_dip + 2.0,
                        },
                        &pill_brush,
                    );
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F {
                            x: item.x_dip,
                            y: item.y_dip,
                        },
                        &layout,
                        &text_brush,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            }

            self.d2d_context.EndDraw(None, None)?;
            self.d2d_context.SetTarget(None);
            self.swapchain.Present(0, DXGI_PRESENT(0)).ok()?;
        }

        Ok(())
    }
}

impl Drop for WindowSlot {
    fn drop(&mut self) {
        if let Some(edit) = self.active_edit.take() {
            cleanup_active_edit(edit, false, self.hwnd);
        }
        self.tracker.swapchains.fetch_sub(1, Ordering::SeqCst);
    }
}

fn cleanup_active_edit(
    edit: ActiveEdit,
    commit: bool,
    overlay_hwnd: HWND,
) -> Option<CommittedText> {
    unsafe {
        let state_ptr =
            SetWindowLongPtrW(edit.edit_hwnd, GWL_USERDATA, 0) as *mut EditSubclassState;
        if !state_ptr.is_null() {
            let state = Box::from_raw(state_ptr);
            if let Some(orig) = state.orig_proc {
                let orig_ptr = orig as usize as isize;
                SetWindowLongPtrW(
                    edit.edit_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                    orig_ptr,
                );
            }
        }
    }

    let committed = if commit {
        let text = read_window_text(edit.edit_hwnd);
        if !text.trim().is_empty() {
            Some(CommittedText {
                x_dip: edit.rect_dip.0,
                y_dip: edit.rect_dip.1,
                w_dip: edit.rect_dip.2,
                h_dip: edit.rect_dip.3,
                text,
            })
        } else {
            None
        }
    } else {
        None
    };

    unsafe {
        let host_state_ptr =
            SetWindowLongPtrW(edit.host_hwnd, GWL_USERDATA, 0) as *mut EditHostState;
        let _ = DestroyWindow(edit.edit_hwnd);
        let _ = DestroyWindow(edit.host_hwnd);
        if !host_state_ptr.is_null() {
            drop(Box::from_raw(host_state_ptr));
        }
        if !edit.hfont.is_invalid() {
            let _ = DeleteObject(edit.hfont);
        }
        if !overlay_hwnd.0.is_null() {
            let _ = SetFocus(overlay_hwnd);
            let _ = InvalidateRect(overlay_hwnd, None, false);
        }
    }

    committed
}

fn destroy_active_edit_slot(slot_rc: &Rc<RefCell<WindowSlot>>, commit: bool, restore_focus: bool) {
    let (taken, overlay_hwnd) = {
        let mut slot = slot_rc.borrow_mut();
        (slot.active_edit.take(), slot.hwnd)
    };

    if let Some(edit) = taken {
        let focus_target = if restore_focus {
            overlay_hwnd
        } else {
            HWND::default()
        };
        if let Some(item) = cleanup_active_edit(edit, commit, focus_target) {
            slot_rc.borrow_mut().committed_texts.push(item);
        }
        let _ = slot_rc.borrow().render();
    }
}

fn spawn_edit_dip_slot(
    slot_rc: &Rc<RefCell<WindowSlot>>,
    x_dip: f32,
    y_dip: f32,
    w_dip: f32,
    h_dip: f32,
) -> windows::core::Result<(HWND, RECT)> {
    destroy_active_edit_slot(slot_rc, false, false);
    register_edit_host_class()?;

    let (overlay_hwnd, dpi, edit_bg_brush) = {
        let slot = slot_rc.borrow();
        (slot.hwnd, slot.dpi, slot.edit_bg_brush)
    };

    let scale = dpi.max(96) as f32 / 96.0;
    let x_px = (x_dip * scale).round() as i32;
    let y_px = (y_dip * scale).round() as i32;
    let w_px = (w_dip * scale).round().max(40.0) as i32;
    let h_px = (h_dip * scale).round().max(24.0) as i32;
    let font_height = -((16.0 * scale).round() as i32);

    let mut expected_tl = POINT { x: x_px, y: y_px };
    let mut expected_br = POINT {
        x: x_px + w_px,
        y: y_px + h_px,
    };
    unsafe {
        let _ = ClientToScreen(overlay_hwnd, &mut expected_tl);
        let _ = ClientToScreen(overlay_hwnd, &mut expected_br);
    }
    let expected_screen = RECT {
        left: expected_tl.x,
        top: expected_tl.y,
        right: expected_br.x,
        bottom: expected_br.y,
    };

    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
    let host_state = Box::into_raw(Box::new(EditHostState {
        bg_brush: edit_bg_brush,
    }));

    let host_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SnipPocEditHostClass"),
            w!(""),
            WS_POPUP | WS_VISIBLE,
            expected_screen.left,
            expected_screen.top,
            w_px,
            h_px,
            overlay_hwnd,
            None,
            hinstance,
            Some(host_state.cast()),
        )?
    };
    unsafe {
        SetWindowLongPtrW(host_hwnd, GWL_USERDATA, host_state as isize);
    }

    let hwnd_edit = unsafe {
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
        )?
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
            hwnd_edit,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(hfont.0 as usize),
            LPARAM(1),
        );
        SendMessageW(
            hwnd_edit,
            EM_SETMARGINS,
            WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
            LPARAM(0),
        );
        let _ = MoveWindow(hwnd_edit, 0, 0, w_px, h_px, true);
    }

    let orig_ptr = unsafe {
        SetWindowLongPtrW(
            hwnd_edit,
            windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
            edit_subclass_proc as *const () as usize as isize,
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

    let subclass_state = Box::into_raw(Box::new(EditSubclassState {
        parent_overlay_hwnd: overlay_hwnd,
        orig_proc,
    }));
    unsafe {
        SetWindowLongPtrW(hwnd_edit, GWL_USERDATA, subclass_state as isize);
        let _ = SetFocus(hwnd_edit);
    }

    let mut actual_rect = RECT::default();
    unsafe { GetWindowRect(hwnd_edit, &mut actual_rect)? };

    slot_rc.borrow_mut().active_edit = Some(ActiveEdit {
        host_hwnd,
        edit_hwnd: hwnd_edit,
        hfont,
        rect_dip: (x_dip, y_dip, w_dip, h_dip),
    });

    let delta_rect = RECT {
        left: (actual_rect.left - expected_screen.left).abs(),
        top: (actual_rect.top - expected_screen.top).abs(),
        right: (actual_rect.right - expected_screen.right).abs(),
        bottom: (actual_rect.bottom - expected_screen.bottom).abs(),
    };

    Ok((hwnd_edit, delta_rect))
}

pub struct OverlaySession {
    slots: Vec<Rc<RefCell<WindowSlot>>>,
    edit_bg_brush: HBRUSH,
    pub overlay_ready_ms: f64,
}

impl OverlaySession {
    pub fn open(
        adapter_ctx: &AdapterContext,
        monitors: &[MonitorInfo],
        frames: &[CapturedFrame],
        tracker: Arc<ResourceTracker>,
        interactive: bool,
    ) -> windows::core::Result<Self> {
        let start = Instant::now();
        register_overlay_class()?;
        register_edit_host_class()?;

        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None)? }.into();
        let edit_bg_brush = unsafe { CreateSolidBrush(COLORREF(0x0024_1E1A)) };
        let mut slots = Vec::with_capacity(monitors.len());

        for (idx, monitor) in monitors.iter().enumerate() {
            let frame = frames.get(idx).unwrap_or(&frames[0]);
            let w_px = monitor.width_px() as u32;
            let h_px = monitor.height_px() as u32;

            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                    w!("SnipPocOverlayClass"),
                    w!("SnippingTool PoC Overlay"),
                    WS_POPUP,
                    monitor.rect_px.left,
                    monitor.rect_px.top,
                    monitor.width_px(),
                    monitor.height_px(),
                    None,
                    None,
                    hinstance,
                    None,
                )?
            };

            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(monitor.dpi_x).max(96);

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
                adapter_ctx.dxgi_factory.CreateSwapChainForHwnd(
                    &adapter_ctx.d3d_device,
                    hwnd,
                    &swap_desc,
                    None,
                    None,
                )?
            };
            tracker.swapchains.fetch_add(1, Ordering::SeqCst);

            let d2d_dc: ID2D1DeviceContext = unsafe {
                adapter_ctx.d2d_device.CreateDeviceContext(
                    windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                )?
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
                d2d_dc.CreateBitmap(
                    D2D_SIZE_U {
                        width: frame.width,
                        height: frame.height,
                    },
                    Some(frame.bgra_bytes.as_ptr().cast()),
                    frame.width * 4,
                    &bmp_props,
                )?
            };

            let slot = Rc::new(RefCell::new(WindowSlot {
                hwnd,
                swapchain,
                d2d_context: d2d_dc,
                frame_bmp,
                dwrite: dwrite.clone(),
                dpi,
                width_px: w_px,
                height_px: h_px,
                edit_bg_brush,
                committed_texts: Vec::new(),
                active_edit: None,
                drag_origin_px: None,
                drag_current_px: None,
                is_dragging: false,
                last_selection_px: None,
                interactive,
                tracker: Arc::clone(&tracker),
                close_requested: false,
            }));

            let raw_ptr = Rc::into_raw(Rc::clone(&slot));
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_USERDATA, raw_ptr as isize);
                let _ = ShowWindow(hwnd, if interactive { SW_SHOW } else { SW_SHOWNA });
                if interactive && idx == 0 {
                    let _ = SetForegroundWindow(hwnd);
                    let _ = SetFocus(hwnd);
                }
            }
            slot.borrow().render()?;
            if !interactive {
                pump_pending_messages();
            }
            slots.push(slot);
        }

        Ok(Self {
            slots,
            edit_bg_brush,
            overlay_ready_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    }

    pub fn spawn_and_verify_edit(&mut self) -> windows::core::Result<i32> {
        let Some(first) = self.slots.first().cloned() else {
            return Ok(0);
        };
        let (hwnd_edit, delta_rect) = spawn_edit_dip_slot(&first, 120.0, 96.0, 260.0, 72.0)?;
        unsafe {
            let wide_sample = HSTRING::from("Ágil ñ 123\r\nSegunda línea");
            let _ =
                windows::Win32::UI::WindowsAndMessaging::SetWindowTextW(hwnd_edit, &wide_sample);
        }
        pump_pending_messages();

        let max_delta = delta_rect
            .left
            .max(delta_rect.top)
            .max(delta_rect.right)
            .max(delta_rect.bottom);

        destroy_active_edit_slot(&first, true, false);
        pump_pending_messages();

        Ok(max_delta)
    }

    pub fn any_close_requested(&self) -> bool {
        self.slots.iter().any(|s| s.borrow().close_requested)
    }
}

impl Drop for OverlaySession {
    fn drop(&mut self) {
        for slot in self.slots.drain(..) {
            let hwnd = slot.borrow().hwnd;
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
                drop(slot);
                if ptr != 0 {
                    drop(Rc::from_raw(ptr as *const RefCell<WindowSlot>));
                }
            }
        }
        unsafe {
            if !self.edit_bg_brush.is_invalid() {
                let _ = DeleteObject(self.edit_bg_brush);
            }
        }
    }
}

pub fn pump_pending_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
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

fn register_overlay_class() -> windows::core::Result<()> {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
            lpszClassName: w!("SnipPocOverlayClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
    Ok(())
}

fn register_edit_host_class() -> windows::core::Result<()> {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(edit_host_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("SnipPocEditHostClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
    Ok(())
}

unsafe extern "system" fn edit_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CTLCOLOREDIT {
        let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut c_void);
        windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(0x00FB_F8F4));
        windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(0x0024_1E1A));
        let state_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditHostState;
        if !state_ptr.is_null() {
            let state = &*state_ptr;
            return LRESULT(state.bg_brush.0 as isize);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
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

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<WindowSlot>;
    if !slot_ptr.is_null() {
        let slot_rc = Rc::from_raw(slot_ptr);
        let handled = match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = slot_rc.borrow().render();
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let x_px = (lparam.0 & 0xffff) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                {
                    let mut slot = slot_rc.borrow_mut();
                    slot.drag_origin_px = Some((x_px, y_px));
                    slot.drag_current_px = Some((x_px, y_px));
                    slot.is_dragging = true;
                }
                let _ = SetCapture(hwnd);
                let _ = SetFocus(hwnd);
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let is_dragging = slot_rc.borrow().is_dragging;
                if is_dragging {
                    let x_px = (lparam.0 & 0xffff) as i16 as i32;
                    let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                    slot_rc.borrow_mut().drag_current_px = Some((x_px, y_px));
                    let _ = slot_rc.borrow().render();
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_LBUTTONUP => {
                let (was_dragging, origin, dpi) = {
                    let mut slot = slot_rc.borrow_mut();
                    let was = slot.is_dragging;
                    slot.is_dragging = false;
                    (was, slot.drag_origin_px, slot.dpi)
                };
                if was_dragging {
                    let _ = ReleaseCapture();
                    let x_px = (lparam.0 & 0xffff) as i16 as i32;
                    let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                    if let Some((ox, oy)) = origin {
                        let dx = (x_px - ox).abs();
                        let dy = (y_px - oy).abs();
                        if dx >= 4 || dy >= 4 {
                            let sel = RECT {
                                left: ox.min(x_px).max(0),
                                top: oy.min(y_px).max(0),
                                right: ox.max(x_px),
                                bottom: oy.max(y_px),
                            };
                            {
                                let mut slot = slot_rc.borrow_mut();
                                slot.drag_origin_px = None;
                                slot.drag_current_px = None;
                                slot.last_selection_px = Some(sel);
                            }
                            if slot_rc.borrow().interactive {
                                println!(
                                    "Selección: ({},{}) -> ({},{}) [{}x{} px]",
                                    sel.left,
                                    sel.top,
                                    sel.right,
                                    sel.bottom,
                                    sel.right - sel.left,
                                    sel.bottom - sel.top
                                );
                            }
                            let _ = slot_rc.borrow().render();
                        } else {
                            {
                                let mut slot = slot_rc.borrow_mut();
                                slot.drag_origin_px = None;
                                slot.drag_current_px = None;
                            }
                            let scale = dpi.max(96) as f32 / 96.0;
                            let _ = spawn_edit_dip_slot(
                                &slot_rc,
                                x_px as f32 / scale,
                                y_px as f32 / scale,
                                280.0,
                                76.0,
                            );
                        }
                    }
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_RBUTTONDOWN => {
                slot_rc.borrow_mut().close_requested = true;
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                let key = wparam.0 as u16;
                if key == VK_ESCAPE.0 {
                    slot_rc.borrow_mut().close_requested = true;
                    Some(LRESULT(0))
                } else if key == b'T' as u16 {
                    let _ = spawn_edit_dip_slot(&slot_rc, 120.0, 120.0, 280.0, 76.0);
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_CLOSE => {
                slot_rc.borrow_mut().close_requested = true;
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

unsafe extern "system" fn edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditSubclassState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*state_ptr;
    let parent = state.parent_overlay_hwnd;
    let orig_proc = state.orig_proc;

    if msg == WM_KEYDOWN {
        let key = wparam.0 as u16;
        let ctrl_down = (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
        if (key == VK_RETURN.0 && ctrl_down) || key == VK_ESCAPE.0 {
            let slot_ptr = GetWindowLongPtrW(parent, GWL_USERDATA) as *const RefCell<WindowSlot>;
            if !slot_ptr.is_null() {
                let slot_rc = Rc::from_raw(slot_ptr);
                destroy_active_edit_slot(&slot_rc, key == VK_RETURN.0, true);
                let _ = Rc::into_raw(slot_rc);
                return LRESULT(0);
            }
        }
    }

    if msg == WM_CHAR && wparam.0 == 0x0A {
        // Swallow Ctrl+Enter LF char after committing
        return LRESULT(0);
    }

    if let Some(orig_fn) = orig_proc {
        return CallWindowProcW(Some(orig_fn), hwnd, msg, wparam, lparam);
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[allow(dead_code)]
fn _keep_cw_used() -> i32 {
    CW_USEDEFAULT
}
