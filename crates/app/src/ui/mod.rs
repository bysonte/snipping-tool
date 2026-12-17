pub mod countdown;
pub mod editor;
pub mod floating_card;
pub mod history_window;
pub mod overlay;

use snip_core::ports::CoreError;
use windows::core::Interface;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1RenderTarget, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};

pub const COLOR_BG_SURFACE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.08,
    g: 0.09,
    b: 0.12,
    a: 0.96,
};
pub const COLOR_BG_ELEVATED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.14,
    g: 0.16,
    b: 0.21,
    a: 1.0,
};
pub const COLOR_BG_ELEVATED_HOVER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.20,
    g: 0.23,
    b: 0.30,
    a: 1.0,
};
pub const COLOR_ACCENT: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.22,
    g: 0.74,
    b: 0.97,
    a: 1.0,
};
pub const COLOR_TEXT_PRIMARY: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.97,
    g: 0.98,
    b: 0.99,
    a: 1.0,
};
pub const COLOR_TEXT_MUTED: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.62,
    g: 0.67,
    b: 0.75,
    a: 1.0,
};
pub const COLOR_BORDER_SUBTLE: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.25,
    g: 0.29,
    b: 0.37,
    a: 1.0,
};
pub const COLOR_DANGER: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.94,
    g: 0.33,
    b: 0.31,
    a: 1.0,
};
pub const COLOR_MASK: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.03,
    g: 0.04,
    b: 0.06,
    a: 0.52,
};

pub fn enable_rounded_corners_if_supported(hwnd: HWND) {
    let pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of_val(&pref) as u32,
        );
    }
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
