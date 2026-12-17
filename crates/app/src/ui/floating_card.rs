use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::document::RgbaBuffer;
use snip_core::ports::CoreError;
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_storage::config::FloatingCardCorner;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL,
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
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW, GWL_USERDATA,
    IDC_ARROW, MA_NOACTIVATE, SPI_GETWORKAREA, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CAPTURECHANGED, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ui::{
    create_brush, enable_rounded_corners_if_supported, COLOR_ACCENT, COLOR_BG_ELEVATED,
    COLOR_BG_ELEVATED_HOVER, COLOR_BG_SURFACE, COLOR_BORDER_SUBTLE, COLOR_DANGER, COLOR_TEXT_MUTED,
    COLOR_TEXT_PRIMARY,
};

const CARD_WIDTH_DIP: f32 = 380.0;
const CARD_HEIGHT_DIP: f32 = 220.0;
const MARGIN_DIP: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingCardAction {
    Annotate,
    CopyPath,
    OpenFolder,
    DragFile,
    Delete,
    RepickFolder,
    Close,
}

pub struct FloatingCardViewModel {
    pub status_label: String,
    pub dimensions_label: String,
    pub disk_error: Option<String>,
    pub thumb: RgbaBuffer,
    pub has_public_path: bool,
}

struct FloatingCardSlot {
    hwnd: HWND,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    thumb_bmp: ID2D1Bitmap1,
    thumb_w: u32,
    thumb_h: u32,
    dwrite: IDWriteFactory,
    status_label: String,
    dimensions_label: String,
    disk_error: Option<String>,
    has_public_path: bool,
    is_hovered: bool,
    hover_button: Option<FloatingCardAction>,
    press_on_thumb: bool,
    press_pos_px: Option<(i32, i32)>,
    pending_action: Option<FloatingCardAction>,
}

impl FloatingCardSlot {
    fn buttons(&self) -> Vec<(FloatingCardAction, &'static str, D2D_RECT_F)> {
        let mut out = vec![(
            FloatingCardAction::Close,
            "×",
            D2D_RECT_F {
                left: CARD_WIDTH_DIP - 34.0,
                top: 8.0,
                right: CARD_WIDTH_DIP - 10.0,
                bottom: 30.0,
            },
        )];

        let btn_y = CARD_HEIGHT_DIP - 40.0;
        let btn_b = CARD_HEIGHT_DIP - 10.0;
        if self.disk_error.is_some() {
            out.push((
                FloatingCardAction::Annotate,
                "Anotar",
                D2D_RECT_F {
                    left: 12.0,
                    top: btn_y,
                    right: 88.0,
                    bottom: btn_b,
                },
            ));
            out.push((
                FloatingCardAction::RepickFolder,
                "Elegir carpeta",
                D2D_RECT_F {
                    left: 96.0,
                    top: btn_y,
                    right: 224.0,
                    bottom: btn_b,
                },
            ));
        } else {
            out.push((
                FloatingCardAction::Annotate,
                "Anotar",
                D2D_RECT_F {
                    left: 12.0,
                    top: btn_y,
                    right: 86.0,
                    bottom: btn_b,
                },
            ));
            if self.has_public_path {
                out.push((
                    FloatingCardAction::CopyPath,
                    "Copiar ruta",
                    D2D_RECT_F {
                        left: 94.0,
                        top: btn_y,
                        right: 196.0,
                        bottom: btn_b,
                    },
                ));
                out.push((
                    FloatingCardAction::OpenFolder,
                    "Carpeta",
                    D2D_RECT_F {
                        left: 204.0,
                        top: btn_y,
                        right: 280.0,
                        bottom: btn_b,
                    },
                ));
            }
        }
        out.push((
            FloatingCardAction::Delete,
            "Eliminar",
            D2D_RECT_F {
                left: CARD_WIDTH_DIP - 90.0,
                top: btn_y,
                right: CARD_WIDTH_DIP - 12.0,
                bottom: btn_b,
            },
        ));
        out
    }

    fn hit_test_button(&self, x_dip: f32, y_dip: f32) -> Option<FloatingCardAction> {
        for (act, _, rect) in self.buttons() {
            if x_dip >= rect.left
                && x_dip <= rect.right
                && y_dip >= rect.top
                && y_dip <= rect.bottom
            {
                return Some(act);
            }
        }
        None
    }

    fn thumb_hit(&self, x_dip: f32, y_dip: f32) -> bool {
        self.disk_error.is_none()
            && (12.0..=CARD_WIDTH_DIP - 12.0).contains(&x_dip)
            && (38.0..=162.0).contains(&y_dip)
    }

    fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<FloatingCardAction> {
        if let Some(btn) = self.hit_test_button(x_dip, y_dip) {
            return Some(btn);
        }
        if self.thumb_hit(x_dip, y_dip) {
            return Some(FloatingCardAction::Annotate);
        }
        None
    }

    fn render(&self) -> Result<(), CoreError> {
        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("card GetBuffer: {e:?}")))?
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
                .map_err(|e| CoreError::DeviceLost(format!("card CreateBitmap: {e:?}")))?
        };

        let bg = create_brush(&self.d2d_context, COLOR_BG_SURFACE)?;
        let elev = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let elev_hover = create_brush(&self.d2d_context, COLOR_BG_ELEVATED_HOVER)?;
        let border = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let accent = create_brush(&self.d2d_context, COLOR_ACCENT)?;
        let danger = create_brush(&self.d2d_context, COLOR_DANGER)?;
        let text_primary = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let text_muted = create_brush(&self.d2d_context, COLOR_TEXT_MUTED)?;

        let title_fmt: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    13.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("title font: {e:?}")))?
        };
        let body_fmt: IDWriteTextFormat = unsafe {
            self.dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    12.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("body font: {e:?}")))?
        };

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(None);

            let full = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: CARD_WIDTH_DIP - 0.5,
                bottom: CARD_HEIGHT_DIP - 0.5,
            };
            self.d2d_context.FillRectangle(&full, &bg);
            self.d2d_context.DrawRectangle(&full, &border, 1.0, None);

            // Header status badge + text
            self.d2d_context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 12.0,
                        top: 13.0,
                        right: 20.0,
                        bottom: 21.0,
                    },
                    radiusX: 4.0,
                    radiusY: 4.0,
                },
                if self.disk_error.is_some() {
                    &danger
                } else {
                    &accent
                },
            );

            let status_h = HSTRING::from(self.status_label.as_str());
            if let Ok(tl) =
                self.dwrite
                    .CreateTextLayout(status_h.as_wide(), &title_fmt, 210.0, 22.0)
            {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F { x: 26.0, y: 8.0 },
                    &tl,
                    &text_primary,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            let dims_h = HSTRING::from(self.dimensions_label.as_str());
            if let Ok(tl) = self
                .dwrite
                .CreateTextLayout(dims_h.as_wide(), &body_fmt, 90.0, 20.0)
            {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F {
                        x: CARD_WIDTH_DIP - 122.0,
                        y: 9.0,
                    },
                    &tl,
                    &text_muted,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            // Thumbnail box
            let preview_box = D2D_RECT_F {
                left: 12.0,
                top: 38.0,
                right: CARD_WIDTH_DIP - 12.0,
                bottom: 162.0,
            };
            self.d2d_context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: preview_box,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &elev,
            );
            let box_w = preview_box.right - preview_box.left - 8.0;
            let box_h = preview_box.bottom - preview_box.top - 8.0;
            let aspect = self.thumb_w.max(1) as f32 / self.thumb_h.max(1) as f32;
            let (draw_w, draw_h) = if box_w / box_h > aspect {
                (box_h * aspect, box_h)
            } else {
                (box_w, box_w / aspect)
            };
            let dx = preview_box.left + (preview_box.right - preview_box.left - draw_w) * 0.5;
            let dy = preview_box.top + (preview_box.bottom - preview_box.top - draw_h) * 0.5;
            self.d2d_context.DrawBitmap(
                &self.thumb_bmp,
                Some(&D2D_RECT_F {
                    left: dx,
                    top: dy,
                    right: dx + draw_w,
                    bottom: dy + draw_h,
                }),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );

            if let Some(ref err_msg) = self.disk_error {
                let err_h = HSTRING::from(err_msg.as_str());
                if let Ok(tl) = self.dwrite.CreateTextLayout(
                    err_h.as_wide(),
                    &body_fmt,
                    CARD_WIDTH_DIP - 32.0,
                    20.0,
                ) {
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F { x: 14.0, y: 144.0 },
                        &tl,
                        &danger,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            } else if self.has_public_path {
                let hint_h = HSTRING::from("Clic: anotar · Arrastrar: soltar archivo");
                if let Ok(tl) = self.dwrite.CreateTextLayout(
                    hint_h.as_wide(),
                    &body_fmt,
                    CARD_WIDTH_DIP - 32.0,
                    18.0,
                ) {
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F { x: 18.0, y: 144.0 },
                        &tl,
                        &text_muted,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            }

            // Action buttons
            for (act, label, rect) in self.buttons() {
                let is_hover = self.hover_button == Some(act);
                let fill = if is_hover { &elev_hover } else { &elev };
                self.d2d_context.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    fill,
                );
                if act == FloatingCardAction::Annotate {
                    self.d2d_context.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        &accent,
                        1.0,
                        None,
                    );
                }
                let txt_h = HSTRING::from(label);
                if let Ok(tl) = self.dwrite.CreateTextLayout(
                    txt_h.as_wide(),
                    &body_fmt,
                    (rect.right - rect.left - 8.0).max(16.0),
                    24.0,
                ) {
                    let x_off = if act == FloatingCardAction::Close {
                        7.0
                    } else {
                        12.0
                    };
                    let y_off = if act == FloatingCardAction::Close {
                        3.0
                    } else {
                        6.0
                    };
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F {
                            x: rect.left + x_off,
                            y: rect.top + y_off,
                        },
                        &tl,
                        if act == FloatingCardAction::Delete {
                            &danger
                        } else {
                            &text_primary
                        },
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("card EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("card Present: {e:?}")))?;
        }
        let _ = (self.width_px, self.height_px);
        Ok(())
    }
}

pub struct FloatingCardWindow {
    slot: Rc<RefCell<FloatingCardSlot>>,
}

impl FloatingCardWindow {
    pub fn show(
        bundle: &AdapterBundle,
        corner: FloatingCardCorner,
        model: FloatingCardViewModel,
    ) -> Result<Self, CoreError> {
        register_card_class();

        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (CARD_WIDTH_DIP * scale).round() as i32;
        let h_px = (CARD_HEIGHT_DIP * scale).round() as i32;
        let margin_px = (MARGIN_DIP * scale).round() as i32;

        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }

        let (x_px, y_px) = match corner {
            FloatingCardCorner::BottomRight => (
                work.right - w_px - margin_px,
                work.bottom - h_px - margin_px,
            ),
            FloatingCardCorner::BottomLeft => {
                (work.left + margin_px, work.bottom - h_px - margin_px)
            }
            FloatingCardCorner::TopRight => (work.right - w_px - margin_px, work.top + margin_px),
            FloatingCardCorner::TopLeft => (work.left + margin_px, work.top + margin_px),
        };

        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("SnipAppFloatingCardClass"),
                w!("Snipping Card"),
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
            .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW card: {e:?}")))?
        };
        enable_rounded_corners_if_supported(hwnd);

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
                .map_err(|e| CoreError::DeviceLost(format!("card swapchain: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            bundle
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("card dc: {e:?}")))?
        };
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("card dwrite: {e:?}")))?
        };

        let bgra_thumb = model.thumb.to_bgra_opaque();
        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let thumb_bmp = unsafe {
            d2d_dc
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: model.thumb.width.max(1),
                        height: model.thumb.height.max(1),
                    },
                    Some(bgra_thumb.as_ptr().cast()),
                    model.thumb.width.max(1) * 4,
                    &bmp_props,
                )
                .map_err(|e| CoreError::DeviceLost(format!("card thumb bmp: {e:?}")))?
        };

        let slot = Rc::new(RefCell::new(FloatingCardSlot {
            hwnd,
            dpi,
            width_px: w_px as u32,
            height_px: h_px as u32,
            swapchain,
            d2d_context: d2d_dc,
            thumb_bmp,
            thumb_w: model.thumb.width.max(1),
            thumb_h: model.thumb.height.max(1),
            dwrite,
            status_label: model.status_label,
            dimensions_label: model.dimensions_label,
            disk_error: model.disk_error,
            has_public_path: model.has_public_path,
            is_hovered: false,
            hover_button: None,
            press_on_thumb: false,
            press_pos_px: None,
            pending_action: None,
        }));

        let raw = Rc::into_raw(Rc::clone(&slot));
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, raw as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        slot.borrow().render()?;

        Ok(Self { slot })
    }

    pub fn update_status(&self, status: impl Into<String>) {
        self.slot.borrow_mut().status_label = status.into();
        let _ = self.slot.borrow().render();
    }

    pub fn update_outcome(
        &self,
        status: impl Into<String>,
        disk_error: Option<String>,
        has_public_path: bool,
    ) {
        {
            let mut slot = self.slot.borrow_mut();
            slot.status_label = status.into();
            slot.disk_error = disk_error;
            slot.has_public_path = has_public_path;
        }
        let _ = self.slot.borrow().render();
    }

    pub fn is_hovered(&self) -> bool {
        self.slot.borrow().is_hovered
    }

    pub fn take_action(&self) -> Option<FloatingCardAction> {
        self.slot.borrow_mut().pending_action.take()
    }
}

impl Drop for FloatingCardWindow {
    fn drop(&mut self) {
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if ptr != 0 {
                drop(Rc::from_raw(ptr as *const RefCell<FloatingCardSlot>));
            }
        }
    }
}

fn register_card_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(card_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("SnipAppFloatingCardClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn card_wnd_proc(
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

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<FloatingCardSlot>;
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
            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xffff) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                let trigger_drag = {
                    let mut s = slot_rc.borrow_mut();
                    if s.press_on_thumb && s.has_public_path {
                        if let Some((px, py)) = s.press_pos_px {
                            if (x_px - px).abs() >= 6 || (y_px - py).abs() >= 6 {
                                s.press_on_thumb = false;
                                s.press_pos_px = None;
                                s.pending_action = Some(FloatingCardAction::DragFile);
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if trigger_drag {
                    let _ = ReleaseCapture();
                    Some(LRESULT(0))
                } else {
                    let changed = {
                        let mut s = slot_rc.borrow_mut();
                        let was_hovered = s.is_hovered;
                        s.is_hovered = true;
                        let scale = s.dpi.max(96) as f32 / 96.0;
                        let hit = s.hit_test(x_px as f32 / scale, y_px as f32 / scale);
                        let btn_changed = hit != s.hover_button;
                        s.hover_button = hit;
                        !was_hovered || btn_changed
                    };
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    if changed {
                        let _ = slot_rc.borrow().render();
                    }
                    Some(LRESULT(0))
                }
            }
            WM_MOUSELEAVE => {
                {
                    let mut s = slot_rc.borrow_mut();
                    s.is_hovered = false;
                    s.hover_button = None;
                }
                let _ = slot_rc.borrow().render();
                Some(LRESULT(0))
            }
            WM_LBUTTONDOWN => {
                let x_px = (lparam.0 & 0xffff) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                enum DownHit {
                    Button(FloatingCardAction),
                    Thumb,
                    None,
                }
                let hit = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    let xd = x_px as f32 / scale;
                    let yd = y_px as f32 / scale;
                    if let Some(btn) = s.hit_test_button(xd, yd) {
                        DownHit::Button(btn)
                    } else if s.thumb_hit(xd, yd) {
                        DownHit::Thumb
                    } else {
                        DownHit::None
                    }
                };
                match hit {
                    DownHit::Button(act) => {
                        slot_rc.borrow_mut().pending_action = Some(act);
                    }
                    DownHit::Thumb => {
                        {
                            let mut s = slot_rc.borrow_mut();
                            s.press_on_thumb = true;
                            s.press_pos_px = Some((x_px, y_px));
                        }
                        let _ = SetCapture(hwnd);
                    }
                    DownHit::None => {}
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let was_thumb = {
                    let mut s = slot_rc.borrow_mut();
                    let was = s.press_on_thumb;
                    s.press_on_thumb = false;
                    s.press_pos_px = None;
                    if was {
                        s.pending_action = Some(FloatingCardAction::Annotate);
                    }
                    was
                };
                if was_thumb {
                    let _ = ReleaseCapture();
                }
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                let mut s = slot_rc.borrow_mut();
                s.press_on_thumb = false;
                s.press_pos_px = None;
                Some(LRESULT(0))
            }
            WM_CLOSE => {
                slot_rc.borrow_mut().pending_action = Some(FloatingCardAction::Close);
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
