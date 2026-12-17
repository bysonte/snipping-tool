use std::ffi::c_void;
use std::path::Path;

use snip_core::ports::CoreError;
use windows::core::{implement, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HWND, S_OK,
};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, DROPEFFECT, DROPEFFECT_COPY,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{IShellFolder, SHBindToParent, SHParseDisplayName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragDropOutcome {
    Dropped,
    Cancelled,
}

struct PidlGuard(*mut ITEMIDLIST);

impl Drop for PidlGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const c_void));
            }
        }
    }
}

#[implement(IDropSource)]
struct SimpleDropSource;

impl IDropSource_Impl for SimpleDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

pub fn start_file_drag(owner_hwnd: HWND, path: &Path) -> Result<DragDropOutcome, CoreError> {
    if !path.exists() {
        return Err(CoreError::InvalidPath(format!(
            "drag source missing: {}",
            path.display()
        )));
    }

    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let wide = HSTRING::from(clean);

    let mut full_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe {
        SHParseDisplayName(PCWSTR(wide.as_ptr()), None, &mut full_pidl, 0, None).map_err(|e| {
            CoreError::InvalidPath(format!("SHParseDisplayName failed for '{clean}': {e:?}"))
        })?;
    }
    let _guard = PidlGuard(full_pidl);

    let mut child_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    let folder: IShellFolder = unsafe { SHBindToParent(full_pidl, Some(&mut child_pidl)) }
        .map_err(|e| CoreError::CaptureUnsupported(format!("SHBindToParent failed: {e:?}")))?;
    if child_pidl.is_null() {
        return Err(CoreError::CaptureUnsupported(
            "SHBindToParent returned null child PIDL".into(),
        ));
    }

    let pidl_slice = [child_pidl as *const ITEMIDLIST];
    let data_obj: IDataObject = unsafe { folder.GetUIObjectOf(owner_hwnd, &pidl_slice, None) }
        .map_err(|e| CoreError::CaptureUnsupported(format!("GetUIObjectOf(IDataObject): {e:?}")))?;

    let drop_source: IDropSource = SimpleDropSource.into();
    let mut effect = DROPEFFECT(0);
    let hr = unsafe { DoDragDrop(&data_obj, &drop_source, DROPEFFECT_COPY, &mut effect) };

    if hr == DRAGDROP_S_DROP {
        Ok(DragDropOutcome::Dropped)
    } else if hr == DRAGDROP_S_CANCEL || hr == S_OK {
        Ok(DragDropOutcome::Cancelled)
    } else {
        Err(CoreError::CaptureUnsupported(format!(
            "DoDragDrop failed: {hr:?}"
        )))
    }
}
