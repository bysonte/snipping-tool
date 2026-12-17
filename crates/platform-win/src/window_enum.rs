use std::mem::size_of;
use std::path::Path;

use snip_core::geometry::PhysicalRect;
use snip_core::ports::CoreError;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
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
    pub process_name: String,
    pub bounds_px: PhysicalRect,
    pub window_rect_px: PhysicalRect,
}

impl CapturableWindow {
    pub fn effective_bounds(&self, include_frame_borders: bool) -> PhysicalRect {
        if include_frame_borders {
            self.window_rect_px
        } else {
            self.bounds_px
        }
    }

    pub fn display_label(&self) -> String {
        let proc_name = self.process_name.trim();
        let title = self.title.trim();
        match (proc_name.is_empty(), title.is_empty()) {
            (false, false) => format!("{proc_name} — {title}"),
            (false, true) => proc_name.to_string(),
            (true, false) => title.to_string(),
            (true, true) => String::new(),
        }
    }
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
    hit_test_window_with_bounds(windows, screen_x_px, screen_y_px, false)
}

pub fn hit_test_window_with_bounds(
    windows: &[CapturableWindow],
    screen_x_px: i32,
    screen_y_px: i32,
    include_frame_borders: bool,
) -> Option<&CapturableWindow> {
    windows.iter().find(|w| {
        let b = w.effective_bounds(include_frame_borders);
        screen_x_px >= b.left
            && screen_x_px < b.right
            && screen_y_px >= b.top
            && screen_y_px < b.bottom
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

    let mut dwm_rect = RECT::default();
    let dwm_ok = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        (&mut dwm_rect as *mut RECT).cast(),
        size_of::<RECT>() as u32,
    )
    .is_ok();
    let mut raw_rect = RECT::default();
    let raw_ok = GetWindowRect(hwnd, &mut raw_rect).is_ok();

    let (bounds_rect, window_rect) = match (dwm_ok, raw_ok) {
        (true, true) => (dwm_rect, raw_rect),
        (true, false) => (dwm_rect, dwm_rect),
        (false, true) => (raw_rect, raw_rect),
        (false, false) => return BOOL(1),
    };

    let w = bounds_rect.right - bounds_rect.left;
    let h = bounds_rect.bottom - bounds_rect.top;
    if w < MIN_WINDOW_DIM_PX || h < MIN_WINDOW_DIM_PX {
        return BOOL(1);
    }
    let rw = window_rect.right - window_rect.left;
    let rh = window_rect.bottom - window_rect.top;
    let window_rect_px = if rw >= MIN_WINDOW_DIM_PX && rh >= MIN_WINDOW_DIM_PX {
        PhysicalRect::from_xywh(window_rect.left, window_rect.top, rw, rh)
    } else {
        PhysicalRect::from_xywh(bounds_rect.left, bounds_rect.top, w, h)
    };

    let mut title_buf = [0u16; 256];
    let title_len = GetWindowTextW(hwnd, &mut title_buf);
    let title = if title_len > 0 {
        String::from_utf16_lossy(&title_buf[..title_len as usize])
    } else {
        String::new()
    };
    let process_name = query_process_basename(pid);

    collector.windows.push(CapturableWindow {
        hwnd_raw: hwnd.0 as isize,
        title,
        process_name,
        bounds_px: PhysicalRect::from_xywh(bounds_rect.left, bounds_rect.top, w, h),
        window_rect_px,
    });

    BOOL(1)
}

struct ProcessHandleGuard(HANDLE);

impl Drop for ProcessHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn query_process_basename(pid: u32) -> String {
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return String::new();
    };
    let _guard = ProcessHandleGuard(handle);
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if ok.is_err() || len == 0 {
        return String::new();
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    Path::new(&full)
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_default()
}
