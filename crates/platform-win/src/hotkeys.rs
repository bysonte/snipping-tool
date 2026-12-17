use std::mem::size_of;

use snip_core::ports::CoreError;
use snip_storage::config::PrintScreenBackup;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_HOTKEY_ALREADY_REGISTERED, HWND};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VK_ESCAPE, VK_F1, VK_SNAPSHOT,
};

pub const HK_CAPTURE_ID: i32 = 101;
pub const HK_PRINT_SCREEN_ID: i32 = 102;
pub const HK_FULLSCREEN_ID: i32 = 103;
pub const HK_PRIVATE_CAPTURE_ID: i32 = 104;
pub const HK_COUNTDOWN_ESC_ID: i32 = 105;
pub const HK_HISTORY_ID: i32 = 106;

const PRINT_SCREEN_SUBKEY: &str = r"Control Panel\Keyboard";
const PRINT_SCREEN_VALUE_NAME: &str = "PrintScreenKeyForSnippingEnabled";

pub fn parse_hotkey(spec: &str) -> Result<(HOT_KEY_MODIFIERS, u32), CoreError> {
    let mut mods = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;

    for raw in spec.split('+') {
        let token = raw.trim().to_ascii_lowercase();
        match token.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "shift" => mods |= MOD_SHIFT,
            "alt" => mods |= MOD_ALT,
            "win" | "super" => mods |= MOD_WIN,
            "printscreen" | "prtscn" | "snapshot" | "vk_snapshot" => {
                vk = Some(u32::from(VK_SNAPSHOT.0));
            }
            other if other.len() == 1 => {
                let ch = other.chars().next().unwrap().to_ascii_uppercase();
                if ch.is_ascii_alphanumeric() {
                    vk = Some(ch as u32);
                } else {
                    return Err(CoreError::InvalidSchema(format!("unsupported key '{raw}'")));
                }
            }
            other if other.starts_with('f') => {
                let n: u32 = other[1..].parse().map_err(|_| {
                    CoreError::InvalidSchema(format!("invalid function key '{raw}'"))
                })?;
                if (1..=24).contains(&n) {
                    vk = Some(u32::from(VK_F1.0) + (n - 1));
                } else {
                    return Err(CoreError::InvalidSchema(format!(
                        "function key out of range '{raw}'"
                    )));
                }
            }
            _ => {
                return Err(CoreError::InvalidSchema(format!(
                    "unsupported hotkey token '{raw}'"
                )));
            }
        }
    }

    let key = vk.ok_or_else(|| {
        CoreError::InvalidSchema(format!("hotkey specification missing key: '{spec}'"))
    })?;
    Ok((mods, key))
}

pub struct HotkeyManager {
    hwnd: HWND,
    registered_ids: Vec<i32>,
}

impl HotkeyManager {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered_ids: Vec::new(),
        }
    }

    pub fn register(&mut self, id: i32, spec: &str) -> Result<(), CoreError> {
        let (mods, vk) = parse_hotkey(spec)?;
        self.register_raw(id, mods, vk, spec)
    }

    pub fn register_escape(&mut self) -> Result<(), CoreError> {
        self.register_raw(
            HK_COUNTDOWN_ESC_ID,
            MOD_NOREPEAT,
            u32::from(VK_ESCAPE.0),
            "Esc",
        )
    }

    pub fn unregister_escape(&mut self) {
        self.unregister(HK_COUNTDOWN_ESC_ID);
    }

    fn register_raw(
        &mut self,
        id: i32,
        mods: HOT_KEY_MODIFIERS,
        vk: u32,
        label: &str,
    ) -> Result<(), CoreError> {
        self.unregister(id);
        unsafe { RegisterHotKey(self.hwnd, id, mods, vk) }.map_err(|e| {
            if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() {
                CoreError::PermissionDenied(format!(
                    "hotkey '{label}' already registered by another app/Windows (ERROR_HOTKEY_ALREADY_REGISTERED 1409)"
                ))
            } else {
                CoreError::CaptureUnsupported(format!("RegisterHotKey '{label}' failed: {e:?}"))
            }
        })?;
        self.registered_ids.push(id);
        Ok(())
    }

    pub fn unregister(&mut self, id: i32) {
        if let Some(pos) = self.registered_ids.iter().position(|&x| x == id) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
            self.registered_ids.swap_remove(pos);
        }
    }

    pub fn unregister_all(&mut self) {
        for id in self.registered_ids.drain(..) {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, id);
            }
        }
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}

pub fn read_print_screen_state() -> Result<PrintScreenBackup, CoreError> {
    read_print_screen_state_in(PRINT_SCREEN_SUBKEY)
}

pub fn disable_native_print_screen() -> Result<(), CoreError> {
    set_print_screen_value_in(PRINT_SCREEN_SUBKEY, 0)
}

pub fn restore_native_print_screen(backup: &PrintScreenBackup) -> Result<(), CoreError> {
    restore_native_print_screen_in(PRINT_SCREEN_SUBKEY, backup)
}

pub fn read_print_screen_state_in(subkey: &str) -> Result<PrintScreenBackup, CoreError> {
    let subkey_h = HSTRING::from(subkey);
    let val_h = HSTRING::from(PRINT_SCREEN_VALUE_NAME);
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
        return Ok(PrintScreenBackup::MissingInRegistry);
    }
    if res.is_err() {
        return Err(CoreError::PermissionDenied(format!(
            "RegOpenKeyExW failed: {:?}",
            res
        )));
    }

    let mut data = 0u32;
    let mut data_len = size_of::<u32>() as u32;
    let mut ty = REG_DWORD;
    let qres = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_h.as_ptr()),
            None,
            Some(&mut ty),
            Some((&mut data as *mut u32).cast()),
            Some(&mut data_len),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if qres == ERROR_FILE_NOT_FOUND {
        Ok(PrintScreenBackup::MissingInRegistry)
    } else if qres.is_ok() {
        Ok(PrintScreenBackup::Value(data))
    } else {
        Err(CoreError::TransientIo(format!(
            "RegQueryValueExW failed: {:?}",
            qres
        )))
    }
}

pub fn set_print_screen_value_in(subkey: &str, value: u32) -> Result<(), CoreError> {
    let subkey_h = HSTRING::from(subkey);
    let val_h = HSTRING::from(PRINT_SCREEN_VALUE_NAME);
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
            "RegCreateKeyExW failed: {:?}",
            res
        )));
    }

    let bytes = value.to_ne_bytes();
    let sres = unsafe { RegSetValueExW(hkey, PCWSTR(val_h.as_ptr()), 0, REG_DWORD, Some(&bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if sres.is_err() {
        return Err(CoreError::PermissionDenied(format!(
            "RegSetValueExW failed: {:?}",
            sres
        )));
    }
    Ok(())
}

pub fn restore_native_print_screen_in(
    subkey: &str,
    backup: &PrintScreenBackup,
) -> Result<(), CoreError> {
    match backup {
        PrintScreenBackup::NotSet => Ok(()),
        PrintScreenBackup::Value(v) => set_print_screen_value_in(subkey, *v),
        PrintScreenBackup::MissingInRegistry => {
            let subkey_h = HSTRING::from(subkey);
            let val_h = HSTRING::from(PRINT_SCREEN_VALUE_NAME);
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
                    "RegOpenKeyExW delete failed: {:?}",
                    res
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
                    "RegDeleteValueW failed: {:?}",
                    dres
                )))
            }
        }
    }
}
