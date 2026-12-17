use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use snip_core::document::{CaptureId, EntryMeta, EntryPayload, ENTRY_SCHEMA_VERSION};
use snip_core::ports::{
    CoreError, ExternalFileStatus, HistorySummary, HistoryWrite, LoadedEntry, StoragePort,
};

use crate::atomic::atomic_write_bytes;
use crate::{map_io_err, AppPaths};

pub const INDEX_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryIndexFile {
    schema_version: u32,
    entries: Vec<HistorySummary>,
}

pub struct LocalStorage {
    paths: AppPaths,
    history_limit: usize,
}

impl LocalStorage {
    pub fn new(paths: AppPaths, history_limit: usize) -> Result<Self, CoreError> {
        paths.ensure_internal_dirs()?;
        Ok(Self {
            paths,
            history_limit: history_limit.max(1),
        })
    }

    pub fn entry_dir(&self, id: CaptureId) -> PathBuf {
        self.paths.history_dir.join(id.0.to_string())
    }

    pub fn thumb_path(&self, id: CaptureId) -> PathBuf {
        self.entry_dir(id).join("thumb.png")
    }

    pub fn rebuild_index(&self) -> Result<Vec<HistorySummary>, CoreError> {
        let mut summaries = Vec::new();
        let entries_dir =
            fs::read_dir(&self.paths.history_dir).map_err(|e| map_io_err("read history dir", e))?;

        for item in entries_dir.flatten() {
            let path = item.path();
            if !path.is_dir() {
                continue;
            }
            let entry_json = path.join("entry.json");
            if let Ok(raw) = fs::read_to_string(&entry_json) {
                if let Ok(payload) = serde_json::from_str::<EntryPayload>(&raw) {
                    if payload.schema_version == ENTRY_SCHEMA_VERSION {
                        summaries.push(summary_from_meta(&payload.meta));
                    }
                }
            }
        }

        summaries.sort_by_key(|a| std::cmp::Reverse(a.id));
        self.write_index(&summaries)?;
        Ok(summaries)
    }

    fn write_index(&self, entries: &[HistorySummary]) -> Result<(), CoreError> {
        let index = HistoryIndexFile {
            schema_version: INDEX_SCHEMA_VERSION,
            entries: entries.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&index)
            .map_err(|e| CoreError::InvalidSchema(format!("serialize index.json: {e}")))?;
        atomic_write_bytes(&self.paths.index_file, &json)
    }

    fn enforce_retention(&self, entries: &mut Vec<HistorySummary>) -> Result<(), CoreError> {
        entries.sort_by_key(|a| std::cmp::Reverse(a.id));
        while entries.len() > self.history_limit {
            if let Some(oldest) = entries.pop() {
                let dir = self.entry_dir(oldest.id);
                if dir.exists() {
                    let _ = fs::remove_dir_all(&dir);
                }
            }
        }
        Ok(())
    }
}

impl StoragePort for LocalStorage {
    fn save_public_png(
        &self,
        dir: &Path,
        filename: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, CoreError> {
        let target = dir.join(filename);
        atomic_write_bytes(&target, bytes)?;
        Ok(target)
    }

    fn save_history_entry(&self, entry: &HistoryWrite) -> Result<(), CoreError> {
        let id = entry.payload.meta.id;
        let dir = self.entry_dir(id);
        fs::create_dir_all(&dir).map_err(|e| map_io_err("create entry dir", e))?;

        atomic_write_bytes(&dir.join("base.png"), &entry.sanitized_base_png)?;
        atomic_write_bytes(&dir.join("thumb.png"), &entry.thumb_png)?;

        let entry_json = serde_json::to_vec_pretty(&entry.payload)
            .map_err(|e| CoreError::InvalidSchema(format!("serialize entry.json: {e}")))?;
        atomic_write_bytes(&dir.join("entry.json"), &entry_json)?;

        let mut entries = self.load_history_index().unwrap_or_default();
        entries.retain(|item| item.id != id);
        entries.insert(0, summary_from_meta(&entry.payload.meta));
        self.enforce_retention(&mut entries)?;
        self.write_index(&entries)
    }

    fn load_history_index(&self) -> Result<Vec<HistorySummary>, CoreError> {
        if !self.paths.index_file.exists() {
            return self.rebuild_index();
        }
        match fs::read_to_string(&self.paths.index_file) {
            Ok(raw) => match serde_json::from_str::<HistoryIndexFile>(&raw) {
                Ok(parsed) if parsed.schema_version == INDEX_SCHEMA_VERSION => Ok(parsed.entries),
                _ => self.rebuild_index(),
            },
            Err(_) => self.rebuild_index(),
        }
    }

    fn load_history_entry(&self, id: CaptureId) -> Result<LoadedEntry, CoreError> {
        let dir = self.entry_dir(id);
        let base_png =
            fs::read(dir.join("base.png")).map_err(|e| map_io_err("read history base.png", e))?;

        let payload = fs::read_to_string(dir.join("entry.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<EntryPayload>(&raw).ok())
            .filter(|p| p.schema_version == ENTRY_SCHEMA_VERSION);

        let external_status = match &payload {
            Some(p) => {
                check_external_file(Path::new(&p.meta.exported_path), &p.meta.exported_sha256)
            }
            None => ExternalFileStatus::Missing,
        };

        Ok(LoadedEntry {
            id,
            payload,
            base_png,
            external_status,
        })
    }

    fn delete_history_entry(&self, id: CaptureId, delete_public: bool) -> Result<(), CoreError> {
        let mut entries = self.load_history_index().unwrap_or_default();
        let exported_path = entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| PathBuf::from(&e.exported_path));

        entries.retain(|e| e.id != id);
        self.write_index(&entries)?;

        let dir = self.entry_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| map_io_err("delete history entry dir", e))?;
        }

        if delete_public {
            if let Some(public_path) = exported_path {
                if public_path.exists() {
                    fs::remove_file(&public_path)
                        .map_err(|e| map_io_err("delete public png", e))?;
                }
            }
        }
        Ok(())
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut s = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn check_external_file(path: &Path, expected_sha256: &str) -> ExternalFileStatus {
    if !path.exists() {
        return ExternalFileStatus::Missing;
    }
    match fs::read(path) {
        Ok(bytes) => {
            if expected_sha256.is_empty() || sha256_hex(&bytes) == expected_sha256 {
                ExternalFileStatus::Intact
            } else {
                ExternalFileStatus::ModifiedExternally
            }
        }
        Err(_) => ExternalFileStatus::Missing,
    }
}

fn summary_from_meta(meta: &EntryMeta) -> HistorySummary {
    HistorySummary {
        id: meta.id,
        created_at_rfc3339: meta.created_at_rfc3339.clone(),
        exported_path: meta.exported_path.clone(),
        exported_sha256: meta.exported_sha256.clone(),
        width: meta.width,
        height: meta.height,
        has_burned_redactions: meta.has_burned_redactions,
    }
}
