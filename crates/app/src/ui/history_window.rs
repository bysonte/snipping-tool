use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::size_of;
use std::path::PathBuf;
use std::rc::Rc;

use snip_core::document::CaptureId;
use snip_core::ports::{CoreError, HistorySummary};
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_render::export::decode_png;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_TARGET,
    D2D1_BITMAP_PROPERTIES1, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, LoadCursorW,
    RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow, SystemParametersInfoW,
    GWL_USERDATA, IDC_ARROW, SPI_GETWORKAREA, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WM_CAPTURECHANGED, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

use crate::ui::{
    create_brush, enable_rounded_corners_if_supported, COLOR_ACCENT, COLOR_BG_ELEVATED,
    COLOR_BG_ELEVATED_HOVER, COLOR_BG_SURFACE, COLOR_BORDER_SUBTLE, COLOR_DANGER, COLOR_TEXT_MUTED,
    COLOR_TEXT_PRIMARY,
};

const HEADER_H_DIP: f32 = 48.0;
const FOOTER_H_DIP: f32 = 28.0;
const GRID_PAD_DIP: f32 = 16.0;
const CARD_GAP_DIP: f32 = 12.0;
const CARD_H_DIP: f32 = 224.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryEvent {
    OpenInEditor(CaptureId),
    CopyImage(CaptureId),
    CopyPath(CaptureId),
    DragFile(CaptureId),
    Delete(CaptureId),
    Refresh,
    RequestClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    Refresh,
    CardThumb(CaptureId),
    CardEdit(CaptureId),
    CardCopy(CaptureId),
    CardPath(CaptureId),
    CardDelete(CaptureId),
}

struct CardLayout {
    id: CaptureId,
    card_rect: D2D_RECT_F,
    thumb_rect: D2D_RECT_F,
    btn_edit: D2D_RECT_F,
    btn_copy: D2D_RECT_F,
    btn_path: D2D_RECT_F,
    btn_del: D2D_RECT_F,
}

struct HistorySlot {
    hwnd: HWND,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    history_dir: PathBuf,
    history_limit: usize,
    entries: Vec<HistorySummary>,
    thumbs: HashMap<CaptureId, Option<(ID2D1Bitmap1, u32, u32)>>,
    load_ms: f64,
    scroll_y_dip: f32,
    hover_target: Option<HitTarget>,
    press_thumb: Option<(CaptureId, i32, i32)>,
    status_hint: String,
    pending_events: Vec<HistoryEvent>,
}

impl HistorySlot {
    fn view_dims_dip(&self) -> (f32, f32) {
        let scale = self.dpi.max(96) as f32 / 96.0;
        (
            (self.width_px as f32 / scale).max(320.0),
            (self.height_px as f32 / scale).max(240.0),
        )
    }

    fn grid_metrics(&self) -> (usize, f32, f32) {
        let (win_w, _) = self.view_dims_dip();
        let avail = (win_w - GRID_PAD_DIP * 2.0).max(240.0);
        let cols: usize = if avail >= 860.0 {
            3
        } else if avail >= 520.0 {
            2
        } else {
            1
        };
        let card_w = (avail - CARD_GAP_DIP * (cols.saturating_sub(1) as f32)) / (cols as f32);
        let rows = self.entries.len().div_ceil(cols);
        let content_h = rows as f32 * (CARD_H_DIP + CARD_GAP_DIP) + GRID_PAD_DIP;
        (cols, card_w, content_h)
    }

    fn max_scroll_y(&self) -> f32 {
        let (_, win_h) = self.view_dims_dip();
        let viewport_h = (win_h - HEADER_H_DIP - FOOTER_H_DIP).max(80.0);
        let (_, _, content_h) = self.grid_metrics();
        (content_h - viewport_h).max(0.0)
    }

    fn clamp_scroll(&mut self) {
        let max_s = self.max_scroll_y();
        self.scroll_y_dip = self.scroll_y_dip.clamp(0.0, max_s);
    }

    fn refresh_button_rect(&self) -> D2D_RECT_F {
        let (win_w, _) = self.view_dims_dip();
        D2D_RECT_F {
            left: (win_w - 110.0).max(200.0),
            top: 9.0,
            right: (win_w - 16.0).max(260.0),
            bottom: 39.0,
        }
    }

    fn visible_cards(&self) -> Vec<(usize, CardLayout)> {
        let (_, win_h) = self.view_dims_dip();
        let (cols, card_w, _) = self.grid_metrics();
        let view_top = HEADER_H_DIP;
        let view_bot = (win_h - FOOTER_H_DIP).max(view_top + 20.0);

        let mut cards = Vec::new();
        for (idx, entry) in self.entries.iter().enumerate() {
            let row = idx / cols;
            let col = idx % cols;
            let x = GRID_PAD_DIP + (col as f32) * (card_w + CARD_GAP_DIP);
            let y = HEADER_H_DIP + GRID_PAD_DIP + (row as f32) * (CARD_H_DIP + CARD_GAP_DIP)
                - self.scroll_y_dip;
            let card_rect = D2D_RECT_F {
                left: x,
                top: y,
                right: x + card_w,
                bottom: y + CARD_H_DIP,
            };
            if card_rect.bottom < view_top || card_rect.top > view_bot {
                continue;
            }
            let thumb_rect = D2D_RECT_F {
                left: x + 10.0,
                top: y + 10.0,
                right: x + card_w - 10.0,
                bottom: y + 144.0,
            };
            let by = y + CARD_H_DIP - 36.0;
            let bb = y + CARD_H_DIP - 10.0;
            let bw = ((card_w - 42.0) / 3.2).clamp(48.0, 82.0);
            let btn_edit = D2D_RECT_F {
                left: x + 10.0,
                top: by,
                right: x + 10.0 + bw,
                bottom: bb,
            };
            let btn_copy = D2D_RECT_F {
                left: btn_edit.right + 6.0,
                top: by,
                right: btn_edit.right + 6.0 + bw,
                bottom: bb,
            };
            let btn_path = D2D_RECT_F {
                left: btn_copy.right + 6.0,
                top: by,
                right: btn_copy.right + 6.0 + bw,
                bottom: bb,
            };
            let btn_del = D2D_RECT_F {
                left: x + card_w - 34.0,
                top: by,
                right: x + card_w - 10.0,
                bottom: bb,
            };
            cards.push((
                idx,
                CardLayout {
                    id: entry.id,
                    card_rect,
                    thumb_rect,
                    btn_edit,
                    btn_copy,
                    btn_path,
                    btn_del,
                },
            ));
        }
        cards
    }

    fn hit_test(&self, x_dip: f32, y_dip: f32) -> Option<HitTarget> {
        let refresh = self.refresh_button_rect();
        if in_rect(x_dip, y_dip, refresh) {
            return Some(HitTarget::Refresh);
        }
        let (_, win_h) = self.view_dims_dip();
        if y_dip < HEADER_H_DIP || y_dip > win_h - FOOTER_H_DIP {
            return None;
        }
        for (_, c) in self.visible_cards() {
            if !in_rect(x_dip, y_dip, c.card_rect) {
                continue;
            }
            if in_rect(x_dip, y_dip, c.btn_edit) {
                return Some(HitTarget::CardEdit(c.id));
            }
            if in_rect(x_dip, y_dip, c.btn_copy) {
                return Some(HitTarget::CardCopy(c.id));
            }
            if in_rect(x_dip, y_dip, c.btn_path) {
                return Some(HitTarget::CardPath(c.id));
            }
            if in_rect(x_dip, y_dip, c.btn_del) {
                return Some(HitTarget::CardDelete(c.id));
            }
            if in_rect(x_dip, y_dip, c.thumb_rect) {
                return Some(HitTarget::CardThumb(c.id));
            }
        }
        None
    }

    fn ensure_thumb_loaded(&mut self, id: CaptureId) {
        if self.thumbs.contains_key(&id) {
            return;
        }
        let thumb_path = self.history_dir.join(id.0.to_string()).join("thumb.png");
        let loaded = std::fs::read(&thumb_path)
            .ok()
            .and_then(|bytes| decode_png(&bytes).ok())
            .and_then(|rgba| {
                let bgra = rgba.to_bgra_opaque();
                let w = rgba.width.max(1);
                let h = rgba.height.max(1);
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
                    self.d2d_context
                        .CreateBitmap(
                            D2D_SIZE_U {
                                width: w,
                                height: h,
                            },
                            Some(bgra.as_ptr().cast()),
                            w * 4,
                            &props,
                        )
                        .ok()
                        .map(|bmp| (bmp, w, h))
                }
            });
        self.thumbs.insert(id, loaded);
    }

    fn render(&mut self) -> Result<(), CoreError> {
        self.clamp_scroll();
        let cards = self.visible_cards();
        let visible_ids: Vec<CaptureId> = cards.iter().map(|(_, c)| c.id).collect();
        for id in visible_ids {
            self.ensure_thumb_loaded(id);
        }

        let (win_w, win_h) = self.view_dims_dip();
        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("history GetBuffer: {e:?}")))?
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
                .map_err(|e| CoreError::DeviceLost(format!("history CreateBitmap: {e:?}")))?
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
                    15.0,
                    w!("es-ES"),
                )
                .map_err(|e| CoreError::DeviceLost(format!("history title font: {e:?}")))?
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
                .map_err(|e| CoreError::DeviceLost(format!("history body font: {e:?}")))?
        };
        let badge_fmt: IDWriteTextFormat = unsafe {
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
                .map_err(|e| CoreError::DeviceLost(format!("history badge font: {e:?}")))?
        };

        let refresh_rect = self.refresh_button_rect();

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&COLOR_BG_SURFACE));

            // Scrollable cards clipped to body area
            self.d2d_context.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: 0.0,
                    top: HEADER_H_DIP,
                    right: win_w,
                    bottom: (win_h - FOOTER_H_DIP).max(HEADER_H_DIP + 10.0),
                },
                windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );

            if self.entries.is_empty() {
                let empty_h = HSTRING::from(
                    "Todavía no hay capturas guardadas. Toma una captura con Ctrl+Shift+S.",
                );
                if let Ok(tl) =
                    self.dwrite
                        .CreateTextLayout(empty_h.as_wide(), &title_fmt, win_w - 64.0, 40.0)
                {
                    self.d2d_context.DrawTextLayout(
                        D2D_POINT_2F {
                            x: 32.0,
                            y: HEADER_H_DIP + 40.0,
                        },
                        &tl,
                        &text_muted,
                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                    );
                }
            } else {
                for (idx, c) in &cards {
                    let entry = &self.entries[*idx];
                    self.d2d_context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: c.card_rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &elev,
                    );
                    let card_hovered = self.hover_target == Some(HitTarget::CardThumb(entry.id));
                    self.d2d_context.DrawRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: c.card_rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        if card_hovered { &accent } else { &border },
                        1.0,
                        None,
                    );

                    self.d2d_context.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: c.thumb_rect,
                            radiusX: 6.0,
                            radiusY: 6.0,
                        },
                        &bg,
                    );

                    if let Some(Some((ref bmp, tw, th))) = self.thumbs.get(&entry.id) {
                        let box_w = (c.thumb_rect.right - c.thumb_rect.left - 8.0).max(16.0);
                        let box_h = (c.thumb_rect.bottom - c.thumb_rect.top - 8.0).max(16.0);
                        let aspect = (*tw).max(1) as f32 / (*th).max(1) as f32;
                        let (dw, dh) = if box_w / box_h > aspect {
                            (box_h * aspect, box_h)
                        } else {
                            (box_w, box_w / aspect)
                        };
                        let dx = c.thumb_rect.left
                            + ((c.thumb_rect.right - c.thumb_rect.left) - dw) * 0.5;
                        let dy = c.thumb_rect.top
                            + ((c.thumb_rect.bottom - c.thumb_rect.top) - dh) * 0.5;
                        self.d2d_context.DrawBitmap(
                            bmp,
                            Some(&D2D_RECT_F {
                                left: dx,
                                top: dy,
                                right: dx + dw,
                                bottom: dy + dh,
                            }),
                            1.0,
                            D2D1_INTERPOLATION_MODE_LINEAR,
                            None,
                            None,
                        );
                    }

                    let short_ts = short_timestamp(&entry.created_at_rfc3339);
                    let meta_str = if entry.has_burned_redactions {
                        format!("{short_ts} · {}x{} · Censurada", entry.width, entry.height)
                    } else {
                        format!("{short_ts} · {}x{}", entry.width, entry.height)
                    };
                    let meta_h = HSTRING::from(meta_str);
                    if let Ok(tl) = self.dwrite.CreateTextLayout(
                        meta_h.as_wide(),
                        &badge_fmt,
                        c.card_rect.right - c.card_rect.left - 20.0,
                        20.0,
                    ) {
                        self.d2d_context.DrawTextLayout(
                            D2D_POINT_2F {
                                x: c.card_rect.left + 10.0,
                                y: c.thumb_rect.bottom + 8.0,
                            },
                            &tl,
                            if entry.has_burned_redactions {
                                &accent
                            } else {
                                &text_muted
                            },
                            D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                        );
                    }

                    for (target, label, rect, is_danger) in [
                        (HitTarget::CardEdit(entry.id), "Editar", c.btn_edit, false),
                        (HitTarget::CardCopy(entry.id), "Copiar", c.btn_copy, false),
                        (HitTarget::CardPath(entry.id), "Ruta", c.btn_path, false),
                        (HitTarget::CardDelete(entry.id), "×", c.btn_del, true),
                    ] {
                        let hovered = self.hover_target == Some(target);
                        self.d2d_context.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect,
                                radiusX: 5.0,
                                radiusY: 5.0,
                            },
                            if hovered { &elev_hover } else { &bg },
                        );
                        let lbl_h = HSTRING::from(label);
                        if let Ok(tl) = self.dwrite.CreateTextLayout(
                            lbl_h.as_wide(),
                            &body_fmt,
                            (rect.right - rect.left - 8.0).max(12.0),
                            22.0,
                        ) {
                            let x_off = if is_danger { 8.0 } else { 10.0 };
                            self.d2d_context.DrawTextLayout(
                                D2D_POINT_2F {
                                    x: rect.left + x_off,
                                    y: rect.top + 4.0,
                                },
                                &tl,
                                if is_danger { &danger } else { &text_primary },
                                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                            );
                        }
                    }
                }
            }

            self.d2d_context.PopAxisAlignedClip();

            // Header bar
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: win_w,
                    bottom: HEADER_H_DIP,
                },
                &elev,
            );
            self.d2d_context.DrawLine(
                D2D_POINT_2F {
                    x: 0.0,
                    y: HEADER_H_DIP,
                },
                D2D_POINT_2F {
                    x: win_w,
                    y: HEADER_H_DIP,
                },
                &border,
                1.0,
                None,
            );

            let header_h = HSTRING::from(format!(
                "Historial de capturas ({}/{}) · {:.1} ms",
                self.entries.len(),
                self.history_limit,
                self.load_ms
            ));
            if let Ok(tl) = self.dwrite.CreateTextLayout(
                header_h.as_wide(),
                &title_fmt,
                (win_w - 140.0).max(120.0),
                26.0,
            ) {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F { x: 16.0, y: 12.0 },
                    &tl,
                    &text_primary,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            let ref_hover = self.hover_target == Some(HitTarget::Refresh);
            self.d2d_context.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: refresh_rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                if ref_hover { &elev_hover } else { &bg },
            );
            self.d2d_context.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: refresh_rect,
                    radiusX: 6.0,
                    radiusY: 6.0,
                },
                &border,
                1.0,
                None,
            );
            let ref_txt = HSTRING::from("Actualizar");
            if let Ok(tl) = self
                .dwrite
                .CreateTextLayout(ref_txt.as_wide(), &body_fmt, 80.0, 22.0)
            {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F {
                        x: refresh_rect.left + 14.0,
                        y: refresh_rect.top + 6.0,
                    },
                    &tl,
                    &text_primary,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            // Footer status bar
            let footer_top = (win_h - FOOTER_H_DIP).max(HEADER_H_DIP);
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: footer_top,
                    right: win_w,
                    bottom: win_h,
                },
                &elev,
            );
            let status_h = HSTRING::from(self.status_hint.as_str());
            if let Ok(tl) = self.dwrite.CreateTextLayout(
                status_h.as_wide(),
                &body_fmt,
                (win_w - 32.0).max(120.0),
                20.0,
            ) {
                self.d2d_context.DrawTextLayout(
                    D2D_POINT_2F {
                        x: 16.0,
                        y: footer_top + 5.0,
                    },
                    &tl,
                    &text_muted,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("history EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("history Present: {e:?}")))?;
        }

        Ok(())
    }
}

pub struct HistoryWindow {
    slot: Rc<RefCell<HistorySlot>>,
}

impl HistoryWindow {
    pub fn open(
        bundle: &AdapterBundle,
        entries: Vec<HistorySummary>,
        history_dir: PathBuf,
        history_limit: usize,
        load_ms: f64,
    ) -> Result<Self, CoreError> {
        register_history_class();

        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        let w_px = (940.0 * scale).round() as i32;
        let h_px = (620.0 * scale).round() as i32;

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
        let y_px = work.top + ((work.bottom - work.top) - h_px) / 2;

        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("SnipAppHistoryClass"),
                w!("Snipping Tool Rust — Historial"),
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
            .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW history: {e:?}")))?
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
                .map_err(|e| CoreError::DeviceLost(format!("history swapchain: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            bundle
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("history dc: {e:?}")))?
        };
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("history dwrite: {e:?}")))?
        };

        let slot = Rc::new(RefCell::new(HistorySlot {
            hwnd,
            dpi: win_dpi,
            width_px: cw,
            height_px: ch,
            swapchain,
            d2d_context: d2d_dc,
            dwrite,
            history_dir,
            history_limit,
            entries,
            thumbs: HashMap::new(),
            load_ms,
            scroll_y_dip: 0.0,
            hover_target: None,
            press_thumb: None,
            status_hint: "Clic: re-editar · Arrastrar miniatura: soltar PNG · Rueda: desplazar"
                .into(),
            pending_events: Vec::new(),
        }));

        let raw = Rc::into_raw(Rc::clone(&slot));
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, raw as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        slot.borrow_mut().render()?;

        Ok(Self { slot })
    }

    pub fn refresh(&self, entries: Vec<HistorySummary>, load_ms: f64) {
        let mut s = self.slot.borrow_mut();
        s.entries = entries;
        s.load_ms = load_ms;
        s.thumbs.clear();
        let _ = s.render();
    }

    pub fn set_status(&self, status: impl Into<String>) {
        let mut s = self.slot.borrow_mut();
        s.status_hint = status.into();
        let _ = s.render();
    }

    pub fn focus(&self) {
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn drain_events(&self) -> Vec<HistoryEvent> {
        let mut s = self.slot.borrow_mut();
        std::mem::take(&mut s.pending_events)
    }
}

impl Drop for HistoryWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if ptr != 0 {
                drop(Rc::from_raw(ptr as *const RefCell<HistorySlot>));
            }
        }
    }
}

fn short_timestamp(rfc3339: &str) -> String {
    if rfc3339.len() >= 16 {
        rfc3339[..16].replace('T', " ")
    } else {
        rfc3339.to_string()
    }
}

fn in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn register_history_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(history_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("SnipAppHistoryClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn history_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        return LRESULT(0);
    }

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<HistorySlot>;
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
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) as u16) as i16;
                let mut s = slot_rc.borrow_mut();
                s.scroll_y_dip -= (f32::from(delta) / 120.0) * 56.0;
                let _ = s.render();
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xffff) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                let triggered_drag = {
                    let mut s = slot_rc.borrow_mut();
                    if let Some((id, px, py)) = s.press_thumb {
                        if (x_px - px).abs() >= 6 || (y_px - py).abs() >= 6 {
                            s.press_thumb = None;
                            s.pending_events.push(HistoryEvent::DragFile(id));
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                if triggered_drag {
                    let _ = ReleaseCapture();
                    Some(LRESULT(0))
                } else {
                    let mut s = slot_rc.borrow_mut();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    let hit = s.hit_test(x_px as f32 / scale, y_px as f32 / scale);
                    if hit != s.hover_target {
                        s.hover_target = hit;
                        let _ = s.render();
                    }
                    Some(LRESULT(0))
                }
            }
            WM_LBUTTONDOWN => {
                let x_px = (lparam.0 & 0xffff) as i16 as i32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
                let hit = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    s.hit_test(x_px as f32 / scale, y_px as f32 / scale)
                };
                if let Some(target) = hit {
                    match target {
                        HitTarget::CardThumb(id) => {
                            slot_rc.borrow_mut().press_thumb = Some((id, x_px, y_px));
                            let _ = SetCapture(hwnd);
                        }
                        HitTarget::CardEdit(id) => {
                            slot_rc
                                .borrow_mut()
                                .pending_events
                                .push(HistoryEvent::OpenInEditor(id));
                        }
                        HitTarget::CardCopy(id) => {
                            slot_rc
                                .borrow_mut()
                                .pending_events
                                .push(HistoryEvent::CopyImage(id));
                        }
                        HitTarget::CardPath(id) => {
                            slot_rc
                                .borrow_mut()
                                .pending_events
                                .push(HistoryEvent::CopyPath(id));
                        }
                        HitTarget::CardDelete(id) => {
                            slot_rc
                                .borrow_mut()
                                .pending_events
                                .push(HistoryEvent::Delete(id));
                        }
                        HitTarget::Refresh => {
                            slot_rc
                                .borrow_mut()
                                .pending_events
                                .push(HistoryEvent::Refresh);
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let taken = slot_rc.borrow_mut().press_thumb.take();
                if let Some((id, _, _)) = taken {
                    let _ = ReleaseCapture();
                    slot_rc
                        .borrow_mut()
                        .pending_events
                        .push(HistoryEvent::OpenInEditor(id));
                }
                Some(LRESULT(0))
            }
            WM_CAPTURECHANGED => {
                slot_rc.borrow_mut().press_thumb = None;
                Some(LRESULT(0))
            }
            WM_KEYDOWN => {
                if wparam.0 == VK_ESCAPE.0 as usize {
                    slot_rc
                        .borrow_mut()
                        .pending_events
                        .push(HistoryEvent::RequestClose);
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_CLOSE => {
                slot_rc
                    .borrow_mut()
                    .pending_events
                    .push(HistoryEvent::RequestClose);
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
