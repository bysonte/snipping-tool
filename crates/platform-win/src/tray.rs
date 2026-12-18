use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use snip_core::path_format::PathProfile;
use snip_core::ports::CoreError;
use snip_storage::config::RedactionPreset;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, ShellExecuteW,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, SW_SHOWNORMAL,
};

pub struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    pub fn acquire() -> Result<Option<Self>, CoreError> {
        let name = windows::core::w!(r"Local\SnippingToolRust_SingleInstance");
        let handle = unsafe { CreateMutexW(None, false, name) }.map_err(|e| {
            CoreError::CaptureUnsupported(format!("CreateMutexW single instance failed: {e:?}"))
        })?;
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    CaptureRect,
    CaptureWindow,
    CapturePrivate,
    CaptureFullscreen,
    Timer3s,
    Timer5s,
    Timer10s,
    ToggleHistory,
    PickOutputDir,
    OpenOutputDir,
    TogglePrintScreen,
    ToggleAutostart,
    SetRedactionSolid,
    SetRedactionMosaic,
    SetPathWindows,
    SetPathWsl,
    SetMaxEdge(Option<u32>),
    OpenConfig,
    CopyDiagnostics,
    Exit,
}

pub struct TrayController {
    _tray: TrayIcon,
    print_screen_item: CheckMenuItem,
    autostart_item: CheckMenuItem,
    redact_solid_item: CheckMenuItem,
    redact_mosaic_item: CheckMenuItem,
    path_win_item: CheckMenuItem,
    path_wsl_item: CheckMenuItem,
    max_edge_orig_item: CheckMenuItem,
    max_edge_2048_item: CheckMenuItem,
    max_edge_1568_item: CheckMenuItem,
    max_edge_1280_item: CheckMenuItem,
    ids: Vec<(MenuId, TrayCommand)>,
    menu_queue: Option<Arc<Mutex<VecDeque<MenuEvent>>>>,
}

impl TrayController {
    pub fn create(
        capture_print_screen: bool,
        autostart_enabled: bool,
        path_profile: PathProfile,
        redaction_preset: RedactionPreset,
        max_long_edge_px: Option<u32>,
    ) -> Result<Self, CoreError> {
        Self::create_with_wake(
            capture_print_screen,
            autostart_enabled,
            path_profile,
            redaction_preset,
            max_long_edge_px,
            None,
        )
    }

    pub fn create_with_wake(
        capture_print_screen: bool,
        autostart_enabled: bool,
        path_profile: PathProfile,
        redaction_preset: RedactionPreset,
        max_long_edge_px: Option<u32>,
        wake_target: Option<(HWND, u32)>,
    ) -> Result<Self, CoreError> {
        let menu = Menu::new();
        let cap_rect = MenuItem::new("Capturar área\tCtrl+Shift+S", true, None);
        let cap_win = MenuItem::new("Capturar ventana", true, None);
        let cap_full = MenuItem::new("Capturar pantalla completa", true, None);
        let cap_private = MenuItem::new(
            "Captura privada (censurar antes de copiar)\tCtrl+Alt+Shift+S",
            true,
            None,
        );
        let timer_menu = Submenu::new("Temporizador", true);
        let timer_3 = MenuItem::new("3 segundos", true, None);
        let timer_5 = MenuItem::new("5 segundos", true, None);
        let timer_10 = MenuItem::new("10 segundos", true, None);
        timer_menu
            .append_items(&[&timer_3, &timer_5, &timer_10])
            .map_err(|e| {
                CoreError::CaptureUnsupported(format!("timer submenu append failed: {e}"))
            })?;
        let history_item = MenuItem::new("Historial de capturas...\tCtrl+Shift+H", true, None);
        let pick_dir = MenuItem::new("Carpeta de capturas...", true, None);
        let open_dir = MenuItem::new("Abrir carpeta de capturas", true, None);
        let print_screen_item = CheckMenuItem::new(
            "Reemplazar tecla Print Screen",
            true,
            capture_print_screen,
            None,
        );
        let autostart_item =
            CheckMenuItem::new("Iniciar con Windows", true, autostart_enabled, None);
        let redact_solid_item = CheckMenuItem::new(
            "Censura: Bloque sólido",
            true,
            redaction_preset == RedactionPreset::Solid,
            None,
        );
        let redact_mosaic_item = CheckMenuItem::new(
            "Censura: Mosaico 16px",
            true,
            redaction_preset == RedactionPreset::Mosaic,
            None,
        );
        let path_win_item = CheckMenuItem::new(
            "Formato de ruta: Windows",
            true,
            path_profile == PathProfile::Windows,
            None,
        );
        let path_wsl_item = CheckMenuItem::new(
            "Formato de ruta: WSL (/mnt/...)",
            true,
            path_profile == PathProfile::Wsl,
            None,
        );

        let edge_menu = Submenu::new("Resolución de exportación (LLM)", true);
        let max_edge_orig_item =
            CheckMenuItem::new("Original (100%)", true, max_long_edge_px.is_none(), None);
        let max_edge_2048_item = CheckMenuItem::new(
            "2048 px (alta nitidez)",
            true,
            max_long_edge_px == Some(2048),
            None,
        );
        let max_edge_1568_item = CheckMenuItem::new(
            "1568 px (Claude / GPT óptimo)",
            true,
            max_long_edge_px == Some(1568),
            None,
        );
        let max_edge_1280_item = CheckMenuItem::new(
            "1280 px (rápido / bajo peso)",
            true,
            max_long_edge_px == Some(1280),
            None,
        );
        edge_menu
            .append_items(&[
                &max_edge_orig_item,
                &max_edge_2048_item,
                &max_edge_1568_item,
                &max_edge_1280_item,
            ])
            .map_err(|e| {
                CoreError::CaptureUnsupported(format!("edge submenu append failed: {e}"))
            })?;

        let open_cfg = MenuItem::new("Abrir config.toml", true, None);
        let copy_diag = MenuItem::new("Copiar diagnóstico", true, None);
        let exit = MenuItem::new("Salir", true, None);

        menu.append_items(&[
            &cap_rect,
            &cap_win,
            &cap_full,
            &cap_private,
            &PredefinedMenuItem::separator(),
            &timer_menu,
            &history_item,
            &PredefinedMenuItem::separator(),
            &pick_dir,
            &open_dir,
            &print_screen_item,
            &autostart_item,
            &redact_solid_item,
            &redact_mosaic_item,
            &path_win_item,
            &path_wsl_item,
            &edge_menu,
            &PredefinedMenuItem::separator(),
            &open_cfg,
            &copy_diag,
            &PredefinedMenuItem::separator(),
            &exit,
        ])
        .map_err(|e| CoreError::CaptureUnsupported(format!("menu append failed: {e}")))?;

        let menu_queue = if let Some((hwnd, wake_msg)) = wake_target {
            let queue = Arc::new(Mutex::new(VecDeque::new()));
            let q_cb = Arc::clone(&queue);
            let hwnd_raw = hwnd.0 as isize;
            MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
                if let Ok(mut g) = q_cb.lock() {
                    g.push_back(ev);
                }
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut c_void),
                        wake_msg,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }));
            Some(queue)
        } else {
            None
        };

        let icon = build_tray_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Snipping Tool Rust (Ctrl+Shift+S)")
            .with_icon(icon)
            .build()
            .map_err(|e| CoreError::CaptureUnsupported(format!("TrayIconBuilder failed: {e}")))?;

        let ids = vec![
            (cap_rect.id().clone(), TrayCommand::CaptureRect),
            (cap_win.id().clone(), TrayCommand::CaptureWindow),
            (cap_private.id().clone(), TrayCommand::CapturePrivate),
            (cap_full.id().clone(), TrayCommand::CaptureFullscreen),
            (timer_3.id().clone(), TrayCommand::Timer3s),
            (timer_5.id().clone(), TrayCommand::Timer5s),
            (timer_10.id().clone(), TrayCommand::Timer10s),
            (history_item.id().clone(), TrayCommand::ToggleHistory),
            (pick_dir.id().clone(), TrayCommand::PickOutputDir),
            (open_dir.id().clone(), TrayCommand::OpenOutputDir),
            (
                print_screen_item.id().clone(),
                TrayCommand::TogglePrintScreen,
            ),
            (autostart_item.id().clone(), TrayCommand::ToggleAutostart),
            (
                redact_solid_item.id().clone(),
                TrayCommand::SetRedactionSolid,
            ),
            (
                redact_mosaic_item.id().clone(),
                TrayCommand::SetRedactionMosaic,
            ),
            (path_win_item.id().clone(), TrayCommand::SetPathWindows),
            (path_wsl_item.id().clone(), TrayCommand::SetPathWsl),
            (
                max_edge_orig_item.id().clone(),
                TrayCommand::SetMaxEdge(None),
            ),
            (
                max_edge_2048_item.id().clone(),
                TrayCommand::SetMaxEdge(Some(2048)),
            ),
            (
                max_edge_1568_item.id().clone(),
                TrayCommand::SetMaxEdge(Some(1568)),
            ),
            (
                max_edge_1280_item.id().clone(),
                TrayCommand::SetMaxEdge(Some(1280)),
            ),
            (open_cfg.id().clone(), TrayCommand::OpenConfig),
            (copy_diag.id().clone(), TrayCommand::CopyDiagnostics),
            (exit.id().clone(), TrayCommand::Exit),
        ];

        Ok(Self {
            _tray: tray,
            print_screen_item,
            autostart_item,
            redact_solid_item,
            redact_mosaic_item,
            path_win_item,
            path_wsl_item,
            max_edge_orig_item,
            max_edge_2048_item,
            max_edge_1568_item,
            max_edge_1280_item,
            ids,
            menu_queue,
        })
    }

    pub fn poll_command(&self) -> Option<TrayCommand> {
        let ev = if let Some(ref queue) = self.menu_queue {
            queue.lock().ok()?.pop_front()?
        } else {
            MenuEvent::receiver().try_recv().ok()?
        };
        self.ids
            .iter()
            .find(|(id, _)| *id == ev.id)
            .map(|(_, cmd)| *cmd)
    }

    pub fn sync_checks(
        &self,
        capture_print_screen: bool,
        autostart_enabled: bool,
        path_profile: PathProfile,
        redaction_preset: RedactionPreset,
        max_long_edge_px: Option<u32>,
    ) {
        self.print_screen_item.set_checked(capture_print_screen);
        self.autostart_item.set_checked(autostart_enabled);
        self.redact_solid_item
            .set_checked(redaction_preset == RedactionPreset::Solid);
        self.redact_mosaic_item
            .set_checked(redaction_preset == RedactionPreset::Mosaic);
        self.path_win_item
            .set_checked(path_profile == PathProfile::Windows);
        self.path_wsl_item
            .set_checked(path_profile == PathProfile::Wsl);
        self.max_edge_orig_item
            .set_checked(max_long_edge_px.is_none());
        self.max_edge_2048_item
            .set_checked(max_long_edge_px == Some(2048));
        self.max_edge_1568_item
            .set_checked(max_long_edge_px == Some(1568));
        self.max_edge_1280_item
            .set_checked(max_long_edge_px == Some(1280));
    }
}

pub fn pick_folder(
    owner: Option<HWND>,
    initial_dir: Option<&Path>,
) -> Result<Option<PathBuf>, CoreError> {
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.map_err(|e| {
            CoreError::CaptureUnsupported(format!("CoCreateInstance FileOpenDialog: {e:?}"))
        })?;

    unsafe {
        let opts = dialog.GetOptions().unwrap_or_default();
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .map_err(|e| CoreError::CaptureUnsupported(format!("SetOptions: {e:?}")))?;
        let title = HSTRING::from("Seleccionar carpeta de capturas");
        let _ = dialog.SetTitle(&title);
        if let Some(dir) = initial_dir.filter(|p| p.exists()) {
            let wide = HSTRING::from(dir.to_string_lossy().as_ref());
            if let Ok(item) =
                SHCreateItemFromParsingName::<PCWSTR, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
            {
                let _ = dialog.SetFolder(&item);
            }
        }
        match dialog.Show(owner.unwrap_or_default()) {
            Ok(()) => {}
            Err(e) if e.code() == windows::core::HRESULT::from_win32(1223) => {
                // ERROR_CANCELLED
                return Ok(None);
            }
            Err(e) => {
                return Err(CoreError::CaptureUnsupported(format!(
                    "FileOpenDialog::Show failed: {e:?}"
                )));
            }
        }
        let item = dialog
            .GetResult()
            .map_err(|e| CoreError::CaptureUnsupported(format!("GetResult: {e:?}")))?;
        let pwstr = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|e| CoreError::CaptureUnsupported(format!("GetDisplayName: {e:?}")))?;
        let _guard = CoTaskMemGuard(pwstr);
        let text = pwstr
            .to_string()
            .map_err(|e| CoreError::InvalidPath(format!("UTF-16 path decode: {e:?}")))?;
        Ok(Some(PathBuf::from(text)))
    }
}

struct CoTaskMemGuard(PWSTR);

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 .0 as *const c_void));
            }
        }
    }
}

pub fn confirm_dialog(owner: Option<HWND>, title: &str, message: &str) -> bool {
    let t = HSTRING::from(title);
    let m = HSTRING::from(message);
    let res = unsafe {
        MessageBoxW(
            owner.unwrap_or_default(),
            &m,
            &t,
            MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND,
        )
    };
    res == IDYES
}

pub fn info_dialog(owner: Option<HWND>, title: &str, message: &str, warning: bool) {
    let t = HSTRING::from(title);
    let m = HSTRING::from(message);
    let icon = if warning {
        MB_ICONWARNING
    } else {
        MB_ICONINFORMATION
    };
    unsafe {
        let _ = MessageBoxW(
            owner.unwrap_or_default(),
            &m,
            &t,
            MB_OK | icon | MB_SETFOREGROUND,
        );
    }
}

pub fn open_shell_target(target: &str) -> Result<(), CoreError> {
    let verb = windows::core::w!("open");
    let target_h = HSTRING::from(target);
    let res = unsafe {
        ShellExecuteW(
            HWND::default(),
            verb,
            &target_h,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        return Err(CoreError::TransientIo(format!(
            "ShellExecuteW failed for '{target}' (code {})",
            res.0 as isize
        )));
    }
    Ok(())
}

fn build_tray_icon() -> Result<Icon, CoreError> {
    let size = 32usize;
    let mut rgba = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let pad = 4;
            let stroke = 4;
            let in_box = x >= 2 && x < size - 2 && y >= 2 && y < size - 2;
            let on_tl = (x >= pad && x < size - pad * 2 && y >= pad && y < pad + stroke)
                || (y >= pad && y < size - pad * 2 && x >= pad && x < pad + stroke);
            let on_br = (x >= pad * 2
                && x < size - pad
                && y >= size - pad - stroke
                && y < size - pad)
                || (y >= pad * 2 && y < size - pad && x >= size - pad - stroke && x < size - pad);
            if on_tl || on_br {
                rgba.extend_from_slice(&[56, 189, 248, 255]);
            } else if in_box {
                rgba.extend_from_slice(&[24, 28, 36, 255]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    Icon::from_rgba(rgba, size as u32, size as u32)
        .map_err(|e| CoreError::CaptureUnsupported(format!("Icon::from_rgba: {e}")))
}
