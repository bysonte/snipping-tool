use std::path::Path;

use snip_core::ports::CoreError;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};

const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "SnippingToolRust";

pub fn is_autostart_enabled() -> Result<bool, CoreError> {
    is_autostart_enabled_in(RUN_SUBKEY, AUTOSTART_VALUE_NAME)
}

pub fn set_autostart_enabled(enabled: bool) -> Result<(), CoreError> {
    let exe = std::env::current_exe()
        .map_err(|e| CoreError::TransientIo(format!("current_exe failed: {e}")))?;
    set_autostart_enabled_in(RUN_SUBKEY, AUTOSTART_VALUE_NAME, &exe, enabled)
}

pub fn is_autostart_enabled_in(subkey: &str, value_name: &str) -> Result<bool, CoreError> {
    let subkey_h = HSTRING::from(subkey);
    let val_h = HSTRING::from(value_name);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_h.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
    };
    if res == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if res.is_err() {
        return Err(CoreError::PermissionDenied(format!(
            "RegOpenKeyExW autostart read failed: {res:?}"
        )));
    }

    let mut ty = REG_SZ;
    let mut len = 0u32;
    let qres = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_h.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if qres == ERROR_FILE_NOT_FOUND {
        Ok(false)
    } else if qres.is_ok() {
        Ok(len > 2)
    } else {
        Err(CoreError::TransientIo(format!(
            "RegQueryValueExW autostart failed: {qres:?}"
        )))
    }
}

pub fn set_autostart_enabled_in(
    subkey: &str,
    value_name: &str,
    exe_path: &Path,
    enabled: bool,
) -> Result<(), CoreError> {
    let subkey_h = HSTRING::from(subkey);
    let val_h = HSTRING::from(value_name);

    if enabled {
        let mut hkey = HKEY::default();
        let res = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_h.as_ptr()),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        if res.is_err() {
            return Err(CoreError::PermissionDenied(format!(
                "RegCreateKeyExW autostart failed: {res:?}"
            )));
        }

        let cmd = format!("\"{}\"", exe_path.to_string_lossy());
        let mut bytes = Vec::with_capacity((cmd.len() + 1) * 2);
        for u in cmd.encode_utf16().chain(std::iter::once(0u16)) {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let sres = unsafe { RegSetValueExW(hkey, PCWSTR(val_h.as_ptr()), 0, REG_SZ, Some(&bytes)) };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if sres.is_err() {
            return Err(CoreError::PermissionDenied(format!(
                "RegSetValueExW autostart failed: {sres:?}"
            )));
        }
        Ok(())
    } else {
        let mut hkey = HKEY::default();
        let res = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_h.as_ptr()),
                0,
                KEY_WRITE,
                &mut hkey,
            )
        };
        if res == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if res.is_err() {
            return Err(CoreError::PermissionDenied(format!(
                "RegOpenKeyExW autostart delete failed: {res:?}"
            )));
        }
        let dres = unsafe { RegDeleteValueW(hkey, PCWSTR(val_h.as_ptr())) };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        if dres == ERROR_FILE_NOT_FOUND || dres.is_ok() {
            Ok(())
        } else {
            Err(CoreError::PermissionDenied(format!(
                "RegDeleteValueW autostart failed: {dres:?}"
            )))
        }
    }
}
