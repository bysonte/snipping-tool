use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use snip_core::document::{CaptureId, EntryMeta, EntryPayload, RgbaBuffer, ENTRY_SCHEMA_VERSION};
use snip_core::geometry::StitchPlan;
use snip_core::ports::{
    CapturePort, ClipboardWriteOpts, CoreError, DesktopSnapshot, HistoryWrite, StoragePort,
};
use snip_core::state::{CaptureMode, CapturePrivacy};
use snip_platform_win::capture_dxgi::DxgiCaptureService;
use snip_platform_win::window_enum::{enumerate_capturable_windows, CapturableWindow};
use snip_render::export::{encode_dibv5, encode_png, OffscreenRenderer};
use snip_storage::history::sha256_hex;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::coordinator::{ClipboardWritePolicy, ExportTrigger, PreparedExportJob};
use crate::diagnostics::trim_process_working_set;

struct ComMtaGuard {
    initialized: bool,
}

impl ComMtaGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn post_wake(host_hwnd_raw: isize, msg: u32) {
    if host_hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(host_hwnd_raw as *mut c_void),
                msg,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[derive(Debug, Clone)]
pub enum StitchPurpose {
    StandardInitial {
        capture_id: CaptureId,
        acquire_ms: f64,
        tonemap_ms: f64,
    },
    PrivateDeferred,
}

pub enum CaptureCommand {
    AcquireDesktop {
        req_id: u64,
        mode: CaptureMode,
        privacy: CapturePrivacy,
        enumerate_windows: bool,
    },
    StitchCrop {
        req_id: u64,
        snapshot: DesktopSnapshot,
        plan: StitchPlan,
        purpose: StitchPurpose,
    },
    InvalidateTopology,
    EvictGpuNow,
    Shutdown,
}

pub enum CaptureResponse {
    DesktopReady {
        req_id: u64,
        mode: CaptureMode,
        privacy: CapturePrivacy,
        snapshot: DesktopSnapshot,
        windows: Vec<CapturableWindow>,
        acquire_ms: f64,
        tonemap_ms: f64,
    },
    DesktopFailed {
        req_id: u64,
        error: CoreError,
    },
    StitchReady {
        req_id: u64,
        purpose: StitchPurpose,
        base_image: Arc<RgbaBuffer>,
        stitch_ms: f64,
    },
    StitchFailed {
        req_id: u64,
        purpose: StitchPurpose,
        error: CoreError,
    },
}

pub struct CaptureWorker {
    cmd_tx: Sender<CaptureCommand>,
    resp_rx: Receiver<CaptureResponse>,
    handle: Option<JoinHandle<()>>,
}

impl CaptureWorker {
    pub fn spawn(host_hwnd_raw: isize, wake_msg: u32, gpu_ttl: Duration) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<CaptureCommand>();
        let (resp_tx, resp_rx) = mpsc::channel::<CaptureResponse>();

        let handle = thread::Builder::new()
            .name("capture-worker".to_string())
            .spawn(move || {
                let _com = ComMtaGuard::init();
                let mut service = DxgiCaptureService::new();
                let mut last_gpu_use: Option<Instant> = None;

                loop {
                    let cmd = if service.is_gpu_active() {
                        let remaining = last_gpu_use
                            .map(|ts| gpu_ttl.saturating_sub(ts.elapsed()))
                            .unwrap_or(gpu_ttl);
                        if remaining.is_zero() {
                            service.teardown();
                            trim_process_working_set();
                            last_gpu_use = None;
                            tracing::info!("capture worker GPU evicted after idle TTL");
                            continue;
                        }
                        match cmd_rx.recv_timeout(remaining) {
                            Ok(c) => c,
                            Err(RecvTimeoutError::Timeout) => {
                                service.teardown();
                                trim_process_working_set();
                                last_gpu_use = None;
                                tracing::info!("capture worker GPU evicted after idle TTL");
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match cmd_rx.recv() {
                            Ok(c) => c,
                            Err(_) => break,
                        }
                    };

                    match cmd {
                        CaptureCommand::AcquireDesktop {
                            req_id,
                            mode,
                            privacy,
                            enumerate_windows,
                        } => {
                            let windows = if enumerate_windows {
                                enumerate_capturable_windows()
                            } else {
                                Vec::new()
                            };
                            match service.capture_desktop() {
                                Ok(snapshot) => {
                                    let acquire_ms =
                                        snapshot.frames.iter().map(|f| f.acquire_ms).sum();
                                    let tonemap_ms =
                                        snapshot.frames.iter().map(|f| f.tonemap_ms).sum();
                                    last_gpu_use = Some(Instant::now());
                                    let _ = resp_tx.send(CaptureResponse::DesktopReady {
                                        req_id,
                                        mode,
                                        privacy,
                                        snapshot,
                                        windows,
                                        acquire_ms,
                                        tonemap_ms,
                                    });
                                }
                                Err(error) => {
                                    if service.is_gpu_active() {
                                        last_gpu_use = Some(Instant::now());
                                    }
                                    let _ = resp_tx
                                        .send(CaptureResponse::DesktopFailed { req_id, error });
                                }
                            }
                            post_wake(host_hwnd_raw, wake_msg);
                        }
                        CaptureCommand::StitchCrop {
                            req_id,
                            snapshot,
                            plan,
                            purpose,
                        } => {
                            let t0 = Instant::now();
                            match service.stitch_crop(&snapshot, &plan) {
                                Ok(base_image) => {
                                    let stitch_ms = t0.elapsed().as_secs_f64() * 1000.0;
                                    last_gpu_use = Some(Instant::now());
                                    let _ = resp_tx.send(CaptureResponse::StitchReady {
                                        req_id,
                                        purpose,
                                        base_image,
                                        stitch_ms,
                                    });
                                }
                                Err(error) => {
                                    if service.is_gpu_active() {
                                        last_gpu_use = Some(Instant::now());
                                    }
                                    let _ = resp_tx.send(CaptureResponse::StitchFailed {
                                        req_id,
                                        purpose,
                                        error,
                                    });
                                }
                            }
                            post_wake(host_hwnd_raw, wake_msg);
                        }
                        CaptureCommand::InvalidateTopology => {
                            service.invalidate_topology();
                        }
                        CaptureCommand::EvictGpuNow => {
                            service.teardown();
                            last_gpu_use = None;
                        }
                        CaptureCommand::Shutdown => {
                            service.teardown();
                            break;
                        }
                    }
                }
            })
            .expect("spawn capture-worker thread");

        Self {
            cmd_tx,
            resp_rx,
            handle: Some(handle),
        }
    }

    pub fn send(&self, cmd: CaptureCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<CaptureResponse> {
        self.resp_rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        let _ = self.cmd_tx.send(CaptureCommand::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for CaptureWorker {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            let _ = self.cmd_tx.send(CaptureCommand::Shutdown);
            let _ = h.join();
        }
    }
}

#[derive(Debug, Clone)]
pub struct ExportFlushOutcome {
    pub public_path: Option<PathBuf>,
    pub disk_error: Option<String>,
    pub encode_ms: f64,
    pub disk_ms: f64,
}

#[derive(Debug)]
pub enum ExportResponse {
    ClipboardReady {
        capture_id: CaptureId,
        revision_id: u64,
        trigger: ExportTrigger,
        png: Vec<u8>,
        dibv5: Vec<u8>,
        opts: ClipboardWriteOpts,
        policy: ClipboardWritePolicy,
        width: u32,
        height: u32,
        thumb: RgbaBuffer,
        base_image: Arc<RgbaBuffer>,
        created_at_rfc3339: String,
        acquire_ms: f64,
        tonemap_ms: f64,
        stitch_ms: f64,
        encode_ms: f64,
        gpu_backend: String,
    },
    Persisted {
        capture_id: CaptureId,
        revision_id: u64,
        trigger: ExportTrigger,
        width: u32,
        height: u32,
        base_image: Arc<RgbaBuffer>,
        thumb: RgbaBuffer,
        public_path: Option<PathBuf>,
        disk_error: Option<String>,
        history_error: Option<String>,
        created_at_rfc3339: String,
        acquire_ms: f64,
        tonemap_ms: f64,
        stitch_ms: f64,
        encode_ms: f64,
        disk_ms: f64,
        gpu_backend: String,
    },
    Failed {
        capture_id: CaptureId,
        revision_id: u64,
        trigger: ExportTrigger,
        error: CoreError,
    },
}

struct QueuedExport {
    job: PreparedExportJob,
    flush_waiters: Vec<SyncSender<ExportFlushOutcome>>,
}

#[derive(Default)]
struct ExportQueueState {
    queue: VecDeque<QueuedExport>,
    latest_revisions: HashMap<CaptureId, u64>,
    in_flight_capture: Option<CaptureId>,
    flush_barriers: Vec<(CaptureId, SyncSender<()>)>,
    shutdown: bool,
}

impl ExportQueueState {
    fn has_pending_for(&self, id: CaptureId) -> bool {
        self.in_flight_capture == Some(id) || self.queue.iter().any(|q| q.job.capture_id == id)
    }

    fn signal_satisfied_barriers(&mut self) {
        let mut idx = 0;
        while idx < self.flush_barriers.len() {
            let cid = self.flush_barriers[idx].0;
            if !self.has_pending_for(cid) {
                let (_, tx) = self.flush_barriers.remove(idx);
                let _ = tx.send(());
            } else {
                idx += 1;
            }
        }
    }
}

pub struct ExportWorker {
    shared: Arc<(Mutex<ExportQueueState>, Condvar)>,
    resp_rx: Receiver<ExportResponse>,
    handle: Option<JoinHandle<()>>,
}

impl ExportWorker {
    pub fn spawn<S, F>(
        host_hwnd_raw: isize,
        wake_msg: u32,
        gpu_ttl: Duration,
        storage_factory: F,
    ) -> Self
    where
        S: StoragePort + 'static,
        F: FnOnce() -> S + Send + 'static,
    {
        let (resp_tx, resp_rx) = mpsc::channel::<ExportResponse>();
        let shared = Arc::new((Mutex::new(ExportQueueState::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);

        let handle = thread::Builder::new()
            .name("export-worker".to_string())
            .spawn(move || {
                let _com = ComMtaGuard::init();
                let storage = storage_factory();
                let mut renderer = OffscreenRenderer::new();

                loop {
                    let item = {
                        let (lock, cvar) = &*worker_shared;
                        let mut state = lock.lock().unwrap();

                        loop {
                            if let Some(mut next) = pop_coalesced_job(&mut state) {
                                state.in_flight_capture = Some(next.job.capture_id);
                                break Some(coalesce_with_newer(&mut state, &mut next));
                            }
                            state.signal_satisfied_barriers();
                            if state.shutdown {
                                break None;
                            }
                            if renderer.is_active() {
                                let remaining = renderer
                                    .last_used()
                                    .map(|ts| gpu_ttl.saturating_sub(ts.elapsed()))
                                    .unwrap_or(gpu_ttl);
                                if remaining.is_zero() {
                                    drop(state);
                                    renderer.teardown();
                                    trim_process_working_set();
                                    tracing::info!("export worker GPU evicted after idle TTL");
                                    state = lock.lock().unwrap();
                                    continue;
                                }
                                let (new_state, wait_res) =
                                    cvar.wait_timeout(state, remaining).unwrap();
                                state = new_state;
                                if wait_res.timed_out() && state.queue.is_empty() && !state.shutdown
                                {
                                    drop(state);
                                    renderer.teardown();
                                    trim_process_working_set();
                                    tracing::info!("export worker GPU evicted after idle TTL");
                                    state = lock.lock().unwrap();
                                }
                            } else {
                                state = cvar.wait(state).unwrap();
                            }
                        }
                    };

                    let Some(queued) = item else {
                        renderer.teardown();
                        break;
                    };

                    let capture_id = queued.job.capture_id;
                    process_export_job(
                        &worker_shared,
                        &storage,
                        &mut renderer,
                        &resp_tx,
                        host_hwnd_raw,
                        wake_msg,
                        queued,
                    );

                    let (lock, _) = &*worker_shared;
                    let mut state = lock.lock().unwrap();
                    if state.in_flight_capture == Some(capture_id) {
                        state.in_flight_capture = None;
                    }
                    state.signal_satisfied_barriers();
                }
            })
            .expect("spawn export-worker thread");

        Self {
            shared,
            resp_rx,
            handle: Some(handle),
        }
    }

    pub fn submit(&self, job: PreparedExportJob) {
        let (lock, cvar) = &*self.shared;
        let mut state = lock.lock().unwrap();
        let entry = state.latest_revisions.entry(job.capture_id).or_insert(0);
        if job.revision_id >= *entry {
            *entry = job.revision_id;
        }
        state.queue.push_back(QueuedExport {
            job,
            flush_waiters: Vec::new(),
        });
        cvar.notify_one();
    }

    pub fn submit_and_flush(
        &self,
        job: PreparedExportJob,
    ) -> Result<ExportFlushOutcome, CoreError> {
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let (lock, cvar) = &*self.shared;
            let mut state = lock.lock().unwrap();
            let entry = state.latest_revisions.entry(job.capture_id).or_insert(0);
            if job.revision_id >= *entry {
                *entry = job.revision_id;
            }
            state.queue.push_back(QueuedExport {
                job,
                flush_waiters: vec![tx],
            });
            cvar.notify_one();
        }
        rx.recv()
            .map_err(|_| CoreError::TransientIo("export worker stopped before flush".into()))
    }

    pub fn flush_capture(&self, capture_id: CaptureId) {
        let rx = {
            let (lock, cvar) = &*self.shared;
            let mut state = lock.lock().unwrap();
            if !state.has_pending_for(capture_id) {
                return;
            }
            let (tx, rx) = mpsc::sync_channel(1);
            state.flush_barriers.push((capture_id, tx));
            cvar.notify_one();
            rx
        };
        let _ = rx.recv();
    }

    pub fn try_recv(&self) -> Option<ExportResponse> {
        self.resp_rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut state = lock.lock().unwrap();
            state.shutdown = true;
            cvar.notify_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ExportWorker {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            {
                let (lock, cvar) = &*self.shared;
                let mut state = lock.lock().unwrap();
                state.shutdown = true;
                cvar.notify_all();
            }
            let _ = h.join();
        }
    }
}

fn pop_coalesced_job(state: &mut ExportQueueState) -> Option<QueuedExport> {
    while let Some(mut candidate) = state.queue.pop_front() {
        let cid = candidate.job.capture_id;
        let latest = state
            .latest_revisions
            .get(&cid)
            .copied()
            .unwrap_or(candidate.job.revision_id);
        if candidate.job.revision_id < latest && !candidate.job.trigger.is_explicit() {
            if let Some(newer) = state.queue.iter_mut().rfind(|q| q.job.capture_id == cid) {
                newer.flush_waiters.append(&mut candidate.flush_waiters);
                continue;
            }
            // If no newer job remains queued, fall through and run/notify safely
        }
        return Some(candidate);
    }
    None
}

fn coalesce_with_newer(state: &mut ExportQueueState, current: &mut QueuedExport) -> QueuedExport {
    let cid = current.job.capture_id;
    let mut waiters = std::mem::take(&mut current.flush_waiters);
    let mut chosen = QueuedExport {
        job: current.job.clone(),
        flush_waiters: Vec::new(),
    };

    let mut i = 0;
    while i < state.queue.len() {
        if state.queue[i].job.capture_id == cid {
            let mut other = state.queue.remove(i).unwrap();
            waiters.append(&mut other.flush_waiters);
            if other.job.revision_id >= chosen.job.revision_id || other.job.trigger.is_explicit() {
                chosen.job = other.job;
            }
        } else {
            i += 1;
        }
    }
    chosen.flush_waiters = waiters;
    chosen
}

fn process_export_job<S: StoragePort>(
    shared: &Arc<(Mutex<ExportQueueState>, Condvar)>,
    storage: &S,
    renderer: &mut OffscreenRenderer,
    resp_tx: &Sender<ExportResponse>,
    host_hwnd_raw: isize,
    wake_msg: u32,
    queued: QueuedExport,
) {
    let job = queued.job;
    let flush_waiters = queued.flush_waiters;
    let capture_id = job.capture_id;
    let span = tracing::info_span!(
        "capture_pipeline",
        capture_id = %capture_id.0,
        revision_id = job.revision_id
    );
    let _entered = span.enter();

    let t_encode = Instant::now();
    let can_skip_rasterize = job.trigger == ExportTrigger::InitialCapture
        && job.document.annotations.is_empty()
        && job.document.crop_rect.is_none()
        && job.document.redactions.is_empty();

    let encode_res = encode_export_assets(
        renderer,
        &job.document,
        can_skip_rasterize,
        job.max_long_edge_px,
    );

    let EncodedAssets {
        public_w,
        public_h,
        public_png,
        dibv5,
        base_png,
        thumb,
        thumb_png,
    } = match encode_res {
        Ok(assets) => assets,
        Err(error) => {
            let _ = resp_tx.send(ExportResponse::Failed {
                capture_id,
                revision_id: job.revision_id,
                trigger: job.trigger,
                error: error.clone(),
            });
            post_wake(host_hwnd_raw, wake_msg);
            notify_waiters(
                flush_waiters,
                ExportFlushOutcome {
                    public_path: None,
                    disk_error: Some(error.to_string()),
                    encode_ms: t_encode.elapsed().as_secs_f64() * 1000.0,
                    disk_ms: 0.0,
                },
            );
            return;
        }
    };

    let encode_ms = t_encode.elapsed().as_secs_f64() * 1000.0;
    let gpu_backend = if renderer.is_active() {
        renderer.backend_name().to_string()
    } else {
        "cpu-fastpath".to_string()
    };

    // Latest-wins check before side effects if superseded by a newer revision for the same capture
    if !job.trigger.is_explicit() && flush_waiters.is_empty() {
        let (lock, _) = &**shared;
        let state = lock.lock().unwrap();
        let latest = state
            .latest_revisions
            .get(&capture_id)
            .copied()
            .unwrap_or(job.revision_id);
        if job.revision_id < latest {
            tracing::debug!(
                revision_id = job.revision_id,
                latest,
                "skipping superseded export revision"
            );
            return;
        }
    }

    if job.should_write_clipboard != ClipboardWritePolicy::Never {
        let _ = resp_tx.send(ExportResponse::ClipboardReady {
            capture_id,
            revision_id: job.revision_id,
            trigger: job.trigger,
            png: public_png.clone(),
            dibv5,
            opts: job.clipboard_opts,
            policy: job.should_write_clipboard,
            width: public_w,
            height: public_h,
            thumb: thumb.clone(),
            base_image: Arc::clone(&job.document.base_image),
            created_at_rfc3339: job.created_at_rfc3339.clone(),
            acquire_ms: job.acquire_ms,
            tonemap_ms: job.tonemap_ms,
            stitch_ms: job.stitch_ms,
            encode_ms,
            gpu_backend: gpu_backend.clone(),
        });
        post_wake(host_hwnd_raw, wake_msg);
    }

    let t_disk = Instant::now();
    let mut public_path = None;
    let mut disk_error = None;
    let mut history_error = None;

    match storage.save_public_png(&job.target_dir, &job.target_filename, &public_png) {
        Ok(saved_path) => {
            let entry = HistoryWrite {
                payload: EntryPayload {
                    schema_version: ENTRY_SCHEMA_VERSION,
                    meta: EntryMeta {
                        id: capture_id,
                        created_at_rfc3339: job.created_at_rfc3339.clone(),
                        exported_path: saved_path.to_string_lossy().into_owned(),
                        exported_sha256: sha256_hex(&public_png),
                        width: job.document.base_image.width,
                        height: job.document.base_image.height,
                        has_burned_redactions: job.has_burned_redactions,
                    },
                    crop_rect: job.document.crop_rect,
                    annotations: job.document.annotations,
                },
                sanitized_base_png: base_png,
                thumb_png,
            };
            if let Err(err) = storage.save_history_entry(&entry) {
                history_error = Some(format!("historial: {err}"));
            }
            public_path = Some(saved_path);
        }
        Err(err) => {
            disk_error = Some(format!("error al guardar en carpeta: {err}"));
        }
    }
    let disk_ms = t_disk.elapsed().as_secs_f64() * 1000.0;

    tracing::info!(
        acquire_ms = format_args!("{:.2}", job.acquire_ms),
        tonemap_ms = format_args!("{:.2}", job.tonemap_ms),
        stitch_ms = format_args!("{:.2}", job.stitch_ms),
        encode_ms = format_args!("{encode_ms:.2}"),
        disk_ms = format_args!("{disk_ms:.2}"),
        gpu_backend = %gpu_backend,
        "export worker persisted"
    );

    let _ = resp_tx.send(ExportResponse::Persisted {
        capture_id,
        revision_id: job.revision_id,
        trigger: job.trigger,
        width: public_w,
        height: public_h,
        base_image: Arc::clone(&job.document.base_image),
        thumb,
        public_path: public_path.clone(),
        disk_error: disk_error.clone(),
        history_error,
        created_at_rfc3339: job.created_at_rfc3339,
        acquire_ms: job.acquire_ms,
        tonemap_ms: job.tonemap_ms,
        stitch_ms: job.stitch_ms,
        encode_ms,
        disk_ms,
        gpu_backend,
    });
    post_wake(host_hwnd_raw, wake_msg);

    notify_waiters(
        flush_waiters,
        ExportFlushOutcome {
            public_path,
            disk_error,
            encode_ms,
            disk_ms,
        },
    );
}

struct EncodedAssets {
    public_w: u32,
    public_h: u32,
    public_png: Vec<u8>,
    dibv5: Vec<u8>,
    base_png: Vec<u8>,
    thumb: RgbaBuffer,
    thumb_png: Vec<u8>,
}

fn encode_export_assets(
    renderer: &mut OffscreenRenderer,
    doc: &snip_core::document::Document,
    can_skip_rasterize: bool,
    max_long_edge_px: Option<u32>,
) -> Result<EncodedAssets, CoreError> {
    let composed = if can_skip_rasterize {
        Arc::clone(&doc.base_image)
    } else {
        Arc::new(renderer.rasterize_document(doc)?)
    };
    let public_buf = renderer.resize_max_long_edge(&composed, max_long_edge_px)?;
    let public_png = encode_png(&public_buf)?;
    let dibv5 = encode_dibv5(&public_buf);
    let base_png = if can_skip_rasterize
        && public_buf.width == doc.base_image.width
        && public_buf.height == doc.base_image.height
    {
        public_png.clone()
    } else {
        encode_png(&doc.base_image)?
    };
    let thumb = renderer.generate_thumbnail(&doc.base_image)?;
    let thumb_png = encode_png(&thumb)?;
    Ok(EncodedAssets {
        public_w: public_buf.width,
        public_h: public_buf.height,
        public_png,
        dibv5,
        base_png,
        thumb,
        thumb_png,
    })
}

fn notify_waiters(waiters: Vec<SyncSender<ExportFlushOutcome>>, outcome: ExportFlushOutcome) {
    for tx in waiters {
        let _ = tx.send(outcome.clone());
    }
}
