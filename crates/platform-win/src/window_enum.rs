use std::mem::size_of;

use snip_core::geometry::PhysicalRect;
use snip_core::ports::CoreError;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};

const MIN_WINDOW_DIM_PX: i32 = 8;
const EXCLUDED_SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturableWindow {
    pub hwnd_raw: isize,
    pub title: String,
    pub bounds_px: PhysicalRect,
}

struct EnumCollector {
    own_pid: u32,
    windows: Vec<CapturableWindow>,
}

pub fn enumerate_capturable_windows() -> Vec<CapturableWindow> {
    let mut state = EnumCollector {
        own_pid: unsafe { GetCurrentProcessId() },
        windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_window_proc),
            LPARAM((&mut state as *mut EnumCollector) as isize),
        );
    }
    state.windows
}

pub fn hit_test_window(
    windows: &[CapturableWindow],
    screen_x_px: i32,
    screen_y_px: i32,
) -> Option<&CapturableWindow> {
    windows.iter().find(|w| {
        screen_x_px >= w.bounds_px.left
            && screen_x_px < w.bounds_px.right
            && screen_y_px >= w.bounds_px.top
            && screen_y_px < w.bounds_px.bottom
    })
}

pub fn exclude_from_capture(hwnd: HWND) -> Result<(), CoreError> {
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.map_err(|e| {
        CoreError::CaptureUnsupported(format!(
            "SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) failed: {e:?}"
        ))
    })
}

unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let collector = &mut *(lparam.0 as *mut EnumCollector);
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }

    let mut pid = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 || pid == collector.own_pid {
        return BOOL(1);
    }

    let mut cloaked = 0u32;
    let cloak_res = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        (&mut cloaked as *mut u32).cast(),
        size_of::<u32>() as u32,
    );
    if cloak_res.is_ok() && cloaked != 0 {
        return BOOL(1);
    }

    let mut class_buf = [0u16; 128];
    let class_len = GetClassNameW(hwnd, &mut class_buf);
    if class_len > 0 {
        let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);
        if EXCLUDED_SHELL_CLASSES.contains(&class_name.as_str()) {
            return BOOL(1);
        }
    }

    let mut rect = RECT::default();
    let dwm_res = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    );
    if dwm_res.is_err() && GetWindowRect(hwnd, &mut rect).is_err() {
        return BOOL(1);
    }

    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w < MIN_WINDOW_DIM_PX || h < MIN_WINDOW_DIM_PX {
        return BOOL(1);
    }

    let mut title_buf = [0u16; 256];
    let title_len = GetWindowTextW(hwnd, &mut title_buf);
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
    } else {
        String::new()
    };

    collector.windows.push(CapturableWindow {
        hwnd_raw: hwnd.0 as isize,
        title,
        bounds_px: PhysicalRect::from_xywh(rect.left, rect.top, w, h),
    });

    BOOL(1)
}
