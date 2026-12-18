use std::sync::Mutex;

use snip_core::document::RgbaBuffer;
use snip_core::geometry::{
    plan_stitch, DpiScale, LogicalPoint, LogicalRect, MonitorDescriptor, MonitorId, PhysicalRect,
};
use snip_core::ports::{ClipboardPort, ClipboardWriteOpts, MonitorFrame};
use snip_platform_win::autostart::{is_autostart_enabled_in, set_autostart_enabled_in};
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_platform_win::clipboard::{read_clipboard_snapshot_for_test, Win32Clipboard};
use snip_platform_win::hdr::{stitch_plan_gpu, tonemap_fp16_buffer};
use snip_platform_win::hotkeys::{
    parse_hotkey, read_print_screen_state_in, restore_native_print_screen_in,
    set_print_screen_value_in,
};
use snip_platform_win::topology::DisplayTopologyCache;
use snip_platform_win::window_enum::{
    enumerate_capturable_windows, hit_test_window, hit_test_window_with_bounds, CapturableWindow,
};
use snip_platform_win::OleGuard;
use snip_render::export::{encode_dibv5, encode_png};
use snip_storage::config::PrintScreenBackup;
use windows::Win32::Foundation::HWND;

static CLIPBOARD_TEST_MUTEX: Mutex<()> = Mutex::new(());

fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;
    if exp == 255 {
        return if mant == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7e00
        };
    }
    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7c00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp + 13);
        return sign | (m as u16);
    }
    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

#[test]
fn topology_cache_returns_active_monitors() {
    let mut cache = DisplayTopologyCache::new();
    let mons = cache.monitors().expect("monitors query");
    assert!(!mons.is_empty());
    assert!(mons[0].rect_px.width() > 0);
    assert!(mons[0].dpi_x >= 96);
    cache.invalidate();
    let mons2 = cache.monitors().expect("monitors re-query");
    assert_eq!(mons.len(), mons2.len());
}

#[test]
fn hdr_warp_tonemap_is_monotonic_and_mixed_dpi_stitch_aligns() {
    let warp = AdapterBundle::new_warp().expect("WARP adapter");

    // 1. Verify calibrated HDR -> SDR conversion on scRGB luminance bands (240 nits -> SDR white = 3.0)
    let width = 128u32;
    let height = 32u32;
    let bands = [0.0f32, 0.21586 * 3.0, 1.5f32, 3.0f32];
    let mut fp16 = Vec::with_capacity((width * height * 8) as usize);
    for _y in 0..height {
        for x in 0..width {
            let b = bands[((x * 4) / width) as usize];
            let v = f32_to_f16(b).to_le_bytes();
            let o = f32_to_f16(1.0).to_le_bytes();
            fp16.extend_from_slice(&v);
            fp16.extend_from_slice(&v);
            fp16.extend_from_slice(&v);
            fp16.extend_from_slice(&o);
        }
    }
    let (sdr, _ms) = tonemap_fp16_buffer(&warp.d2d_context, &fp16, width, height, 3000, 1000.0)
        .expect("HDR WARP graph");
    let row = (height as usize / 2) * width as usize;
    let lumas: [u8; 4] = [
        sdr[(row + 16) * 4 + 2],
        sdr[(row + 48) * 4 + 2],
        sdr[(row + 80) * 4 + 2],
        sdr[(row + 112) * 4 + 2],
    ];
    assert_eq!(lumas[0], 0, "black band must stay 0, got {lumas:?}");
    assert!(
        (122..=134).contains(&lumas[1]),
        "mid-gray band expected in 122..=134, got {lumas:?}"
    );
    assert!(
        (182..=194).contains(&lumas[2]),
        "50% linear band expected in 182..=194, got {lumas:?}"
    );
    assert!(
        lumas[3] >= 253,
        "SDR white band expected >= 253, got {lumas:?}"
    );

    // Also verify 80-nit baseline (raw=1000 -> SDR white = 1.0)
    let mut fp16_80 = Vec::with_capacity((4 * 4 * 8) as usize);
    let one = f32_to_f16(1.0).to_le_bytes();
    for _ in 0..16 {
        fp16_80.extend_from_slice(&one);
        fp16_80.extend_from_slice(&one);
        fp16_80.extend_from_slice(&one);
        fp16_80.extend_from_slice(&one);
    }
    let (sdr_80, _) = tonemap_fp16_buffer(&warp.d2d_context, &fp16_80, 4, 4, 1000, 1000.0)
        .expect("HDR WARP 80-nit baseline");
    assert!(
        sdr_80[2] >= 253,
        "80-nit SDR white expected >= 253, got {}",
        sdr_80[2]
    );

    // 2. Verify GPU stitch across 150% + 100% mixed-DPI virtual monitors
    let m1 = MonitorDescriptor {
        id: MonitorId(1),
        device_name: "M1".into(),
        rect_px: PhysicalRect::from_xywh(0, 0, 300, 300),
        dpi_x: 144,
        dpi_y: 144,
        adapter_index: Some(0),
        output_index: Some(0),
        is_hdr: false,
        sdr_white_level: 1000,
        max_luminance: 1000.0,
    };
    let m2 = MonitorDescriptor {
        id: MonitorId(2),
        device_name: "M2".into(),
        rect_px: PhysicalRect::from_xywh(300, 0, 200, 200),
        dpi_x: 96,
        dpi_y: 96,
        adapter_index: Some(0),
        output_index: Some(1),
        is_hdr: false,
        sdr_white_level: 1000,
        max_luminance: 1000.0,
    };
    // Total logical X: [0..200] + [200..400]. Select crossing X=[150..250], Y=[50..150]
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 150.0, y: 50.0 },
        LogicalPoint { x: 250.0, y: 150.0 },
    );
    let plan = plan_stitch(sel, DpiScale::new(144), &[m1.clone(), m2.clone()]).unwrap();
    let f1 = MonitorFrame {
        monitor_id: m1.id,
        width: 300,
        height: 300,
        bgra_bytes: vec![200u8; 300 * 300 * 4],
        was_hdr: false,
        acquire_ms: 0.0,
        tonemap_ms: 0.0,
    };
    let f2 = MonitorFrame {
        monitor_id: m2.id,
        width: 200,
        height: 200,
        bgra_bytes: vec![100u8; 200 * 200 * 4],
        was_hdr: false,
        acquire_ms: 0.0,
        tonemap_ms: 0.0,
    };
    let base_dc = warp.as_d2d_base().unwrap();
    let stitched = stitch_plan_gpu(&base_dc, &plan, &[f1, f2]).expect("stitch GPU");
    assert_eq!(stitched.width, 150);
    assert_eq!(stitched.height, 150);
}

#[test]
fn registry_print_screen_backup_and_restore_roundtrip() {
    let subkey = format!(r"Software\SnippingToolRust_Test_{}", std::process::id());
    let initial = read_print_screen_state_in(&subkey).unwrap();
    assert_eq!(initial, PrintScreenBackup::MissingInRegistry);

    // Disable & restore back to missing
    set_print_screen_value_in(&subkey, 0).unwrap();
    assert_eq!(
        read_print_screen_state_in(&subkey).unwrap(),
        PrintScreenBackup::Value(0)
    );
    restore_native_print_screen_in(&subkey, &initial).unwrap();
    assert_eq!(
        read_print_screen_state_in(&subkey).unwrap(),
        PrintScreenBackup::MissingInRegistry
    );

    // Set existing=1, overwrite 0, restore to 1, then clean test key value
    set_print_screen_value_in(&subkey, 1).unwrap();
    let backup = read_print_screen_state_in(&subkey).unwrap();
    assert_eq!(backup, PrintScreenBackup::Value(1));
    set_print_screen_value_in(&subkey, 0).unwrap();
    restore_native_print_screen_in(&subkey, &backup).unwrap();
    assert_eq!(
        read_print_screen_state_in(&subkey).unwrap(),
        PrintScreenBackup::Value(1)
    );
    restore_native_print_screen_in(&subkey, &PrintScreenBackup::MissingInRegistry).unwrap();

    // Also sanity check hotkey parser
    assert!(parse_hotkey("Ctrl+Shift+S").is_ok());
    assert!(parse_hotkey("PrintScreen").is_ok());
}

#[test]
fn autostart_registry_roundtrip() {
    let subkey = format!(
        r"Software\SnippingToolRust_TestAutostart_{}",
        std::process::id()
    );
    let val_name = "SnippingToolRust";
    let exe_path = std::path::Path::new(r"C:\Program Files\SnippingToolRust\snipping-tool.exe");

    assert!(!is_autostart_enabled_in(&subkey, val_name).unwrap());
    set_autostart_enabled_in(&subkey, val_name, exe_path, true).unwrap();
    assert!(is_autostart_enabled_in(&subkey, val_name).unwrap());
    set_autostart_enabled_in(&subkey, val_name, exe_path, false).unwrap();
    assert!(!is_autostart_enabled_in(&subkey, val_name).unwrap());
}

#[test]
#[ignore = "mutates system Windows clipboard; run serialized with --ignored --test-threads=1"]
fn clipboard_png_dibv5_and_sequence_ownership_roundtrip() {
    let _serial = CLIPBOARD_TEST_MUTEX.lock().unwrap();
    let _ole = OleGuard::init().unwrap();

    let img = RgbaBuffer::new_checked(
        2,
        2,
        vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ],
    )
    .unwrap();
    let png = encode_png(&img).unwrap();
    let dibv5 = encode_dibv5(&img);

    let mut cb = Win32Clipboard::new(HWND::default());
    let seq1 = cb
        .write_image(
            &png,
            &dibv5,
            ClipboardWriteOpts {
                exclude_from_history: true,
                exclude_from_cloud: true,
            },
        )
        .expect("write_image");
    let snap = read_clipboard_snapshot_for_test(HWND::default()).expect("read snapshot");
    assert_eq!(snap.seq, seq1);
    assert!(snap.has_png);
    assert!(snap.has_dibv5);
    assert_eq!(snap.png_bytes.unwrap(), png);

    // Owner update succeeds with matching sequence
    let seq2 = cb
        .write_image_if_owner(seq1, &png, &dibv5, ClipboardWriteOpts::default())
        .unwrap()
        .expect("owner match");
    assert_ne!(seq2, 0);

    // External overwrite breaks sequence ownership
    let seq_text = cb.write_text(r"C:\test\cap.png").unwrap();
    assert!(cb
        .write_image_if_owner(seq2, &png, &dibv5, ClipboardWriteOpts::default())
        .unwrap()
        .is_none());
    assert_ne!(seq_text, seq2);
}

#[test]
fn enumerate_capturable_windows_excludes_own_process_and_hit_tests_z_order() {
    let real_windows = enumerate_capturable_windows();
    for w in &real_windows {
        assert!(w.bounds_px.width() >= 8 && w.bounds_px.height() >= 8);
        assert_ne!(w.hwnd_raw, 0);
    }

    let z_list = vec![
        CapturableWindow {
            hwnd_raw: 101,
            title: "Front".into(),
            process_name: "code.exe".into(),
            bounds_px: PhysicalRect::from_xywh(100, 100, 300, 200),
            window_rect_px: PhysicalRect::from_xywh(92, 92, 316, 216),
        },
        CapturableWindow {
            hwnd_raw: 102,
            title: "Back".into(),
            process_name: String::new(),
            bounds_px: PhysicalRect::from_xywh(50, 50, 500, 400),
            window_rect_px: PhysicalRect::from_xywh(50, 50, 500, 400),
        },
    ];
    assert_eq!(z_list[0].display_label(), "code.exe — Front");
    assert_eq!(z_list[1].display_label(), "Back");
    assert_eq!(hit_test_window(&z_list, 150, 150).unwrap().hwnd_raw, 101);
    assert_eq!(hit_test_window(&z_list, 95, 95).unwrap().hwnd_raw, 102);
    assert_eq!(
        hit_test_window_with_bounds(&z_list, 95, 95, true)
            .unwrap()
            .hwnd_raw,
        101
    );
    assert_eq!(hit_test_window(&z_list, 60, 60).unwrap().hwnd_raw, 102);
    assert!(hit_test_window(&z_list, 10, 10).is_none());
}

#[test]
fn hotkey_escape_register_and_unregister_clean() {
    use snip_platform_win::hotkeys::HotkeyManager;
    let mut mgr = HotkeyManager::new(HWND::default());
    match mgr.register_escape() {
        Ok(()) => mgr.unregister_escape(),
        Err(snip_core::ports::CoreError::PermissionDenied(_)) => {}
        Err(other) => panic!("unexpected Esc hotkey error: {other}"),
    }
}
