use std::cell::RefCell;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::document::RgbaBuffer;
use snip_core::ports::CoreError;
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_storage::config::FloatingCardCorner;
use windows::core::w;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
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
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetCursor, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW,
    GWL_USERDATA, IDC_ARROW, IDC_HAND, MA_NOACTIVATE, SPI_GETWORKAREA, SW_SHOWNOACTIVATE,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CAPTURECHANGED, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ui::icons::{draw_icon, UiIcon};
use crate::ui::{
    apply_modern_window_chrome, create_brush, create_text_format, draw_aligned_text,
    measure_text_width, COLOR_ACCENT_BORDER, COLOR_ACCENT_BRIGHT, COLOR_ACCENT_TINT,
    COLOR_BG_ELEVATED, COLOR_BG_ELEVATED_HOVER, COLOR_BG_SURFACE_SOLID, COLOR_BORDER_SUBTLE,
    COLOR_CANVAS_BG, COLOR_DANGER, COLOR_DANGER_TINT, COLOR_GHOST_HOVER, COLOR_SUCCESS,
    COLOR_SUCCESS_TINT, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY,
};

const CARD_WIDTH_DIP: f32 = 388.0;
const CARD_HEIGHT_DIP: f32 = 236.0;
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
    hover_thumb: bool,
    press_on_thumb: bool,
    press_pos_px: Option<(i32, i32)>,
    pending_action: Option<FloatingCardAction>,
}

impl FloatingCardSlot {
    fn buttons(&self) -> Vec<(FloatingCardAction, &'static str, D2D_RECT_F)> {
        let mut out = vec![(
            FloatingCardAction::Close,
            "",
            D2D_RECT_F {
                left: CARD_WIDTH_DIP - 36.0,
                top: 8.0,
                right: CARD_WIDTH_DIP - 10.0,
                bottom: 34.0,
            },
        )];

        let btn_y = CARD_HEIGHT_DIP - 44.0;
        let btn_b = CARD_HEIGHT_DIP - 12.0;
        if self.disk_error.is_some() {
            out.push((
                FloatingCardAction::Annotate,
                "Anotar",
                D2D_RECT_F {
                    left: 12.0,
                    top: btn_y,
                    right: 102.0,
                    bottom: btn_b,
                },
            ));
            out.push((
                FloatingCardAction::RepickFolder,
                "Elegir carpeta",
                D2D_RECT_F {
                    left: 110.0,
                    top: btn_y,
                    right: 242.0,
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
                    right: 100.0,
                    bottom: btn_b,
                },
            ));
            if self.has_public_path {
                out.push((
                    FloatingCardAction::CopyPath,
                    "Ruta",
                    D2D_RECT_F {
                        left: 108.0,
                        top: btn_y,
                        right: 184.0,
                        bottom: btn_b,
                    },
                ));
                out.push((
                    FloatingCardAction::OpenFolder,
                    "Carpeta",
                    D2D_RECT_F {
                        left: 192.0,
                        top: btn_y,
                        right: 284.0,
                        bottom: btn_b,
                    },
                ));
            }
        }
        out.push((
            FloatingCardAction::Delete,
            "",
            D2D_RECT_F {
                left: CARD_WIDTH_DIP - 44.0,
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
            && (42.0..=174.0).contains(&y_dip)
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

        let canvas_bg = create_brush(&self.d2d_context, COLOR_CANVAS_BG)?;
        let elev = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let elev_hover = create_brush(&self.d2d_context, COLOR_BG_ELEVATED_HOVER)?;
        let ghost_hover = create_brush(&self.d2d_context, COLOR_GHOST_HOVER)?;
        let border = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let accent_bright = create_brush(&self.d2d_context, COLOR_ACCENT_BRIGHT)?;
        let accent_tint = create_brush(&self.d2d_context, COLOR_ACCENT_TINT)?;
        let accent_border = create_brush(&self.d2d_context, COLOR_ACCENT_BORDER)?;
        let success = create_brush(&self.d2d_context, COLOR_SUCCESS)?;
        let success_tint = create_brush(&self.d2d_context, COLOR_SUCCESS_TINT)?;
        let danger = create_brush(&self.d2d_context, COLOR_DANGER)?;
        let danger_tint = create_brush(&self.d2d_context, COLOR_DANGER_TINT)?;
        let text_primary = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let text_secondary = create_brush(&self.d2d_context, COLOR_TEXT_SECONDARY)?;
        let text_muted = create_brush(&self.d2d_context, COLOR_TEXT_MUTED)?;
        let hover_pill_bg = create_brush(
            &self.d2d_context,
            D2D1_COLOR_F {
                r: 0.06,
                g: 0.07,
                b: 0.09,
                a: 0.88,
            },
        )?;

        let title_fmt = create_text_format(
            &self.dwrite,
            13.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let badge_fmt = create_text_format(
            &self.dwrite,
            11.0,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let btn_fmt = create_text_format(
            &self.dwrite,
            12.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let body_fmt = create_text_format(
            &self.dwrite,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&COLOR_BG_SURFACE_SOLID));

            let full = D2D_RECT_F {
                left: 0.5,
                top: 0.5,
                right: CARD_WIDTH_DIP - 0.5,
                bottom: CARD_HEIGHT_DIP - 0.5,
            };
            self.d2d_context.DrawRectangle(&full, &border, 1.0, None);

            // Header status icon circle
            let status_cx = 22.0f32;
            let status_cy = 21.0f32;
            let status_circle = D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: status_cx,
                    y: status_cy,
                },
                radiusX: 10.0,
                radiusY: 10.0,
            };
            if self.disk_error.is_some() {
                self.d2d_context.FillEllipse(&status_circle, &danger_tint);
                let _ = draw_icon(
                    &self.d2d_context,
                    UiIcon::Shield,
                    status_cx,
                    status_cy,
                    12.0,
                    &danger,
                );
            } else {
                self.d2d_context.FillEllipse(&status_circle, &success_tint);
                let _ = draw_icon(
                    &self.d2d_context,
                    UiIcon::Check,
                    status_cx,
                    status_cy,
                    12.0,
                    &success,
                );
            }

            let dims_str = self.dimensions_label.as_str();
            let dims_w =
                (measure_text_width(&self.dwrite, dims_str, &badge_fmt) + 14.0).clamp(54.0, 108.0);
            let dims_rect = D2D_RECT_F {
                left: CARD_WIDTH_DIP - 42.0 - dims_w,
                top: 11.0,
                right: CARD_WIDTH_DIP - 42.0,
                bottom: 31.0,
            };
            self.d2d_context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: dims_rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &elev,
            );
            draw_aligned_text(
                &self.d2d_context,
                &self.dwrite,
                dims_str,
                &badge_fmt,
                dims_rect,
                &text_secondary,
            );

            draw_aligned_text(
                &self.d2d_context,
                &self.dwrite,
                self.status_label.as_str(),
                &title_fmt,
                D2D_RECT_F {
                    left: 38.0,
                    top: 8.0,
                    right: dims_rect.left - 8.0,
                    bottom: 34.0,
                },
                &text_primary,
            );

            // Recessed thumbnail stage
            let preview_box = D2D_RECT_F {
                left: 12.0,
                top: 42.0,
                right: CARD_WIDTH_DIP - 12.0,
                bottom: 174.0,
            };
            let preview_rr = D2D1_ROUNDED_RECT {
                rect: preview_box,
                radiusX: 8.0,
                radiusY: 8.0,
            };
            self.d2d_context
                .FillRoundedRectangle(&preview_rr, &canvas_bg);
            self.d2d_context.DrawRoundedRectangle(
                &preview_rr,
                if self.hover_thumb {
                    &accent_border
                } else {
                    &border
                },
                1.0,
                None,
            );

            let box_w = preview_box.right - preview_box.left - 12.0;
            let box_h = preview_box.bottom - preview_box.top - 12.0;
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
                let err_bar = D2D_RECT_F {
                    left: preview_box.left + 8.0,
                    top: preview_box.bottom - 28.0,
                    right: preview_box.right - 8.0,
                    bottom: preview_box.bottom - 6.0,
                };
                self.d2d_context.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: err_bar,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &danger_tint,
                );
                draw_aligned_text(
                    &self.d2d_context,
                    &self.dwrite,
                    err_msg.as_str(),
                    &body_fmt,
                    D2D_RECT_F {
                        left: err_bar.left + 8.0,
                        top: err_bar.top,
                        right: err_bar.right - 8.0,
                        bottom: err_bar.bottom,
                    },
                    &danger,
                );
            } else if self.is_hovered && self.has_public_path {
                let hint_rect = D2D_RECT_F {
                    left: (CARD_WIDTH_DIP - 226.0) * 0.5,
                    top: preview_box.bottom - 30.0,
                    right: (CARD_WIDTH_DIP + 226.0) * 0.5,
                    bottom: preview_box.bottom - 8.0,
                };
                self.d2d_context.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: hint_rect,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &hover_pill_bg,
                );
                self.d2d_context.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: hint_rect,
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &border,
                    1.0,
                    None,
                );
                draw_aligned_text(
                    &self.d2d_context,
                    &self.dwrite,
                    "Clic: anotar · Arrastrar archivo",
                    &badge_fmt,
                    hint_rect,
                    &text_primary,
                );
            }

            // Action buttons
            for (act, label, rect) in self.buttons() {
                let is_hover = self.hover_button == Some(act);
                let rr = D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                match act {
                    FloatingCardAction::Annotate => {
                        self.d2d_context.FillRoundedRectangle(
                            &rr,
                            if is_hover { &elev_hover } else { &accent_tint },
                        );
                        self.d2d_context
                            .DrawRoundedRectangle(&rr, &accent_border, 1.0, None);
                    }
                    FloatingCardAction::Close => {
                        if is_hover {
                            self.d2d_context.FillRoundedRectangle(&rr, &ghost_hover);
                        }
                    }
                    FloatingCardAction::Delete => {
                        self.d2d_context
                            .FillRoundedRectangle(&rr, if is_hover { &danger_tint } else { &elev });
                    }
                    _ => {
                        self.d2d_context
                            .FillRoundedRectangle(&rr, if is_hover { &elev_hover } else { &elev });
                    }
                }

                let cy = (rect.top + rect.bottom) * 0.5;
                let cx = (rect.left + rect.right) * 0.5;
                match act {
                    FloatingCardAction::Close => {
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Close,
                            cx,
                            cy,
                            13.0,
                            if is_hover { &text_primary } else { &text_muted },
                        );
                    }
                    FloatingCardAction::Delete => {
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Trash,
                            cx,
                            cy,
                            14.0,
                            if is_hover { &danger } else { &text_secondary },
                        );
                    }
                    FloatingCardAction::Annotate => {
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Edit,
                            rect.left + 16.0,
                            cy,
                            13.5,
                            &accent_bright,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 29.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_primary,
                        );
                    }
                    FloatingCardAction::CopyPath => {
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Path,
                            rect.left + 15.0,
                            cy,
                            13.0,
                            &text_secondary,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 27.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_primary,
                        );
                    }
                    FloatingCardAction::OpenFolder | FloatingCardAction::RepickFolder => {
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Folder,
                            rect.left + 15.0,
                            cy,
                            13.5,
                            &text_secondary,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 28.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_primary,
                        );
                    }
                    FloatingCardAction::DragFile => {}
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
        apply_modern_window_chrome(hwnd, false);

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
            hover_thumb: false,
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
            WM_SETCURSOR => {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = ScreenToClient(hwnd, &mut pt);
                let is_interactive = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    let xd = pt.x as f32 / scale;
                    let yd = pt.y as f32 / scale;
                    s.hit_test_button(xd, yd).is_some() || s.thumb_hit(xd, yd)
                };
                if let Ok(cur) =
                    LoadCursorW(None, if is_interactive { IDC_HAND } else { IDC_ARROW })
                {
                    SetCursor(cur);
                }
                Some(LRESULT(1))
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
                        let xd = x_px as f32 / scale;
                        let yd = y_px as f32 / scale;
                        let hit_btn = s.hit_test_button(xd, yd);
                        let hit_thumb = hit_btn.is_none() && s.thumb_hit(xd, yd);
                        let btn_changed = hit_btn != s.hover_button;
                        let thumb_changed = hit_thumb != s.hover_thumb;
                        s.hover_button = hit_btn;
                        s.hover_thumb = hit_thumb;
                        !was_hovered || btn_changed || thumb_changed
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
                    s.hover_thumb = false;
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
