use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::document::{CaptureId, EntryPayload, RgbaBuffer};
use crate::geometry::{MonitorDescriptor, MonitorId, StitchPlan};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CoreError {
    #[error("transient I/O error: {0}")]
    TransientIo(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("clipboard busy: {0}")]
    ClipboardBusy(String),
    #[error("graphics device lost: {0}")]
    DeviceLost(String),
    #[error("capture unsupported: {0}")]
    CaptureUnsupported(String),
    #[error("invalid schema: {0}")]
    InvalidSchema(String),
    #[error("invalid path: {0}")]
    InvalidPath(String),
}

#[derive(Debug, Clone)]
pub struct MonitorFrame {
    pub monitor_id: MonitorId,
    pub width: u32,
    pub height: u32,
    pub bgra_bytes: Vec<u8>,
    pub was_hdr: bool,
    pub acquire_ms: f64,
    pub tonemap_ms: f64,
}

#[derive(Debug, Clone)]
pub struct DesktopSnapshot {
    pub monitors: Vec<MonitorDescriptor>,
    pub frames: Vec<MonitorFrame>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipboardWriteOpts {
    pub exclude_from_history: bool,
    pub exclude_from_cloud: bool,
}

#[derive(Debug, Clone)]
pub struct HistoryWrite {
    pub payload: EntryPayload,
    pub sanitized_base_png: Vec<u8>,
    pub thumb_png: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySummary {
    pub id: CaptureId,
    pub created_at_rfc3339: String,
    pub exported_path: String,
    pub exported_sha256: String,
    pub width: u32,
    pub height: u32,
    pub has_burned_redactions: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalFileStatus {
    Intact,
    Missing,
    ModifiedExternally,
}

#[derive(Debug, Clone)]
pub struct LoadedEntry {
    pub id: CaptureId,
    pub payload: Option<EntryPayload>,
    pub base_png: Vec<u8>,
    pub external_status: ExternalFileStatus,
}

pub trait CapturePort {
    fn topology(&mut self) -> Vec<MonitorDescriptor>;
    fn capture_desktop(&mut self) -> Result<DesktopSnapshot, CoreError>;
    fn stitch_crop(
        &mut self,
        snap: &DesktopSnapshot,
        plan: &StitchPlan,
    ) -> Result<Arc<RgbaBuffer>, CoreError>;
}

pub trait ClipboardPort {
    fn write_image(
        &mut self,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<u32, CoreError>;

    fn write_image_if_owner(
        &mut self,
        expected_seq: u32,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
    ) -> Result<Option<u32>, CoreError>;

    fn write_text(&mut self, text: &str) -> Result<u32, CoreError>;
}

pub trait StoragePort {
    fn save_public_png(
        &self,
        dir: &Path,
        filename: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, CoreError>;

    fn save_history_entry(&self, entry: &HistoryWrite) -> Result<(), CoreError>;

    fn load_history_index(&self) -> Result<Vec<HistorySummary>, CoreError>;

    fn load_history_entry(&self, id: CaptureId) -> Result<LoadedEntry, CoreError>;

    fn delete_history_entry(&self, id: CaptureId, delete_public: bool) -> Result<(), CoreError>;
}
