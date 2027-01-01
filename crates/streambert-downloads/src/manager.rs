use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use streambert_core::privacy::{FilterDecision, PrivacyFilter, PrivacyFilterSettings};
use streambert_core::storage::Storage;
use streambert_core::url_guard::UrlPolicy;
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinHandle};
use url::Url;
use uuid::Uuid;

use crate::error::{DownloadError, Result};
use crate::hls::{download_hls_job_with_aligner, hls_audio_part_path, hls_mux_part_path};
use crate::http_dl::{download_http_job_with_tracker, part_path_for, ControlSignal};
use crate::magnet_dl::{
    download_magnet_job_with_aligner, magnet_work_dir, resolve_unique_aligned_output_with_reserved,
    OutputPathAligner,
};
use crate::persist;
use crate::quota::{check_quota_allows, DirUsageTracker};
use crate::store::DownloadStore;
use crate::throttle::BandwidthLimiter;
use crate::tools::detect_download_tools;
use crate::types::{
    default_download_dir, sanitize_filename, validate_download_source_with_policy_and_filter,
    DownloadJob, DownloadKind, DownloadQueueSnapshot, DownloadSettings, DownloadStatus,
    DownloadToolsStatus, EnqueueDownloadRequest, KNOWN_MEDIA_EXTENSIONS,
};

const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(2);
const DIR_USAGE_CACHE_TTL: Duration = Duration::from_secs(5);
const PROGRESS_EMIT_THROTTLE: Duration = Duration::from_millis(400);

/// Callback invoked when the download queue snapshot changes or active jobs progress.
pub type SnapshotListener = Arc<dyn Fn(DownloadQueueSnapshot) + Send + Sync>;

struct ToolsCacheState {
    generation: u64,
    value: Option<DownloadToolsStatus>,
}

type JobProgressSignature = (
    String,
    DownloadStatus,
    u64,
    Option<u64>,
    u32,
    Option<u32>,
    u32,
    u64,
    String,
    i64,
);

#[derive(Default)]
struct SnapshotEmitState {
    last_emitted_at: Option<Instant>,
    last_signature: Option<Vec<JobProgressSignature>>,
}

#[derive(Default)]
struct ProgressWatcherState {
    running: bool,
    abort: Option<AbortHandle>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerIntent {
    Run,
    Pause,
    Requeue,
    CancelAndRequeue,
    Cancel,
    Remove { delete_file: bool },
}

struct ActiveWorker {
    generation: u64,
    signal_tx: watch::Sender<ControlSignal>,
    abort_handle: AbortHandle,
    join_handle: Option<JoinHandle<()>>,
    intent: WorkerIntent,
    output_path: PathBuf,
    p2p_dir: Option<PathBuf>,
}

struct CoordinatorState {
    active: HashMap<String, ActiveWorker>,
    cleaning_paths: HashMap<String, usize>,
    next_generation: u64,
    shutting_down: bool,
}

/// Coordinates persistent offline downloads with bounded concurrency (`1x`–`4x`).
/// Lock ordering invariant: always acquire `enqueue_lock` before `coordinator`, never the reverse.
pub struct DownloadManager {
    store: Arc<DownloadStore>,
    http: RwLock<reqwest::Client>,
    data_dir: PathBuf,
    url_policy: UrlPolicy,
    privacy_storage: RwLock<Option<Storage>>,
    coordinator: Mutex<CoordinatorState>,
    enqueue_lock: Mutex<()>,
    tools_cache: Mutex<ToolsCacheState>,
    dir_usage_tracker: Arc<DirUsageTracker>,
    rate_limiter: Arc<BandwidthLimiter>,
    snapshot_listener: RwLock<Option<SnapshotListener>>,
    snapshot_emit_state: Mutex<SnapshotEmitState>,
    progress_watcher: Mutex<ProgressWatcherState>,
}

impl DownloadManager {
    /// Creates a [`DownloadManager`] enforcing [`UrlPolicy::PublicOnly`], recovering interrupted jobs as `Paused`, and scheduling queued jobs.
    pub fn new(
        store: DownloadStore,
        http: reqwest::Client,
        data_dir: PathBuf,
    ) -> Result<Arc<Self>> {
        Self::new_with_policy(store, http, data_dir, UrlPolicy::PublicOnly)
    }

    /// Creates a [`DownloadManager`] with an explicit [`UrlPolicy`].
    pub fn new_with_policy(
        store: DownloadStore,
        http: reqwest::Client,
        data_dir: PathBuf,
        url_policy: UrlPolicy,
    ) -> Result<Arc<Self>> {
        let settings = load_validated_settings(&store, &data_dir)?;
        if settings.auto_resume_on_startup {
            store.reset_in_flight_to_queued()?;
        } else {
            store.reset_in_flight_to_paused()?;
        }
        let rate_limiter = Arc::new(BandwidthLimiter::new(settings.speed_limit_bps()));
        let manager = Arc::new(Self {
            store: Arc::new(store),
            http: RwLock::new(http),
            data_dir,
            url_policy,
            privacy_storage: RwLock::new(None),
            coordinator: Mutex::new(CoordinatorState {
                active: HashMap::new(),
                cleaning_paths: HashMap::new(),
                next_generation: 1,
                shutting_down: false,
            }),
            enqueue_lock: Mutex::new(()),
            tools_cache: Mutex::new(ToolsCacheState {
                generation: 0,
                value: None,
            }),
            dir_usage_tracker: Arc::new(DirUsageTracker::new(DIR_USAGE_CACHE_TTL)),
            rate_limiter,
            snapshot_listener: RwLock::new(None),
            snapshot_emit_state: Mutex::new(SnapshotEmitState::default()),
            progress_watcher: Mutex::new(ProgressWatcherState::default()),
        });
        if tokio::runtime::Handle::try_current().is_ok() {
            manager.schedule_next()?;
        }
        Ok(manager)
    }

    /// Attaches core SQLite storage so magnet downloads respect active [`PrivacyFilterSettings`].
    pub fn set_privacy_storage(&self, storage: Storage) {
        if let Ok(mut guard) = self.privacy_storage.write() {
            *guard = Some(storage);
        }
    }

    fn load_privacy_settings(&self) -> Option<PrivacyFilterSettings> {
        let storage = self
            .privacy_storage
            .read()
            .ok()
            .and_then(|guard| guard.clone())?;
        PrivacyFilterSettings::load(&storage).ok()
    }

    /// Attaches a push listener for queue snapshots and starts progress watching if jobs are active.
    pub fn set_snapshot_listener(self: &Arc<Self>, listener: SnapshotListener) {
        if let Ok(mut guard) = self.snapshot_listener.write() {
            *guard = Some(listener);
        }
        self.ensure_progress_watcher();
    }

    /// Invalidates the cached `ffmpeg` / `yt-dlp` detection status.
    pub fn invalidate_tools_cache(&self) {
        if let Ok(mut cache) = self.tools_cache.lock() {
            cache.generation = cache.generation.saturating_add(1);
            cache.value = None;
        }
    }

    /// Invalidates the cached `download_dir` disk usage total.
    pub fn invalidate_dir_usage_cache(&self) {
        self.dir_usage_tracker.invalidate();
    }

    /// Returns the shared disk usage tracker used by the manager and active download workers.
    pub fn dir_usage_tracker(&self) -> Arc<DirUsageTracker> {
        Arc::clone(&self.dir_usage_tracker)
    }

    /// Immediately pushes the current queue snapshot to the attached listener, if any.
    pub fn notify_snapshot(&self) {
        self.emit_snapshot_immediate();
    }

    /// Gracefully pauses active workers, aborts any that stall past the grace window, and persists state.
    pub async fn shutdown(&self) {
        if let Ok(mut watcher) = self.progress_watcher.lock() {
            watcher.running = false;
            if let Some(abort) = watcher.abort.take() {
                abort.abort();
            }
        }
        let mut handles: Vec<(String, AbortHandle, JoinHandle<()>)> = Vec::new();
        let mut was_running_ids: Vec<String> = Vec::new();
        if let Ok(mut coord) = self.coordinator.lock() {
            coord.shutting_down = true;
            for (job_id, worker) in coord.active.iter_mut() {
                match worker.intent {
                    WorkerIntent::Cancel
                    | WorkerIntent::CancelAndRequeue
                    | WorkerIntent::Remove { .. } => {
                        let _ = worker.signal_tx.send(ControlSignal::Cancel);
                    }
                    WorkerIntent::Run | WorkerIntent::Requeue => {
                        was_running_ids.push(job_id.clone());
                        worker.intent = WorkerIntent::Pause;
                        let _ = worker.signal_tx.send(ControlSignal::Pause);
                    }
                    WorkerIntent::Pause => {
                        worker.intent = WorkerIntent::Pause;
                        let _ = worker.signal_tx.send(ControlSignal::Pause);
                    }
                }
                if let Some(jh) = worker.join_handle.take() {
                    handles.push((job_id.clone(), worker.abort_handle.clone(), jh));
                }
            }
        }

        let mut join_set: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
        let mut abort_handles = Vec::with_capacity(handles.len());
        for (_, abort_handle, jh) in handles {
            abort_handles.push(abort_handle);
            join_set.spawn(async move {
                let _ = jh.await;
            });
        }
        let drain_res = tokio::time::timeout(SHUTDOWN_GRACE_PERIOD, async {
            while join_set.join_next().await.is_some() {}
        })
        .await;
        if drain_res.is_err() {
            tracing::warn!(
                remaining_workers = abort_handles.len(),
                "DownloadManager shutdown grace period elapsed; aborting active workers"
            );
            for abort_handle in abort_handles {
                abort_handle.abort();
            }
            while join_set.join_next().await.is_some() {}
        }

        let auto_resume = self
            .store
            .get_settings(&self.data_dir)
            .map(|s| s.auto_resume_on_startup)
            .unwrap_or(false);
        if auto_resume {
            if let Err(err) =
                persist::reset_in_flight_to_queued_async(&self.store, "shutdown_reset_queued").await
            {
                tracing::error!(
                    error = %err,
                    "failed to reset in-flight jobs to queued during shutdown"
                );
            }
            for id in was_running_ids {
                let should_requeue = match self.store.get_job_async(id.clone()).await {
                    Ok(Some(job)) => job.status == DownloadStatus::Paused,
                    Ok(None) => {
                        tracing::warn!(
                            job_id = %id,
                            "running job row missing during shutdown requeue; attempting targeted requeue"
                        );
                        true
                    }
                    Err(err) => {
                        tracing::error!(
                            job_id = %id,
                            error = %err,
                            "failed to read running job during shutdown requeue; falling back to targeted requeue"
                        );
                        true
                    }
                };
                if should_requeue {
                    if let Err(err) = persist::update_job_status_async(
                        &self.store,
                        "shutdown_requeue_running",
                        &id,
                        DownloadStatus::Queued,
                        None,
                    )
                    .await
                    {
                        tracing::error!(
                            job_id = %id,
                            error = %err,
                            "failed to requeue running job during shutdown; retrying once"
                        );
                        if let Err(retry_err) = persist::update_job_status_async(
                            &self.store,
                            "shutdown_requeue_running_fallback",
                            &id,
                            DownloadStatus::Queued,
                            None,
                        )
                        .await
                        {
                            tracing::error!(
                                job_id = %id,
                                error = %retry_err,
                                "running job remains unqueued after shutdown fallback"
                            );
                        }
                    }
                }
            }
        } else if let Err(err) =
            persist::reset_in_flight_to_paused_async(&self.store, "shutdown_reset_paused").await
        {
            tracing::error!(
                error = %err,
                "failed to reset in-flight jobs to paused during shutdown"
            );
        }
    }

    /// Updates the shared HTTP client, e.g. when DNS-over-HTTPS settings change.
    pub fn update_http_client(&self, http: reqwest::Client) {
        if let Ok(mut guard) = self.http.write() {
            *guard = http;
        }
    }

    /// Returns a single job record by ID if present.
    pub fn get_job(&self, id: &str) -> Result<Option<DownloadJob>> {
        self.store.get_job(id)
    }

    /// Returns the persisted download settings (download directory, concurrency, and disk quota).
    pub fn settings(&self) -> Result<DownloadSettings> {
        self.store.get_settings(&self.data_dir)
    }

    /// Returns the count of active (`queued` or `downloading`) download jobs.
    pub fn active_download_count(&self) -> Result<usize> {
        self.store.count_active_jobs()
    }

    /// Returns the complete queue snapshot, disk usage metrics, and detected external tools.
    pub fn snapshot(&self) -> Result<DownloadQueueSnapshot> {
        let settings = self.store.get_settings(&self.data_dir)?;
        let jobs = self.store.list_jobs()?;
        let disk_used_bytes = self.cached_dir_usage(Path::new(&settings.download_dir));
        let disk_quota_bytes = settings.quota_bytes();
        let tools = self.cached_tools();
        Ok(DownloadQueueSnapshot {
            jobs,
            settings,
            disk_used_bytes,
            disk_quota_bytes,
            tools,
        })
    }

    fn cached_tools(&self) -> DownloadToolsStatus {
        let gen = match self.tools_cache.lock() {
            Ok(cache) => {
                if let Some(ref cached) = cache.value {
                    return cached.clone();
                }
                cache.generation
            }
            Err(_) => return detect_download_tools(&self.data_dir),
        };
        let detected = detect_download_tools(&self.data_dir);
        if let Ok(mut cache) = self.tools_cache.lock() {
            if cache.generation == gen {
                cache.value = Some(detected.clone());
            }
        }
        detected
    }

    fn cached_dir_usage(&self, dir: &Path) -> u64 {
        self.dir_usage_tracker.cached_usage_sync(dir)
    }

    fn measure_and_cache_dir_usage(&self, dir: &Path) -> u64 {
        self.dir_usage_tracker.refresh_usage_sync(dir)
    }

    fn snapshot_listener(&self) -> Option<SnapshotListener> {
        self.snapshot_listener
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn emit_snapshot_immediate(&self) {
        let Some(listener) = self.snapshot_listener() else {
            return;
        };
        let Ok(snap) = self.snapshot() else {
            return;
        };
        let sig = snapshot_signature(&snap.jobs);
        if let Ok(mut state) = self.snapshot_emit_state.lock() {
            state.last_emitted_at = Some(Instant::now());
            state.last_signature = Some(sig);
        }
        listener(snap);
    }

    fn emit_snapshot_throttled(&self) {
        let Some(listener) = self.snapshot_listener() else {
            return;
        };
        if let Ok(state) = self.snapshot_emit_state.lock() {
            if state
                .last_emitted_at
                .is_some_and(|t| t.elapsed() < PROGRESS_EMIT_THROTTLE)
            {
                return;
            }
        }
        let Ok(snap) = self.snapshot() else {
            return;
        };
        let sig = snapshot_signature(&snap.jobs);
        if let Ok(mut state) = self.snapshot_emit_state.lock() {
            if state.last_signature.as_ref() == Some(&sig) {
                return;
            }
            state.last_emitted_at = Some(Instant::now());
            state.last_signature = Some(sig);
        }
        listener(snap);
    }

    fn ensure_progress_watcher(self: &Arc<Self>) {
        if self.snapshot_listener().is_none() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let should_watch = self
            .coordinator
            .lock()
            .map(|c| !c.shutting_down && !c.active.is_empty())
            .unwrap_or(false);
        if !should_watch {
            return;
        }
        let Ok(mut watcher) = self.progress_watcher.lock() else {
            return;
        };
        if watcher.running {
            return;
        }
        watcher.running = true;
        let mgr = Arc::clone(self);
        let handle = runtime.spawn(async move {
            loop {
                tokio::time::sleep(PROGRESS_EMIT_THROTTLE).await;
                let keep_running = mgr
                    .coordinator
                    .lock()
                    .map(|c| !c.shutting_down && !c.active.is_empty())
                    .unwrap_or(false);
                if !keep_running || mgr.snapshot_listener().is_none() {
                    break;
                }
                let mgr_emit = Arc::clone(&mgr);
                let _ =
                    tokio::task::spawn_blocking(move || mgr_emit.emit_snapshot_throttled()).await;
            }
            if let Ok(mut w) = mgr.progress_watcher.lock() {
                w.running = false;
                w.abort = None;
            }
        });
        watcher.abort = Some(handle.abort_handle());
    }

    /// Validates, persists, and schedules a single download job.
    pub fn enqueue(self: &Arc<Self>, req: EnqueueDownloadRequest) -> Result<DownloadJob> {
        let jobs = self.enqueue_batch(vec![req])?;
        jobs.into_iter()
            .next()
            .ok_or_else(|| DownloadError::InvalidInput("empty download batch".to_owned()))
    }

    /// Validates and queues a batch of episodes or movies atomically.
    pub fn enqueue_batch(
        self: &Arc<Self>,
        reqs: Vec<EnqueueDownloadRequest>,
    ) -> Result<Vec<DownloadJob>> {
        if reqs.is_empty() {
            return Err(DownloadError::InvalidInput(
                "at least one download item is required".to_owned(),
            ));
        }

        let _enqueue_guard = self
            .enqueue_lock
            .lock()
            .map_err(|_| DownloadError::InvalidInput("enqueue mutex poisoned".to_owned()))?;

        let settings = load_validated_settings(&self.store, &self.data_dir)?;
        let download_dir = PathBuf::from(&settings.download_dir);
        std::fs::create_dir_all(&download_dir)?;

        if let Some(quota_bytes) = settings.quota_bytes() {
            let disk_used = self.measure_and_cache_dir_usage(&download_dir);
            check_quota_allows(disk_used, 1, Some(quota_bytes))?;
        }

        let existing_jobs = self.store.list_jobs()?;
        let mut reserved: HashSet<String> = existing_jobs
            .iter()
            .map(|j| reserved_path_key(Path::new(&j.output_path)))
            .collect();
        {
            let coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;
            collect_reserved_paths(&coord, None, &mut reserved);
        }
        let mut active_keys: HashSet<(String, Option<usize>)> = existing_jobs
            .iter()
            .filter(|j| {
                matches!(
                    j.status,
                    DownloadStatus::Queued | DownloadStatus::Downloading | DownloadStatus::Paused
                )
            })
            .map(|j| (j.url.clone(), j.file_idx))
            .collect();

        let mut created = Vec::with_capacity(reqs.len());
        let now = Utc::now().timestamp();
        let privacy_settings = self.load_privacy_settings();

        for req in reqs {
            let title = req.title.trim();
            if title.is_empty() {
                return Err(DownloadError::InvalidInput(
                    "download title cannot be empty".to_owned(),
                ));
            }
            let (normalized_url, kind) =
                validate_download_source_with_policy_and_filter(&req.url, self.url_policy, |u| {
                    privacy_settings.as_ref().is_none_or(|cfg| {
                        matches!(PrivacyFilter::evaluate_url(cfg, u), FilterDecision::Allowed)
                    })
                })?;
            let dedup_key = (normalized_url.clone(), req.file_idx);
            if !active_keys.insert(dedup_key) {
                return Err(DownloadError::InvalidInput(format!(
                    "download already queued or active for {normalized_url}"
                )));
            }

            let default_ext = match kind {
                DownloadKind::Hls => "ts",
                DownloadKind::Magnet => "mkv",
                DownloadKind::Http => Url::parse(&normalized_url)
                    .ok()
                    .and_then(|u| ext_from_url_path(u.path()))
                    .unwrap_or("mp4"),
            };

            let raw_name = req
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(title);
            let sanitized = sanitize_filename(raw_name, "streambert_media", default_ext);
            let output_path = allocate_unique_output_path(&download_dir, &sanitized, &mut reserved);

            created.push(DownloadJob {
                id: Uuid::new_v4().to_string(),
                title: title.to_owned(),
                url: normalized_url,
                referer: req
                    .referer
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
                kind,
                status: DownloadStatus::Queued,
                media_kind: req.media_kind,
                tmdb_id: req.tmdb_id,
                season: req.season,
                episode: req.episode,
                file_idx: req.file_idx,
                poster_path: req.poster_path,
                output_path,
                bytes_downloaded: 0,
                total_bytes: None,
                segments_done: 0,
                segments_total: None,
                peers: 0,
                speed_bps: 0,
                retries: 0,
                error_message: None,
                etag: None,
                last_modified: None,
                created_at: now,
                updated_at: now,
            });
        }

        self.store.insert_jobs_batch(&created)?;
        drop(_enqueue_guard);

        self.schedule_next()?;
        self.emit_snapshot_immediate();
        Ok(created)
    }

    /// Pauses an active or queued download job while keeping its `.part` file.
    pub fn pause(&self, id: &str) -> Result<DownloadJob> {
        {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;

            let job = self
                .store
                .get_job(id)?
                .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

            match job.status {
                DownloadStatus::Paused => return Ok(job),
                DownloadStatus::Queued | DownloadStatus::Downloading => {}
                other => {
                    return Err(DownloadError::InvalidInput(format!(
                        "cannot pause job in '{}' state",
                        other.as_str()
                    )));
                }
            }

            if let Some(worker) = coord.active.get_mut(id) {
                worker.intent = WorkerIntent::Pause;
                let _ = worker.signal_tx.send(ControlSignal::Pause);
            }

            self.store
                .update_job_status(id, DownloadStatus::Paused, None)?;
        }

        let job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        self.emit_snapshot_immediate();
        Ok(job)
    }

    /// Re-queues a paused or failed download job and triggers scheduling.
    pub fn resume(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let (should_schedule, previous_job) = {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;

            let job = self
                .store
                .get_job(id)?
                .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

            match job.status {
                DownloadStatus::Paused | DownloadStatus::Failed => {
                    let previous_job = job.clone();
                    self.store
                        .update_job_status(id, DownloadStatus::Queued, None)?;
                    if let Some(worker) = coord.active.get_mut(id) {
                        // Old worker is still flushing/exiting from pause; let it requeue when it exits.
                        worker.intent = WorkerIntent::Requeue;
                        (false, previous_job)
                    } else {
                        (true, previous_job)
                    }
                }
                DownloadStatus::Queued | DownloadStatus::Downloading => return Ok(job),
                other => {
                    return Err(DownloadError::InvalidInput(format!(
                        "cannot resume job in '{}' state",
                        other.as_str()
                    )));
                }
            }
        };

        if should_schedule {
            if let Err(err) = self.schedule_next() {
                if let Err(rollback_err) =
                    persist::restore_job(&self.store, "resume_rollback", &previous_job)
                {
                    tracing::error!(
                        job_id = %id,
                        error = %rollback_err,
                        "failed to restore job after resume scheduling error"
                    );
                }
                return Err(err);
            }
        }

        let job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        self.emit_snapshot_immediate();
        Ok(job)
    }

    /// Increments the retry counter and re-queues a failed or cancelled download job.
    pub fn retry(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let (should_schedule, previous_job) = {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;

            let mut job = self
                .store
                .get_job(id)?
                .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

            if !matches!(
                job.status,
                DownloadStatus::Failed | DownloadStatus::Cancelled
            ) || matches!(
                coord.active.get(id).map(|w| w.intent),
                Some(
                    WorkerIntent::Requeue
                        | WorkerIntent::CancelAndRequeue
                        | WorkerIntent::Remove { .. }
                )
            ) {
                return Err(DownloadError::InvalidInput(format!(
                    "cannot retry job in '{}' state",
                    job.status.as_str()
                )));
            }

            let previous_job = job.clone();
            let prev_status = job.status;
            job.retries = job.retries.saturating_add(1);
            job.status = DownloadStatus::Queued;
            job.error_message = None;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job(&self.store, "retry_mark_queued", &job)?;

            if let Some(worker) = coord.active.get_mut(id) {
                worker.intent = if prev_status == DownloadStatus::Cancelled
                    || matches!(
                        worker.intent,
                        WorkerIntent::Cancel | WorkerIntent::CancelAndRequeue
                    ) {
                    WorkerIntent::CancelAndRequeue
                } else {
                    WorkerIntent::Requeue
                };
                (false, previous_job)
            } else {
                (true, previous_job)
            }
        };

        if should_schedule {
            if let Err(err) = self.schedule_next() {
                if let Err(rollback_err) =
                    persist::restore_job(&self.store, "retry_rollback", &previous_job)
                {
                    tracing::error!(
                        job_id = %id,
                        error = %rollback_err,
                        "failed to restore job after retry scheduling error"
                    );
                }
                return Err(err);
            }
        }
        let job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        self.emit_snapshot_immediate();
        Ok(job)
    }

    /// Cancels a non-completed download job and deletes any partial `.part` or P2P staging files.
    pub fn cancel(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let mut need_sync_cleanup: Option<(PathBuf, Option<PathBuf>, String)> = None;

        {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;

            let job = self
                .store
                .get_job(id)?
                .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

            if job.status == DownloadStatus::Completed {
                return Err(DownloadError::InvalidInput(
                    "cannot cancel a completed download".to_owned(),
                ));
            }

            self.store
                .update_job_status(id, DownloadStatus::Cancelled, None)?;

            if let Some(worker) = coord.active.get_mut(id) {
                worker.intent = WorkerIntent::Cancel;
                let _ = worker.signal_tx.send(ControlSignal::Cancel);
            } else {
                let p2p_dir = self.resolve_magnet_p2p_dir(&job);
                let out_path = PathBuf::from(&job.output_path);
                let cleaning_key = mark_cleaning(&mut coord, &out_path);
                need_sync_cleanup = Some((out_path, p2p_dir, cleaning_key));
            }
        }

        if let Some((output_path, p2p_dir, cleaning_key)) = need_sync_cleanup {
            let _cleaning_guard = CleaningPathGuard {
                coordinator: &self.coordinator,
                key: cleaning_key,
            };
            cleanup_partial_files(&output_path, p2p_dir.as_deref());
            self.invalidate_dir_usage_cache();
        }

        if let Err(err) = self.schedule_next() {
            tracing::error!(
                job_id = %id,
                error = %err,
                "schedule_next failed after cancel; cancellation remains committed"
            );
        }
        let job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        self.emit_snapshot_immediate();
        Ok(job)
    }

    /// Removes a download job from SQLite and optionally deletes downloaded files.
    pub fn remove(self: &Arc<Self>, id: &str, delete_file: bool) -> Result<()> {
        let mut need_sync_cleanup: Option<(PathBuf, Option<PathBuf>, String)> = None;
        let mut sync_delete_completed: Option<PathBuf> = None;

        {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;

            let job = self
                .store
                .get_job(id)?
                .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

            self.store.delete_job(id)?;

            if let Some(worker) = coord.active.get_mut(id) {
                worker.intent = WorkerIntent::Remove { delete_file };
                let _ = worker.signal_tx.send(ControlSignal::Cancel);
                if delete_file && job.status == DownloadStatus::Completed {
                    sync_delete_completed = Some(PathBuf::from(&job.output_path));
                }
            } else {
                let p2p_dir = self.resolve_magnet_p2p_dir(&job);
                let out_path = PathBuf::from(&job.output_path);
                let cleaning_key = mark_cleaning(&mut coord, &out_path);
                need_sync_cleanup = Some((out_path, p2p_dir, cleaning_key));
            }
        }

        if let Some(path) = sync_delete_completed {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            self.invalidate_dir_usage_cache();
        }

        if let Some((output_path, p2p_dir, cleaning_key)) = need_sync_cleanup {
            let _cleaning_guard = CleaningPathGuard {
                coordinator: &self.coordinator,
                key: cleaning_key,
            };
            cleanup_partial_files(&output_path, p2p_dir.as_deref());
            if delete_file && output_path.exists() {
                let _ = std::fs::remove_file(&output_path);
            }
            self.invalidate_dir_usage_cache();
        }

        if let Err(err) = self.schedule_next() {
            tracing::error!(
                job_id = %id,
                error = %err,
                "schedule_next failed after remove; deletion remains committed"
            );
        }
        self.emit_snapshot_immediate();
        Ok(())
    }

    /// Synchronizes extension alignment for a queued/active/paused job without colliding with active paths.
    pub fn align_job_output_path(&self, job_id: &str, actual_rel: &Path) -> Result<PathBuf> {
        self.align_active_job_output_path(job_id, None, actual_rel)
    }

    fn align_active_job_output_path(
        &self,
        job_id: &str,
        expected_generation: Option<u64>,
        actual_rel: &Path,
    ) -> Result<PathBuf> {
        let _enqueue_guard = self
            .enqueue_lock
            .lock()
            .map_err(|_| DownloadError::InvalidInput("enqueue mutex poisoned".to_owned()))?;
        let mut coord = self
            .coordinator
            .lock()
            .map_err(|_| DownloadError::InvalidInput("coordinator mutex poisoned".to_owned()))?;

        let mut job = self
            .store
            .get_job(job_id)?
            .ok_or_else(|| DownloadError::JobNotFound(job_id.to_owned()))?;

        let mut extra_reserved = HashSet::new();
        collect_reserved_paths(&coord, Some(job_id), &mut extra_reserved);

        let aligned = resolve_unique_aligned_output_with_reserved(
            &PathBuf::from(&job.output_path),
            actual_rel,
            &self.store,
            job_id,
            &extra_reserved,
        )?;
        job.output_path = aligned.to_string_lossy().into_owned();
        job.updated_at = Utc::now().timestamp();
        persist::update_job(&self.store, "align_output_path", &job)?;

        if let Some(worker) = coord.active.get_mut(job_id) {
            if expected_generation.is_none_or(|g| worker.generation == g) {
                worker.output_path = aligned.clone();
            }
        }

        Ok(aligned)
    }

    /// Atomically pauses all queued and downloading jobs, returning the number of paused jobs.
    pub fn pause_all(&self) -> Result<usize> {
        let count = {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;
            for worker in coord.active.values_mut() {
                if matches!(worker.intent, WorkerIntent::Run | WorkerIntent::Requeue) {
                    worker.intent = WorkerIntent::Pause;
                    let _ = worker.signal_tx.send(ControlSignal::Pause);
                }
            }
            self.store.pause_all_active()?
        };
        if count > 0 {
            self.emit_snapshot_immediate();
        }
        Ok(count)
    }

    /// Atomically re-queues all paused jobs and triggers scheduling, returning the resumed count.
    pub fn resume_all(self: &Arc<Self>) -> Result<usize> {
        let count = {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;
            let updated = self.store.resume_all_paused()?;
            for worker in coord.active.values_mut() {
                if worker.intent == WorkerIntent::Pause {
                    worker.intent = WorkerIntent::Requeue;
                }
            }
            updated
        };
        if count > 0 {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.schedule_next()?;
            }
            self.emit_snapshot_immediate();
        }
        Ok(count)
    }

    /// Atomically retries all failed jobs and triggers scheduling, returning the retried count.
    pub fn retry_all_failed(self: &Arc<Self>) -> Result<usize> {
        let count = {
            let mut coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;
            let updated = self.store.retry_all_failed()?;
            for (job_id, worker) in coord.active.iter_mut() {
                if worker.intent == WorkerIntent::Run {
                    if let Ok(Some(job)) = self.store.get_job(job_id) {
                        if job.status == DownloadStatus::Queued {
                            worker.intent = WorkerIntent::Requeue;
                        }
                    }
                }
            }
            updated
        };
        if count > 0 {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.schedule_next()?;
            }
            self.emit_snapshot_immediate();
        }
        Ok(count)
    }

    /// Moves a queued job to the top of the scheduling queue.
    pub fn move_to_top(&self, id: &str) -> Result<DownloadJob> {
        let job = {
            let _coord = self.coordinator.lock().map_err(|_| {
                DownloadError::InvalidInput("coordinator mutex poisoned".to_owned())
            })?;
            self.store.move_job_to_top(id)?
        };
        self.emit_snapshot_immediate();
        Ok(job)
    }

    /// Removes all completed and cancelled jobs from the queue history.
    pub fn clear_completed(&self) -> Result<usize> {
        let count = self.store.clear_completed()?;
        if count > 0 {
            self.emit_snapshot_immediate();
        }
        Ok(count)
    }

    /// Persists updated download settings (clamping concurrency `1..=4`) and fills free worker slots.
    pub fn update_settings(
        self: &Arc<Self>,
        settings: DownloadSettings,
    ) -> Result<DownloadSettings> {
        let normalized = validate_download_settings(settings, &self.data_dir)?;
        self.store.save_settings(&normalized)?;
        self.rate_limiter
            .set_limit_bps(normalized.speed_limit_bps());
        self.invalidate_tools_cache();
        self.invalidate_dir_usage_cache();
        if tokio::runtime::Handle::try_current().is_ok() {
            self.schedule_next()?;
        }
        self.emit_snapshot_immediate();
        Ok(normalized)
    }

    /// Checks whether `raw` would be accepted as a download directory without creating it.
    /// Mirrors `update_settings` normalization by mapping blank values to the default dir.
    pub fn is_download_dir_available(&self, raw: &str) -> bool {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            let fallback = default_download_dir(&self.data_dir);
            return is_download_dir_available(&fallback.to_string_lossy(), &self.data_dir);
        }
        is_download_dir_available(trimmed, &self.data_dir)
    }

    fn schedule_next(self: &Arc<Self>) -> Result<()> {
        let settings = load_validated_settings(&self.store, &self.data_dir)?;
        let max_workers = usize::from(settings.max_concurrent.clamp(1, 4));
        let default_download_dir = PathBuf::from(&settings.download_dir);
        let quota_bytes = settings.quota_bytes();

        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            DownloadError::InvalidInput("async download runtime is not active".to_owned())
        })?;
        let http = self
            .http
            .read()
            .map_err(|_| DownloadError::InvalidInput("http lock poisoned".to_owned()))?
            .clone();

        let mut coord = self
            .coordinator
            .lock()
            .map_err(|_| DownloadError::InvalidInput("coordinator mutex poisoned".to_owned()))?;

        if coord.shutting_down {
            return Ok(());
        }

        loop {
            if coord.active.len() >= max_workers {
                break;
            }
            let skip_ids: HashSet<String> = coord.active.keys().cloned().collect();
            let Some(mut job) = self.store.next_queued_job_excluding(&skip_ids)? else {
                break;
            };

            let generation = coord.next_generation;
            coord.next_generation = coord.next_generation.saturating_add(1);

            job.status = DownloadStatus::Downloading;
            job.error_message = None;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job(&self.store, "schedule_next_mark_downloading", &job)?;

            let job_output_path = PathBuf::from(&job.output_path);
            let dir_for_job = job_output_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| default_download_dir.clone());
            let p2p_dir = if job.kind == DownloadKind::Magnet {
                Some(magnet_work_dir(&dir_for_job, &job.id))
            } else {
                None
            };

            let (tx, rx) = watch::channel(ControlSignal::Run);
            let manager = Arc::clone(self);
            let store = Arc::clone(&self.store);
            let http_for_job = http.clone();
            let job_id = job.id.clone();
            let job_id_for_task = job_id.clone();

            let url_policy = self.url_policy;
            let data_dir_for_job = self.data_dir.clone();
            let usage_tracker = Arc::clone(&self.dir_usage_tracker);
            let rate_limiter = Arc::clone(&self.rate_limiter);
            let privacy_storage = self
                .privacy_storage
                .read()
                .ok()
                .and_then(|guard| guard.clone());

            let join_handle = runtime.spawn(async move {
                let mut guard = WorkerCleanupGuard {
                    manager: Arc::clone(&manager),
                    job_id: job_id_for_task,
                    generation,
                    finished: false,
                };

                let outcome = match job.kind {
                    DownloadKind::Http => {
                        download_http_job_with_tracker(
                            &http_for_job,
                            &store,
                            job.clone(),
                            &dir_for_job,
                            quota_bytes,
                            rx,
                            url_policy,
                            Some(usage_tracker),
                            Some(rate_limiter),
                        )
                        .await
                    }
                    DownloadKind::Hls => {
                        let align_mgr = Arc::clone(&manager);
                        let align_id = job.id.clone();
                        let aligner: OutputPathAligner = Arc::new(move |rel| {
                            align_mgr.align_active_job_output_path(
                                &align_id,
                                Some(generation),
                                &rel,
                            )
                        });
                        let ffmpeg_bin = tokio::task::spawn_blocking(move || {
                            streambert_media::ffmpeg::resolve_ffmpeg_path(&data_dir_for_job)
                        })
                        .await
                        .ok()
                        .flatten();
                        download_hls_job_with_aligner(
                            &http_for_job,
                            &store,
                            job.clone(),
                            &dir_for_job,
                            quota_bytes,
                            rx,
                            url_policy,
                            Some(aligner),
                            Some(usage_tracker),
                            ffmpeg_bin,
                            Some(rate_limiter),
                        )
                        .await
                    }
                    DownloadKind::Magnet => {
                        let align_mgr = Arc::clone(&manager);
                        let align_id = job.id.clone();
                        let aligner: OutputPathAligner = Arc::new(move |rel| {
                            align_mgr.align_active_job_output_path(
                                &align_id,
                                Some(generation),
                                &rel,
                            )
                        });
                        let privacy_settings = match privacy_storage {
                            Some(storage_ref) => tokio::task::spawn_blocking(move || {
                                PrivacyFilterSettings::load(&storage_ref).ok()
                            })
                            .await
                            .ok()
                            .flatten(),
                            None => None,
                        };
                        download_magnet_job_with_aligner(
                            &store,
                            job.clone(),
                            &dir_for_job,
                            quota_bytes,
                            rx,
                            Some(aligner),
                            Some(usage_tracker),
                            privacy_settings,
                            Some(rate_limiter),
                        )
                        .await
                    }
                };

                guard.finish_async(Some(outcome)).await;
            });

            let abort_handle = join_handle.abort_handle();
            coord.active.insert(
                job_id,
                ActiveWorker {
                    generation,
                    signal_tx: tx,
                    abort_handle,
                    join_handle: Some(join_handle),
                    intent: WorkerIntent::Run,
                    output_path: job_output_path,
                    p2p_dir,
                },
            );
        }

        drop(coord);
        self.ensure_progress_watcher();
        Ok(())
    }

    fn resolve_magnet_p2p_dir(&self, job: &DownloadJob) -> Option<PathBuf> {
        if job.kind != DownloadKind::Magnet {
            return None;
        }
        let parent = Path::new(&job.output_path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| {
                self.store
                    .get_settings(&self.data_dir)
                    .ok()
                    .map(|s| PathBuf::from(s.download_dir))
            })?;
        Some(magnet_work_dir(&parent, &job.id))
    }

    async fn complete_worker_async(
        self: &Arc<Self>,
        job_id: &str,
        generation: u64,
        outcome: Option<Result<DownloadStatus>>,
    ) -> Result<()> {
        let completed_ok = matches!(outcome, Some(Ok(DownloadStatus::Completed)));
        let mut persist_error: Option<DownloadError> = None;
        let mut err_msg = match outcome {
            Some(Err(err)) => {
                tracing::warn!(job_id = job_id, error = %err, "Download worker failed");
                Some(err.to_string())
            }
            None => {
                tracing::error!(job_id = job_id, "Download worker terminated unexpectedly");
                Some("download worker terminated unexpectedly".to_owned())
            }
            Some(Ok(_)) => None,
        };

        loop {
            let snapshot = {
                let Ok(coord) = self.coordinator.lock() else {
                    return Ok(());
                };
                let Some(worker) = coord.active.get(job_id) else {
                    return Ok(());
                };
                if worker.generation != generation {
                    return Ok(());
                }
                (
                    worker.intent,
                    worker.output_path.clone(),
                    worker.p2p_dir.clone(),
                )
            };

            let (observed_intent, output_path, p2p_dir) = snapshot;

            match observed_intent {
                WorkerIntent::Run => {
                    if let Some(msg) = err_msg.take() {
                        match self.store.get_job_async(job_id.to_owned()).await {
                            Ok(Some(mut current)) => {
                                if matches!(
                                    current.status,
                                    DownloadStatus::Downloading | DownloadStatus::Queued
                                ) {
                                    current.status = DownloadStatus::Failed;
                                    current.error_message = Some(msg);
                                    current.speed_bps = 0;
                                    current.peers = 0;
                                    current.updated_at = Utc::now().timestamp();
                                    record_persist_error(
                                        &mut persist_error,
                                        persist::update_job_async(
                                            &self.store,
                                            "complete_worker_mark_failed",
                                            &current,
                                        )
                                        .await,
                                    );
                                }
                            }
                            Ok(None) => {
                                tracing::error!(
                                    job_id = job_id,
                                    "job row missing while persisting terminal worker failure"
                                );
                                if persist_error.is_none() {
                                    persist_error =
                                        Some(DownloadError::JobNotFound(job_id.to_owned()));
                                }
                            }
                            Err(err) => {
                                tracing::error!(
                                    job_id = job_id,
                                    error = %err,
                                    "failed to read job for terminal worker failure; applying fallback Failed status"
                                );
                                if persist_error.is_none() {
                                    persist_error = Some(err);
                                }
                                record_persist_error(
                                    &mut persist_error,
                                    persist::update_job_status_async(
                                        &self.store,
                                        "complete_worker_mark_failed_fallback",
                                        job_id,
                                        DownloadStatus::Failed,
                                        Some(&msg),
                                    )
                                    .await,
                                );
                            }
                        }
                    }
                }
                WorkerIntent::Pause => {
                    let target_status = if completed_ok {
                        DownloadStatus::Completed
                    } else {
                        DownloadStatus::Paused
                    };
                    record_persist_error(
                        &mut persist_error,
                        persist::update_job_status_async(
                            &self.store,
                            "complete_worker_pause_intent",
                            job_id,
                            target_status,
                            None,
                        )
                        .await,
                    );
                }
                WorkerIntent::Requeue => {
                    record_persist_error(
                        &mut persist_error,
                        persist::update_job_status_async(
                            &self.store,
                            "complete_worker_requeue",
                            job_id,
                            DownloadStatus::Queued,
                            None,
                        )
                        .await,
                    );
                }
                WorkerIntent::CancelAndRequeue => {
                    cleanup_partial_files_async(&output_path, p2p_dir.as_deref()).await;
                    record_persist_error(
                        &mut persist_error,
                        persist::update_job_status_async(
                            &self.store,
                            "complete_worker_cancel_requeue",
                            job_id,
                            DownloadStatus::Queued,
                            None,
                        )
                        .await,
                    );
                }
                WorkerIntent::Cancel => {
                    record_persist_error(
                        &mut persist_error,
                        persist::update_job_status_async(
                            &self.store,
                            "complete_worker_cancel",
                            job_id,
                            DownloadStatus::Cancelled,
                            None,
                        )
                        .await,
                    );
                    cleanup_partial_files_async(&output_path, p2p_dir.as_deref()).await;
                }
                WorkerIntent::Remove { delete_file } => {
                    cleanup_partial_files_async(&output_path, p2p_dir.as_deref()).await;
                    if delete_file {
                        let _ = tokio::fs::remove_file(&output_path).await;
                    }
                }
            }

            let finalized = {
                let Ok(mut coord) = self.coordinator.lock() else {
                    return match persist_error {
                        Some(err) => Err(err),
                        None => Ok(()),
                    };
                };
                let Some(worker) = coord.active.get(job_id) else {
                    return match persist_error {
                        Some(err) => Err(err),
                        None => Ok(()),
                    };
                };
                if worker.generation != generation {
                    return match persist_error {
                        Some(err) => Err(err),
                        None => Ok(()),
                    };
                }
                if worker.intent != observed_intent {
                    // Intent changed (e.g., Pause -> Requeue) while awaiting DB/fs; loop once more.
                    continue;
                }
                coord.active.remove(job_id);
                !coord.shutting_down
            };

            self.invalidate_dir_usage_cache();
            if finalized {
                let mgr = Arc::clone(self);
                if let Err(err) = tokio::task::spawn_blocking(move || {
                    if let Err(err) = mgr.schedule_next() {
                        tracing::error!(
                            error = %err,
                            "schedule_next failed after worker completion"
                        );
                    }
                    mgr.emit_snapshot_immediate();
                })
                .await
                {
                    tracing::error!(
                        error = %err,
                        "worker completion reschedule task failed"
                    );
                }
            }
            return match persist_error {
                Some(err) => Err(err),
                None => Ok(()),
            };
        }
    }

    fn complete_worker(
        self: &Arc<Self>,
        job_id: &str,
        generation: u64,
        outcome: Option<Result<DownloadStatus>>,
    ) {
        let mut cleanup_target: Option<(PathBuf, Option<PathBuf>, bool, String)> = None;
        let mut should_reschedule = false;

        if let Ok(mut coord) = self.coordinator.lock() {
            let matches_gen = coord
                .active
                .get(job_id)
                .map(|w| w.generation == generation)
                .unwrap_or(false);
            if !matches_gen {
                return;
            }
            let Some(worker) = coord.active.remove(job_id) else {
                return;
            };
            should_reschedule = !coord.shutting_down;

            match worker.intent {
                WorkerIntent::Run => {
                    match outcome {
                        Some(Err(err)) => {
                            tracing::warn!(job_id = job_id, error = %err, "Download worker failed");
                            if let Ok(Some(mut current)) = self.store.get_job(job_id) {
                                if matches!(
                                    current.status,
                                    DownloadStatus::Downloading | DownloadStatus::Queued
                                ) {
                                    current.status = DownloadStatus::Failed;
                                    current.error_message = Some(err.to_string());
                                    current.speed_bps = 0;
                                    current.peers = 0;
                                    current.updated_at = Utc::now().timestamp();
                                    drop(persist::update_job(
                                        &self.store,
                                        "complete_worker_sync_mark_failed",
                                        &current,
                                    ));
                                }
                            }
                        }
                        None => {
                            tracing::error!(
                                job_id = job_id,
                                "Download worker terminated unexpectedly"
                            );
                            // Task panicked or was aborted unexpectedly.
                            drop(persist::update_job_status(
                                &self.store,
                                "complete_worker_sync_unexpected_exit",
                                job_id,
                                DownloadStatus::Failed,
                                Some("download worker terminated unexpectedly"),
                            ));
                        }
                        Some(Ok(_)) => {}
                    }
                }
                WorkerIntent::Pause => {
                    let status = if matches!(outcome, Some(Ok(DownloadStatus::Completed))) {
                        DownloadStatus::Completed
                    } else {
                        DownloadStatus::Paused
                    };
                    drop(persist::update_job_status(
                        &self.store,
                        "complete_worker_sync_pause_intent",
                        job_id,
                        status,
                        None,
                    ));
                }
                WorkerIntent::Requeue => {
                    drop(persist::update_job_status(
                        &self.store,
                        "complete_worker_sync_requeue",
                        job_id,
                        DownloadStatus::Queued,
                        None,
                    ));
                }
                WorkerIntent::CancelAndRequeue => {
                    drop(persist::update_job_status(
                        &self.store,
                        "complete_worker_sync_cancel_requeue",
                        job_id,
                        DownloadStatus::Queued,
                        None,
                    ));
                    let cleaning_key = mark_cleaning(&mut coord, &worker.output_path);
                    cleanup_target =
                        Some((worker.output_path, worker.p2p_dir, false, cleaning_key));
                }
                WorkerIntent::Cancel => {
                    drop(persist::update_job_status(
                        &self.store,
                        "complete_worker_sync_cancel",
                        job_id,
                        DownloadStatus::Cancelled,
                        None,
                    ));
                    let cleaning_key = mark_cleaning(&mut coord, &worker.output_path);
                    cleanup_target =
                        Some((worker.output_path, worker.p2p_dir, false, cleaning_key));
                }
                WorkerIntent::Remove { delete_file } => {
                    let cleaning_key = mark_cleaning(&mut coord, &worker.output_path);
                    cleanup_target = Some((
                        worker.output_path,
                        worker.p2p_dir,
                        delete_file,
                        cleaning_key,
                    ));
                }
            }
        }

        if let Some((output_path, p2p_dir, delete_output, cleaning_key)) = cleanup_target {
            let _cleaning_guard = CleaningPathGuard {
                coordinator: &self.coordinator,
                key: cleaning_key,
            };
            cleanup_partial_files(&output_path, p2p_dir.as_deref());
            if delete_output && output_path.exists() {
                let _ = std::fs::remove_file(&output_path);
            }
        }

        self.invalidate_dir_usage_cache();
        if should_reschedule {
            if let Err(err) = self.schedule_next() {
                tracing::error!(
                    error = %err,
                    "schedule_next failed after worker completion"
                );
            }
            self.emit_snapshot_immediate();
        }
    }
}

fn record_persist_error(slot: &mut Option<DownloadError>, result: Result<()>) {
    if let Err(err) = result {
        if slot.is_none() {
            *slot = Some(err);
        }
    }
}

fn snapshot_signature(jobs: &[DownloadJob]) -> Vec<JobProgressSignature> {
    jobs.iter()
        .map(|j| {
            (
                j.id.clone(),
                j.status,
                j.bytes_downloaded,
                j.total_bytes,
                j.segments_done,
                j.segments_total,
                j.peers,
                j.speed_bps,
                j.output_path.clone(),
                j.updated_at,
            )
        })
        .collect()
}

/// Canonical comparison key for reserved output paths: case-insensitive on Windows
/// where `Movie.mp4` and `movie.mp4` name the same file.
fn reserved_path_key(path: &Path) -> String {
    normalize_for_prefix_cmp(path)
        .to_string_lossy()
        .into_owned()
}

fn collect_reserved_paths(
    coord: &CoordinatorState,
    exclude_job_id: Option<&str>,
    out: &mut HashSet<String>,
) {
    for (id, worker) in &coord.active {
        if exclude_job_id == Some(id.as_str()) {
            continue;
        }
        out.insert(reserved_path_key(&worker.output_path));
    }
    for path in coord.cleaning_paths.keys() {
        out.insert(reserved_path_key(Path::new(path)));
    }
}

fn mark_cleaning(coord: &mut CoordinatorState, path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    *coord.cleaning_paths.entry(key.clone()).or_insert(0) += 1;
    key
}

fn unmark_cleaning(coord: &mut CoordinatorState, key: &str) {
    if let Some(count) = coord.cleaning_paths.get_mut(key) {
        if *count <= 1 {
            coord.cleaning_paths.remove(key);
        } else {
            *count -= 1;
        }
    }
}

struct CleaningPathGuard<'a> {
    coordinator: &'a Mutex<CoordinatorState>,
    key: String,
}

impl Drop for CleaningPathGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut coord) = self.coordinator.lock() {
            unmark_cleaning(&mut coord, &self.key);
        }
    }
}

struct WorkerCleanupGuard {
    manager: Arc<DownloadManager>,
    job_id: String,
    generation: u64,
    finished: bool,
}

impl WorkerCleanupGuard {
    async fn finish_async(&mut self, outcome: Option<Result<DownloadStatus>>) {
        self.finished = true;
        if let Err(err) = self
            .manager
            .complete_worker_async(&self.job_id, self.generation, outcome)
            .await
        {
            tracing::error!(
                job_id = %self.job_id,
                error = %err,
                "failed to persist terminal worker status"
            );
        }
    }
}

impl Drop for WorkerCleanupGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.manager
                .complete_worker(&self.job_id, self.generation, None);
        }
    }
}

async fn cleanup_partial_files_async(output_path: &Path, p2p_dir: Option<&Path>) {
    for temp_path in [
        part_path_for(output_path),
        hls_audio_part_path(output_path),
        hls_mux_part_path(output_path),
    ] {
        if tokio::fs::try_exists(&temp_path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(&temp_path).await;
        }
    }
    if let Some(dir) = p2p_dir {
        for attempt in 0..8 {
            if !tokio::fs::try_exists(dir).await.unwrap_or(false) {
                break;
            }
            match tokio::fs::remove_dir_all(dir).await {
                Ok(()) => break,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) if attempt < 7 => {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(_) => break,
            }
        }
    }
}

fn cleanup_partial_files(output_path: &Path, p2p_dir: Option<&Path>) {
    for temp_path in [
        part_path_for(output_path),
        hls_audio_part_path(output_path),
        hls_mux_part_path(output_path),
    ] {
        if temp_path.exists() {
            let _ = std::fs::remove_file(&temp_path);
        }
    }
    if let Some(dir) = p2p_dir {
        if dir.exists() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn validate_download_settings(
    settings: DownloadSettings,
    data_dir: &Path,
) -> Result<DownloadSettings> {
    let raw_trimmed = settings.download_dir.trim();
    if raw_trimmed.contains('\0') {
        return Err(DownloadError::InvalidInput(
            "download directory contains invalid null byte".to_owned(),
        ));
    }
    let mut normalized = settings.normalized(data_dir);
    let validated_dir = validate_and_prepare_download_dir(&normalized.download_dir, data_dir)?;
    normalized.download_dir = validated_dir.to_string_lossy().into_owned();
    Ok(normalized)
}

fn load_validated_settings(store: &DownloadStore, data_dir: &Path) -> Result<DownloadSettings> {
    let settings = store.get_settings(data_dir)?;
    let original_dir = settings.download_dir.clone();
    let validated = validate_download_settings(settings, data_dir)?;
    if validated.download_dir != original_dir {
        store.save_settings(&validated)?;
    }
    Ok(validated)
}

fn validate_and_prepare_download_dir(raw: &str, data_dir: &Path) -> Result<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(DownloadError::InvalidInput(
            "download directory must not be empty".to_owned(),
        ));
    }

    let candidate = Path::new(trimmed);
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(DownloadError::InvalidInput(
            "download directory must not contain '..' path segments".to_owned(),
        ));
    }
    if !candidate.is_absolute() {
        return Err(DownloadError::InvalidInput(
            "download directory must be an absolute path".to_owned(),
        ));
    }
    let canonical_data_dir =
        std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if is_forbidden_system_path(candidate)
        || is_forbidden_data_dir_path(candidate, data_dir)
        || is_forbidden_data_dir_path(candidate, &canonical_data_dir)
    {
        return Err(DownloadError::InvalidInput(
            "download directory points to a protected system or internal app directory".to_owned(),
        ));
    }
    if candidate.exists() && !candidate.is_dir() {
        return Err(DownloadError::InvalidInput(
            "download directory path points to an existing file".to_owned(),
        ));
    }
    if let Some(resolved) = resolve_existing_path(candidate) {
        if is_forbidden_system_path(&resolved)
            || is_forbidden_data_dir_path(&resolved, data_dir)
            || is_forbidden_data_dir_path(&resolved, &canonical_data_dir)
        {
            return Err(DownloadError::InvalidInput(
                "download directory points to a protected system or internal app directory"
                    .to_owned(),
            ));
        }
    }

    std::fs::create_dir_all(candidate)?;
    let canonical = std::fs::canonicalize(candidate)?;
    if !canonical.is_dir() {
        return Err(DownloadError::InvalidInput(
            "download directory is not a directory".to_owned(),
        ));
    }
    if is_forbidden_system_path(&canonical)
        || is_forbidden_data_dir_path(&canonical, data_dir)
        || is_forbidden_data_dir_path(&canonical, &canonical_data_dir)
    {
        return Err(DownloadError::InvalidInput(
            "download directory points to a protected system or internal app directory".to_owned(),
        ));
    }

    // Verify the directory is writable using an exclusive temp probe file.
    probe_dir_writable(&canonical)?;

    Ok(strip_windows_verbatim_prefix(canonical))
}

/// Resolves symlinks/junctions in the existing portion of `candidate` without
/// creating anything, so forbidden-path checks can run before `create_dir_all`.
fn resolve_existing_path(candidate: &Path) -> Option<PathBuf> {
    if candidate.exists() {
        return std::fs::canonicalize(candidate).ok();
    }
    let mut ancestor = candidate.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() {
            return None;
        }
        if dir.exists() {
            let canonical_dir = std::fs::canonicalize(dir).ok()?;
            let relative = candidate.strip_prefix(dir).ok()?;
            return Some(canonical_dir.join(relative));
        }
        ancestor = dir.parent();
    }
    None
}

fn probe_dir_writable(dir: &Path) -> Result<()> {
    let probe_path = dir.join(format!(".streambert_probe_{}", Uuid::new_v4()));
    let probe = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_path)?;
    drop(probe);
    let _ = std::fs::remove_file(&probe_path);
    Ok(())
}

fn is_download_dir_available(raw: &str, data_dir: &Path) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    let candidate = Path::new(trimmed);
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || !candidate.is_absolute()
    {
        return false;
    }
    let canonical_data_dir =
        std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if is_forbidden_system_path(candidate)
        || is_forbidden_data_dir_path(candidate, data_dir)
        || is_forbidden_data_dir_path(candidate, &canonical_data_dir)
    {
        return false;
    }
    if candidate.exists() {
        if !candidate.is_dir() {
            return false;
        }
        let Ok(canonical) = std::fs::canonicalize(candidate) else {
            return false;
        };
        if !canonical.is_dir()
            || is_forbidden_system_path(&canonical)
            || is_forbidden_data_dir_path(&canonical, data_dir)
            || is_forbidden_data_dir_path(&canonical, &canonical_data_dir)
        {
            return false;
        }
        return probe_dir_writable(&canonical).is_ok();
    }

    let mut ancestor = candidate.parent();
    while let Some(dir) = ancestor {
        if dir.as_os_str().is_empty() {
            return false;
        }
        if dir.exists() {
            if !dir.is_dir() {
                return false;
            }
            let Ok(canonical_dir) = std::fs::canonicalize(dir) else {
                return false;
            };
            let Ok(relative) = candidate.strip_prefix(dir) else {
                return false;
            };
            let resolved = canonical_dir.join(relative);
            if is_forbidden_system_path(&resolved)
                || is_forbidden_data_dir_path(&resolved, data_dir)
                || is_forbidden_data_dir_path(&resolved, &canonical_data_dir)
            {
                return false;
            }
            return probe_dir_writable(&canonical_dir).is_ok();
        }
        ancestor = dir.parent();
    }
    false
}

/// Normalizes a path for prefix comparison (stripping verbatim prefixes and lowercasing on Windows).
pub fn normalize_for_prefix_cmp(path: &Path) -> PathBuf {
    let cleaned = strip_windows_verbatim_prefix(path.to_path_buf());
    #[cfg(windows)]
    {
        let raw = cleaned.to_string_lossy().replace('/', "\\");
        let normalized = if raw
            .as_bytes()
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(br"\\?\UNC\"))
        {
            format!(r"\\{}", &raw[8..])
        } else {
            raw
        };
        PathBuf::from(normalized.to_ascii_lowercase())
    }
    #[cfg(not(windows))]
    {
        cleaned
    }
}

fn is_forbidden_data_dir_path(candidate: &Path, data_dir: &Path) -> bool {
    let norm_candidate = normalize_for_prefix_cmp(candidate);
    let norm_data = normalize_for_prefix_cmp(data_dir);
    if norm_candidate == norm_data {
        return true;
    }
    if norm_candidate.starts_with(&norm_data) {
        let norm_downloads = norm_data.join("downloads");
        let norm_p2p = norm_downloads.join(".p2p");
        return !norm_candidate.starts_with(&norm_downloads)
            || norm_candidate.starts_with(&norm_p2p);
    }
    false
}

fn is_forbidden_system_path(path: &Path) -> bool {
    let cleaned = strip_windows_verbatim_prefix(path.to_path_buf());
    let raw_str = cleaned.to_string_lossy();

    #[cfg(windows)]
    {
        let lower = raw_str
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase();
        let mut forbidden: Vec<String> = vec![
            r"c:\windows".to_owned(),
            r"c:\program files".to_owned(),
            r"c:\program files (x86)".to_owned(),
            r"c:\programdata".to_owned(),
            r"c:\$recycle.bin".to_owned(),
            r"c:\system volume information".to_owned(),
        ];
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            let clean = sys_root
                .trim()
                .replace('/', "\\")
                .trim_end_matches('\\')
                .to_ascii_lowercase();
            if !clean.is_empty() && !forbidden.contains(&clean) {
                forbidden.push(clean);
            }
        }
        forbidden
            .iter()
            .any(|prefix| lower == *prefix || lower.starts_with(&format!("{prefix}\\")))
    }

    #[cfg(not(windows))]
    {
        const UNIX_FORBIDDEN: &[&str] = &[
            "/etc",
            "/private/etc",
            "/proc",
            "/sys",
            "/dev",
            "/boot",
            "/sbin",
            "/usr/sbin",
            "/bin",
            "/usr/bin",
            "/System",
            "/Library",
        ];
        UNIX_FORBIDDEN
            .iter()
            .any(|prefix| raw_str == *prefix || raw_str.starts_with(&format!("{prefix}/")))
    }
}

#[cfg(target_os = "windows")]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

#[cfg(not(target_os = "windows"))]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

fn ext_from_url_path(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    KNOWN_MEDIA_EXTENSIONS
        .iter()
        .copied()
        .find(|ext| lower.ends_with(&format!(".{ext}")))
}

fn allocate_unique_output_path(
    dir: &Path,
    sanitized_filename: &str,
    reserved: &mut HashSet<String>,
) -> String {
    let candidate = dir.join(sanitized_filename);
    let candidate_str = candidate.to_string_lossy().into_owned();
    let candidate_key = reserved_path_key(&candidate);
    if !reserved.contains(&candidate_key)
        && !candidate.exists()
        && !part_path_for(&candidate).exists()
        && !hls_audio_part_path(&candidate).exists()
        && !hls_mux_part_path(&candidate).exists()
    {
        reserved.insert(candidate_key);
        return candidate_str;
    }

    let path = Path::new(sanitized_filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("mp4");

    let mut suffix: u32 = 2;
    loop {
        let alt = dir.join(format!("{stem}_{suffix}.{ext}"));
        let alt_str = alt.to_string_lossy().into_owned();
        let alt_key = reserved_path_key(&alt);
        if !reserved.contains(&alt_key)
            && !alt.exists()
            && !part_path_for(&alt).exists()
            && !hls_audio_part_path(&alt).exists()
            && !hls_mux_part_path(&alt).exists()
        {
            reserved.insert(alt_key);
            return alt_str;
        }
        suffix = suffix.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn test_is_download_dir_available_does_not_create_and_rejects_invalid_paths() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).expect("data mkdir");
        let existing = temp.path().join("existing");
        std::fs::create_dir_all(&existing).expect("mkdir");
        let missing_nested = temp.path().join("new-parent").join("nested");
        let file_path = temp.path().join("blocker.txt");
        std::fs::write(&file_path, b"x").expect("write");

        assert!(is_download_dir_available(
            &existing.to_string_lossy(),
            &data_dir
        ));
        assert!(is_download_dir_available(
            &missing_nested.to_string_lossy(),
            &data_dir
        ));
        assert!(
            !missing_nested.exists(),
            "availability probe must not create dirs"
        );
        assert!(!is_download_dir_available(
            &file_path.to_string_lossy(),
            &data_dir
        ));
        assert!(!is_download_dir_available("", &data_dir));
        assert!(!is_download_dir_available("relative/path", &data_dir));
        assert!(!is_download_dir_available(
            &format!("{}/../escape", data_dir.to_string_lossy()),
            &data_dir
        ));
    }

    #[tokio::test]
    async fn test_complete_worker_retries_transient_terminal_status_write() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("mkdir");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");

        let output_path = dl_dir.join("completed.mp4");
        let job = DownloadJob {
            id: "terminal-status-retry".to_owned(),
            title: "Terminal Status Retry".to_owned(),
            url: "https://example.com/completed.mp4".to_owned(),
            referer: None,
            kind: DownloadKind::Http,
            status: DownloadStatus::Downloading,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: output_path.to_string_lossy().into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_job(&job).expect("insert job");

        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");

        let (signal_tx, _signal_rx) = watch::channel(ControlSignal::Run);
        let dummy = tokio::spawn(async {});
        {
            let mut coord = manager.coordinator.lock().expect("coord lock");
            coord.active.insert(
                "terminal-status-retry".to_owned(),
                ActiveWorker {
                    generation: 1,
                    signal_tx,
                    abort_handle: dummy.abort_handle(),
                    join_handle: None,
                    intent: WorkerIntent::Pause,
                    output_path,
                    p2p_dir: None,
                },
            );
        }

        manager.store.inject_job_write_failures(1);
        manager
            .complete_worker_async(
                "terminal-status-retry",
                1,
                Some(Ok(DownloadStatus::Completed)),
            )
            .await
            .expect("terminal status should persist after one retry");

        let persisted = manager
            .store
            .get_job("terminal-status-retry")
            .expect("read job")
            .expect("job exists");
        assert_eq!(persisted.status, DownloadStatus::Completed);
        assert!(
            manager.store.job_write_attempts() >= 2,
            "terminal status write must be retried"
        );
    }

    fn make_manager_test_job(
        id: &str,
        status: DownloadStatus,
        output_path: PathBuf,
    ) -> DownloadJob {
        DownloadJob {
            id: id.to_owned(),
            title: "Manager Test Job".to_owned(),
            url: "https://example.com/manager-test.mp4".to_owned(),
            referer: None,
            kind: DownloadKind::Http,
            status,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: output_path.to_string_lossy().into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 1,
            updated_at: 1,
        }
    }

    fn insert_active_worker(
        manager: &Arc<DownloadManager>,
        job_id: &str,
        intent: WorkerIntent,
        output_path: PathBuf,
    ) {
        let (signal_tx, _signal_rx) = watch::channel(ControlSignal::Run);
        let dummy = tokio::spawn(async {});
        let mut coord = manager.coordinator.lock().expect("coord lock");
        coord.active.insert(
            job_id.to_owned(),
            ActiveWorker {
                generation: 1,
                signal_tx,
                abort_handle: dummy.abort_handle(),
                join_handle: None,
                intent,
                output_path,
                p2p_dir: None,
            },
        );
    }

    #[tokio::test]
    async fn test_complete_worker_failure_surfaces_missing_job_row() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");
        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");
        let output_path = dl_dir.join("missing-row.mp4");
        let job = make_manager_test_job(
            "missing-terminal-row",
            DownloadStatus::Downloading,
            output_path.clone(),
        );
        manager.store.insert_job(&job).expect("insert job");
        insert_active_worker(&manager, &job.id, WorkerIntent::Run, output_path);
        manager.store.delete_job(&job.id).expect("delete row");

        let err = manager
            .complete_worker_async(
                &job.id,
                1,
                Some(Err(DownloadError::Http("terminal boom".to_owned()))),
            )
            .await
            .expect_err("missing job row must surface a persistence error");
        assert!(
            matches!(err, DownloadError::JobNotFound(_)),
            "expected JobNotFound, got {err:?}"
        );
        let coord = manager.coordinator.lock().expect("coord lock");
        assert!(!coord.active.contains_key(&job.id));
    }

    #[tokio::test]
    async fn test_complete_worker_failure_read_error_falls_back_to_conditional_failed_status() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");
        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");
        let output_path = dl_dir.join("read-failure.mp4");
        let job = make_manager_test_job(
            "read-failure-terminal",
            DownloadStatus::Downloading,
            output_path.clone(),
        );
        manager.store.insert_job(&job).expect("insert job");
        insert_active_worker(&manager, &job.id, WorkerIntent::Run, output_path);

        manager.store.inject_job_read_failures(1);
        let err = manager
            .complete_worker_async(
                &job.id,
                1,
                Some(Err(DownloadError::Http("terminal boom".to_owned()))),
            )
            .await
            .expect_err("read failure must be surfaced");
        assert!(
            matches!(err, DownloadError::Io(_)),
            "expected Io error, got {err:?}"
        );
        assert_eq!(manager.store.job_read_attempts(), 1);

        let persisted = manager
            .store
            .get_job(&job.id)
            .expect("read job")
            .expect("job exists");
        assert_eq!(persisted.status, DownloadStatus::Failed);
        assert_eq!(
            persisted.error_message.as_deref(),
            Some("HTTP error: terminal boom")
        );
    }

    #[tokio::test]
    async fn test_shutdown_requeue_falls_back_when_job_read_fails() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("mkdir");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: true,
            })
            .expect("settings");
        let output_path = dl_dir.join("shutdown-requeue.mp4");
        let job = make_manager_test_job(
            "shutdown-read-failure",
            DownloadStatus::Paused,
            output_path.clone(),
        );
        store.insert_job(&job).expect("insert paused job");

        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");
        insert_active_worker(&manager, &job.id, WorkerIntent::Run, output_path);

        manager.store.inject_job_read_failures(1);
        manager.shutdown().await;

        let persisted = manager
            .store
            .get_job(&job.id)
            .expect("read job")
            .expect("job exists");
        assert_eq!(
            persisted.status,
            DownloadStatus::Queued,
            "shutdown auto-resume must requeue known running jobs when the read fails"
        );
    }

    #[tokio::test]
    async fn test_shutdown_requeue_falls_back_when_job_update_fails() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("mkdir");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: true,
            })
            .expect("settings");
        let output_path = dl_dir.join("shutdown-update-failure.mp4");
        let job = make_manager_test_job(
            "shutdown-update-requeue",
            DownloadStatus::Paused,
            output_path.clone(),
        );
        store.insert_job(&job).expect("insert paused job");

        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");
        insert_active_worker(&manager, &job.id, WorkerIntent::Run, output_path);

        // Exhaust the primary helper's three attempts; the bounded fallback requeues the job.
        manager.store.inject_job_write_failures(3);
        manager.shutdown().await;

        let persisted = manager
            .store
            .get_job(&job.id)
            .expect("read job")
            .expect("job exists");
        assert_eq!(
            persisted.status,
            DownloadStatus::Queued,
            "shutdown auto-resume must requeue running jobs after a transient update failure"
        );
    }

    #[tokio::test]
    async fn test_retry_succeeds_while_failed_worker_still_exiting() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/recovered.mp4"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"RECOVERED".to_vec()))
            .mount(&server)
            .await;

        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("mkdir");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");

        let output_path = dl_dir.join("recovered.mp4");
        let job = DownloadJob {
            id: "failed-exiting-1".to_owned(),
            title: "Recovered Item".to_owned(),
            url: format!("{}/recovered.mp4", server.uri()),
            referer: None,
            kind: DownloadKind::Http,
            status: DownloadStatus::Failed,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: output_path.to_string_lossy().into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 0,
            segments_total: None,
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: Some("upstream 500".to_owned()),
            etag: None,
            last_modified: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_job(&job).expect("insert failed job");

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(streambert_core::url_guard::safe_redirect_policy(
                UrlPolicy::AllowLoopbackForTests,
                10,
            ))
            .build()
            .expect("client");

        let manager = DownloadManager::new_with_policy(
            store,
            client,
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");

        let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
        let completed_tx = std::sync::Mutex::new(Some(completed_tx));
        manager.set_snapshot_listener(Arc::new(move |snap| {
            let mut guard = completed_tx.lock().expect("completed lock");
            if let Some(tx) = guard.take() {
                if let Some(job) = snap
                    .jobs
                    .into_iter()
                    .find(|j| j.id == "failed-exiting-1" && j.status == DownloadStatus::Completed)
                {
                    let _ = tx.send(job);
                } else {
                    *guard = Some(tx);
                }
            }
        }));

        let (signal_tx, _signal_rx) = watch::channel(ControlSignal::Run);
        let dummy = tokio::spawn(async {});
        let abort_handle = dummy.abort_handle();
        {
            let mut coord = manager.coordinator.lock().expect("coord lock");
            coord.active.insert(
                "failed-exiting-1".to_owned(),
                ActiveWorker {
                    generation: 1,
                    signal_tx,
                    abort_handle,
                    join_handle: None,
                    intent: WorkerIntent::Run,
                    output_path: output_path.clone(),
                    p2p_dir: None,
                },
            );
        }

        let retried = manager
            .retry("failed-exiting-1")
            .expect("retry while failed worker exits");
        assert_eq!(retried.status, DownloadStatus::Queued);
        assert_eq!(retried.retries, 1);
        {
            let coord = manager.coordinator.lock().expect("coord lock");
            assert_eq!(
                coord.active.get("failed-exiting-1").map(|w| w.intent),
                Some(WorkerIntent::Requeue)
            );
        }

        manager
            .complete_worker_async(
                "failed-exiting-1",
                1,
                Some(Err(DownloadError::Http("stale".to_owned()))),
            )
            .await
            .expect("worker completion should persist");

        let completed = tokio::time::timeout(Duration::from_secs(10), completed_rx)
            .await
            .expect("job must complete after exiting worker finishes")
            .expect("completion snapshot sender alive");
        assert_eq!(completed.retries, 1);
        assert_eq!(std::fs::read(&output_path).unwrap(), b"RECOVERED");
    }

    #[test]
    fn test_dir_usage_cache_expires_after_ttl() {
        let temp = tempfile::tempdir().expect("tempdir");
        let dl_dir = temp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).expect("mkdir");
        let store = DownloadStore::open(temp.path().join("dl.db")).expect("store");
        store
            .save_settings(&DownloadSettings {
                download_dir: dl_dir.to_string_lossy().into_owned(),
                max_concurrent: 1,
                disk_quota_mb: 0,
                speed_limit_kbps: 0,
                auto_resume_on_startup: false,
            })
            .expect("settings");

        let manager = DownloadManager::new_with_policy(
            store,
            reqwest::Client::new(),
            temp.path().to_path_buf(),
            UrlPolicy::AllowLoopbackForTests,
        )
        .expect("manager");
        let now = Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
        let now_cb = Arc::clone(&now);
        let tracker = manager.dir_usage_tracker();
        tracker.set_ttl(Duration::from_millis(200));
        tracker.set_clock(Arc::new(move || *now_cb.lock().expect("clock")));

        let snap1 = manager.snapshot().expect("snap1");
        assert_eq!(snap1.disk_used_bytes, 0);

        std::fs::write(dl_dir.join("added.bin"), vec![0u8; 777]).expect("write file");
        let snap2 = manager.snapshot().expect("snap2");
        assert_eq!(snap2.disk_used_bytes, 0);

        {
            let mut clock = now.lock().expect("clock");
            *clock += Duration::from_millis(201);
        }
        let snap3 = manager.snapshot().expect("snap3");
        assert_eq!(snap3.disk_used_bytes, 777);
    }

    #[cfg(windows)]
    #[test]
    fn test_allocate_unique_output_path_avoids_case_only_collision() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut reserved = HashSet::new();

        let first = allocate_unique_output_path(temp.path(), "Movie.mp4", &mut reserved);
        let second = allocate_unique_output_path(temp.path(), "movie.mp4", &mut reserved);

        assert_ne!(first.to_ascii_lowercase(), second.to_ascii_lowercase());
        assert!(second.ends_with("movie_2.mp4"), "unexpected path {second}");
    }

    #[cfg(windows)]
    #[test]
    fn test_allocate_unique_output_path_checks_pre_normalized_reservations() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut reserved = HashSet::new();
        let existing = temp.path().join("Movie.mp4");
        reserved.insert(reserved_path_key(&existing));

        let allocated = allocate_unique_output_path(temp.path(), "movie.mp4", &mut reserved);
        assert!(
            allocated.ends_with("movie_2.mp4"),
            "unexpected path {allocated}"
        );
    }
}
