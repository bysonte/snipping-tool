use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use snip_core::path_format::PathProfile;
use snip_core::ports::CoreError;
use snip_storage::config::RedactionPreset;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPV5HEADER, BI_BITFIELDS,
    DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, ShellExecuteW,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, MessageBoxW, PostMessageW, SendMessageW, HICON, ICONINFO,
    ICON_BIG, ICON_SMALL, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
    MB_SETFOREGROUND, MB_YESNO, SM_CXICON, SM_CXSMICON, SW_SHOWNORMAL, WM_SETICON,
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

fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn blend_rgba(dst: [f32; 4], src: [f32; 4], cov: f32) -> [f32; 4] {
    let a = (src[3] * cov).clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        src[0] * a + dst[0] * inv,
        src[1] * a + dst[1] * inv,
        src[2] * a + dst[2] * inv,
        (a + dst[3] * inv).clamp(0.0, 1.0),
    ]
}

pub fn render_app_icon_rgba(size: u32) -> Vec<u8> {
    let s = size.max(16) as usize;
    let scale = 32.0 / (s as f32);
    let mut rgba = Vec::with_capacity(s * s * 4);
    for y in 0..s {
        for x in 0..s {
            let px = (x as f32 + 0.5) * scale;
            let py = (y as f32 + 0.5) * scale;

            let bg_d = sd_rounded_box(px, py, 16.0, 16.0, 14.0, 14.0, 6.5);
            let bg_cov = (0.5 - bg_d / scale).clamp(0.0, 1.0);
            let mut col = [20.0, 21.0, 24.0, bg_cov];

            // Subtle 1px inner border
            let border_cov = ((0.65 - (bg_d + 0.6).abs() / scale).clamp(0.0, 1.0)) * bg_cov;
            col = blend_rgba(col, [255.0, 255.0, 255.0, 0.16], border_cov);

            // Crisp viewfinder corners
            let d_tl = sd_segment(px, py, 8.0, 13.0, 8.0, 8.0)
                .min(sd_segment(px, py, 8.0, 8.0, 13.0, 8.0));
            let d_tr = sd_segment(px, py, 19.0, 8.0, 24.0, 8.0)
                .min(sd_segment(px, py, 24.0, 8.0, 24.0, 13.0));
            let d_bl = sd_segment(px, py, 8.0, 19.0, 8.0, 24.0)
                .min(sd_segment(px, py, 8.0, 24.0, 13.0, 24.0));
            let d_br = sd_segment(px, py, 19.0, 24.0, 24.0, 24.0)
                .min(sd_segment(px, py, 24.0, 24.0, 24.0, 19.0));
            let corner_d = d_tl.min(d_tr).min(d_bl).min(d_br) - 1.35;
            let corner_cov = (0.5 - corner_d / scale).clamp(0.0, 1.0);
            col = blend_rgba(col, [244.0, 245.0, 247.0, 1.0], corner_cov);

            // Cobalt center accent dot with subtle glow
            let center_dist = ((px - 16.0).powi(2) + (py - 16.0).powi(2)).sqrt();
            let glow_cov = ((6.0 - center_dist) / 4.0).clamp(0.0, 1.0) * 0.32;
            col = blend_rgba(col, [96.0, 165.0, 250.0, 1.0], glow_cov);
            let dot_cov = ((3.4 - center_dist) / scale.max(0.75)).clamp(0.0, 1.0);
            col = blend_rgba(col, [59.0, 130.0, 246.0, 1.0], dot_cov);

            rgba.push(col[0].round().clamp(0.0, 255.0) as u8);
            rgba.push(col[1].round().clamp(0.0, 255.0) as u8);
            rgba.push(col[2].round().clamp(0.0, 255.0) as u8);
            rgba.push((col[3] * 255.0).round().clamp(0.0, 255.0) as u8);
        }
    }
    rgba
}

fn build_tray_icon() -> Result<Icon, CoreError> {
    let size = 32u32;
    let rgba = render_app_icon_rgba(size);
    Icon::from_rgba(rgba, size, size)
        .map_err(|e| CoreError::CaptureUnsupported(format!("Icon::from_rgba: {e}")))
}

pub fn create_app_hicon(size: u32) -> Result<HICON, CoreError> {
    let s = size.max(16);
    let rgba = render_app_icon_rgba(s);

    let mut hdr = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: s as i32,
        bV5Height: -(s as i32),
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5RedMask: 0x00FF_0000,
        bV5GreenMask: 0x0000_FF00,
        bV5BlueMask: 0x0000_00FF,
        bV5AlphaMask: 0xFF00_0000,
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let color_bmp: HBITMAP = unsafe {
        CreateDIBSection(
            HDC::default(),
            (&hdr as *const BITMAPV5HEADER).cast::<BITMAPINFO>(),
            DIB_RGB_COLORS,
            &mut bits_ptr,
            None,
            0,
        )
        .map_err(|e| CoreError::CaptureUnsupported(format!("CreateDIBSection icon: {e:?}")))?
    };

    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return Err(CoreError::CaptureUnsupported(
            "CreateDIBSection icon returned null bits".into(),
        ));
    }

    let px_count = (s * s) as usize;
    let dst = unsafe { std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), px_count * 4) };
    for i in 0..px_count {
        let src = &rgba[i * 4..i * 4 + 4];
        dst[i * 4] = src[2];
        dst[i * 4 + 1] = src[1];
        dst[i * 4 + 2] = src[0];
        dst[i * 4 + 3] = src[3];
    }

    let mask_bmp: HBITMAP = unsafe { CreateBitmap(s as i32, s as i32, 1, 1, None) };
    if mask_bmp.is_invalid() {
        unsafe {
            let _ = DeleteObject(color_bmp);
        }
        return Err(CoreError::CaptureUnsupported(
            "CreateBitmap mask icon failed".into(),
        ));
    }

    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp,
        hbmColor: color_bmp,
    };
    let hicon_res = unsafe { CreateIconIndirect(&info) };
    unsafe {
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
    }
    let _ = &mut hdr;
    hicon_res.map_err(|e| CoreError::CaptureUnsupported(format!("CreateIconIndirect: {e:?}")))
}

pub fn app_window_icons() -> (HICON, HICON) {
    static ICONS: OnceLock<(isize, isize)> = OnceLock::new();
    let &(big_raw, small_raw) = ICONS.get_or_init(|| {
        let big_sz = unsafe { GetSystemMetrics(SM_CXICON) }.clamp(32, 64) as u32;
        let small_sz = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 48) as u32;
        let big = create_app_hicon(big_sz).unwrap_or_default();
        let small = create_app_hicon(small_sz).unwrap_or_default();
        (big.0 as isize, small.0 as isize)
    });
    (
        HICON(big_raw as *mut c_void),
        HICON(small_raw as *mut c_void),
    )
}

pub fn apply_app_window_icon(hwnd: HWND) {
    let (big, small) = app_window_icons();
    unsafe {
        if !big.is_invalid() {
            SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(big.0 as isize),
            );
        }
        if !small.is_invalid() {
            SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(small.0 as isize),
            );
        }
    }
}
