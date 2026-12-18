use std::thread;
use std::time::Duration;

use snip_core::ports::{ClipboardPort, ClipboardWriteOpts, CoreError};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::CF_DIBV5;
use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;

const CF_UNICODETEXT_ID: u32 = 13;

pub struct Win32Clipboard {
    owner_hwnd: HWND,
}

impl Win32Clipboard {
    pub fn new(owner_hwnd: HWND) -> Self {
        Self { owner_hwnd }
    }

    fn acquire_lock(&self) -> Result<ClipboardLockGuard, CoreError> {
        let retry_ms = [10u64, 20, 35, 60];
        for delay in retry_ms {
            if unsafe { OpenClipboard(self.owner_hwnd) }.is_ok() {
                return Ok(ClipboardLockGuard);
            }
            thread::sleep(Duration::from_millis(delay));
        }
        if unsafe { OpenClipboard(self.owner_hwnd) }.is_ok() {
            return Ok(ClipboardLockGuard);
        }

        let owner_desc = describe_clipboard_owner();
        tracing::warn!("OpenClipboard failed; current owner: {owner_desc}");
        Err(CoreError::ClipboardBusy(format!(
            "clipboard busy (owner: {owner_desc})"
        )))
    }

    fn publish_image_locked(
        &self,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<u32, CoreError> {
        unsafe { EmptyClipboard() }
            .map_err(|e| CoreError::ClipboardBusy(format!("EmptyClipboard failed: {e:?}")))?;

        let png_fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if png_fmt == 0 {
            return Err(CoreError::ClipboardBusy(
                "RegisterClipboardFormatW(\"PNG\") failed".into(),
            ));
        }

        set_hglobal_format(png_fmt, png)?;
        set_hglobal_format(u32::from(CF_DIBV5.0), dibv5)?;

        if opts.exclude_from_history {
            let hist_fmt = unsafe { RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")) };
            if hist_fmt != 0 {
                let _ = set_hglobal_format(hist_fmt, &0u32.to_ne_bytes());
            }
        }
        if opts.exclude_from_cloud {
            let cloud_fmt = unsafe { RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")) };
            if cloud_fmt != 0 {
                let _ = set_hglobal_format(cloud_fmt, &0u32.to_ne_bytes());
            }
        }

        Ok(unsafe { GetClipboardSequenceNumber() })
    }
}

impl Win32Clipboard {
    pub fn read_text(&self) -> Result<Option<String>, CoreError> {
        let _lock = self.acquire_lock()?;
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT_ID) }.is_err() {
            return Ok(None);
        }
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT_ID) }
            .map_err(|e| CoreError::ClipboardBusy(format!("GetClipboardData text: {e:?}")))?;
        let hglobal = HGLOBAL(handle.0);
        let size = unsafe { GlobalSize(hglobal) };
        if size < 2 {
            return Ok(None);
        }
        let ptr = unsafe { GlobalLock(hglobal) };
        if ptr.is_null() {
            return Ok(None);
        }
        let max_u16 = size / 2;
        let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), max_u16) };
        let len = slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
        let text = String::from_utf16_lossy(&slice[..len]);
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }
        Ok(Some(text))
    }
}

impl ClipboardPort for Win32Clipboard {
    fn write_image(
        &mut self,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<u32, CoreError> {
        {
            let _lock = self.acquire_lock()?;
            let _ = self.publish_image_locked(png, dibv5, opts)?;
        }
        Ok(unsafe { GetClipboardSequenceNumber() })
    }

    fn write_image_if_owner(
        &mut self,
        expected_seq: u32,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<Option<u32>, CoreError> {
        {
            let _lock = self.acquire_lock()?;
            let current = unsafe { GetClipboardSequenceNumber() };
            if expected_seq == 0 || current != expected_seq {
                return Ok(None);
            }
            let _ = self.publish_image_locked(png, dibv5, opts)?;
        }
        Ok(Some(unsafe { GetClipboardSequenceNumber() }))
    }

    fn write_text(&mut self, text: &str) -> Result<u32, CoreError> {
        {
            let _lock = self.acquire_lock()?;
            unsafe { EmptyClipboard() }.map_err(|e| {
                CoreError::ClipboardBusy(format!("EmptyClipboard text failed: {e:?}"))
            })?;

            let wide = HSTRING::from(text);
            let mut utf16 = wide.as_wide().to_vec();
            utf16.push(0);
            let bytes: &[u8] =
                unsafe { std::slice::from_raw_parts(utf16.as_ptr().cast::<u8>(), utf16.len() * 2) };
            set_hglobal_format(CF_UNICODETEXT_ID, bytes)?;
        }
        Ok(unsafe { GetClipboardSequenceNumber() })
    }
}

struct ClipboardLockGuard;

impl Drop for ClipboardLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn set_hglobal_format(format: u32, bytes: &[u8]) -> Result<(), CoreError> {
    let hglobal: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }
        .map_err(|e| CoreError::ClipboardBusy(format!("GlobalAlloc({format}) failed: {e:?}")))?;

    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        unsafe {
            let _ = GlobalFree(hglobal);
        }
        return Err(CoreError::ClipboardBusy(format!(
            "GlobalLock({format}) returned null"
        )));
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(hglobal);
    }

    let handle = HANDLE(hglobal.0);
    if let Err(err) = unsafe { SetClipboardData(format, handle) } {
        unsafe {
            let _ = GlobalFree(hglobal);
        }
        return Err(CoreError::ClipboardBusy(format!(
            "SetClipboardData({format}) failed: {err:?}"
        )));
    }
    Ok(())
}

fn describe_clipboard_owner() -> String {
    let owner = unsafe { GetClipboardOwner() };
    let Ok(hwnd) = owner else {
        return "none".to_string();
    };
    if hwnd.0.is_null() {
        return "none".to_string();
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    let title = if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        "<untitled>".to_string()
    };
    format!("HWND(0x{:x}) '{title}'", hwnd.0 as usize)
}

pub struct ClipboardTestSnapshot {
    pub seq: u32,
    pub has_png: bool,
    pub has_dibv5: bool,
    pub png_bytes: Option<Vec<u8>>,
}

pub fn read_clipboard_snapshot_for_test(
    owner_hwnd: HWND,
) -> Result<ClipboardTestSnapshot, CoreError> {
    let _guard = Win32Clipboard::new(owner_hwnd).acquire_lock()?;
    let seq = unsafe { GetClipboardSequenceNumber() };
    let png_fmt = unsafe { RegisterClipboardFormatW(w!("PNG")) };
    let has_png = png_fmt != 0 && unsafe { IsClipboardFormatAvailable(png_fmt) }.is_ok();
    let has_dibv5 = unsafe { IsClipboardFormatAvailable(u32::from(CF_DIBV5.0)) }.is_ok();

    let png_bytes = if has_png {
        let handle = unsafe { GetClipboardData(png_fmt) }
            .map_err(|e| CoreError::ClipboardBusy(format!("GetClipboardData PNG: {e:?}")))?;
        let hglobal = HGLOBAL(handle.0);
        let size = unsafe { GlobalSize(hglobal) };
        let ptr = unsafe { GlobalLock(hglobal) };
        if !ptr.is_null() && size > 0 {
            let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
            unsafe {
                let _ = GlobalUnlock(hglobal);
            }
            Some(slice)
        } else {
            None
        }
    } else {
        None
    };

    Ok(ClipboardTestSnapshot {
        seq,
        has_png,
        has_dibv5,
        png_bytes,
    })
}

#[allow(dead_code)]
fn _keep_pcwstr_used(_: PCWSTR) {}
