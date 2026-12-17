use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::ports::CoreError;
use snip_core::state::{CaptureMode, CapturePrivacy};
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_platform_win::window_enum::exclude_from_capture;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_SEMI_BOLD,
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
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW, GWL_USERDATA,
    IDC_ARROW, MA_NOACTIVATE, SPI_GETWORKAREA, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CREATE, WM_DESTROY, WM_MOUSEACTIVATE, WM_PAINT,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::ui::{
    create_brush, enable_rounded_corners_if_supported, COLOR_ACCENT, COLOR_BG_ELEVATED,
    COLOR_BG_SURFACE, COLOR_BORDER_SUBTLE, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY,
};

const PILL_WIDTH_DIP: f32 = 340.0;
const PILL_HEIGHT_DIP: f32 = 58.0;

struct CountdownSlot {
    hwnd: HWND,
    dpi: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    seconds_left: u8,
    mode: CaptureMode,
    privacy: CapturePrivacy,
}

impl CountdownSlot {
    fn render(&self) -> Result<(), CoreError> {
        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("countdown GetBuffer: {e:?}")))?
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let target_bmp = unsafe {
            self.d2d_context
                .CreateBitmapFromDxgiSurface(&back_buffer, Some(&target_props))
                .map_err(|e| CoreError::DeviceLost(format!("countdown CreateBitmap: {e:?}")))?
        };

        let bg = create_brush(&self.d2d_context, COLOR_BG_SURFACE)?;
        let elev = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let border = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let accent = create_brush(&self.d2d_context, COLOR_ACCENT)?;
        let text_primary = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let text_muted = create_brush(&self.d2d_context, COLOR_TEXT_MUTED)?;

        let num_fmt: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    18.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("countdown num font: {e:?}")))?
        };
        let label_fmt: IDWriteTextFormat = unsafe {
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
                .map_err(|e| CoreError::DeviceLost(format!("countdown label font: {e:?}")))?
        };
        let sub_fmt: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    11.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("countdown sub font: {e:?}")))?
        };

        let mode_txt = match (self.mode, self.privacy) {
            (_, CapturePrivacy::PrivateDeferred) => "Modo privado · Esc para cancelar",
            (CaptureMode::Window, _) => "Captura de ventana · Esc para cancelar",
            (CaptureMode::Fullscreen, _) => "Pantalla completa · Esc para cancelar",
            (CaptureMode::Rect, _) => "Esc para cancelar · o repite atajo",
        };
        let title_txt = HSTRING::from(format!("Capturando en {} s...", self.seconds_left));
        let num_txt = HSTRING::from(format!("{}", self.seconds_left));
        let sub_txt = HSTRING::from(mode_txt);

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(None);

            let full = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: PILL_WIDTH_DIP - 0.5,
                bottom: PILL_HEIGHT_DIP - 0.5,
            };
            self.d2d_context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: full,
                    radiusX: 12.0,
                    radiusY: 12.0,
                },
                &bg,
            );
            self.d2d_context.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: full,
                    radiusX: 12.0,
                    radiusY: 12.0,
                },
                &border,
                1.0,
                None,
            );

            let circle = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: 29.0, y: 29.0 },
                radiusX: 17.0,
                radiusY: 17.0,
            };
            self.d2d_context.FillEllipse(&circle, &elev);
            self.d2d_context.DrawEllipse(&circle, &accent, 2.0, None);

            if let Ok(tl) = self
                .dwrite
                .CreateTextLayout(num_txt.as_wide(), &num_fmt, 26.0, 26.0)
            {
                let x_off = if self.seconds_left >= 10 { 18.0 } else { 23.0 };
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F { x: x_off, y: 16.0 },
                    &tl,
                    &accent,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            if let Ok(tl) = self.dwrite.CreateTextLayout(
                title_txt.as_wide(),
                &label_fmt,
                PILL_WIDTH_DIP - 70.0,
                22.0,
            ) {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F { x: 58.0, y: 10.0 },
                    &tl,
                    &text_primary,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            if let Ok(tl) = self.dwrite.CreateTextLayout(
                sub_txt.as_wide(),
                &sub_fmt,
                PILL_WIDTH_DIP - 70.0,
                18.0,
            ) {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F { x: 58.0, y: 31.0 },
                    &tl,
                    &text_muted,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("countdown EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("countdown Present: {e:?}")))?;
        }

        Ok(())
    }
}

pub struct CountdownWindow {
    slot: Rc<RefCell<CountdownSlot>>,
}

impl CountdownWindow {
    pub fn show(
        bundle: &AdapterBundle,
        seconds_left: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    ) -> Result<Self, CoreError> {
        register_countdown_class();

        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (PILL_WIDTH_DIP * scale).round() as i32;
        let h_px = (PILL_HEIGHT_DIP * scale).round() as i32;

        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        let x_px = work.left + ((work.right - work.left) - w_px) / 2;
        let y_px = work.top + (20.0 * scale).round() as i32;

        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("SnipAppCountdownClass"),
                w!("Snipping Countdown"),
                WS_POPUP,
                x_px,
                y_px,
                w_px,
                h_px,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| {
                CoreError::CaptureUnsupported(format!("CreateWindowExW countdown: {e:?}"))
            })?
        };
        enable_rounded_corners_if_supported(hwnd);
        if let Err(err) = exclude_from_capture(hwnd) {
            tracing::warn!("countdown exclude_from_capture warning: {err}");
        }

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: w_px as u32,
            Height: h_px as u32,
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
                .map_err(|e| CoreError::DeviceLost(format!("countdown swapchain: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            bundle
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("countdown dc: {e:?}")))?
        };
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("countdown dwrite: {e:?}")))?
        };

        let slot = Rc::new(RefCell::new(CountdownSlot {
            hwnd,
            dpi,
            swapchain,
            d2d_context: d2d_dc,
            dwrite,
            seconds_left,
            mode,
            privacy,
        }));

        let raw = Rc::into_raw(Rc::clone(&slot));
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, raw as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        slot.borrow().render()?;

        Ok(Self { slot })
    }

    pub fn set_seconds_left(&self, seconds_left: u8) {
        self.slot.borrow_mut().seconds_left = seconds_left;
        let _ = self.slot.borrow().render();
    }
}

impl Drop for CountdownWindow {
    fn drop(&mut self) {
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if ptr != 0 {
                drop(Rc::from_raw(ptr as *const RefCell<CountdownSlot>));
            }
        }
    }
}

fn register_countdown_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(countdown_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("SnipAppCountdownClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn countdown_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        return LRESULT(0);
    }
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(MA_NOACTIVATE as isize);
    }

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<CountdownSlot>;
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
