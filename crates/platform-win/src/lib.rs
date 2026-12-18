pub mod autostart;
pub mod capture_dxgi;
pub mod clipboard;
pub mod dragdrop;
pub mod hdr;
pub mod hotkeys;
pub mod topology;
pub mod tray;
pub mod window_enum;

use snip_core::ports::CoreError;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

pub struct OleGuard;

impl OleGuard {
    pub fn init() -> Result<Self, CoreError> {
        unsafe { OleInitialize(None) }
            .map_err(|e| CoreError::CaptureUnsupported(format!("OleInitialize failed: {e:?}")))?;
        Ok(Self)
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

pub fn enable_per_monitor_v2_dpi() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn windows_version_summary() -> String {
    let subkey = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let mut hkey = HKEY::default();
    let open_res = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, 0, KEY_READ, &mut hkey) };
    if open_res.is_err() {
        return "Windows (unknown build)".to_string();
    }
    let build = read_reg_sz(hkey, w!("CurrentBuildNumber")).unwrap_or_default();
    let display_ver = read_reg_sz(hkey, w!("DisplayVersion")).unwrap_or_default();
    let product = read_reg_sz(hkey, w!("ProductName")).unwrap_or_else(|| "Windows".into());
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    format!("{product} {display_ver} (build {build})")
}

pub fn is_process_elevated() -> bool {
    let mut token = HANDLE::default();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok.is_err() {
        return false;
    }
    let mut elevation = TOKEN_ELEVATION::default();
    let mut ret_len = 0u32;
    let res = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
    };
    unsafe {
        let _ = CloseHandle(token);
    }
    res.is_ok() && elevation.TokenIsElevated != 0
}

fn read_reg_sz(hkey: HKEY, name: windows::core::PCWSTR) -> Option<String> {
    let mut ty = REG_SZ;
    let mut len = 0u32;
    let res = unsafe { RegQueryValueExW(hkey, name, None, Some(&mut ty), None, Some(&mut len)) };
    if res.is_err() || len < 2 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize) / 2 + 1];
    let res = unsafe {
        RegQueryValueExW(
            hkey,
            name,
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if res.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}
