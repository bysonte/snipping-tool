use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::diagnostics::PipelineTimings;
use snip_core::commands::CommandStack;
use snip_core::document::{
    CaptureId, Document, EntryMeta, EntryPayload, RgbaBuffer, ENTRY_SCHEMA_VERSION,
};
use snip_core::geometry::{DpiScale, LogicalRect, StitchPlan, StitchSegment};
use snip_core::path_format::{format_cli_path, next_capture_filename};
use snip_core::ports::{
    CapturePort, ClipboardPort, ClipboardWriteOpts, CoreError, DesktopSnapshot, ExternalFileStatus,
    HistorySummary, HistoryWrite, LoadedEntry, StoragePort,
};
use snip_core::state::{
    transition, CaptureMode, CapturePrivacy, ClipboardMode, StateEvent, StateMachine,
};
use snip_render::export::{
    burn_redactions, decode_png, encode_dibv5, encode_png, generate_thumbnail,
    rasterize_document_warp, resize_max_long_edge,
};
use snip_storage::config::AppConfig;
use snip_storage::history::sha256_hex;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

const MAX_RECENT_ERRORS: usize = 10;

#[derive(Debug, Clone)]
pub struct ActiveCaptureOutcome {
    pub capture_id: CaptureId,
    pub width: u32,
    pub height: u32,
    pub base_image: Arc<RgbaBuffer>,
    pub thumb: RgbaBuffer,
    pub public_path: Option<PathBuf>,
    pub formatted_cli_path: Option<String>,
    pub created_at_rfc3339: String,
    pub status_label: String,
    pub disk_error: Option<String>,
    pub clipboard_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTrigger {
    InitialCapture,
    WindowDeactivated,
    ExplicitCopyImage,
    ExplicitCopyPath,
    ExplicitConfirmPrivate,
    WindowClosing,
}

impl ExportTrigger {
    pub fn is_explicit(self) -> bool {
        matches!(
            self,
            Self::ExplicitCopyImage | Self::ExplicitCopyPath | Self::ExplicitConfirmPrivate
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardWritePolicy {
    Always,
    IfOwner { expected_seq: u32 },
    Never,
}

#[derive(Debug, Clone)]
pub struct PreparedExportJob {
    pub capture_id: CaptureId,
    pub revision_id: u64,
    pub trigger: ExportTrigger,
    pub document: Document,
    pub has_burned_redactions: bool,
    pub was_private_or_redacted: bool,
    pub created_at_rfc3339: String,
    pub target_dir: PathBuf,
    pub target_filename: String,
    pub max_long_edge_px: Option<u32>,
    pub clipboard_opts: ClipboardWriteOpts,
    pub should_write_clipboard: ClipboardWritePolicy,
    pub acquire_ms: f64,
    pub tonemap_ms: f64,
    pub stitch_ms: f64,
}

#[derive(Debug, Clone)]
pub struct HistoryListResult {
    pub entries: Vec<HistorySummary>,
    pub load_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReopenResolution {
    OverwriteExisting,
    ExportAsNewFile,
    ReexportToFallbackDir,
}

pub struct ActiveEditorSession {
    pub document: Document,
    pub commands: CommandStack,
    pub private_deferred: bool,
    pub has_burned_redactions: bool,
    pub public_path: Option<PathBuf>,
    pub created_at_rfc3339: String,
}

pub struct AppCoordinator<C, B, S> {
    pub capture: C,
    pub clipboard: B,
    pub storage: S,
    pub config: AppConfig,
    pub state: StateMachine,
    pub active_capture: Option<ActiveCaptureOutcome>,
    pub active_editor: Option<ActiveEditorSession>,
    recent_errors: VecDeque<String>,
    last_timings: Option<PipelineTimings>,
}

impl<C, B, S> AppCoordinator<C, B, S>
where
    C: CapturePort,
    B: ClipboardPort,
    S: StoragePort,
{
    pub fn new(capture: C, clipboard: B, storage: S, config: AppConfig) -> Self {
        Self {
            capture,
            clipboard,
            storage,
            config,
            state: StateMachine::default(),
            active_capture: None,
            active_editor: None,
            recent_errors: VecDeque::with_capacity(MAX_RECENT_ERRORS),
            last_timings: None,
        }
    }

    pub fn record_timings(&mut self, timings: PipelineTimings) {
        self.last_timings = Some(timings);
    }

    pub fn last_timings(&self) -> Option<&PipelineTimings> {
        self.last_timings.as_ref()
    }

    pub fn recent_errors_slice(&self) -> Vec<String> {
        self.recent_errors.iter().cloned().collect()
    }

    pub fn push_error(&mut self, err: impl Into<String>) {
        if self.recent_errors.len() >= MAX_RECENT_ERRORS {
            self.recent_errors.pop_front();
        }
        self.recent_errors.push_back(err.into());
    }

    pub fn dispatch(&mut self, event: StateEvent) {
        let (next, _) = transition(&self.state, event);
        self.state = next;
    }

    pub fn acquire_desktop_snapshot(
        &mut self,
        mode: CaptureMode,
    ) -> Result<DesktopSnapshot, CoreError> {
        self.acquire_desktop_snapshot_with_privacy(mode, CapturePrivacy::Standard)
    }

    pub fn acquire_desktop_snapshot_with_privacy(
        &mut self,
        mode: CaptureMode,
        privacy: CapturePrivacy,
    ) -> Result<DesktopSnapshot, CoreError> {
        self.dispatch(StateEvent::HotkeyPressed { mode, privacy });
        match self.capture.capture_desktop() {
            Ok(snap) => {
                self.dispatch(StateEvent::CaptureReady);
                Ok(snap)
            }
            Err(err) => {
                self.push_error(format!("capture_desktop failed: {err}"));
                self.dispatch(StateEvent::CaptureFailed);
                Err(err)
            }
        }
    }

    pub fn cancel_overlay(&mut self) {
        self.dispatch(StateEvent::CancelRequested);
    }

    pub fn dismiss_floating_card(&mut self) {
        self.dispatch(StateEvent::FloatingCardDismissed);
    }

    pub fn finalize_rect_selection(
        &mut self,
        snap: &DesktopSnapshot,
        selection_dip: LogicalRect,
        ref_dpi: DpiScale,
    ) -> Result<ActiveCaptureOutcome, CoreError> {
        let plan = snip_core::geometry::plan_stitch(selection_dip, ref_dpi, &snap.monitors)
            .ok_or_else(|| CoreError::InvalidPath("empty selection rectangle".into()))?;
        self.finalize_stitch_plan(snap, &plan)
    }

    pub fn start_private_deferred_selection(
        &mut self,
        snap: &DesktopSnapshot,
        selection_dip: LogicalRect,
        ref_dpi: DpiScale,
    ) -> Result<(), CoreError> {
        let plan = snip_core::geometry::plan_stitch(selection_dip, ref_dpi, &snap.monitors)
            .ok_or_else(|| CoreError::InvalidPath("empty selection rectangle".into()))?;
        let base_buf = self.capture.stitch_crop(snap, &plan)?;
        let capture_id = CaptureId::new_v7();
        self.dispatch(StateEvent::SelectionConfirmed {
            capture_id,
            force_private_deferred: true,
        });

        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let created_at_rfc3339 = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());

        self.active_editor = Some(ActiveEditorSession {
            document: Document::new(capture_id, base_buf),
            commands: CommandStack::new(),
            private_deferred: true,
            has_burned_redactions: false,
            public_path: None,
            created_at_rfc3339,
        });
        Ok(())
    }

    pub fn open_editor_for_active_capture(&mut self) -> Result<(), CoreError> {
        let cap = self
            .active_capture
            .as_ref()
            .ok_or_else(|| CoreError::InvalidPath("no active capture to annotate".into()))?
            .clone();
        self.dispatch(StateEvent::OpenEditor {
            capture_id: cap.capture_id,
        });
        self.active_editor = Some(ActiveEditorSession {
            document: Document::new(cap.capture_id, cap.base_image),
            commands: CommandStack::new(),
            private_deferred: false,
            has_burned_redactions: false,
            public_path: cap.public_path,
            created_at_rfc3339: cap.created_at_rfc3339,
        });
        Ok(())
    }

    pub fn start_private_deferred_from_buffer(&mut self, base_buf: Arc<RgbaBuffer>) -> CaptureId {
        let capture_id = CaptureId::new_v7();
        self.dispatch(StateEvent::SelectionConfirmed {
            capture_id,
            force_private_deferred: true,
        });

        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let created_at_rfc3339 = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());

        self.active_editor = Some(ActiveEditorSession {
            document: Document::new(capture_id, base_buf),
            commands: CommandStack::new(),
            private_deferred: true,
            has_burned_redactions: false,
            public_path: None,
            created_at_rfc3339,
        });
        capture_id
    }

    pub fn prepare_initial_capture_export_job(
        &mut self,
        capture_id: CaptureId,
        base_buf: Arc<RgbaBuffer>,
        acquire_ms: f64,
        tonemap_ms: f64,
        stitch_ms: f64,
    ) -> PreparedExportJob {
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let created_at_rfc3339 = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());
        let target_filename =
            next_capture_filename(now, |name| self.config.output_dir.join(name).exists());

        PreparedExportJob {
            capture_id,
            revision_id: 0,
            trigger: ExportTrigger::InitialCapture,
            document: Document::new(capture_id, base_buf),
            has_burned_redactions: false,
            was_private_or_redacted: false,
            created_at_rfc3339,
            target_dir: self.config.output_dir.clone(),
            target_filename,
            max_long_edge_px: self.config.export.max_long_edge_px,
            clipboard_opts: ClipboardWriteOpts::default(),
            should_write_clipboard: ClipboardWritePolicy::Always,
            acquire_ms,
            tonemap_ms,
            stitch_ms,
        }
    }

    pub fn prepare_editor_export_job(
        &mut self,
        trigger: ExportTrigger,
        revision_id: u64,
    ) -> Option<PreparedExportJob> {
        let session = self.active_editor.as_mut()?;

        if session.private_deferred && !trigger.is_explicit() {
            return None;
        }
        if session.document.has_pending_redactions() && !trigger.is_explicit() {
            return None;
        }
        if !trigger.is_explicit() && !session.commands.is_dirty() && session.public_path.is_some() {
            return None;
        }

        let was_private_or_redacted = session.private_deferred
            || session.has_burned_redactions
            || session.document.has_pending_redactions();

        if !session.document.redactions.is_empty() {
            let burned =
                burn_redactions(&session.document.base_image, &session.document.redactions);
            session.document.base_image = Arc::new(burned);
            session.document.redactions.clear();
            session.commands.clear_redaction_history_on_burn();
            session.has_burned_redactions = true;
        }
        session.private_deferred = false;

        let capture_id = session.document.capture_id;
        let has_burned_redactions = session.has_burned_redactions;
        let document = session.document.clone();
        let created_at_rfc3339 = session.created_at_rfc3339.clone();
        let existing_public_path = session.public_path.clone();
        session.commands.mark_saved();

        let (target_dir, target_filename) =
            self.resolve_target_dir_and_name(existing_public_path.as_ref());

        let clipboard_opts = ClipboardWriteOpts {
            exclude_from_history: trigger == ExportTrigger::WindowDeactivated
                || was_private_or_redacted,
            exclude_from_cloud: trigger == ExportTrigger::WindowDeactivated
                || was_private_or_redacted,
        };

        let should_write_clipboard = if matches!(
            trigger,
            ExportTrigger::ExplicitCopyImage | ExportTrigger::ExplicitConfirmPrivate
        ) {
            ClipboardWritePolicy::Always
        } else if matches!(
            trigger,
            ExportTrigger::WindowDeactivated | ExportTrigger::WindowClosing
        ) && self.state.clipboard_mode == ClipboardMode::Image
        {
            ClipboardWritePolicy::IfOwner {
                expected_seq: self.state.last_clipboard_seq,
            }
        } else {
            ClipboardWritePolicy::Never
        };

        Some(PreparedExportJob {
            capture_id,
            revision_id,
            trigger,
            document,
            has_burned_redactions,
            was_private_or_redacted,
            created_at_rfc3339,
            target_dir,
            target_filename,
            max_long_edge_px: self.config.export.max_long_edge_px,
            clipboard_opts,
            should_write_clipboard,
            acquire_ms: 0.0,
            tonemap_ms: 0.0,
            stitch_ms: 0.0,
        })
    }

    fn resolve_target_dir_and_name(
        &self,
        existing_public_path: Option<&PathBuf>,
    ) -> (PathBuf, String) {
        match existing_public_path {
            Some(prev) => {
                let dir = prev
                    .parent()
                    .filter(|p| p.exists())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.config.output_dir.clone());
                let name = prev
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        let now = OffsetDateTime::now_local()
                            .unwrap_or_else(|_| OffsetDateTime::now_utc());
                        next_capture_filename(now, |n| self.config.output_dir.join(n).exists())
                    });
                (dir, name)
            }
            None => {
                let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
                let name = next_capture_filename(now, |n| self.config.output_dir.join(n).exists());
                (self.config.output_dir.clone(), name)
            }
        }
    }

    pub fn build_fullscreen_stitch_plan(snap: &DesktopSnapshot) -> Result<StitchPlan, CoreError> {
        let primary = snap
            .monitors
            .first()
            .ok_or_else(|| CoreError::CaptureUnsupported("no monitors in snapshot".into()))?;
        if snap.monitors.len() == 1 {
            let mut rect = primary.rect_px;
            rect.left = 0;
            rect.top = 0;
            rect.right = primary.rect_px.width();
            rect.bottom = primary.rect_px.height();
            Ok(StitchPlan {
                target_width_px: rect.width() as u32,
                target_height_px: rect.height() as u32,
                ref_dpi: primary.dpi_scale(),
                segments: vec![StitchSegment {
                    monitor_id: primary.id,
                    src_rect_local_px: rect,
                    dst_rect_px: rect,
                    src_dpi: primary.dpi_scale(),
                    needs_resample: false,
                }],
            })
        } else {
            let layout = snip_core::geometry::build_logical_layout(&snap.monitors);
            let left = layout
                .iter()
                .map(|l| l.logical_rect_dip.left)
                .fold(f32::INFINITY, f32::min);
            let top = layout
                .iter()
                .map(|l| l.logical_rect_dip.top)
                .fold(f32::INFINITY, f32::min);
            let right = layout
                .iter()
                .map(|l| l.logical_rect_dip.right)
                .fold(f32::NEG_INFINITY, f32::max);
            let bottom = layout
                .iter()
                .map(|l| l.logical_rect_dip.bottom)
                .fold(f32::NEG_INFINITY, f32::max);
            let full_dip = LogicalRect {
                left,
                top,
                right,
                bottom,
            };
            snip_core::geometry::plan_stitch(full_dip, primary.dpi_scale(), &snap.monitors)
                .ok_or_else(|| {
                    CoreError::CaptureUnsupported("failed fullscreen stitch plan".into())
                })
        }
    }

    pub fn finalize_fullscreen(
        &mut self,
        snap: &DesktopSnapshot,
    ) -> Result<ActiveCaptureOutcome, CoreError> {
        let plan = Self::build_fullscreen_stitch_plan(snap)?;
        self.finalize_stitch_plan(snap, &plan)
    }

    pub fn finalize_stitch_plan(
        &mut self,
        snap: &DesktopSnapshot,
        plan: &StitchPlan,
    ) -> Result<ActiveCaptureOutcome, CoreError> {
        let capture_id = CaptureId::new_v7();
        let span = tracing::info_span!("capture_pipeline", capture_id = %capture_id.0);
        let _entered = span.enter();

        self.dispatch(StateEvent::SelectionConfirmed {
            capture_id,
            force_private_deferred: false,
        });

        let acquire_ms: f64 = snap.frames.iter().map(|f| f.acquire_ms).sum();
        let tonemap_ms: f64 = snap.frames.iter().map(|f| f.tonemap_ms).sum();

        let t_stitch = Instant::now();
        let base_buf: Arc<RgbaBuffer> = self.capture.stitch_crop(snap, plan)?;
        let stitch_ms = t_stitch.elapsed().as_secs_f64() * 1000.0;

        let t_encode = Instant::now();
        let public_buf =
            resize_max_long_edge(None, &base_buf, self.config.export.max_long_edge_px)?;

        let base_png = encode_png(&base_buf)?;
        let public_png =
            if public_buf.width == base_buf.width && public_buf.height == base_buf.height {
                base_png.clone()
            } else {
                encode_png(&public_buf)?
            };
        let dibv5 = encode_dibv5(&public_buf);
        let thumb = generate_thumbnail(None, &base_buf)?;
        let thumb_png = encode_png(&thumb)?;
        let encode_ms = t_encode.elapsed().as_secs_f64() * 1000.0;

        // 1. Publish image to Win32 clipboard first; disk failure must never block clipboard
        let t_cb = Instant::now();
        let mut clipboard_error = None;
        match self
            .clipboard
            .write_image(&public_png, &dibv5, ClipboardWriteOpts::default())
        {
            Ok(seq) => {
                self.dispatch(StateEvent::ClipboardImageUpdated { seq });
            }
            Err(err) => {
                let msg = format!("portapapeles: {err}");
                self.push_error(msg.clone());
                clipboard_error = Some(msg);
            }
        }
        let clipboard_ms = t_cb.elapsed().as_secs_f64() * 1000.0;

        // 2. Atomic write to output_dir and history
        let t_disk = Instant::now();
        let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let created_at_rfc3339 = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());
        let filename =
            next_capture_filename(now, |name| self.config.output_dir.join(name).exists());
        let mut public_path = None;
        let mut formatted_cli_path = None;
        let mut disk_error = None;

        match self
            .storage
            .save_public_png(&self.config.output_dir, &filename, &public_png)
        {
            Ok(saved_path) => {
                formatted_cli_path = format_cli_path(&saved_path, self.config.cli_path_format).ok();
                let entry = HistoryWrite {
                    payload: EntryPayload {
                        schema_version: ENTRY_SCHEMA_VERSION,
                        meta: EntryMeta {
                            id: capture_id,
                            created_at_rfc3339: created_at_rfc3339.clone(),
                            exported_path: saved_path.to_string_lossy().into_owned(),
                            exported_sha256: sha256_hex(&public_png),
                            width: base_buf.width,
                            height: base_buf.height,
                            has_burned_redactions: false,
                        },
                        crop_rect: None,
                        annotations: Vec::new(),
                    },
                    sanitized_base_png: base_png,
                    thumb_png,
                };
                if let Err(err) = self.storage.save_history_entry(&entry) {
                    let msg = format!("historial: {err}");
                    self.push_error(msg);
                }
                public_path = Some(saved_path);
            }
            Err(err) => {
                let msg = format!("error al guardar en carpeta: {err}");
                self.push_error(msg.clone());
                disk_error = Some(msg);
            }
        }
        let disk_ms = t_disk.elapsed().as_secs_f64() * 1000.0;

        tracing::info!(
            acquire_ms = format_args!("{acquire_ms:.2}"),
            tonemap_ms = format_args!("{tonemap_ms:.2}"),
            stitch_ms = format_args!("{stitch_ms:.2}"),
            encode_ms = format_args!("{encode_ms:.2}"),
            clipboard_ms = format_args!("{clipboard_ms:.2}"),
            disk_ms = format_args!("{disk_ms:.2}"),
            "capture pipeline completed"
        );
        self.record_timings(PipelineTimings {
            capture_id: Some(capture_id.0.to_string()),
            acquire_ms,
            tonemap_ms,
            stitch_ms,
            encode_ms,
            disk_ms,
            clipboard_ms,
            gpu_backend: "sync".to_string(),
        });

        let status_label = match (&clipboard_error, &disk_error) {
            (None, None) => "Imagen copiada".to_string(),
            (None, Some(_)) => "Copiada (error en carpeta)".to_string(),
            (Some(_), None) => "Guardada (portapapeles ocupado)".to_string(),
            (Some(_), Some(_)) => "Error de copia y guardado".to_string(),
        };

        let outcome = ActiveCaptureOutcome {
            capture_id,
            width: public_buf.width,
            height: public_buf.height,
            base_image: base_buf,
            thumb,
            public_path,
            formatted_cli_path,
            created_at_rfc3339,
            status_label,
            disk_error,
            clipboard_error,
        };
        self.active_capture = Some(outcome.clone());
        Ok(outcome)
    }

    /// Publishes active editor document at session boundaries or explicit user actions.
    /// Returns `Ok(true)` if export ran, or `Ok(false)` if paused by privacy/redaction/clean rules.
    pub fn publish_editor_session(&mut self, trigger: ExportTrigger) -> Result<bool, CoreError> {
        let Some(session) = self.active_editor.as_mut() else {
            return Ok(false);
        };

        // Security invariant 1: PrivateDeferred never auto-publishes before explicit confirmation
        if session.private_deferred && !trigger.is_explicit() {
            return Ok(false);
        }

        // Security invariant 2: Pending unburned redactions pause background auto-export
        if session.document.has_pending_redactions() && !trigger.is_explicit() {
            return Ok(false);
        }

        if !trigger.is_explicit() && !session.commands.is_dirty() && session.public_path.is_some() {
            return Ok(false);
        }

        let was_private_or_redacted = session.private_deferred
            || session.has_burned_redactions
            || session.document.has_pending_redactions();

        if !session.document.redactions.is_empty() {
            let burned =
                burn_redactions(&session.document.base_image, &session.document.redactions);
            session.document.base_image = Arc::new(burned);
            session.document.redactions.clear();
            session.commands.clear_redaction_history_on_burn();
            session.has_burned_redactions = true;
        }
        session.private_deferred = false;

        let capture_id = session.document.capture_id;
        let span = tracing::info_span!("capture_pipeline", capture_id = %capture_id.0);
        let _entered = span.enter();

        let t_encode = Instant::now();
        let composed = rasterize_document_warp(&session.document)?;
        let public_buf =
            resize_max_long_edge(None, &composed, self.config.export.max_long_edge_px)?;

        let public_png = encode_png(&public_buf)?;
        let dibv5 = encode_dibv5(&public_buf);
        let base_png = encode_png(&session.document.base_image)?;
        let thumb = generate_thumbnail(None, &session.document.base_image)?;
        let thumb_png = encode_png(&thumb)?;
        let encode_ms = t_encode.elapsed().as_secs_f64() * 1000.0;

        let has_burned_redactions = session.has_burned_redactions;
        let crop_rect = session.document.crop_rect;
        let annotations = session.document.annotations.clone();
        let base_w = session.document.base_image.width;
        let base_h = session.document.base_image.height;
        let existing_public_path = session.public_path.clone();
        let created_at_rfc3339 = session.created_at_rfc3339.clone();

        // Update clipboard unless user switched clipboard_mode to Path on passive boundaries
        let clipboard_opts = ClipboardWriteOpts {
            exclude_from_history: trigger == ExportTrigger::WindowDeactivated
                || was_private_or_redacted,
            exclude_from_cloud: trigger == ExportTrigger::WindowDeactivated
                || was_private_or_redacted,
        };

        let t_cb = Instant::now();
        if matches!(
            trigger,
            ExportTrigger::ExplicitCopyImage | ExportTrigger::ExplicitConfirmPrivate
        ) {
            match self
                .clipboard
                .write_image(&public_png, &dibv5, clipboard_opts)
            {
                Ok(seq) => self.dispatch(StateEvent::ClipboardImageUpdated { seq }),
                Err(err) => {
                    self.push_error(format!("editor clipboard: {err}"));
                }
            }
        } else if matches!(
            trigger,
            ExportTrigger::WindowDeactivated | ExportTrigger::WindowClosing
        ) && self.state.clipboard_mode == ClipboardMode::Image
        {
            match self.clipboard.write_image_if_owner(
                self.state.last_clipboard_seq,
                &public_png,
                &dibv5,
                clipboard_opts,
            ) {
                Ok(Some(seq)) => self.dispatch(StateEvent::ClipboardImageUpdated { seq }),
                Ok(None) => {}
                Err(err) => {
                    self.push_error(format!("editor passive clipboard: {err}"));
                }
            }
        }
        let clipboard_ms = t_cb.elapsed().as_secs_f64() * 1000.0;

        // Persist updated PNG + sanitized history entry
        let t_disk = Instant::now();
        let (target_dir, target_name) =
            self.resolve_target_dir_and_name(existing_public_path.as_ref());

        let mut saved_public_path = None;
        match self
            .storage
            .save_public_png(&target_dir, &target_name, &public_png)
        {
            Ok(saved_path) => {
                let entry = HistoryWrite {
                    payload: EntryPayload {
                        schema_version: ENTRY_SCHEMA_VERSION,
                        meta: EntryMeta {
                            id: capture_id,
                            created_at_rfc3339: created_at_rfc3339.clone(),
                            exported_path: saved_path.to_string_lossy().into_owned(),
                            exported_sha256: sha256_hex(&public_png),
                            width: base_w,
                            height: base_h,
                            has_burned_redactions,
                        },
                        crop_rect,
                        annotations,
                    },
                    sanitized_base_png: base_png,
                    thumb_png,
                };
                if let Err(err) = self.storage.save_history_entry(&entry) {
                    self.push_error(format!("editor history save: {err}"));
                }
                saved_public_path = Some(saved_path);
            }
            Err(err) => {
                self.push_error(format!("editor save_public_png: {err}"));
            }
        }
        let disk_ms = t_disk.elapsed().as_secs_f64() * 1000.0;

        tracing::info!(
            encode_ms = format_args!("{encode_ms:.2}"),
            clipboard_ms = format_args!("{clipboard_ms:.2}"),
            disk_ms = format_args!("{disk_ms:.2}"),
            "editor export pipeline completed"
        );
        self.record_timings(PipelineTimings {
            capture_id: Some(capture_id.0.to_string()),
            acquire_ms: 0.0,
            tonemap_ms: 0.0,
            stitch_ms: 0.0,
            encode_ms,
            disk_ms,
            clipboard_ms,
            gpu_backend: "sync-warp".to_string(),
        });

        if let Some(ref mut sess) = self.active_editor {
            if let Some(ref p) = saved_public_path {
                sess.public_path = Some(p.clone());
            }
            sess.commands.mark_saved();
        }
        if let Some(ref p) = saved_public_path {
            if let Some(ref mut cap) = self.active_capture {
                if cap.capture_id == capture_id {
                    cap.public_path = Some(p.clone());
                    cap.width = public_buf.width;
                    cap.height = public_buf.height;
                    cap.thumb = thumb;
                }
            }
        }

        if trigger == ExportTrigger::ExplicitConfirmPrivate {
            self.dispatch(StateEvent::ConfirmPrivateExport);
        }

        Ok(true)
    }

    pub fn copy_editor_path(&mut self) -> Result<String, CoreError> {
        let _ = self.publish_editor_session(ExportTrigger::ExplicitCopyPath)?;
        self.copy_existing_editor_path()
    }

    pub fn copy_existing_editor_path(&mut self) -> Result<String, CoreError> {
        let path = self
            .active_editor
            .as_ref()
            .and_then(|s| s.public_path.as_ref())
            .ok_or_else(|| {
                CoreError::InvalidPath("no se pudo guardar archivo para copiar su ruta".into())
            })?
            .clone();
        let formatted = format_cli_path(&path, self.config.cli_path_format)?;
        let seq = self.clipboard.write_text(&formatted)?;
        self.dispatch(StateEvent::ClipboardPathCopied { seq });
        Ok(formatted)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_async_clipboard_ready(
        &mut self,
        capture_id: CaptureId,
        trigger: ExportTrigger,
        png: &[u8],
        dibv5: &[u8],
        opts: ClipboardWriteOpts,
        policy: ClipboardWritePolicy,
        width: u32,
        height: u32,
        thumb: RgbaBuffer,
        base_image: Arc<RgbaBuffer>,
        created_at_rfc3339: String,
    ) -> (Option<String>, f64) {
        let t_cb = Instant::now();
        let mut clipboard_error = None;
        match policy {
            ClipboardWritePolicy::Always => match self.clipboard.write_image(png, dibv5, opts) {
                Ok(seq) => self.dispatch(StateEvent::ClipboardImageUpdated { seq }),
                Err(err) => {
                    let msg = format!("portapapeles: {err}");
                    self.push_error(msg.clone());
                    clipboard_error = Some(msg);
                }
            },
            ClipboardWritePolicy::IfOwner { expected_seq } => {
                match self
                    .clipboard
                    .write_image_if_owner(expected_seq, png, dibv5, opts)
                {
                    Ok(Some(seq)) => self.dispatch(StateEvent::ClipboardImageUpdated { seq }),
                    Ok(None) => {}
                    Err(err) => {
                        let msg = format!("portapapeles: {err}");
                        self.push_error(msg.clone());
                        clipboard_error = Some(msg);
                    }
                }
            }
            ClipboardWritePolicy::Never => {}
        }
        let clipboard_ms = t_cb.elapsed().as_secs_f64() * 1000.0;

        if trigger == ExportTrigger::InitialCapture {
            let status_label = if clipboard_error.is_none() {
                "Imagen copiada".to_string()
            } else {
                "Guardando (portapapeles ocupado)".to_string()
            };
            self.active_capture = Some(ActiveCaptureOutcome {
                capture_id,
                width,
                height,
                base_image,
                thumb,
                public_path: None,
                formatted_cli_path: None,
                created_at_rfc3339,
                status_label,
                disk_error: None,
                clipboard_error: clipboard_error.clone(),
            });
        }

        (clipboard_error, clipboard_ms)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_async_persisted(
        &mut self,
        capture_id: CaptureId,
        trigger: ExportTrigger,
        width: u32,
        height: u32,
        base_image: Arc<RgbaBuffer>,
        thumb: RgbaBuffer,
        public_path: Option<PathBuf>,
        disk_error: Option<String>,
        history_error: Option<String>,
        created_at_rfc3339: String,
        timings: PipelineTimings,
    ) -> Option<ActiveCaptureOutcome> {
        if let Some(ref err) = disk_error {
            self.push_error(err.clone());
        }
        if let Some(err) = history_error {
            self.push_error(err);
        }

        let formatted_cli_path = public_path
            .as_ref()
            .and_then(|p| format_cli_path(p, self.config.cli_path_format).ok());

        if let Some(ref mut sess) = self.active_editor {
            if sess.document.capture_id == capture_id {
                if let Some(ref p) = public_path {
                    sess.public_path = Some(p.clone());
                }
            }
        }

        self.record_timings(timings);

        if let Some(ref mut cap) = self.active_capture {
            if cap.capture_id == capture_id {
                if let Some(ref p) = public_path {
                    cap.public_path = Some(p.clone());
                }
                if formatted_cli_path.is_some() {
                    cap.formatted_cli_path = formatted_cli_path;
                }
                cap.disk_error = disk_error.clone();
                cap.width = width;
                cap.height = height;
                cap.thumb = thumb;
                cap.status_label = match (&cap.clipboard_error, &cap.disk_error) {
                    (None, None) => "Imagen copiada".to_string(),
                    (None, Some(_)) => "Copiada (error en carpeta)".to_string(),
                    (Some(_), None) => "Guardada (portapapeles ocupado)".to_string(),
                    (Some(_), Some(_)) => "Error de copia y guardado".to_string(),
                };
                return Some(cap.clone());
            }
        } else if trigger == ExportTrigger::InitialCapture {
            let status_label = if disk_error.is_none() {
                "Guardada".to_string()
            } else {
                "Error al guardar".to_string()
            };
            let outcome = ActiveCaptureOutcome {
                capture_id,
                width,
                height,
                base_image,
                thumb,
                public_path,
                formatted_cli_path,
                created_at_rfc3339,
                status_label,
                disk_error,
                clipboard_error: None,
            };
            self.active_capture = Some(outcome.clone());
            return Some(outcome);
        }

        None
    }

    pub fn close_editor_session(&mut self) -> Result<(), CoreError> {
        let is_private_deferred = self
            .active_editor
            .as_ref()
            .is_some_and(|s| s.private_deferred);
        if !is_private_deferred {
            let _ = self.publish_editor_session(ExportTrigger::WindowClosing);
        }
        self.active_editor = None;
        self.dispatch(StateEvent::EditorClosed);
        Ok(())
    }

    pub fn discard_private_editor_session(&mut self) {
        self.active_editor = None;
        self.dispatch(StateEvent::CancelRequested);
    }

    pub fn copy_active_path(&mut self) -> Result<String, CoreError> {
        let path = self
            .active_capture
            .as_ref()
            .and_then(|c| c.public_path.as_ref())
            .ok_or_else(|| CoreError::InvalidPath("la captura no tiene archivo en disco".into()))?
            .clone();

        let formatted = format_cli_path(&path, self.config.cli_path_format)?;
        let seq = self.clipboard.write_text(&formatted)?;
        self.dispatch(StateEvent::ClipboardPathCopied { seq });
        if let Some(ref mut cap) = self.active_capture {
            cap.formatted_cli_path = Some(formatted.clone());
            cap.status_label = "Ruta copiada".to_string();
        }
        Ok(formatted)
    }

    pub fn delete_active_capture(&mut self) -> Result<(), CoreError> {
        if let Some(cap) = self.active_capture.take() {
            self.storage.delete_history_entry(cap.capture_id, true)?;
        }
        self.dismiss_floating_card();
        Ok(())
    }

    pub fn clipboard_mode(&self) -> ClipboardMode {
        self.state.clipboard_mode
    }

    pub fn list_history(&mut self) -> Result<HistoryListResult, CoreError> {
        let t0 = Instant::now();
        let entries = self.storage.load_history_index()?;
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        tracing::info!(
            history_load_ms = format_args!("{load_ms:.2}"),
            count = entries.len(),
            "history index loaded"
        );
        Ok(HistoryListResult { entries, load_ms })
    }

    pub fn inspect_history_entry(&self, id: CaptureId) -> Result<LoadedEntry, CoreError> {
        self.storage.load_history_entry(id)
    }

    pub fn open_history_entry_in_editor(
        &mut self,
        id: CaptureId,
        resolution: ReopenResolution,
    ) -> Result<ExternalFileStatus, CoreError> {
        let (doc, has_burned_redactions, existing_path, created_at_rfc3339, external_status) =
            self.reconstruct_history_document(id)?;

        let public_path = match resolution {
            ReopenResolution::ExportAsNewFile => None,
            ReopenResolution::OverwriteExisting | ReopenResolution::ReexportToFallbackDir => {
                existing_path.filter(|p| p.parent().is_some_and(|dir| dir.exists()))
            }
        };

        self.dispatch(StateEvent::OpenFromHistory { capture_id: id });
        self.active_editor = Some(ActiveEditorSession {
            document: doc,
            commands: CommandStack::new(),
            private_deferred: false,
            has_burned_redactions,
            public_path,
            created_at_rfc3339,
        });
        Ok(external_status)
    }

    pub fn reexport_history_entry(&mut self, id: CaptureId) -> Result<PathBuf, CoreError> {
        let (doc, has_burned_redactions, existing_path, created_at_rfc3339, _) =
            self.reconstruct_history_document(id)?;

        let composed = rasterize_document_warp(&doc)?;
        let public_buf =
            resize_max_long_edge(None, &composed, self.config.export.max_long_edge_px)?;
        let public_png = encode_png(&public_buf)?;
        let base_png = encode_png(&doc.base_image)?;
        let thumb = generate_thumbnail(None, &doc.base_image)?;
        let thumb_png = encode_png(&thumb)?;

        let (target_dir, target_name) = self.resolve_target_dir_and_name(existing_path.as_ref());

        let saved_path = self
            .storage
            .save_public_png(&target_dir, &target_name, &public_png)?;
        let entry = HistoryWrite {
            payload: EntryPayload {
                schema_version: ENTRY_SCHEMA_VERSION,
                meta: EntryMeta {
                    id,
                    created_at_rfc3339,
                    exported_path: saved_path.to_string_lossy().into_owned(),
                    exported_sha256: sha256_hex(&public_png),
                    width: doc.base_image.width,
                    height: doc.base_image.height,
                    has_burned_redactions,
                },
                crop_rect: doc.crop_rect,
                annotations: doc.annotations,
            },
            sanitized_base_png: base_png,
            thumb_png,
        };
        if let Err(err) = self.storage.save_history_entry(&entry) {
            self.push_error(format!("history re-export save: {err}"));
        }
        Ok(saved_path)
    }

    pub fn copy_history_entry_image(&mut self, id: CaptureId) -> Result<(), CoreError> {
        let (doc, has_burned_redactions, _, _, _) = self.reconstruct_history_document(id)?;
        let composed = rasterize_document_warp(&doc)?;
        let public_buf =
            resize_max_long_edge(None, &composed, self.config.export.max_long_edge_px)?;
        let public_png = encode_png(&public_buf)?;
        let dibv5 = encode_dibv5(&public_buf);
        let opts = ClipboardWriteOpts {
            exclude_from_history: has_burned_redactions,
            exclude_from_cloud: has_burned_redactions,
        };
        let seq = self.clipboard.write_image(&public_png, &dibv5, opts)?;
        self.dispatch(StateEvent::ClipboardImageUpdated { seq });
        Ok(())
    }

    pub fn ensure_history_file_for_drag(&mut self, id: CaptureId) -> Result<PathBuf, CoreError> {
        let loaded = self.storage.load_history_entry(id)?;
        if loaded.external_status != ExternalFileStatus::Missing {
            if let Some(ref payload) = loaded.payload {
                let p = PathBuf::from(&payload.meta.exported_path);
                if p.exists() {
                    return Ok(p);
                }
            }
        }
        self.reexport_history_entry(id)
    }

    pub fn copy_history_entry_path(&mut self, id: CaptureId) -> Result<String, CoreError> {
        let path = self.ensure_history_file_for_drag(id)?;
        let formatted = format_cli_path(&path, self.config.cli_path_format)?;
        let seq = self.clipboard.write_text(&formatted)?;
        self.dispatch(StateEvent::ClipboardPathCopied { seq });
        Ok(formatted)
    }

    pub fn delete_history_entry(
        &mut self,
        id: CaptureId,
        delete_public: bool,
    ) -> Result<(), CoreError> {
        self.storage.delete_history_entry(id, delete_public)?;
        if self
            .active_capture
            .as_ref()
            .is_some_and(|c| c.capture_id == id)
        {
            self.active_capture = None;
        }
        Ok(())
    }

    fn reconstruct_history_document(
        &self,
        id: CaptureId,
    ) -> Result<(Document, bool, Option<PathBuf>, String, ExternalFileStatus), CoreError> {
        let loaded = self.storage.load_history_entry(id)?;
        let base_buf = Arc::new(decode_png(&loaded.base_png)?);
        let fallback_ts = OffsetDateTime::now_local()
            .unwrap_or_else(|_| OffsetDateTime::now_utc())
            .format(&Rfc3339)
            .unwrap_or_else(|_| "1970-01-01T00:00:00Z".into());

        match loaded.payload {
            Some(payload) => {
                let mut doc = Document::new(id, base_buf);
                doc.crop_rect = payload.crop_rect;
                doc.annotations = payload.annotations;
                let existing_path = if payload.meta.exported_path.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(&payload.meta.exported_path))
                };
                Ok((
                    doc,
                    payload.meta.has_burned_redactions,
                    existing_path,
                    payload.meta.created_at_rfc3339,
                    loaded.external_status,
                ))
            }
            None => Ok((
                Document::new(id, base_buf),
                false,
                None,
                fallback_ts,
                loaded.external_status,
            )),
        }
    }
}
