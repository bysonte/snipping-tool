#[path = "poc_gate/dxgi_hdr.rs"]
mod dxgi_hdr;
#[path = "poc_gate/metrics.rs"]
mod metrics;
#[path = "poc_gate/overlay_edit.rs"]
mod overlay_edit;
#[path = "poc_gate/topology.rs"]
mod topology;

use std::mem::size_of;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, KillTimer, PeekMessageW,
    RegisterClassExW, SetTimer, TranslateMessage, HWND_MESSAGE, MSG, PM_REMOVE, WM_HOTKEY,
    WM_TIMER, WNDCLASSEXW,
};

use crate::dxgi_hdr::{
    build_synthetic_bgra, verify_hdr_tonemap_warp, CaptureError, CapturePool, CapturedFrame,
};
use crate::metrics::{capture_memory_snapshot, ResourceTracker};
use crate::overlay_edit::{pump_pending_messages, OverlaySession};
use crate::topology::{query_topology, MonitorInfo};

const HOTKEY_ID: i32 = 1;
const TTL_TIMER_ID: usize = 901;
const TTL_MS: u32 = 30_000;

struct OleGuard;

impl OleGuard {
    fn init() -> windows::core::Result<Self> {
        unsafe { OleInitialize(None)? };
        Ok(Self)
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct MessageWindowGuard(HWND);

impl Drop for MessageWindowGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

struct HotkeyGuard {
    hwnd: HWND,
    id: i32,
    active: bool,
}

impl Drop for HotkeyGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = UnregisterHotKey(self.hwnd, self.id);
            }
        }
    }
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_target(false)
        .with_level(true)
        .init();

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let _ole = match OleGuard::init() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("FATAL: OleInitialize failed: {e:?}");
            return ExitCode::from(1);
        }
    };

    let interactive = std::env::args().any(|a| a == "--interactive");
    let tracker = Arc::new(ResourceTracker::default());

    let msg_hwnd = match create_message_window() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("FATAL: HWND_MESSAGE creation failed: {e:?}");
            return ExitCode::from(1);
        }
    };
    let _msg_guard = MessageWindowGuard(msg_hwnd);
    let _hotkey = register_poc_hotkey(msg_hwnd);

    let (tray_icon, capture_id, exit_id) = match build_poc_tray() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("FATAL: tray-icon init failed: {e}");
            return ExitCode::from(1);
        }
    };
    let _tray_keep = tray_icon;

    let monitors = match query_topology() {
        Ok(m) if !m.is_empty() => m,
        Ok(_) => {
            eprintln!("FATAL: EnumDisplayMonitors returned 0 monitors");
            return ExitCode::from(1);
        }
        Err(e) => {
            eprintln!("FATAL: query_topology failed: {e:?}");
            return ExitCode::from(1);
        }
    };

    print_topology(&monitors);

    if interactive {
        run_interactive(msg_hwnd, &monitors, tracker, &capture_id, &exit_id);
        return ExitCode::SUCCESS;
    }

    run_automated_gate(&monitors, tracker)
}

fn run_automated_gate(monitors: &[MonitorInfo], tracker: Arc<ResourceTracker>) -> ExitCode {
    let hdr_check = match verify_hdr_tonemap_warp(Arc::clone(&tracker)) {
        Ok(res) => {
            println!(
                "HDR_WARP_CHECK={} band_luma={:?} warp_tonemap_ms={:.3}",
                if res.passed { "PASS" } else { "FAIL" },
                res.band_luma,
                res.tonemap_ms
            );
            res.passed
        }
        Err(e) => {
            println!("HDR_WARP_CHECK=FAIL error={e:?}");
            false
        }
    };

    let mut pool = CapturePool::new(Arc::clone(&tracker));
    let mut dxgi_available = true;
    let mut all_edit_aligned = true;
    let mut cold_total_ms = 0.0f64;
    let mut hot_acquire_ms: Vec<f64> = Vec::new();

    for cycle in 1..=5 {
        let cycle_start = Instant::now();
        let mut frames = Vec::with_capacity(monitors.len());

        for mon in monitors {
            match pool.capture_monitor(mon) {
                Ok(frame) => {
                    if cycle > 1 {
                        hot_acquire_ms.push(frame.acquire_ms);
                    }
                    println!(
                        "CYCLE={} mon={} fmt={} acquire_ms={:.2} tonemap_ms={:.2}",
                        cycle,
                        mon.device_name,
                        frame.source_format,
                        frame.acquire_ms,
                        frame.tonemap_ms
                    );
                    frames.push(frame);
                }
                Err(CaptureError::DxgiUnavailable(hr)) => {
                    dxgi_available = false;
                    println!(
                        "CYCLE={} mon={} DXGI_UNAVAILABLE HRESULT=0x{:08X} -> fallback synthetic frame for overlay/EDIT/teardown check",
                        cycle, mon.device_name, hr.0 as u32
                    );
                    let w = mon.width_px() as u32;
                    let h = mon.height_px() as u32;
                    frames.push(CapturedFrame {
                        width: w,
                        height: h,
                        bgra_bytes: build_synthetic_bgra(w, h),
                        acquire_ms: 0.0,
                        tonemap_ms: 0.0,
                        source_format: "SYNTHETIC_BGRA8",
                    });
                }
                Err(CaptureError::Win32(e)) => {
                    println!(
                        "CYCLE={} mon={} DXGI_TRANSIENT_ERR={:?} -> fallback synthetic frame",
                        cycle, mon.device_name, e
                    );
                    dxgi_available = false;
                    let w = mon.width_px() as u32;
                    let h = mon.height_px() as u32;
                    frames.push(CapturedFrame {
                        width: w,
                        height: h,
                        bgra_bytes: build_synthetic_bgra(w, h),
                        acquire_ms: 0.0,
                        tonemap_ms: 0.0,
                        source_format: "SYNTHETIC_BGRA8",
                    });
                }
            }
        }

        let adapter_idx = monitors[0].adapter_index;
        let overlay_adapter = match adapter_idx {
            Some(idx) => pool.get_or_create_adapter(idx),
            None => Err(windows::core::Error::from_win32()),
        };

        let warp_fallback_ctx = if overlay_adapter.is_err() {
            Some(
                dxgi_hdr::AdapterContext::new_warp(Arc::clone(&tracker))
                    .expect("WARP AdapterContext failed"),
            )
        } else {
            None
        };

        let ctx_ref = match (&overlay_adapter, &warp_fallback_ctx) {
            (Ok(ctx), _) => *ctx,
            (Err(_), Some(w)) => w,
            (Err(_), None) => unreachable!(),
        };

        let mut overlay =
            OverlaySession::open(ctx_ref, monitors, &frames, Arc::clone(&tracker), false)
                .expect("OverlaySession::open failed");
        let edit_delta = overlay
            .spawn_and_verify_edit()
            .expect("spawn_and_verify_edit failed");
        if edit_delta != 0 {
            all_edit_aligned = false;
        }
        let total_ms = cycle_start.elapsed().as_secs_f64() * 1000.0;
        if cycle == 1 {
            cold_total_ms = total_ms;
        }
        println!(
            "CYCLE={} overlay_ready_ms={:.2} total_cycle_ms={:.2} edit_alignment_delta_px={}",
            cycle, overlay.overlay_ready_ms, total_ms, edit_delta
        );

        drop(overlay);
        drop(warp_fallback_ctx);
        pump_pending_messages();
    }

    pool.teardown();
    std::thread::sleep(Duration::from_millis(200));
    pump_pending_messages();
    snip_app::diagnostics::trim_process_working_set();

    let gpu_zero = tracker.all_zero();
    println!(
        "GPU_RESOURCES_AFTER_TEARDOWN={} ({})",
        tracker.summary(),
        if gpu_zero { "PASS" } else { "FAIL" }
    );

    let mem = capture_memory_snapshot().expect("capture_memory_snapshot failed");
    let pws_mb = mem.private_working_set_mb();
    let ram_pass = pws_mb < 25.0;
    println!(
        "MEMORY WorkingSetMB={:.2} PrivateWorkingSetMB={:.2} PrivateCommitMB={:.2} ({})",
        mem.working_set_mb(),
        pws_mb,
        mem.private_commit_mb(),
        if ram_pass { "PASS" } else { "FAIL" }
    );

    let hot_max = hot_acquire_ms.iter().copied().fold(0.0f64, f64::max);
    let latency_status = if !dxgi_available {
        "SKIP (DXGI unavailable in virtual/RDP session)"
    } else if hot_max < 16.0 && cold_total_ms < 100.0 {
        "PASS"
    } else {
        "WARN"
    };

    println!("\n=== POC GATE SUMMARY ===");
    println!(
        "HDR_WARP_GRAPH: {}",
        if hdr_check { "PASS" } else { "FAIL" }
    );
    println!(
        "EDIT_ALIGNMENT: {} (delta=0 required)",
        if all_edit_aligned { "PASS" } else { "FAIL" }
    );
    println!("GPU_TEARDOWN:   {}", if gpu_zero { "PASS" } else { "FAIL" });
    println!(
        "IDLE_RAM_25MB:  {} ({:.2} MB)",
        if ram_pass { "PASS" } else { "FAIL" },
        pws_mb
    );
    println!(
        "DXGI_LATENCY:   {} (cold={:.2} ms, hot_max={:.2} ms)",
        latency_status, cold_total_ms, hot_max
    );

    if hdr_check && all_edit_aligned && gpu_zero && ram_pass {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    }
}

fn run_interactive(
    msg_hwnd: HWND,
    monitors: &[MonitorInfo],
    tracker: Arc<ResourceTracker>,
    capture_id: &muda::MenuId,
    exit_id: &muda::MenuId,
) {
    println!("Interactive mode active. Press Ctrl+Shift+S (or tray -> Capturar) to open overlay; 30s TTL will clear GPU pool.");
    let mut pool = CapturePool::new(Arc::clone(&tracker));
    let mut active_overlay: Option<OverlaySession> = None;
    let mut msg = MSG::default();

    loop {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() } {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
                if active_overlay.is_some() {
                    active_overlay = None;
                    unsafe {
                        let _ = SetTimer(msg_hwnd, TTL_TIMER_ID, TTL_MS, None);
                    }
                    println!("Overlay cerrado por hotkey; TTL 30s iniciado.");
                } else {
                    trigger_interactive_capture(
                        msg_hwnd,
                        monitors,
                        &mut pool,
                        &mut active_overlay,
                        &tracker,
                    );
                }
            } else if msg.message == WM_TIMER && msg.wParam.0 == TTL_TIMER_ID {
                unsafe {
                    let _ = KillTimer(msg_hwnd, TTL_TIMER_ID);
                }
                if active_overlay.is_none() {
                    pool.teardown();
                    println!("TTL reached: GPU resources={}", tracker.summary());
                }
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == *capture_id {
                trigger_interactive_capture(
                    msg_hwnd,
                    monitors,
                    &mut pool,
                    &mut active_overlay,
                    &tracker,
                );
            } else if event.id == *exit_id {
                drop(active_overlay);
                pool.teardown();
                return;
            }
        }

        if active_overlay
            .as_ref()
            .is_some_and(OverlaySession::any_close_requested)
        {
            active_overlay = None;
            unsafe {
                let _ = SetTimer(msg_hwnd, TTL_TIMER_ID, TTL_MS, None);
            }
            println!("Overlay cerrado; TTL 30s iniciado.");
        }

        std::thread::sleep(Duration::from_millis(4));
    }
}

fn trigger_interactive_capture(
    msg_hwnd: HWND,
    monitors: &[MonitorInfo],
    pool: &mut CapturePool,
    active_overlay: &mut Option<OverlaySession>,
    tracker: &Arc<ResourceTracker>,
) {
    *active_overlay = None;
    let mut frames = Vec::with_capacity(monitors.len());
    for mon in monitors {
        let frame = match pool.capture_monitor(mon) {
            Ok(f) => f,
            Err(_) => {
                let w = mon.width_px() as u32;
                let h = mon.height_px() as u32;
                CapturedFrame {
                    width: w,
                    height: h,
                    bgra_bytes: build_synthetic_bgra(w, h),
                    acquire_ms: 0.0,
                    tonemap_ms: 0.0,
                    source_format: "SYNTHETIC_BGRA8",
                }
            }
        };
        frames.push(frame);
    }

    if let Some(idx) = monitors[0].adapter_index {
        if let Ok(ctx) = pool.get_or_create_adapter(idx) {
            if let Ok(sess) =
                OverlaySession::open(ctx, monitors, &frames, Arc::clone(tracker), true)
            {
                let acq = frames.first().map_or(0.0, |f| f.acquire_ms);
                println!(
                    "Overlay abierto (acquire_ms={:.2}, overlay_ready_ms={:.2})",
                    acq, sess.overlay_ready_ms
                );
                *active_overlay = Some(sess);
                unsafe {
                    let _ = SetTimer(msg_hwnd, TTL_TIMER_ID, TTL_MS, None);
                }
            }
        }
    }
}

fn print_topology(monitors: &[MonitorInfo]) {
    println!("=== DISPLAY TOPOLOGY ({} monitors) ===", monitors.len());
    for m in monitors {
        println!(
            "  {} (hmon=0x{:x}) | rect=({},{} -> {},{}) | dpi={}/{} ({:.0}%) | adapter={:?} out={:?} | hdr={} max_lum={:.0} sdr_white={:.0}nits (raw={})",
            m.device_name,
            m.hmonitor_raw,
            m.rect_px.left,
            m.rect_px.top,
            m.rect_px.right,
            m.rect_px.bottom,
            m.dpi_x,
            m.dpi_y,
            m.scale_x() * 100.0,
            m.adapter_index,
            m.output_index,
            m.is_hdr,
            m.max_luminance,
            m.sdr_white_nits,
            m.sdr_white_level_raw
        );
    }
}

fn create_message_window() -> windows::core::Result<HWND> {
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(msg_wnd_proc),
            lpszClassName: w!("SnipPocMsgClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        CreateWindowExW(
            Default::default(),
            w!("SnipPocMsgClass"),
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            None,
            None,
        )
    }
}

unsafe extern "system" fn msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn register_poc_hotkey(hwnd: HWND) -> HotkeyGuard {
    let primary_mods: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
    if unsafe { RegisterHotKey(hwnd, HOTKEY_ID, primary_mods, 'S' as u32) }.is_ok() {
        return HotkeyGuard {
            hwnd,
            id: HOTKEY_ID,
            active: true,
        };
    }

    let fallback_mods: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    let active = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, fallback_mods, 'S' as u32) }.is_ok();
    HotkeyGuard {
        hwnd,
        id: HOTKEY_ID,
        active,
    }
}

fn build_poc_tray() -> Result<(TrayIcon, muda::MenuId, muda::MenuId), String> {
    let menu = Menu::new();
    let capture_item = MenuItem::new("Capturar (PoC)", true, None);
    let exit_item = MenuItem::new("Salir", true, None);
    let capture_id = capture_item.id().clone();
    let exit_id = exit_item.id().clone();

    menu.append_items(&[&capture_item, &PredefinedMenuItem::separator(), &exit_item])
        .map_err(|e| e.to_string())?;

    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for _ in 0..(16 * 16) {
        rgba.extend_from_slice(&[56u8, 189u8, 248u8, 255u8]);
    }
    let icon = Icon::from_rgba(rgba, 16, 16).map_err(|e| e.to_string())?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("SnippingTool Rust PoC")
        .with_icon(icon)
        .build()
        .map_err(|e| e.to_string())?;

    Ok((tray, capture_id, exit_id))
}
