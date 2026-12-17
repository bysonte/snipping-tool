use std::fs;
use std::path::PathBuf;

use snip_core::document::{CaptureId, EntryMeta, EntryPayload, ENTRY_SCHEMA_VERSION};
use snip_core::ports::{ExternalFileStatus, HistoryWrite, StoragePort};
use snip_storage::atomic::atomic_write_bytes;
use snip_storage::config::AppConfig;
use snip_storage::history::{sha256_hex, LocalStorage};
use snip_storage::AppPaths;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "snip_storage_test_{}_{}",
            prefix,
            CaptureId::new_v7().0
        ));
        fs::create_dir_all(&dir).unwrap();
        Self { path: dir }
    }

    fn paths(&self) -> AppPaths {
        AppPaths::from_roots(self.path.join("local"), self.path.join("output"))
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn make_write(
    storage: &LocalStorage,
    out_dir: &std::path::Path,
    filename: &str,
    payload_bytes: &[u8],
) -> (CaptureId, PathBuf) {
    let public_path = storage
        .save_public_png(out_dir, filename, payload_bytes)
        .unwrap();
    let id = CaptureId::new_v7();
    let write = HistoryWrite {
        payload: EntryPayload {
            schema_version: ENTRY_SCHEMA_VERSION,
            meta: EntryMeta {
                id,
                created_at_rfc3339: "2026-12-16T12:00:00Z".to_string(),
                exported_path: public_path.to_string_lossy().into_owned(),
                exported_sha256: sha256_hex(payload_bytes),
                width: 10,
                height: 10,
                has_burned_redactions: false,
            },
            crop_rect: None,
            annotations: Vec::new(),
        },
        sanitized_base_png: payload_bytes.to_vec(),
        thumb_png: payload_bytes.to_vec(),
    };
    storage.save_history_entry(&write).unwrap();
    (id, public_path)
}

#[test]
fn atomic_write_and_index_rebuild_from_corrupt_json() {
    let tmp = TempDirGuard::new("rebuild");
    let paths = tmp.paths();
    let storage = LocalStorage::new(paths.clone(), 50).unwrap();

    let (id1, _) = make_write(
        &storage,
        &paths.default_output_dir,
        "cap1.png",
        b"png-data-1",
    );
    let (id2, _) = make_write(
        &storage,
        &paths.default_output_dir,
        "cap2.png",
        b"png-data-2",
    );
    assert_eq!(storage.load_history_index().unwrap().len(), 2);

    // Corrupt index.json and verify automatic rebuild
    atomic_write_bytes(&paths.index_file, b"{corrupt json").unwrap();
    let rebuilt = storage.load_history_index().unwrap();
    assert_eq!(rebuilt.len(), 2);
    assert!(rebuilt.iter().any(|e| e.id == id1));
    assert!(rebuilt.iter().any(|e| e.id == id2));
}

#[test]
fn fifo_retention_purges_51st_entry_without_deleting_user_png() {
    let tmp = TempDirGuard::new("fifo50");
    let paths = tmp.paths();
    let storage = LocalStorage::new(paths.clone(), 50).unwrap();

    let (first_id, first_public_png) =
        make_write(&storage, &paths.default_output_dir, "cap_00.png", b"first");
    for i in 1..50 {
        let name = format!("cap_{i:02}.png");
        make_write(&storage, &paths.default_output_dir, &name, name.as_bytes());
    }
    assert_eq!(storage.load_history_index().unwrap().len(), 50);

    // 51st capture evicts oldest internal folder, preserving user's public PNG
    make_write(
        &storage,
        &paths.default_output_dir,
        "cap_50.png",
        b"fifty-first",
    );
    let index = storage.load_history_index().unwrap();
    assert_eq!(index.len(), 50);
    assert!(!index.iter().any(|e| e.id == first_id));
    assert!(!storage.entry_dir(first_id).exists());
    assert!(first_public_png.exists());
}

#[test]
fn external_file_status_and_incompatible_entry_degradation() {
    let tmp = TempDirGuard::new("external");
    let paths = tmp.paths();
    let storage = LocalStorage::new(paths.clone(), 50).unwrap();

    let (id, public_path) = make_write(
        &storage,
        &paths.default_output_dir,
        "ext.png",
        b"original-bytes",
    );

    let intact = storage.load_history_entry(id).unwrap();
    assert_eq!(intact.external_status, ExternalFileStatus::Intact);
    assert!(intact.payload.is_some());

    // Modify externally
    fs::write(&public_path, b"edited-externally").unwrap();
    let modified = storage.load_history_entry(id).unwrap();
    assert_eq!(
        modified.external_status,
        ExternalFileStatus::ModifiedExternally
    );

    // Delete externally
    fs::remove_file(&public_path).unwrap();
    let missing = storage.load_history_entry(id).unwrap();
    assert_eq!(missing.external_status, ExternalFileStatus::Missing);

    // Incompatible entry.json degrades gracefully to base_png only
    let entry_json = storage.entry_dir(id).join("entry.json");
    fs::write(&entry_json, br#"{"schema_version": 999}"#).unwrap();
    let degraded = storage.load_history_entry(id).unwrap();
    assert!(degraded.payload.is_none());
    assert_eq!(degraded.base_png, b"original-bytes");
}

#[test]
fn config_roundtrip_and_readonly_target_error() {
    let tmp = TempDirGuard::new("config");
    let paths = tmp.paths();
    let cfg = AppConfig::load_or_create(&paths).unwrap();
    assert_eq!(cfg.history_limit, 50);
    assert_eq!(cfg.history_hotkey, "Ctrl+Shift+H");

    // Pointing output_dir to an existing regular file must fail validation cleanly
    let blocking_file = tmp.path.join("not_a_dir");
    fs::write(&blocking_file, b"file").unwrap();
    let mut bad_cfg = cfg.clone();
    bad_cfg.output_dir = blocking_file;
    assert!(bad_cfg.validate_output_dir().is_err());
}
