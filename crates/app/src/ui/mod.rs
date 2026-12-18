pub mod countdown;
pub mod editor;
pub mod floating_card;
pub mod history_window;
pub mod icons;
pub mod overlay;
pub mod text_edit;

use std::sync::OnceLock;

use snip_core::ports::CoreError;
use windows::core::{w, Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, TRUE};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1RenderTarget, ID2D1SolidColorBrush,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteFontCollection, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_LEADING,
    DWRITE_TEXT_METRICS,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};

pub const COLOR_CANVAS_BG: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.043,
    g: 0.047,
    b: 0.055,
    a: 1.0,
};
pub const COLOR_CANVAS_DOT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.055,
};
pub const COLOR_BG_SURFACE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.078,
    g: 0.082,
    b: 0.094,
    a: 0.96,
};
pub const COLOR_BG_SURFACE_SOLID: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.078,
    g: 0.082,
    b: 0.094,
    a: 1.0,
};
pub const COLOR_BG_ELEVATED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.106,
    g: 0.114,
    b: 0.133,
    a: 1.0,
};
pub const COLOR_BG_ELEVATED_HOVER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.145,
    g: 0.157,
    b: 0.188,
    a: 1.0,
};
pub const COLOR_GHOST_HOVER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.075,
};
pub const COLOR_ACCENT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.231,
    g: 0.510,
    b: 0.965,
    a: 1.0,
};
pub const COLOR_ACCENT_HOVER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.145,
    g: 0.388,
    b: 0.922,
    a: 1.0,
};
pub const COLOR_ACCENT_BRIGHT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.376,
    g: 0.647,
    b: 0.980,
    a: 1.0,
};
pub const COLOR_ACCENT_TINT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.231,
    g: 0.510,
    b: 0.965,
    a: 0.18,
};
pub const COLOR_ACCENT_BORDER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.376,
    g: 0.647,
    b: 0.980,
    a: 0.48,
};
pub const COLOR_SUCCESS: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.133,
    g: 0.773,
    b: 0.369,
    a: 1.0,
};
pub const COLOR_SUCCESS_TINT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.133,
    g: 0.773,
    b: 0.369,
    a: 0.18,
};
pub const COLOR_WARNING: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.961,
    g: 0.620,
    b: 0.043,
    a: 1.0,
};
pub const COLOR_WARNING_TINT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.961,
    g: 0.620,
    b: 0.043,
    a: 0.16,
};
pub const COLOR_WARNING_BORDER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.961,
    g: 0.620,
    b: 0.043,
    a: 0.42,
};
pub const COLOR_DANGER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.973,
    g: 0.443,
    b: 0.443,
    a: 1.0,
};
pub const COLOR_DANGER_TINT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.937,
    g: 0.267,
    b: 0.267,
    a: 0.18,
};
pub const COLOR_TEXT_PRIMARY: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.957,
    g: 0.961,
    b: 0.969,
    a: 1.0,
};
pub const COLOR_TEXT_SECONDARY: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.631,
    g: 0.651,
    b: 0.698,
    a: 1.0,
};
pub const COLOR_TEXT_MUTED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.420,
    g: 0.447,
    b: 0.502,
    a: 1.0,
};
pub const COLOR_TEXT_DISABLED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.282,
    g: 0.302,
    b: 0.349,
    a: 1.0,
};
pub const COLOR_BORDER_SUBTLE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.08,
};
pub const COLOR_BORDER_STRONG: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.15,
};
pub const COLOR_BORDER_HIGHLIGHT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.05,
};
pub const COLOR_MASK: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.024,
    g: 0.031,
    b: 0.047,
    a: 0.38,
};

pub fn apply_modern_window_chrome(hwnd: HWND, with_caption: bool) {
    let dark_mode: BOOL = TRUE;
    let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark_mode as *const BOOL).cast(),
            std::mem::size_of_val(&dark_mode) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&pref) as u32,
        );
        if with_caption {
            let caption_color = COLORREF(0x0018_1514);
            let text_color = COLORREF(0x00F7_F5F4);
            let border_color = COLORREF(0x002D_2926);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                (&caption_color as *const COLORREF).cast(),
                std::mem::size_of_val(&caption_color) as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                (&text_color as *const COLORREF).cast(),
                std::mem::size_of_val(&text_color) as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border_color as *const COLORREF).cast(),
                std::mem::size_of_val(&border_color) as u32,
            );
        } else {
            let border_color = COLORREF(0x0033_2E2A);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&border_color as *const COLORREF).cast(),
                std::mem::size_of_val(&border_color) as u32,
            );
        }
    }
}

pub fn enable_rounded_corners_if_supported(hwnd: HWND) {
    apply_modern_window_chrome(hwnd, false);
}

pub fn ui_font_family(dwrite: &IDWriteFactory) -> PCWSTR {
    static HAS_SEGOE_VARIABLE: OnceLock<bool> = OnceLock::new();
    let available = *HAS_SEGOE_VARIABLE.get_or_init(|| {
        let mut col: Option<IDWriteFontCollection> = None;
        if unsafe { dwrite.GetSystemFontCollection(&mut col, false) }.is_err() {
            return false;
        }
        let Some(col) = col else {
            return false;
        };
        let mut index = 0u32;
        let mut exists = BOOL(0);
        unsafe {
            col.FindFamilyName(w!("Segoe UI Variable Text"), &mut index, &mut exists)
                .is_ok()
                && exists.as_bool()
        }
    });
    if available {
        w!("Segoe UI Variable Text")
    } else {
        w!("Segoe UI")
    }
}

pub fn create_text_format(
    dwrite: &IDWriteFactory,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    h_align: DWRITE_TEXT_ALIGNMENT,
    v_align: DWRITE_PARAGRAPH_ALIGNMENT,
) -> Result<IDWriteTextFormat, CoreError> {
    let family = ui_font_family(dwrite);
    unsafe {
        let fmt = dwrite
            .CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("es-ES"),
            )
            .map_err(|e| CoreError::DeviceLost(format!("CreateTextFormat: {e:?}")))?;
        let _ = fmt.SetTextAlignment(h_align);
        let _ = fmt.SetParagraphAlignment(v_align);
        Ok(fmt)
    }
}

pub fn draw_aligned_text(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    text: &str,
    format: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let w = (rect.right - rect.left).max(4.0);
    let h = (rect.bottom - rect.top).max(4.0);
    let hstr = HSTRING::from(text);
    unsafe {
        if let Ok(layout) = dwrite.CreateTextLayout(hstr.as_wide(), format, w, h) {
            dc.DrawTextLayout(
                D2D_POINT_2F {
                    x: rect.left,
                    y: rect.top,
                },
                &layout,
                brush,
                D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            );
        }
    }
}

pub fn measure_text_width(dwrite: &IDWriteFactory, text: &str, format: &IDWriteTextFormat) -> f32 {
    let hstr = HSTRING::from(text);
    unsafe {
        if let Ok(layout) = dwrite.CreateTextLayout(hstr.as_wide(), format, 600.0, 40.0) {
            let mut metrics = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut metrics).is_ok() {
                return metrics.widthIncludingTrailingWhitespace;
            }
        }
    }
    text.chars().count() as f32 * 6.5
}

pub fn create_brush(
    dc: &ID2D1DeviceContext,
    color: D2D1_COLOR_F,
) -> Result<ID2D1SolidColorBrush, CoreError> {
    let rt: ID2D1RenderTarget = dc
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1RenderTarget: {e:?}")))?;
    unsafe {
        rt.CreateSolidColorBrush(&color, None)
            .map_err(|e| CoreError::DeviceLost(format!("CreateSolidColorBrush: {e:?}")))
    }
}

pub fn draw_soft_shadow(
    dc: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    spread: f32,
) -> Result<(), CoreError> {
    let layers = [
        (spread * 1.0, 0.03),
        (spread * 0.72, 0.06),
        (spread * 0.45, 0.12),
        (spread * 0.22, 0.22),
    ];
    for (pad, alpha) in layers {
        let shadow_brush = create_brush(
            dc,
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: alpha,
            },
        )?;
        let r = D2D_RECT_F {
            left: rect.left - pad,
            top: rect.top - pad * 0.35 + pad * 0.35,
            right: rect.right + pad,
            bottom: rect.bottom + pad * 1.15,
        };
        unsafe {
            dc.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: r,
                    radiusX: radius + pad * 0.5,
                    radiusY: radius + pad * 0.5,
                },
                &shadow_brush,
            );
        }
    }
    Ok(())
}

pub fn draw_glass_panel(
    dc: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    radius: f32,
    fill_color: D2D1_COLOR_F,
    border_color: D2D1_COLOR_F,
) -> Result<(), CoreError> {
    let fill_brush = create_brush(dc, fill_color)?;
    let border_brush = create_brush(dc, border_color)?;
    let hi_brush = create_brush(dc, COLOR_BORDER_HIGHLIGHT)?;
    let rr = D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    };
    unsafe {
        dc.FillRoundedRectangle(&rr, &fill_brush);
        dc.DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
        let inset = (radius * 0.6).max(6.0);
        if rect.right - rect.left > inset * 2.0 {
            dc.DrawLine(
                D2D_POINT_2F {
                    x: rect.left + inset,
                    y: rect.top + 1.0,
                },
                D2D_POINT_2F {
                    x: rect.right - inset,
                    y: rect.top + 1.0,
                },
                &hi_brush,
                1.0,
                None,
            );
        }
    }
    Ok(())
}

pub fn draw_vertical_divider(
    dc: &ID2D1DeviceContext,
    x: f32,
    top: f32,
    bottom: f32,
) -> Result<(), CoreError> {
    let brush = create_brush(dc, COLOR_BORDER_SUBTLE)?;
    unsafe {
        dc.DrawLine(
            D2D_POINT_2F { x, y: top },
            D2D_POINT_2F { x, y: bottom },
            &brush,
            1.0,
            None,
        );
    }
    Ok(())
}

pub fn draw_tooltip_pill(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    anchor: D2D_RECT_F,
    label: &str,
    shortcut: Option<&str>,
    max_x: f32,
) -> Result<(), CoreError> {
    use windows::Win32::Graphics::DirectWrite::{
        DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_CENTER,
    };

    let lbl_fmt = create_text_format(
        dwrite,
        11.5,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let key_fmt = create_text_format(
        dwrite,
        10.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;

    let lbl_w = measure_text_width(dwrite, label, &lbl_fmt).ceil();
    let key_w = shortcut
        .map(|s| measure_text_width(dwrite, s, &key_fmt).ceil() + 10.0)
        .unwrap_or(0.0);
    let pad_x = 9.0;
    let gap = if shortcut.is_some() { 7.0 } else { 0.0 };
    let total_w = pad_x * 2.0 + lbl_w + gap + key_w;
    let pill_h = 26.0;
    let cx = (anchor.left + anchor.right) * 0.5;
    let left = (cx - total_w * 0.5).clamp(8.0, (max_x - total_w - 8.0).max(8.0));
    let top = anchor.bottom + 7.0;
    let pill = D2D_RECT_F {
        left,
        top,
        right: left + total_w,
        bottom: top + pill_h,
    };

    draw_soft_shadow(dc, pill, 7.0, 6.0)?;
    draw_glass_panel(dc, pill, 7.0, COLOR_BG_ELEVATED, COLOR_BORDER_STRONG)?;

    let text_primary = create_brush(dc, COLOR_TEXT_PRIMARY)?;
    let lbl_rect = D2D_RECT_F {
        left: left + pad_x,
        top,
        right: left + pad_x + lbl_w + 2.0,
        bottom: top + pill_h,
    };
    draw_aligned_text(dc, dwrite, label, &lbl_fmt, lbl_rect, &text_primary);

    if let Some(sc) = shortcut {
        let key_rect = D2D_RECT_F {
            left: left + pad_x + lbl_w + gap,
            top: top + 4.0,
            right: left + pad_x + lbl_w + gap + key_w,
            bottom: top + pill_h - 4.0,
        };
        let key_bg = create_brush(dc, COLOR_BG_SURFACE_SOLID)?;
        let key_border = create_brush(dc, COLOR_BORDER_SUBTLE)?;
        let key_txt = create_brush(dc, COLOR_TEXT_SECONDARY)?;
        let rr = D2D1_ROUNDED_RECT {
            rect: key_rect,
            radiusX: 4.0,
            radiusY: 4.0,
        };
        unsafe {
            dc.FillRoundedRectangle(&rr, &key_bg);
            dc.DrawRoundedRectangle(&rr, &key_border, 1.0, None);
        }
        draw_aligned_text(dc, dwrite, sc, &key_fmt, key_rect, &key_txt);
    }

    let _ = IDWriteTextLayout::IID;
    Ok(())
}
