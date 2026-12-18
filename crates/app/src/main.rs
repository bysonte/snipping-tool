#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::mem::size_of;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use snip_app::coordinator::{
    ActiveCaptureOutcome, AppCoordinator, ExportTrigger, ReopenResolution,
};
use snip_app::diagnostics::{
    build_diagnostic_report, trim_process_working_set, DiagnosticInput, PipelineTimings,
};
use snip_app::ui::countdown::CountdownWindow;
use snip_app::ui::editor::{EditorEvent, EditorWindow};
use snip_app::ui::floating_card::{FloatingCardAction, FloatingCardViewModel, FloatingCardWindow};
use snip_app::ui::history_window::{HistoryEvent, HistoryWindow};
use snip_app::ui::overlay::{OverlayController, OverlayOutcome};
use snip_app::workers::{
    CaptureCommand, CaptureResponse, CaptureWorker, ExportResponse, ExportWorker, StitchPurpose,
};
use snip_core::document::{CaptureId, RgbaBuffer};
use snip_core::geometry::{MonitorDescriptor, StitchPlan};
use snip_core::path_format::PathProfile;
use snip_core::ports::{
    CapturePort, ClipboardPort, CoreError, DesktopSnapshot, ExternalFileStatus,
};
use snip_core::state::{CaptureMode, CapturePrivacy, StateEvent};
use snip_platform_win::autostart::{is_autostart_enabled, set_autostart_enabled};
use snip_platform_win::capture_dxgi::AdapterPool;
use snip_platform_win::clipboard::Win32Clipboard;
use snip_platform_win::dragdrop::{start_file_drag, DragDropOutcome};
use snip_platform_win::hotkeys::{
    disable_native_print_screen, read_print_screen_state, restore_native_print_screen,
    HotkeyManager, HK_CAPTURE_ID, HK_COUNTDOWN_ESC_ID, HK_HISTORY_ID, HK_PRINT_SCREEN_ID,
    HK_PRIVATE_CAPTURE_ID,
};
use snip_platform_win::topology::DisplayTopologyCache;
use snip_platform_win::tray::{
    confirm_dialog, info_dialog, open_shell_target, pick_folder, SingleInstanceGuard, TrayCommand,
    TrayController,
};
use snip_platform_win::{
    enable_per_monitor_v2_dpi, is_process_elevated, windows_version_summary, OleGuard,
};
use snip_storage::atomic::validate_writable_dir;
use snip_storage::config::{AppConfig, PrintScreenBackup, RedactionPreset};
use snip_storage::history::LocalStorage;
use snip_storage::AppPaths;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, KillTimer, RegisterClassExW, SetTimer, SetWindowLongPtrW, TranslateMessage,
    GWL_USERDATA, MSG, WM_APP, WM_DISPLAYCHANGE, WM_HOTKEY, WM_SETTINGCHANGE, WM_TIMER,
    WNDCLASSEXW, WS_POPUP,
};

const CARD_HIDE_TIMER_ID: usize = 201;
const GPU_TTL_TIMER_ID: usize = 202;
const COUNTDOWN_TIMER_ID: usize = 203;
const GPU_TTL_MS: u32 = 45_000;

const WM_APP_TRAY_WAKE: u32 = WM_APP + 1;
const WM_APP_CAPTURE_WAKE: u32 = WM_APP + 2;
const WM_APP_EXPORT_WAKE: u32 = WM_APP + 3;

struct UiTopologyCapture {
    topology: DisplayTopologyCache,
}

impl UiTopologyCapture {
    fn new() -> Self {
        Self {
            topology: DisplayTopologyCache::new(),
        }
    }

    fn invalidate(&mut self) {
        self.topology.invalidate();
    }
}

impl CapturePort for UiTopologyCapture {
    fn topology(&mut self) -> Vec<MonitorDescriptor> {
        self.topology.monitors().unwrap_or_default()
    }

    fn capture_desktop(&mut self) -> Result<DesktopSnapshot, CoreError> {
        Err(CoreError::CaptureUnsupported(
            "sync capture_desktop called on UI STA".into(),
        ))
    }

    fn stitch_crop(
        &mut self,
        _snap: &DesktopSnapshot,
        _plan: &StitchPlan,
    ) -> Result<Arc<RgbaBuffer>, CoreError> {
        Err(CoreError::CaptureUnsupported(
            "sync stitch_crop called on UI STA".into(),
        ))
    }
}

type MainCoordinator = AppCoordinator<UiTopologyCapture, Win32Clipboard, LocalStorage>;

struct HostWindow {
    hwnd: HWND,
    pending_hotkeys: Rc<RefCell<VecDeque<i32>>>,
    pending_display_change: Rc<RefCell<bool>>,
    pending_timers: Rc<RefCell<VecDeque<usize>>>,
}

impl HostWindow {
    fn create() -> Result<Self, String> {
        let pending_hotkeys = Rc::new(RefCell::new(VecDeque::new()));
        let pending_display_change = Rc::new(RefCell::new(false));
        let pending_timers = Rc::new(RefCell::new(VecDeque::new()));

        let class_name = w!("SnipAppHiddenHostClass");
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(host_wnd_proc),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);
        }

        let state = Box::into_raw(Box::new(HostWndState {
            pending_hotkeys: Rc::clone(&pending_hotkeys),
            pending_display_change: Rc::clone(&pending_display_change),
            pending_timers: Rc::clone(&pending_timers),
        }));

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                class_name,
                w!("SnippingToolHost"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .map_err(|e| format!("CreateWindowExW host failed: {e:?}"))?
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, state as isize);
        }

        Ok(Self {
            hwnd,
            pending_hotkeys,
            pending_display_change,
            pending_timers,
        })
    }
}

impl Drop for HostWindow {
    fn drop(&mut self) {
        unsafe {
            let ptr = SetWindowLongPtrW(self.hwnd, GWL_USERDATA, 0) as *mut HostWndState;
            let _ = DestroyWindow(self.hwnd);
            if !ptr.is_null() {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

struct HostWndState {
    pending_hotkeys: Rc<RefCell<VecDeque<i32>>>,
    pending_display_change: Rc<RefCell<bool>>,
    pending_timers: Rc<RefCell<VecDeque<usize>>>,
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const HostWndState;
    if !ptr.is_null() {
        let st = &*ptr;
        match msg {
            WM_HOTKEY => {
                st.pending_hotkeys.borrow_mut().push_back(wparam.0 as i32);
                return LRESULT(0);
            }
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                *st.pending_display_change.borrow_mut() = true;
                return LRESULT(0);
            }
            WM_TIMER => {
                st.pending_timers.borrow_mut().push_back(wparam.0);
                return LRESULT(0);
            }
            WM_APP_TRAY_WAKE | WM_APP_CAPTURE_WAKE | WM_APP_EXPORT_WAKE => {
                return LRESULT(0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn main() -> ExitCode {
    let paths = match AppPaths::resolve_default() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Fatal resolving app paths: {e}");
            return ExitCode::from(1);
        }
    };
    let _ = paths.ensure_internal_dirs();

    if std::env::args().any(|a| a == "--restore-print-screen") {
        let silent = std::env::args().any(|a| a == "--silent" || a == "--quiet");
        return handle_restore_print_screen_cli(&paths, silent);
    }

    let _instance_guard = match SingleInstanceGuard::acquire() {
        Ok(Some(g)) => g,
        Ok(None) => {
            info_dialog(
                None,
                "Snipping Tool Rust",
                "Ya hay una instancia ejecutándose en la bandeja del sistema.",
                false,
            );
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("SingleInstanceGuard failed: {e}");
            return ExitCode::from(1);
        }
    };

    let _log_guard = init_logging(&paths);
    install_panic_hook(&paths);
    enable_per_monitor_v2_dpi();

    let _ole = match OleGuard::init() {
        Ok(g) => g,
        Err(e) => {
            tracing::error!("OleInitialize failed: {e}");
            return ExitCode::from(1);
        }
    };

    let config = match AppConfig::load_or_create(&paths) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("load_or_create config failed: {e}");
            return ExitCode::from(1);
        }
    };
    let storage = match LocalStorage::new(paths.clone(), config.history_limit) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("LocalStorage init failed: {e}");
            return ExitCode::from(1);
        }
    };

    let host = match HostWindow::create() {
        Ok(h) => h,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::from(1);
        }
    };

    let autostart_enabled = is_autostart_enabled().unwrap_or(false);
    let tray = match TrayController::create_with_wake(
        config.capture_print_screen,
        autostart_enabled,
        config.cli_path_format,
        config.redaction_style,
        config.export.max_long_edge_px,
        Some((host.hwnd, WM_APP_TRAY_WAKE)),
    ) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("TrayController init failed: {e}");
            return ExitCode::from(1);
        }
    };

    let mut hotkeys = HotkeyManager::new(host.hwnd);
    if let Err(err) = hotkeys.register(HK_CAPTURE_ID, &config.custom_hotkey) {
        tracing::warn!("custom_hotkey register warning: {err}");
        info_dialog(
            Some(host.hwnd),
            "Snipping Tool Rust",
            &format!(
                "No se pudo registrar el atajo '{}': {err}\nPodés capturar desde el ícono de la bandeja o ajustar config.toml.",
                config.custom_hotkey
            ),
            true,
        );
    }
    if let Err(err) = hotkeys.register(HK_PRIVATE_CAPTURE_ID, &config.private_capture_hotkey) {
        tracing::warn!("private_capture_hotkey register warning: {err}");
    }
    if !config.history_hotkey.trim().is_empty() {
        if let Err(err) = hotkeys.register(HK_HISTORY_ID, &config.history_hotkey) {
            tracing::warn!("history_hotkey register warning: {err}");
        }
    }
    if config.capture_print_screen {
        if let Err(err) = hotkeys.register(HK_PRINT_SCREEN_ID, "PrintScreen") {
            tracing::warn!("PrintScreen register warning: {err}");
        }
    }

    let gpu_ttl = Duration::from_millis(u64::from(GPU_TTL_MS));
    let worker_paths = paths.clone();
    let history_limit = config.history_limit;
    let capture_worker = CaptureWorker::spawn(host.hwnd.0 as isize, WM_APP_CAPTURE_WAKE, gpu_ttl);
    let export_worker = ExportWorker::spawn(
        host.hwnd.0 as isize,
        WM_APP_EXPORT_WAKE,
        gpu_ttl,
        move || LocalStorage::new(worker_paths, history_limit).expect("worker LocalStorage init"),
    );

    let mut ui_adapters = AdapterPool::new();
    let capture = UiTopologyCapture::new();
    let clipboard = Win32Clipboard::new(host.hwnd);
    let mut coord = AppCoordinator::new(capture, clipboard, storage, config);

    run_event_loop(
        &paths,
        &host,
        &tray,
        &mut hotkeys,
        &mut ui_adapters,
        &capture_worker,
        &export_worker,
        &mut coord,
    );

    export_worker.shutdown();
    capture_worker.shutdown();
    ui_adapters.teardown();
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn run_event_loop(
    paths: &AppPaths,
    host: &HostWindow,
    tray: &TrayController,
    hotkeys: &mut HotkeyManager,
    ui_adapters: &mut AdapterPool,
    capture_worker: &CaptureWorker,
    export_worker: &ExportWorker,
    coord: &mut MainCoordinator,
) {
    struct ActiveOverlay {
        controller: OverlayController,
        snapshot: DesktopSnapshot,
        acquire_ms: f64,
        tonemap_ms: f64,
    }

    struct ActiveCountdown {
        window: CountdownWindow,
        seconds_left: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    }

    let mut active_countdown: Option<ActiveCountdown> = None;
    let mut active_overlay: Option<ActiveOverlay> = None;
    let mut active_card: Option<FloatingCardWindow> = None;
    let mut active_editor: Option<EditorWindow> = None;
    let mut active_history: Option<HistoryWindow> = None;

    let mut next_req_id = 1u64;
    let mut next_export_rev = 1u64;
    let mut in_flight_capture_req: Option<u64> = None;
    let mut last_clipboard_rev_by_capture: HashMap<CaptureId, u64> = HashMap::new();
    let mut last_clipboard_ms_by_capture: HashMap<CaptureId, f64> = HashMap::new();

    let mut next_id = || -> u64 {
        let id = next_req_id;
        next_req_id = next_req_id.wrapping_add(1).max(1);
        id
    };
    let mut next_rev = || -> u64 {
        let r = next_export_rev;
        next_export_rev = next_export_rev.wrapping_add(1).max(1);
        r
    };

    let mut msg = MSG::default();

    'event_loop: loop {
        let gm = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if gm.0 <= 0 {
            break 'event_loop;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if *host.pending_display_change.borrow() {
            *host.pending_display_change.borrow_mut() = false;
            coord.capture.invalidate();
            capture_worker.send(CaptureCommand::InvalidateTopology);
        }

        while let Some(hotkey_id) = host.pending_hotkeys.borrow_mut().pop_front() {
            if hotkey_id == HK_COUNTDOWN_ESC_ID {
                if active_countdown.is_some() {
                    cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                    coord.cancel_overlay();
                    schedule_gpu_ttl(host.hwnd);
                }
            } else if hotkey_id == HK_HISTORY_ID {
                toggle_history_window(paths, host.hwnd, ui_adapters, coord, &mut active_history);
            } else if hotkey_id == HK_CAPTURE_ID
                || hotkey_id == HK_PRINT_SCREEN_ID
                || hotkey_id == HK_PRIVATE_CAPTURE_ID
            {
                if in_flight_capture_req.is_some() {
                    continue;
                }
                if active_countdown.is_some() {
                    cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                    coord.cancel_overlay();
                    schedule_gpu_ttl(host.hwnd);
                } else if active_overlay.is_some() {
                    active_overlay = None;
                    coord.cancel_overlay();
                    schedule_gpu_ttl(host.hwnd);
                } else {
                    close_or_discard_editor(
                        coord,
                        export_worker,
                        &mut active_editor,
                        &mut next_rev,
                    );
                    active_card = None;
                    let privacy = if hotkey_id == HK_PRIVATE_CAPTURE_ID {
                        CapturePrivacy::PrivateDeferred
                    } else {
                        CapturePrivacy::Standard
                    };
                    let req_id = next_id();
                    in_flight_capture_req = Some(req_id);
                    coord.dispatch(StateEvent::HotkeyPressed {
                        mode: CaptureMode::Rect,
                        privacy,
                    });
                    capture_worker.send(CaptureCommand::AcquireDesktop {
                        req_id,
                        mode: CaptureMode::Rect,
                        privacy,
                        enumerate_windows: true,
                    });
                }
            }
        }

        while let Some(timer_id) = host.pending_timers.borrow_mut().pop_front() {
            if timer_id == COUNTDOWN_TIMER_ID {
                if let Some(ref mut cd) = active_countdown {
                    coord.dispatch(StateEvent::CountdownTick);
                    if cd.seconds_left <= 1 {
                        let mode = cd.mode;
                        let privacy = cd.privacy;
                        cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                        let req_id = next_id();
                        in_flight_capture_req = Some(req_id);
                        capture_worker.send(CaptureCommand::AcquireDesktop {
                            req_id,
                            mode,
                            privacy,
                            enumerate_windows: mode != CaptureMode::Fullscreen,
                        });
                    } else {
                        cd.seconds_left -= 1;
                        cd.window.set_seconds_left(cd.seconds_left);
                    }
                } else {
                    unsafe {
                        let _ = KillTimer(host.hwnd, COUNTDOWN_TIMER_ID);
                    }
                }
            } else if timer_id == CARD_HIDE_TIMER_ID {
                if active_card
                    .as_ref()
                    .is_some_and(FloatingCardWindow::is_hovered)
                {
                    schedule_card_timeout(host.hwnd, 1500);
                } else {
                    unsafe {
                        let _ = KillTimer(host.hwnd, CARD_HIDE_TIMER_ID);
                    }
                    active_card = None;
                    coord.dismiss_floating_card();
                    schedule_gpu_ttl(host.hwnd);
                }
            } else if timer_id == GPU_TTL_TIMER_ID {
                unsafe {
                    let _ = KillTimer(host.hwnd, GPU_TTL_TIMER_ID);
                }
                if active_overlay.is_none()
                    && active_card.is_none()
                    && active_editor.is_none()
                    && active_countdown.is_none()
                    && active_history.is_none()
                    && in_flight_capture_req.is_none()
                    && ui_adapters.evict_if_idle(Duration::from_millis(u64::from(GPU_TTL_MS)))
                {
                    trim_process_working_set();
                }
            }
        }

        while let Some(cmd) = tray.poll_command() {
            match cmd {
                TrayCommand::CaptureRect
                | TrayCommand::CaptureWindow
                | TrayCommand::CapturePrivate
                | TrayCommand::CaptureFullscreen => {
                    if in_flight_capture_req.is_some() {
                        continue;
                    }
                    cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                    close_or_discard_editor(
                        coord,
                        export_worker,
                        &mut active_editor,
                        &mut next_rev,
                    );
                    active_overlay = None;
                    active_card = None;
                    let (mode, privacy) = match cmd {
                        TrayCommand::CaptureRect => (CaptureMode::Rect, CapturePrivacy::Standard),
                        TrayCommand::CaptureWindow => {
                            (CaptureMode::Window, CapturePrivacy::Standard)
                        }
                        TrayCommand::CapturePrivate => {
                            (CaptureMode::Rect, CapturePrivacy::PrivateDeferred)
                        }
                        TrayCommand::CaptureFullscreen => {
                            (CaptureMode::Fullscreen, CapturePrivacy::Standard)
                        }
                        _ => unreachable!(),
                    };
                    let req_id = next_id();
                    in_flight_capture_req = Some(req_id);
                    coord.dispatch(StateEvent::HotkeyPressed { mode, privacy });
                    capture_worker.send(CaptureCommand::AcquireDesktop {
                        req_id,
                        mode,
                        privacy,
                        enumerate_windows: mode != CaptureMode::Fullscreen,
                    });
                }
                TrayCommand::Timer3s | TrayCommand::Timer5s | TrayCommand::Timer10s => {
                    if in_flight_capture_req.is_some() {
                        continue;
                    }
                    let secs = match cmd {
                        TrayCommand::Timer3s => 3,
                        TrayCommand::Timer5s => 5,
                        _ => 10,
                    };
                    cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                    close_or_discard_editor(
                        coord,
                        export_worker,
                        &mut active_editor,
                        &mut next_rev,
                    );
                    active_overlay = None;
                    active_card = None;
                    start_countdown(
                        host.hwnd,
                        hotkeys,
                        ui_adapters,
                        coord,
                        &mut active_countdown,
                        secs,
                        CaptureMode::Rect,
                        CapturePrivacy::Standard,
                    );
                }
                TrayCommand::ToggleHistory => {
                    toggle_history_window(
                        paths,
                        host.hwnd,
                        ui_adapters,
                        coord,
                        &mut active_history,
                    );
                }
                TrayCommand::PickOutputDir => {
                    if let Ok(Some(new_dir)) =
                        pick_folder(Some(host.hwnd), Some(&coord.config.output_dir))
                    {
                        match validate_writable_dir(&new_dir) {
                            Ok(()) => {
                                coord.config.output_dir = new_dir;
                                let _ = coord.config.save(paths);
                            }
                            Err(e) => {
                                info_dialog(
                                    Some(host.hwnd),
                                    "Carpeta no escribible",
                                    &format!("No se pudo escribir en la carpeta elegida: {e}"),
                                    true,
                                );
                            }
                        }
                    }
                }
                TrayCommand::OpenOutputDir => {
                    let _ = std::fs::create_dir_all(&coord.config.output_dir);
                    if let Err(e) = open_shell_target(&coord.config.output_dir.to_string_lossy()) {
                        coord.push_error(format!("open output dir: {e}"));
                    }
                }
                TrayCommand::TogglePrintScreen => {
                    handle_toggle_print_screen(host.hwnd, paths, tray, hotkeys, coord);
                }
                TrayCommand::ToggleAutostart => {
                    let current = is_autostart_enabled().unwrap_or(false);
                    if let Err(e) = set_autostart_enabled(!current) {
                        info_dialog(
                            Some(host.hwnd),
                            "Iniciar con Windows",
                            &format!("No se pudo actualizar HKCU\\...\\Run: {e}"),
                            true,
                        );
                    }
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::SetRedactionSolid => {
                    coord.config.redaction_style = RedactionPreset::Solid;
                    let _ = coord.config.save(paths);
                    if let Some(ref ed) = active_editor {
                        ed.set_redaction_preset(RedactionPreset::Solid);
                    }
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::SetRedactionMosaic => {
                    coord.config.redaction_style = RedactionPreset::Mosaic;
                    let _ = coord.config.save(paths);
                    if let Some(ref ed) = active_editor {
                        ed.set_redaction_preset(RedactionPreset::Mosaic);
                    }
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::SetPathWindows => {
                    coord.config.cli_path_format = PathProfile::Windows;
                    let _ = coord.config.save(paths);
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::SetPathWsl => {
                    coord.config.cli_path_format = PathProfile::Wsl;
                    let _ = coord.config.save(paths);
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::SetMaxEdge(px) => {
                    coord.config.export.max_long_edge_px = px;
                    let _ = coord.config.save(paths);
                    sync_tray_checks(tray, &coord.config);
                }
                TrayCommand::OpenConfig => {
                    let _ = coord.config.save(paths);
                    let _ = open_shell_target(&paths.config_file.to_string_lossy());
                }
                TrayCommand::CopyDiagnostics => {
                    let monitors = coord.capture.topology();
                    let live_ps = read_print_screen_state().unwrap_or(PrintScreenBackup::NotSet);
                    let recent_errs = coord.recent_errors_slice();
                    let report = build_diagnostic_report(&DiagnosticInput {
                        app_version: env!("CARGO_PKG_VERSION"),
                        os_version: &windows_version_summary(),
                        elevated: is_process_elevated(),
                        capture_print_screen: coord.config.capture_print_screen,
                        print_screen_backup: &coord.config.print_screen_backup,
                        live_print_screen_state: &live_ps,
                        monitors: &monitors,
                        recent_errors: &recent_errs,
                        last_timings: coord.last_timings(),
                    });
                    if let Err(e) = coord.clipboard.write_text(&report) {
                        info_dialog(
                            Some(host.hwnd),
                            "Diagnóstico",
                            &format!("No se pudo copiar al portapapeles: {e}"),
                            true,
                        );
                    } else {
                        info_dialog(
                            Some(host.hwnd),
                            "Diagnóstico copiado",
                            "El reporte de diagnóstico saneado fue copiado al portapapeles.",
                            false,
                        );
                    }
                }
                TrayCommand::Exit => {
                    cancel_countdown(host.hwnd, hotkeys, &mut active_countdown);
                    close_or_discard_editor(
                        coord,
                        export_worker,
                        &mut active_editor,
                        &mut next_rev,
                    );
                    drop(active_overlay);
                    drop(active_card);
                    drop(active_history);
                    hotkeys.unregister_all();
                    break 'event_loop;
                }
            }
        }

        while let Some(resp) = capture_worker.try_recv() {
            match resp {
                CaptureResponse::DesktopReady {
                    req_id,
                    mode,
                    privacy,
                    snapshot,
                    windows,
                    acquire_ms,
                    tonemap_ms,
                } => {
                    if in_flight_capture_req == Some(req_id) {
                        in_flight_capture_req = None;
                    }
                    coord.dispatch(StateEvent::CaptureReady);
                    if mode == CaptureMode::Fullscreen {
                        match MainCoordinator::build_fullscreen_stitch_plan(&snapshot) {
                            Ok(plan) => {
                                let capture_id = CaptureId::new_v7();
                                coord.dispatch(StateEvent::SelectionConfirmed {
                                    capture_id,
                                    force_private_deferred: false,
                                });
                                let stitch_req = next_id();
                                capture_worker.send(CaptureCommand::StitchCrop {
                                    req_id: stitch_req,
                                    snapshot,
                                    plan,
                                    purpose: StitchPurpose::StandardInitial {
                                        capture_id,
                                        acquire_ms,
                                        tonemap_ms,
                                    },
                                });
                            }
                            Err(e) => {
                                coord.push_error(format!("fullscreen stitch plan failed: {e}"));
                                coord.cancel_overlay();
                                schedule_gpu_ttl(host.hwnd);
                            }
                        }
                    } else {
                        let first_adapter = snapshot.monitors.first().and_then(|m| m.adapter_index);
                        let bundle = match ui_adapters.adapter_bundle_for(first_adapter) {
                            Ok(b) => b,
                            Err(e) => {
                                coord.cancel_overlay();
                                coord.push_error(format!("adapter bundle failed: {e}"));
                                schedule_gpu_ttl(host.hwnd);
                                continue;
                            }
                        };
                        match OverlayController::open(
                            bundle,
                            &snapshot.monitors,
                            &snapshot.frames,
                            mode,
                            privacy,
                            windows,
                        ) {
                            Ok(controller) => {
                                active_overlay = Some(ActiveOverlay {
                                    controller,
                                    snapshot,
                                    acquire_ms,
                                    tonemap_ms,
                                });
                            }
                            Err(e) => {
                                coord.cancel_overlay();
                                coord.push_error(format!("overlay open failed: {e}"));
                                schedule_gpu_ttl(host.hwnd);
                            }
                        }
                    }
                }
                CaptureResponse::DesktopFailed { req_id, error } => {
                    if in_flight_capture_req == Some(req_id) {
                        in_flight_capture_req = None;
                    }
                    coord.push_error(format!("capture_desktop failed: {error}"));
                    coord.dispatch(StateEvent::CaptureFailed);
                    info_dialog(
                        Some(host.hwnd),
                        "Error de captura DXGI",
                        &format!("No se pudo capturar la pantalla: {error}"),
                        true,
                    );
                    schedule_gpu_ttl(host.hwnd);
                }
                CaptureResponse::StitchReady {
                    req_id: _,
                    purpose,
                    base_image,
                    stitch_ms,
                } => match purpose {
                    StitchPurpose::PrivateDeferred => {
                        let _ = coord.start_private_deferred_from_buffer(base_image);
                        open_editor_window(ui_adapters, coord, &mut active_editor);
                    }
                    StitchPurpose::StandardInitial {
                        capture_id,
                        acquire_ms,
                        tonemap_ms,
                    } => {
                        let job = coord.prepare_initial_capture_export_job(
                            capture_id, base_image, acquire_ms, tonemap_ms, stitch_ms,
                        );
                        export_worker.submit(job);
                    }
                },
                CaptureResponse::StitchFailed {
                    req_id: _,
                    purpose: _,
                    error,
                } => {
                    coord.push_error(format!("stitch_crop failed: {error}"));
                    schedule_gpu_ttl(host.hwnd);
                }
            }
        }

        drain_export_responses(
            host.hwnd,
            ui_adapters,
            coord,
            export_worker,
            &mut active_card,
            &mut active_editor,
            &active_history,
            &mut last_clipboard_rev_by_capture,
            &mut last_clipboard_ms_by_capture,
        );

        if let Some(outcome) = active_overlay
            .as_ref()
            .and_then(|o| o.controller.take_outcome())
        {
            let overlay = active_overlay.take().expect("overlay present");
            let snap = overlay.snapshot;
            match outcome {
                OverlayOutcome::Selected {
                    selection_dip,
                    ref_dpi,
                    force_private_deferred,
                } => {
                    match snip_core::geometry::plan_stitch(selection_dip, ref_dpi, &snap.monitors) {
                        Some(plan) => {
                            let purpose = if force_private_deferred {
                                StitchPurpose::PrivateDeferred
                            } else {
                                let capture_id = CaptureId::new_v7();
                                coord.dispatch(StateEvent::SelectionConfirmed {
                                    capture_id,
                                    force_private_deferred: false,
                                });
                                StitchPurpose::StandardInitial {
                                    capture_id,
                                    acquire_ms: overlay.acquire_ms,
                                    tonemap_ms: overlay.tonemap_ms,
                                }
                            };
                            let stitch_req = next_id();
                            capture_worker.send(CaptureCommand::StitchCrop {
                                req_id: stitch_req,
                                snapshot: snap,
                                plan,
                                purpose,
                            });
                        }
                        None => {
                            coord.push_error("empty selection rectangle");
                            coord.cancel_overlay();
                            schedule_gpu_ttl(host.hwnd);
                        }
                    }
                }
                OverlayOutcome::Fullscreen => {
                    match MainCoordinator::build_fullscreen_stitch_plan(&snap) {
                        Ok(plan) => {
                            let capture_id = CaptureId::new_v7();
                            coord.dispatch(StateEvent::SelectionConfirmed {
                                capture_id,
                                force_private_deferred: false,
                            });
                            let stitch_req = next_id();
                            capture_worker.send(CaptureCommand::StitchCrop {
                                req_id: stitch_req,
                                snapshot: snap,
                                plan,
                                purpose: StitchPurpose::StandardInitial {
                                    capture_id,
                                    acquire_ms: overlay.acquire_ms,
                                    tonemap_ms: overlay.tonemap_ms,
                                },
                            });
                        }
                        Err(e) => {
                            coord.push_error(format!("finalize fullscreen failed: {e}"));
                            coord.cancel_overlay();
                            schedule_gpu_ttl(host.hwnd);
                        }
                    }
                }
                OverlayOutcome::StartTimer {
                    seconds,
                    mode,
                    privacy,
                } => {
                    drop(snap);
                    start_countdown(
                        host.hwnd,
                        hotkeys,
                        ui_adapters,
                        coord,
                        &mut active_countdown,
                        seconds,
                        mode,
                        privacy,
                    );
                }
                OverlayOutcome::Cancelled => {
                    coord.cancel_overlay();
                    schedule_gpu_ttl(host.hwnd);
                }
            }
        }

        if let Some(action) = active_card
            .as_ref()
            .and_then(FloatingCardWindow::take_action)
        {
            match action {
                FloatingCardAction::Annotate => {
                    active_card = None;
                    unsafe {
                        let _ = KillTimer(host.hwnd, CARD_HIDE_TIMER_ID);
                    }
                    if let Err(e) = coord.open_editor_for_active_capture() {
                        coord.push_error(format!("open_editor_for_active_capture: {e}"));
                    } else {
                        open_editor_window(ui_adapters, coord, &mut active_editor);
                    }
                }
                FloatingCardAction::CopyPath => {
                    if let Some(cap_id) = coord
                        .active_capture
                        .as_ref()
                        .filter(|c| c.public_path.is_none())
                        .map(|c| c.capture_id)
                    {
                        export_worker.flush_capture(cap_id);
                        drain_export_responses(
                            host.hwnd,
                            ui_adapters,
                            coord,
                            export_worker,
                            &mut active_card,
                            &mut active_editor,
                            &active_history,
                            &mut last_clipboard_rev_by_capture,
                            &mut last_clipboard_ms_by_capture,
                        );
                    }
                    if let Err(e) = coord.copy_active_path() {
                        if let Some(ref card) = active_card {
                            card.update_status(format!("Error ruta: {e}"));
                        }
                    } else if let Some(ref card) = active_card {
                        card.update_status("Ruta copiada");
                    }
                    schedule_card_timeout(
                        host.hwnd,
                        (coord.config.floating_card_timeout_secs.max(2) * 1000) as u32,
                    );
                }
                FloatingCardAction::OpenFolder => {
                    let _ = open_shell_target(&coord.config.output_dir.to_string_lossy());
                }
                FloatingCardAction::DragFile => {
                    unsafe {
                        let _ = KillTimer(host.hwnd, CARD_HIDE_TIMER_ID);
                    }
                    if let Some(cap_id) = coord
                        .active_capture
                        .as_ref()
                        .filter(|c| c.public_path.is_none())
                        .map(|c| c.capture_id)
                    {
                        export_worker.flush_capture(cap_id);
                        drain_export_responses(
                            host.hwnd,
                            ui_adapters,
                            coord,
                            export_worker,
                            &mut active_card,
                            &mut active_editor,
                            &active_history,
                            &mut last_clipboard_rev_by_capture,
                            &mut last_clipboard_ms_by_capture,
                        );
                    }
                    if let Some(path) = coord
                        .active_capture
                        .as_ref()
                        .and_then(|c| c.public_path.clone())
                    {
                        let status = match start_file_drag(host.hwnd, &path) {
                            Ok(DragDropOutcome::Dropped) => "Archivo soltado".to_string(),
                            Ok(DragDropOutcome::Cancelled) => "Arrastre cancelado".to_string(),
                            Err(e) => {
                                coord.push_error(format!("card dragdrop: {e}"));
                                "Error al arrastrar (usa Copiar ruta)".to_string()
                            }
                        };
                        if let Some(ref card) = active_card {
                            card.update_status(status);
                        }
                    }
                    schedule_card_timeout(
                        host.hwnd,
                        (coord.config.floating_card_timeout_secs.max(2) * 1000) as u32,
                    );
                }
                FloatingCardAction::Delete => {
                    if let Some(cap_id) = coord.active_capture.as_ref().map(|c| c.capture_id) {
                        export_worker.flush_capture(cap_id);
                        drain_export_responses(
                            host.hwnd,
                            ui_adapters,
                            coord,
                            export_worker,
                            &mut active_card,
                            &mut active_editor,
                            &active_history,
                            &mut last_clipboard_rev_by_capture,
                            &mut last_clipboard_ms_by_capture,
                        );
                    }
                    let _ = coord.delete_active_capture();
                    active_card = None;
                    refresh_history_if_open(coord, &active_history);
                    schedule_gpu_ttl(host.hwnd);
                }
                FloatingCardAction::RepickFolder => {
                    if let Ok(Some(new_dir)) =
                        pick_folder(Some(host.hwnd), Some(&coord.config.output_dir))
                    {
                        if validate_writable_dir(&new_dir).is_ok() {
                            coord.config.output_dir = new_dir;
                            let _ = coord.config.save(paths);
                            if let Some(ref card) = active_card {
                                card.update_status("Carpeta actualizada");
                            }
                        }
                    }
                }
                FloatingCardAction::Close => {
                    active_card = None;
                    coord.dismiss_floating_card();
                    schedule_gpu_ttl(host.hwnd);
                }
            }
        }

        if let Some(events) = active_editor.as_ref().map(EditorWindow::drain_events) {
            for ev in events {
                match ev {
                    EditorEvent::WindowDeactivated => {
                        if let (Some(ref ed), Some(ref mut sess)) =
                            (&active_editor, &mut coord.active_editor)
                        {
                            ed.push_into_session(sess);
                        }
                        if let Some(job) = coord
                            .prepare_editor_export_job(ExportTrigger::WindowDeactivated, next_rev())
                        {
                            if let (Some(ref ed), Some(ref sess)) =
                                (&active_editor, &coord.active_editor)
                            {
                                ed.pull_after_publish(sess);
                            }
                            export_worker.submit(job);
                        }
                    }
                    EditorEvent::CopyImage | EditorEvent::ConfirmPrivate => {
                        if let (Some(ref ed), Some(ref mut sess)) =
                            (&active_editor, &mut coord.active_editor)
                        {
                            ed.commit_open_text_if_any();
                            ed.push_into_session(sess);
                        }
                        let trig = if ev == EditorEvent::ConfirmPrivate {
                            ExportTrigger::ExplicitConfirmPrivate
                        } else {
                            ExportTrigger::ExplicitCopyImage
                        };
                        if let Some(job) = coord.prepare_editor_export_job(trig, next_rev()) {
                            if trig == ExportTrigger::ExplicitConfirmPrivate {
                                coord.dispatch(StateEvent::ConfirmPrivateExport);
                            }
                            if let (Some(ref ed), Some(ref sess)) =
                                (&active_editor, &coord.active_editor)
                            {
                                ed.pull_after_publish(sess);
                                ed.set_status_hint("Exportando...");
                            }
                            export_worker.submit(job);
                        }
                    }
                    EditorEvent::CopyPath => {
                        if let (Some(ref ed), Some(ref mut sess)) =
                            (&active_editor, &mut coord.active_editor)
                        {
                            ed.commit_open_text_if_any();
                            ed.push_into_session(sess);
                        }
                        if let Some(job) = coord
                            .prepare_editor_export_job(ExportTrigger::ExplicitCopyPath, next_rev())
                        {
                            if let (Some(ref ed), Some(ref sess)) =
                                (&active_editor, &coord.active_editor)
                            {
                                ed.pull_after_publish(sess);
                            }
                            if let Err(e) = export_worker.submit_and_flush(job) {
                                if let Some(ref ed) = active_editor {
                                    ed.set_status_hint(format!("Error ruta: {e}"));
                                }
                                continue;
                            }
                        } else if let Some(cap_id) =
                            coord.active_editor.as_ref().map(|s| s.document.capture_id)
                        {
                            export_worker.flush_capture(cap_id);
                        }
                        drain_export_responses(
                            host.hwnd,
                            ui_adapters,
                            coord,
                            export_worker,
                            &mut active_card,
                            &mut active_editor,
                            &active_history,
                            &mut last_clipboard_rev_by_capture,
                            &mut last_clipboard_ms_by_capture,
                        );
                        match coord.copy_existing_editor_path() {
                            Ok(_) => {
                                if let Some(ref ed) = active_editor {
                                    ed.set_status_hint("Ruta copiada");
                                }
                            }
                            Err(e) => {
                                if let Some(ref ed) = active_editor {
                                    ed.set_status_hint(format!("Error ruta: {e}"));
                                }
                            }
                        }
                    }
                    EditorEvent::RedactionPresetChanged(preset) => {
                        coord.config.redaction_style = preset;
                        let _ = coord.config.save(paths);
                        sync_tray_checks(tray, &coord.config);
                    }
                    EditorEvent::DragFile => {
                        if let (Some(ref ed), Some(ref mut sess)) =
                            (&active_editor, &mut coord.active_editor)
                        {
                            ed.commit_open_text_if_any();
                            ed.push_into_session(sess);
                        }
                        let blocked_by_privacy = coord.active_editor.as_ref().is_some_and(|s| {
                            s.private_deferred || s.document.has_pending_redactions()
                        });
                        if blocked_by_privacy {
                            if let Some(ref ed) = active_editor {
                                ed.set_status_hint("Confirmá la censura antes de arrastrar");
                            }
                            continue;
                        }
                        if let Some(job) = coord
                            .prepare_editor_export_job(ExportTrigger::ExplicitCopyPath, next_rev())
                        {
                            if let (Some(ref ed), Some(ref sess)) =
                                (&active_editor, &coord.active_editor)
                            {
                                ed.pull_after_publish(sess);
                            }
                            if let Err(e) = export_worker.submit_and_flush(job) {
                                if let Some(ref ed) = active_editor {
                                    ed.set_status_hint(format!("Error al preparar archivo: {e}"));
                                }
                                continue;
                            }
                        } else if let Some(cap_id) =
                            coord.active_editor.as_ref().map(|s| s.document.capture_id)
                        {
                            export_worker.flush_capture(cap_id);
                        }
                        drain_export_responses(
                            host.hwnd,
                            ui_adapters,
                            coord,
                            export_worker,
                            &mut active_card,
                            &mut active_editor,
                            &active_history,
                            &mut last_clipboard_rev_by_capture,
                            &mut last_clipboard_ms_by_capture,
                        );
                        if let Some(path) = coord
                            .active_editor
                            .as_ref()
                            .and_then(|s| s.public_path.clone())
                        {
                            let msg = match start_file_drag(host.hwnd, &path) {
                                Ok(DragDropOutcome::Dropped) => "Archivo soltado".to_string(),
                                Ok(DragDropOutcome::Cancelled) => "Arrastre cancelado".to_string(),
                                Err(e) => {
                                    coord.push_error(format!("editor dragdrop: {e}"));
                                    format!("Error al arrastrar: {e}")
                                }
                            };
                            if let Some(ref ed) = active_editor {
                                ed.set_status_hint(msg);
                            }
                        } else if let Some(ref ed) = active_editor {
                            ed.set_status_hint("No se pudo guardar archivo para arrastrar");
                        }
                    }
                    EditorEvent::RequestClose => {
                        close_or_discard_editor(
                            coord,
                            export_worker,
                            &mut active_editor,
                            &mut next_rev,
                        );
                        refresh_history_if_open(coord, &active_history);
                        schedule_gpu_ttl(host.hwnd);
                        break;
                    }
                }
            }
        }

        if let Some(events) = active_history.as_ref().map(HistoryWindow::drain_events) {
            for ev in events {
                match ev {
                    HistoryEvent::OpenInEditor(id) => {
                        if let Ok(loaded) = coord.inspect_history_entry(id) {
                            let resolution = match loaded.external_status {
                                ExternalFileStatus::Intact => {
                                    Some(ReopenResolution::OverwriteExisting)
                                }
                                ExternalFileStatus::Missing => {
                                    let reexport = confirm_dialog(
                                        Some(host.hwnd),
                                        "Archivo externo no encontrado",
                                        "El PNG de esta captura fue borrado o movido.\n\nSí: reabrir y permitir re-exportar.\nNo: quitar esta entrada del historial.",
                                    );
                                    if reexport {
                                        Some(ReopenResolution::ReexportToFallbackDir)
                                    } else {
                                        let _ = coord.delete_history_entry(id, false);
                                        refresh_history_if_open(coord, &active_history);
                                        None
                                    }
                                }
                                ExternalFileStatus::ModifiedExternally => {
                                    let as_new = confirm_dialog(
                                        Some(host.hwnd),
                                        "Archivo modificado externamente",
                                        "El PNG en disco difiere de la versión guardada.\n\nSí: guardar tus nuevas ediciones como archivo nuevo (recomendado).\nNo: sobrescribir el PNG existente.",
                                    );
                                    if as_new {
                                        Some(ReopenResolution::ExportAsNewFile)
                                    } else {
                                        Some(ReopenResolution::OverwriteExisting)
                                    }
                                }
                            };
                            if let Some(res) = resolution {
                                active_card = None;
                                unsafe {
                                    let _ = KillTimer(host.hwnd, CARD_HIDE_TIMER_ID);
                                }
                                close_or_discard_editor(
                                    coord,
                                    export_worker,
                                    &mut active_editor,
                                    &mut next_rev,
                                );
                                match coord.open_history_entry_in_editor(id, res) {
                                    Ok(_) => {
                                        open_editor_window(ui_adapters, coord, &mut active_editor)
                                    }
                                    Err(e) => {
                                        if let Some(ref hist) = active_history {
                                            hist.set_status(format!("Error al abrir: {e}"));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    HistoryEvent::CopyImage(id) => match coord.copy_history_entry_image(id) {
                        Ok(()) => {
                            if let Some(ref hist) = active_history {
                                hist.set_status("Imagen copiada al portapapeles");
                            }
                        }
                        Err(e) => {
                            if let Some(ref hist) = active_history {
                                hist.set_status(format!("Error al copiar imagen: {e}"));
                            }
                        }
                    },
                    HistoryEvent::CopyPath(id) => match coord.copy_history_entry_path(id) {
                        Ok(_) => {
                            refresh_history_if_open(coord, &active_history);
                            if let Some(ref hist) = active_history {
                                hist.set_status("Ruta copiada al portapapeles");
                            }
                        }
                        Err(e) => {
                            if let Some(ref hist) = active_history {
                                hist.set_status(format!("Error ruta: {e}"));
                            }
                        }
                    },
                    HistoryEvent::DragFile(id) => match coord.ensure_history_file_for_drag(id) {
                        Ok(path) => {
                            let msg = match start_file_drag(host.hwnd, &path) {
                                Ok(DragDropOutcome::Dropped) => "Archivo soltado".to_string(),
                                Ok(DragDropOutcome::Cancelled) => "Arrastre cancelado".to_string(),
                                Err(e) => format!("Error al arrastrar: {e}"),
                            };
                            if let Some(ref hist) = active_history {
                                hist.set_status(msg);
                            }
                        }
                        Err(e) => {
                            if let Some(ref hist) = active_history {
                                hist.set_status(format!("No se pudo preparar archivo: {e}"));
                            }
                        }
                    },
                    HistoryEvent::Delete(id) => {
                        let del_public = confirm_dialog(
                            Some(host.hwnd),
                            "Eliminar captura del historial",
                            "¿También querés borrar el archivo PNG de tu carpeta de capturas?",
                        );
                        if let Err(e) = coord.delete_history_entry(id, del_public) {
                            if let Some(ref hist) = active_history {
                                hist.set_status(format!("Error al eliminar: {e}"));
                            }
                        } else {
                            refresh_history_if_open(coord, &active_history);
                            if let Some(ref hist) = active_history {
                                hist.set_status("Captura eliminada");
                            }
                        }
                    }
                    HistoryEvent::Refresh => {
                        refresh_history_if_open(coord, &active_history);
                    }
                    HistoryEvent::RequestClose => {
                        active_history = None;
                        if coord.state.history_open {
                            coord.dispatch(StateEvent::ToggleHistory);
                        }
                        schedule_gpu_ttl(host.hwnd);
                        break;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn drain_export_responses(
        host_hwnd: HWND,
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        export_worker: &ExportWorker,
        active_card: &mut Option<FloatingCardWindow>,
        active_editor: &mut Option<EditorWindow>,
        active_history: &Option<HistoryWindow>,
        last_clipboard_rev_by_capture: &mut HashMap<CaptureId, u64>,
        last_clipboard_ms_by_capture: &mut HashMap<CaptureId, f64>,
    ) {
        while let Some(resp) = export_worker.try_recv() {
            match resp {
                ExportResponse::ClipboardReady {
                    capture_id,
                    revision_id,
                    trigger,
                    png,
                    dibv5,
                    opts,
                    policy,
                    width,
                    height,
                    thumb,
                    base_image,
                    created_at_rfc3339,
                    acquire_ms,
                    tonemap_ms,
                    stitch_ms,
                    encode_ms,
                    gpu_backend,
                } => {
                    let prev_rev = last_clipboard_rev_by_capture
                        .get(&capture_id)
                        .copied()
                        .unwrap_or(0);
                    if revision_id < prev_rev {
                        continue;
                    }
                    last_clipboard_rev_by_capture.insert(capture_id, revision_id);

                    let (cb_err, clipboard_ms) = coord.apply_async_clipboard_ready(
                        capture_id,
                        trigger,
                        &png,
                        &dibv5,
                        opts,
                        policy,
                        width,
                        height,
                        thumb,
                        base_image,
                        created_at_rfc3339,
                    );
                    last_clipboard_ms_by_capture.insert(capture_id, clipboard_ms);

                    tracing::info!(
                        capture_id = %capture_id.0,
                        revision_id,
                        acquire_ms = format_args!("{acquire_ms:.2}"),
                        tonemap_ms = format_args!("{tonemap_ms:.2}"),
                        stitch_ms = format_args!("{stitch_ms:.2}"),
                        encode_ms = format_args!("{encode_ms:.2}"),
                        clipboard_ms = format_args!("{clipboard_ms:.2}"),
                        gpu_backend = %gpu_backend,
                        "clipboard updated on STA"
                    );

                    if trigger == ExportTrigger::InitialCapture {
                        if let Some(ref outcome) = coord.active_capture.clone() {
                            show_floating_card(host_hwnd, ui_adapters, coord, outcome, active_card);
                        }
                    } else if matches!(
                        trigger,
                        ExportTrigger::ExplicitCopyImage | ExportTrigger::ExplicitConfirmPrivate
                    ) {
                        if let Some(ref ed) = active_editor {
                            if let Some(err) = cb_err {
                                ed.set_status_hint(format!("Error: {err}"));
                            } else {
                                ed.set_status_hint("Imagen copiada");
                            }
                        }
                    }
                }
                ExportResponse::Persisted {
                    capture_id,
                    revision_id: _,
                    trigger,
                    width,
                    height,
                    base_image,
                    thumb,
                    public_path,
                    disk_error,
                    history_error,
                    created_at_rfc3339,
                    acquire_ms,
                    tonemap_ms,
                    stitch_ms,
                    encode_ms,
                    disk_ms,
                    gpu_backend,
                } => {
                    let clipboard_ms = last_clipboard_ms_by_capture
                        .get(&capture_id)
                        .copied()
                        .unwrap_or(0.0);
                    let timings = PipelineTimings {
                        capture_id: Some(capture_id.0.to_string()),
                        acquire_ms,
                        tonemap_ms,
                        stitch_ms,
                        encode_ms,
                        disk_ms,
                        clipboard_ms,
                        gpu_backend,
                    };
                    let updated = coord.apply_async_persisted(
                        capture_id,
                        trigger,
                        width,
                        height,
                        base_image,
                        thumb,
                        public_path,
                        disk_error.clone(),
                        history_error,
                        created_at_rfc3339,
                        timings,
                    );
                    if let Some(outcome) = updated {
                        if let Some(ref card) = active_card {
                            card.update_outcome(
                                outcome.status_label,
                                outcome.disk_error,
                                outcome.public_path.is_some(),
                            );
                        } else if trigger == ExportTrigger::InitialCapture {
                            show_floating_card(
                                host_hwnd,
                                ui_adapters,
                                coord,
                                &outcome,
                                active_card,
                            );
                        }
                    }
                    if let (Some(ref ed), Some(ref sess)) = (&active_editor, &coord.active_editor) {
                        if sess.document.capture_id == capture_id {
                            if let Some(err) = disk_error {
                                ed.set_status_hint(err);
                            } else if matches!(
                                trigger,
                                ExportTrigger::ExplicitCopyImage
                                    | ExportTrigger::ExplicitConfirmPrivate
                            ) {
                                ed.set_status_hint("Imagen copiada y guardada");
                            } else if trigger == ExportTrigger::WindowDeactivated {
                                ed.set_status_hint("Cambios guardados/copiados");
                            }
                        }
                    }
                    refresh_history_if_open(coord, active_history);
                }
                ExportResponse::Failed {
                    capture_id: _,
                    revision_id: _,
                    trigger: _,
                    error,
                } => {
                    coord.push_error(format!("export failed: {error}"));
                    if let Some(ref ed) = active_editor {
                        ed.set_status_hint(format!("Error: {error}"));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_countdown(
        host_hwnd: HWND,
        hotkeys: &mut HotkeyManager,
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        active_countdown: &mut Option<ActiveCountdown>,
        seconds: u8,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    ) {
        coord.dispatch(StateEvent::StartTimer {
            seconds,
            mode,
            privacy,
        });
        let first_adapter = coord
            .capture
            .topology()
            .first()
            .and_then(|m| m.adapter_index);
        let bundle = match ui_adapters.adapter_bundle_for(first_adapter) {
            Ok(b) => b,
            Err(e) => {
                coord.cancel_overlay();
                coord.push_error(format!("countdown adapter failed: {e}"));
                return;
            }
        };
        if let Err(err) = hotkeys.register_escape() {
            tracing::warn!("temporary Esc hotkey unavailable during countdown: {err}");
        }
        match CountdownWindow::show(bundle, seconds, mode, privacy) {
            Ok(window) => {
                unsafe {
                    let _ = SetTimer(host_hwnd, COUNTDOWN_TIMER_ID, 1000, None);
                }
                *active_countdown = Some(ActiveCountdown {
                    window,
                    seconds_left: seconds.max(1),
                    mode,
                    privacy,
                });
            }
            Err(e) => {
                hotkeys.unregister_escape();
                coord.cancel_overlay();
                coord.push_error(format!("CountdownWindow::show failed: {e}"));
            }
        }
    }

    fn cancel_countdown(
        host_hwnd: HWND,
        hotkeys: &mut HotkeyManager,
        active_countdown: &mut Option<ActiveCountdown>,
    ) {
        if active_countdown.take().is_some() {
            unsafe {
                let _ = KillTimer(host_hwnd, COUNTDOWN_TIMER_ID);
            }
            hotkeys.unregister_escape();
        }
    }

    fn toggle_history_window(
        paths: &AppPaths,
        host_hwnd: HWND,
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        active_history: &mut Option<HistoryWindow>,
    ) {
        if active_history.is_some() {
            *active_history = None;
            if coord.state.history_open {
                coord.dispatch(StateEvent::ToggleHistory);
            }
            schedule_gpu_ttl(host_hwnd);
        } else {
            open_history_window(paths, ui_adapters, coord, active_history);
        }
    }

    fn open_history_window(
        paths: &AppPaths,
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        active_history: &mut Option<HistoryWindow>,
    ) {
        let res = match coord.list_history() {
            Ok(r) => r,
            Err(e) => {
                coord.push_error(format!("list_history failed: {e}"));
                return;
            }
        };
        let first_adapter = coord
            .capture
            .topology()
            .first()
            .and_then(|m| m.adapter_index);
        let bundle = match ui_adapters.adapter_bundle_for(first_adapter) {
            Ok(b) => b,
            Err(e) => {
                coord.push_error(format!("history adapter failed: {e}"));
                return;
            }
        };
        let history_limit = coord.config.history_limit;
        match HistoryWindow::open(
            bundle,
            res.entries,
            paths.history_dir.clone(),
            history_limit,
            res.load_ms,
        ) {
            Ok(win) => {
                if !coord.state.history_open {
                    coord.dispatch(StateEvent::ToggleHistory);
                }
                *active_history = Some(win);
            }
            Err(e) => coord.push_error(format!("HistoryWindow::open failed: {e}")),
        }
    }

    fn refresh_history_if_open(
        coord: &mut MainCoordinator,
        active_history: &Option<HistoryWindow>,
    ) {
        if let Some(ref hist) = active_history {
            if let Ok(res) = coord.list_history() {
                hist.refresh(res.entries, res.load_ms);
            }
        }
    }

    fn open_editor_window(
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        active_editor: &mut Option<EditorWindow>,
    ) {
        let first_adapter = coord
            .capture
            .topology()
            .first()
            .and_then(|m| m.adapter_index);
        let bundle = match ui_adapters.adapter_bundle_for(first_adapter) {
            Ok(b) => b,
            Err(e) => {
                coord.push_error(format!("editor adapter failed: {e}"));
                return;
            }
        };
        if let Some(ref sess) = coord.active_editor {
            match EditorWindow::open(bundle, sess, coord.config.redaction_style) {
                Ok(win) => *active_editor = Some(win),
                Err(e) => coord.push_error(format!("EditorWindow::open failed: {e}")),
            }
        }
    }

    fn close_or_discard_editor(
        coord: &mut MainCoordinator,
        export_worker: &ExportWorker,
        active_editor: &mut Option<EditorWindow>,
        next_rev: &mut dyn FnMut() -> u64,
    ) {
        if let Some(ed) = active_editor.take() {
            let is_priv = coord
                .active_editor
                .as_ref()
                .is_some_and(|s| s.private_deferred);
            if !is_priv {
                ed.commit_open_text_if_any();
                if let Some(ref mut sess) = coord.active_editor {
                    ed.push_into_session(sess);
                }
            }
            drop(ed);
            if is_priv {
                coord.discard_private_editor_session();
            } else {
                if let Some(job) =
                    coord.prepare_editor_export_job(ExportTrigger::WindowClosing, next_rev())
                {
                    export_worker.submit(job);
                }
                coord.active_editor = None;
                coord.dispatch(StateEvent::EditorClosed);
            }
        }
    }

    fn show_floating_card(
        host_hwnd: HWND,
        ui_adapters: &mut AdapterPool,
        coord: &mut MainCoordinator,
        outcome: &ActiveCaptureOutcome,
        active_card: &mut Option<FloatingCardWindow>,
    ) {
        let first_adapter = coord
            .capture
            .topology()
            .first()
            .and_then(|m| m.adapter_index);
        let bundle = match ui_adapters.adapter_bundle_for(first_adapter) {
            Ok(b) => b,
            Err(e) => {
                coord.push_error(format!("card adapter failed: {e}"));
                return;
            }
        };
        let model = FloatingCardViewModel {
            status_label: outcome.status_label.clone(),
            dimensions_label: format!("{}x{}", outcome.width, outcome.height),
            disk_error: outcome.disk_error.clone(),
            thumb: outcome.thumb.clone(),
            has_public_path: outcome.public_path.is_some(),
        };
        match FloatingCardWindow::show(bundle, coord.config.floating_card_corner, model) {
            Ok(win) => {
                *active_card = Some(win);
                schedule_card_timeout(
                    host_hwnd,
                    (coord.config.floating_card_timeout_secs.max(2) * 1000) as u32,
                );
            }
            Err(e) => coord.push_error(format!("FloatingCard show failed: {e}")),
        }
    }
}

fn sync_tray_checks(tray: &TrayController, cfg: &AppConfig) {
    let autostart = is_autostart_enabled().unwrap_or(false);
    tray.sync_checks(
        cfg.capture_print_screen,
        autostart,
        cfg.cli_path_format,
        cfg.redaction_style,
        cfg.export.max_long_edge_px,
    );
}

fn schedule_card_timeout(hwnd: HWND, ms: u32) {
    unsafe {
        let _ = SetTimer(hwnd, CARD_HIDE_TIMER_ID, ms.max(500), None);
    }
}

fn schedule_gpu_ttl(hwnd: HWND) {
    unsafe {
        let _ = SetTimer(hwnd, GPU_TTL_TIMER_ID, GPU_TTL_MS, None);
    }
}

fn handle_toggle_print_screen(
    hwnd: HWND,
    paths: &AppPaths,
    tray: &TrayController,
    hotkeys: &mut HotkeyManager,
    coord: &mut MainCoordinator,
) {
    if coord.config.capture_print_screen {
        hotkeys.unregister(HK_PRINT_SCREEN_ID);
        if let Err(e) = restore_native_print_screen(&coord.config.print_screen_backup) {
            info_dialog(
                Some(hwnd),
                "Print Screen",
                &format!("No se pudo restaurar Print Screen en el registro: {e}"),
                true,
            );
        }
        coord.config.capture_print_screen = false;
        coord.config.print_screen_backup = PrintScreenBackup::NotSet;
        let _ = coord.config.save(paths);
        sync_tray_checks(tray, &coord.config);
        return;
    }

    let ok = confirm_dialog(
        Some(hwnd),
        "Reemplazar Print Screen",
        "¿Querés respaldar el ajuste actual de Windows (`PrintScreenKeyForSnippingEnabled`) y usar Print Screen para iniciar esta app?\n\nPodés revertirlo en cualquier momento desde el tray o con `--restore-print-screen`.",
    );
    if !ok {
        return;
    }

    let backup = read_print_screen_state().unwrap_or(PrintScreenBackup::MissingInRegistry);
    if let Err(e) = disable_native_print_screen() {
        info_dialog(
            Some(hwnd),
            "Error de registro",
            &format!("No se pudo actualizar HKCU\\Control Panel\\Keyboard: {e}"),
            true,
        );
        return;
    }

    match hotkeys.register(HK_PRINT_SCREEN_ID, "PrintScreen") {
        Ok(()) => {
            coord.config.print_screen_backup = backup;
            coord.config.capture_print_screen = true;
            let _ = coord.config.save(paths);
            sync_tray_checks(tray, &coord.config);
        }
        Err(err) => {
            let _ = restore_native_print_screen(&backup);
            let open_settings = confirm_dialog(
                Some(hwnd),
                "Print Screen ocupado",
                &format!(
                    "Windows o explorer.exe aún mantiene la tecla Print Screen ocupada ({err}). Se restauró tu ajuste previo y sigue activo '{}'.\n\n¿Querés abrir Configuración de teclado de Windows para desactivarlo manualmente?",
                    coord.config.custom_hotkey
                ),
            );
            if open_settings {
                let _ = open_shell_target("ms-settings:easeofaccess-keyboard");
            }
        }
    }
}

fn handle_restore_print_screen_cli(paths: &AppPaths, silent: bool) -> ExitCode {
    let mut cfg = AppConfig::load_or_create(paths).unwrap_or_default();
    let res = restore_native_print_screen(&cfg.print_screen_backup);
    let _ = set_autostart_enabled(false);
    cfg.capture_print_screen = false;
    cfg.print_screen_backup = PrintScreenBackup::NotSet;
    let _ = cfg.save(paths);

    match res {
        Ok(()) => {
            if !silent {
                info_dialog(
                    None,
                    "Print Screen restaurado",
                    "Se restauró el ajuste original de la tecla Print Screen en HKCU.",
                    false,
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if !silent {
                info_dialog(
                    None,
                    "Error al restaurar Print Screen",
                    &format!("No se pudo restaurar el valor del registro: {e}"),
                    true,
                );
            }
            ExitCode::from(1)
        }
    }
}

fn init_logging(paths: &AppPaths) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("app")
        .filename_suffix("log")
        .max_log_files(7)
        .build(&paths.logs_dir)
        .ok()?;
    let (non_blocking, guard) = tracing_appender::non_blocking(appender);
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(non_blocking)
        .with_ansi(false)
        .try_init();
    Some(guard)
}

fn install_panic_hook(paths: &AppPaths) {
    let crash_path = paths.logs_dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&crash_path)
        {
            let _ = writeln!(file, "PANIC: {info}\n{bt}\n---");
        }
    }));
}
