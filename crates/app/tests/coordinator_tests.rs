use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use snip_app::coordinator::{AppCoordinator, ExportTrigger, ReopenResolution};
use snip_app::diagnostics::{build_diagnostic_report, sanitize_user_paths, DiagnosticInput};
use snip_core::commands::EditCommand;
use snip_core::document::{
    Annotation, AnnotationId, CaptureId, ColorRgba8, PointF, RedactionRegion, RedactionStyle,
    RgbaBuffer,
};
use snip_core::geometry::{
    DpiScale, LogicalPoint, LogicalRect, MonitorDescriptor, MonitorId, PhysicalRect, StitchPlan,
};
use snip_core::path_format::PathProfile;
use snip_core::ports::{
    CapturePort, ClipboardPort, ClipboardWriteOpts, CoreError, DesktopSnapshot, ExternalFileStatus,
    HistorySummary, HistoryWrite, LoadedEntry, MonitorFrame, StoragePort,
};
use snip_core::state::{AppState, CaptureMode, CapturePrivacy, ClipboardMode};
use snip_render::export::decode_png;
use snip_storage::config::{AppConfig, PrintScreenBackup};

struct MockCapture {
    monitors: Vec<MonitorDescriptor>,
}

impl CapturePort for MockCapture {
    fn topology(&mut self) -> Vec<MonitorDescriptor> {
        self.monitors.clone()
    }

    fn capture_desktop(&mut self) -> Result<DesktopSnapshot, CoreError> {
        let frames = self
            .monitors
            .iter()
            .map(|m| MonitorFrame {
                monitor_id: m.id,
                width: m.rect_px.width() as u32,
                height: m.rect_px.height() as u32,
                bgra_bytes: vec![128u8; (m.rect_px.width() * m.rect_px.height() * 4) as usize],
                was_hdr: false,
                acquire_ms: 4.0,
                tonemap_ms: 0.0,
            })
            .collect();
        Ok(DesktopSnapshot {
            monitors: self.monitors.clone(),
            frames,
        })
    }

    fn stitch_crop(
        &mut self,
        _snap: &DesktopSnapshot,
        plan: &StitchPlan,
    ) -> Result<Arc<RgbaBuffer>, CoreError> {
        let w = plan.target_width_px.max(1);
        let h = plan.target_height_px.max(1);
        Ok(Arc::new(
            RgbaBuffer::new_checked(w, h, vec![200u8; (w * h * 4) as usize]).unwrap(),
        ))
    }
}

#[derive(Default)]
struct MockClipboard {
    seq: u32,
    fail_image: bool,
    last_text: Option<String>,
    last_opts: Option<ClipboardWriteOpts>,
    image_writes: usize,
}

impl ClipboardPort for MockClipboard {
    fn write_image(
        &mut self,
        _png: &[u8],
        _dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<u32, CoreError> {
        if self.fail_image {
            return Err(CoreError::ClipboardBusy("locked by test".into()));
        }
        self.seq += 10;
        self.image_writes += 1;
        self.last_opts = Some(opts);
        Ok(self.seq)
    }

    fn write_image_if_owner(
        &mut self,
        expected_seq: u32,
        _png: &[u8],
        _dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<Option<u32>, CoreError> {
        if expected_seq != self.seq {
            return Ok(None);
        }
        self.seq += 10;
        self.image_writes += 1;
        self.last_opts = Some(opts);
        Ok(Some(self.seq))
    }

    fn write_text(&mut self, text: &str) -> Result<u32, CoreError> {
        self.seq += 1;
        self.last_text = Some(text.to_string());
        Ok(self.seq)
    }
}

type SavedFiles = Arc<Mutex<Vec<(PathBuf, Vec<u8>)>>>;

#[derive(Default)]
struct MockStorage {
    fail_disk: bool,
    saved_public: SavedFiles,
    saved_history: Arc<Mutex<Vec<HistoryWrite>>>,
    deleted: Arc<Mutex<Vec<CaptureId>>>,
    forced_external_status: Arc<Mutex<Option<ExternalFileStatus>>>,
}

impl StoragePort for MockStorage {
    fn save_public_png(
        &self,
        dir: &Path,
        filename: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, CoreError> {
        if self.fail_disk {
            return Err(CoreError::PermissionDenied("read-only folder".into()));
        }
        let path = dir.join(filename);
        self.saved_public
            .lock()
            .unwrap()
            .push((path.clone(), bytes.to_vec()));
        Ok(path)
    }

    fn save_history_entry(&self, entry: &HistoryWrite) -> Result<(), CoreError> {
        let mut hist = self.saved_history.lock().unwrap();
        hist.retain(|e| e.payload.meta.id != entry.payload.meta.id);
        hist.push(entry.clone());
        Ok(())
    }

    fn load_history_index(&self) -> Result<Vec<HistorySummary>, CoreError> {
        let hist = self.saved_history.lock().unwrap();
        Ok(hist
            .iter()
            .rev()
            .map(|e| HistorySummary {
                id: e.payload.meta.id,
                created_at_rfc3339: e.payload.meta.created_at_rfc3339.clone(),
                exported_path: e.payload.meta.exported_path.clone(),
                exported_sha256: e.payload.meta.exported_sha256.clone(),
                width: e.payload.meta.width,
                height: e.payload.meta.height,
                has_burned_redactions: e.payload.meta.has_burned_redactions,
            })
            .collect())
    }

    fn load_history_entry(&self, id: CaptureId) -> Result<LoadedEntry, CoreError> {
        let hist = self.saved_history.lock().unwrap();
        if let Some(found) = hist.iter().find(|e| e.payload.meta.id == id) {
            let status = self
                .forced_external_status
                .lock()
                .unwrap()
                .unwrap_or(ExternalFileStatus::Intact);
            Ok(LoadedEntry {
                id,
                payload: Some(found.payload.clone()),
                base_png: found.sanitized_base_png.clone(),
                external_status: status,
            })
        } else {
            Ok(LoadedEntry {
                id,
                payload: None,
                base_png: Vec::new(),
                external_status: ExternalFileStatus::Missing,
            })
        }
    }

    fn delete_history_entry(&self, id: CaptureId, _delete_public: bool) -> Result<(), CoreError> {
        self.deleted.lock().unwrap().push(id);
        self.saved_history
            .lock()
            .unwrap()
            .retain(|e| e.payload.meta.id != id);
        Ok(())
    }
}

fn default_monitor() -> MonitorDescriptor {
    MonitorDescriptor {
        id: MonitorId(1),
        device_name: r"\\.\DISPLAY1".into(),
        rect_px: PhysicalRect::from_xywh(0, 0, 1920, 1080),
        dpi_x: 96,
        dpi_y: 96,
        adapter_index: Some(0),
        output_index: Some(0),
        is_hdr: false,
        sdr_white_level: 1000,
        max_luminance: 1000.0,
    }
}

#[test]
fn disk_failure_does_not_block_clipboard_and_copy_path_updates_mode() {
    let cap = MockCapture {
        monitors: vec![default_monitor()],
    };
    let cb = MockClipboard::default();
    let st = MockStorage {
        fail_disk: true,
        ..Default::default()
    };
    let mut cfg = AppConfig {
        output_dir: PathBuf::from(r"C:\Users\Ada\Pictures\Snips With Spaces"),
        cli_path_format: PathProfile::Wsl,
        ..Default::default()
    };

    let mut coord = AppCoordinator::new(cap, cb, st, cfg.clone());
    let snap = coord.acquire_desktop_snapshot(CaptureMode::Rect).unwrap();
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 10.0, y: 10.0 },
        LogicalPoint { x: 110.0, y: 110.0 },
    );
    let outcome = coord
        .finalize_rect_selection(&snap, sel, DpiScale::new(96))
        .unwrap();

    // Clipboard succeeded despite disk PermissionDenied
    assert!(outcome.clipboard_error.is_none());
    assert!(outcome.disk_error.is_some());
    assert_eq!(coord.clipboard.image_writes, 1);

    // Now allow disk writes and copy WSL path
    coord.storage.fail_disk = false;
    cfg.cli_path_format = PathProfile::Wsl;
    let outcome2 = coord.finalize_fullscreen(&snap).unwrap();
    assert!(outcome2.disk_error.is_none());
    assert!(outcome2.public_path.is_some());

    let copied = coord.copy_active_path().unwrap();
    assert!(copied.starts_with("'/mnt/c/Users/Ada/Pictures/Snips With Spaces/"));
    assert_eq!(coord.clipboard_mode(), ClipboardMode::Path);
}

#[test]
fn clipboard_busy_still_saves_png_to_disk() {
    let mut coord = AppCoordinator::new(
        MockCapture {
            monitors: vec![default_monitor()],
        },
        MockClipboard {
            fail_image: true,
            ..Default::default()
        },
        MockStorage::default(),
        AppConfig {
            output_dir: PathBuf::from(r"D:\Captures"),
            ..Default::default()
        },
    );

    let snap = coord
        .acquire_desktop_snapshot(CaptureMode::Fullscreen)
        .unwrap();
    let outcome = coord.finalize_fullscreen(&snap).unwrap();
    assert!(outcome.clipboard_error.is_some());
    assert!(outcome.disk_error.is_none());
    assert!(outcome.public_path.is_some());
}

#[test]
fn diagnostic_report_sanitizes_user_profile_paths() {
    let raw_err = r#"Permission denied on C:\Users\gbaso\Pictures\secret_shot.png and /mnt/c/Users/Alice/Desktop/a.png"#;
    let redacted = sanitize_user_paths(raw_err);
    assert!(!redacted.contains("gbaso"));
    assert!(!redacted.contains("Alice"));
    assert!(redacted.contains("<USER>"));

    let report = build_diagnostic_report(&DiagnosticInput {
        app_version: "0.1.0",
        os_version: "Windows 11 (build 26100)",
        elevated: false,
        capture_print_screen: true,
        print_screen_backup: &PrintScreenBackup::Value(1),
        live_print_screen_state: &PrintScreenBackup::Value(0),
        monitors: &[default_monitor()],
        recent_errors: &[raw_err.to_string()],
    });
    assert!(!report.contains("gbaso"));
    assert!(!report.contains("Alice"));
    assert!(report.contains("Snipping Tool Rust Diagnostics"));
}

#[test]
fn private_deferred_writes_nothing_on_discard_and_burns_redactions_on_confirm() {
    let mut coord = AppCoordinator::new(
        MockCapture {
            monitors: vec![default_monitor()],
        },
        MockClipboard::default(),
        MockStorage::default(),
        AppConfig {
            output_dir: PathBuf::from(r"D:\Captures"),
            ..Default::default()
        },
    );

    let snap = coord
        .acquire_desktop_snapshot_with_privacy(CaptureMode::Rect, CapturePrivacy::PrivateDeferred)
        .unwrap();
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 10.0, y: 10.0 },
        LogicalPoint { x: 90.0, y: 90.0 },
    );
    coord
        .start_private_deferred_selection(&snap, sel, DpiScale::new(96))
        .unwrap();
    assert!(matches!(
        coord.state.app,
        AppState::EditorPrivateDeferred { .. }
    ));

    // Passive focus loss must NOT publish private capture
    assert!(!coord
        .publish_editor_session(ExportTrigger::WindowDeactivated)
        .unwrap());
    assert_eq!(coord.clipboard.image_writes, 0);
    assert!(coord.storage.saved_public.lock().unwrap().is_empty());

    // Discarding private session leaves zero disk/clipboard footprint
    coord.discard_private_editor_session();
    assert_eq!(coord.state.app, AppState::Idle);
    assert_eq!(coord.clipboard.image_writes, 0);
    assert!(coord.storage.saved_public.lock().unwrap().is_empty());

    // New private session with redaction -> WindowDeactivated stays paused -> ExplicitConfirmPrivate burns & exports
    let snap2 = coord
        .acquire_desktop_snapshot_with_privacy(CaptureMode::Rect, CapturePrivacy::PrivateDeferred)
        .unwrap();
    coord
        .start_private_deferred_selection(&snap2, sel, DpiScale::new(96))
        .unwrap();
    {
        let sess = coord.active_editor.as_mut().unwrap();
        let reg = RedactionRegion {
            id: AnnotationId::new_v7(),
            rect: PhysicalRect::from_xywh(4, 4, 24, 24),
            style: RedactionStyle::Solid(ColorRgba8::new(11, 22, 33, 255)),
        };
        sess.commands
            .apply(&mut sess.document, EditCommand::AddRedaction(reg));
    }
    assert!(!coord
        .publish_editor_session(ExportTrigger::WindowDeactivated)
        .unwrap());
    assert!(coord
        .publish_editor_session(ExportTrigger::ExplicitConfirmPrivate)
        .unwrap());

    assert_eq!(coord.clipboard.image_writes, 1);
    let opts = coord.clipboard.last_opts.unwrap();
    assert!(opts.exclude_from_history);
    assert!(opts.exclude_from_cloud);

    // Check burned pixels in base.png, thumb.png, and public PNG + undo cleared
    let hist = coord.storage.saved_history.lock().unwrap();
    let entry = hist.last().unwrap();
    assert!(entry.payload.meta.has_burned_redactions);
    let base_dec = decode_png(&entry.sanitized_base_png).unwrap();
    let px_idx = (10 * base_dec.width as usize + 10) * 4;
    assert_eq!(&base_dec.bytes[px_idx..px_idx + 3], &[11, 22, 33]);

    let sess_after = coord.active_editor.as_mut().unwrap();
    assert!(sess_after.document.redactions.is_empty());
    assert!(!sess_after.commands.undo(&mut sess_after.document));
}

#[test]
fn editor_boundary_respects_clipboard_ownership_path_mode_and_flush() {
    let mut coord = AppCoordinator::new(
        MockCapture {
            monitors: vec![default_monitor()],
        },
        MockClipboard::default(),
        MockStorage::default(),
        AppConfig {
            output_dir: PathBuf::from(r"D:\Captures"),
            cli_path_format: PathProfile::Windows,
            ..Default::default()
        },
    );

    let snap = coord.acquire_desktop_snapshot(CaptureMode::Rect).unwrap();
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 0.0, y: 0.0 },
        LogicalPoint { x: 80.0, y: 80.0 },
    );
    coord
        .finalize_rect_selection(&snap, sel, DpiScale::new(96))
        .unwrap();
    let seq_after_capture = coord.clipboard.seq;
    assert_eq!(coord.clipboard.image_writes, 1);

    coord.open_editor_for_active_capture().unwrap();
    {
        let sess = coord.active_editor.as_mut().unwrap();
        sess.commands.apply(
            &mut sess.document,
            EditCommand::AddAnnotation(Annotation::Arrow {
                id: AnnotationId::new_v7(),
                start: PointF { x: 5.0, y: 5.0 },
                end: PointF { x: 50.0, y: 50.0 },
                stroke_px: 3.0,
                color: ColorRgba8::new(255, 0, 0, 255),
            }),
        );
    }

    // Standard WindowDeactivated publishes with exclude_from_history=true
    assert!(coord
        .publish_editor_session(ExportTrigger::WindowDeactivated)
        .unwrap());
    assert_eq!(coord.clipboard.image_writes, 2);
    assert!(coord.clipboard.last_opts.unwrap().exclude_from_history);
    assert_ne!(coord.clipboard.seq, seq_after_capture);

    // If user copies path, later WindowDeactivated must NOT overwrite clipboard image over path
    {
        let sess = coord.active_editor.as_mut().unwrap();
        sess.commands.apply(
            &mut sess.document,
            EditCommand::AddAnnotation(Annotation::StepBadge {
                id: AnnotationId::new_v7(),
                center: PointF { x: 20.0, y: 20.0 },
                radius_px: 12.0,
                color: ColorRgba8::new(56, 189, 248, 255),
            }),
        );
    }
    let copied_path = coord.copy_editor_path().unwrap();
    assert!(copied_path.ends_with(".png"));
    assert_eq!(coord.clipboard_mode(), ClipboardMode::Path);
    let image_writes_before_blur = coord.clipboard.image_writes;

    // Make another edit and blur: clipboard image must stay untouched because mode is Path
    {
        let sess = coord.active_editor.as_mut().unwrap();
        sess.commands.apply(
            &mut sess.document,
            EditCommand::SetCrop(Some(PhysicalRect::from_xywh(0, 0, 60, 60))),
        );
    }
    assert!(coord
        .publish_editor_session(ExportTrigger::WindowDeactivated)
        .unwrap());
    assert_eq!(coord.clipboard.image_writes, image_writes_before_blur);
}

#[test]
fn reopening_history_entry_resets_clipboard_seq_and_preserves_burned_redactions() {
    let mut coord = AppCoordinator::new(
        MockCapture {
            monitors: vec![default_monitor()],
        },
        MockClipboard::default(),
        MockStorage::default(),
        AppConfig {
            output_dir: PathBuf::from(r"D:\Captures"),
            cli_path_format: PathProfile::Windows,
            ..Default::default()
        },
    );

    // 1. Create a private redacted capture and publish it
    let snap = coord
        .acquire_desktop_snapshot_with_privacy(CaptureMode::Rect, CapturePrivacy::PrivateDeferred)
        .unwrap();
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 0.0, y: 0.0 },
        LogicalPoint { x: 64.0, y: 64.0 },
    );
    coord
        .start_private_deferred_selection(&snap, sel, DpiScale::new(96))
        .unwrap();
    let id = coord.active_editor.as_ref().unwrap().document.capture_id;
    {
        let sess = coord.active_editor.as_mut().unwrap();
        sess.commands.apply(
            &mut sess.document,
            EditCommand::AddRedaction(RedactionRegion {
                id: AnnotationId::new_v7(),
                rect: PhysicalRect::from_xywh(2, 2, 16, 16),
                style: RedactionStyle::Solid(ColorRgba8::new(9, 8, 7, 255)),
            }),
        );
    }
    assert!(coord
        .publish_editor_session(ExportTrigger::ExplicitConfirmPrivate)
        .unwrap());
    coord.close_editor_session().unwrap();
    assert_eq!(coord.storage.saved_public.lock().unwrap().len(), 1);

    // 2. Simulate external modification of PNG + external clipboard usage
    *coord.storage.forced_external_status.lock().unwrap() =
        Some(ExternalFileStatus::ModifiedExternally);
    let list = coord.list_history().unwrap();
    assert_eq!(list.entries.len(), 1);
    assert!(list.entries[0].has_burned_redactions);

    let status = coord
        .open_history_entry_in_editor(id, ReopenResolution::ExportAsNewFile)
        .unwrap();
    assert_eq!(status, ExternalFileStatus::ModifiedExternally);
    assert_eq!(coord.state.last_clipboard_seq, 0);

    // Burned redactions stay irreversible (zero unburned redaction regions in RAM)
    let writes_before = coord.clipboard.image_writes;
    {
        let sess = coord.active_editor.as_mut().unwrap();
        assert!(sess.has_burned_redactions);
        assert!(sess.document.redactions.is_empty());
        sess.commands.apply(
            &mut sess.document,
            EditCommand::AddAnnotation(Annotation::Arrow {
                id: AnnotationId::new_v7(),
                start: PointF { x: 10.0, y: 10.0 },
                end: PointF { x: 40.0, y: 40.0 },
                stroke_px: 3.0,
                color: ColorRgba8::new(255, 0, 0, 255),
            }),
        );
    }
    assert!(coord
        .publish_editor_session(ExportTrigger::WindowDeactivated)
        .unwrap());

    // Must not overwrite external clipboard (last_clipboard_seq == 0), and must write new public file
    assert_eq!(coord.clipboard.image_writes, writes_before);
    let files = coord.storage.saved_public.lock().unwrap();
    assert_eq!(files.len(), 2);
}

#[test]
fn history_missing_file_reexports_on_copy_path_and_updates_entry() {
    let mut coord = AppCoordinator::new(
        MockCapture {
            monitors: vec![default_monitor()],
        },
        MockClipboard::default(),
        MockStorage::default(),
        AppConfig {
            output_dir: PathBuf::from(r"D:\Captures"),
            cli_path_format: PathProfile::Wsl,
            ..Default::default()
        },
    );

    let snap = coord
        .acquire_desktop_snapshot(CaptureMode::Fullscreen)
        .unwrap();
    let outcome = coord.finalize_fullscreen(&snap).unwrap();
    coord.dismiss_floating_card();
    assert_eq!(coord.storage.saved_public.lock().unwrap().len(), 1);

    *coord.storage.forced_external_status.lock().unwrap() = Some(ExternalFileStatus::Missing);
    let copied = coord.copy_history_entry_path(outcome.capture_id).unwrap();
    assert!(copied.starts_with("'/mnt/d/Captures/") || copied.starts_with("/mnt/d/Captures/"));
    assert_eq!(coord.storage.saved_public.lock().unwrap().len(), 2);
    assert_eq!(coord.clipboard_mode(), ClipboardMode::Path);
}
