use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use chrono::Utc;
use librqbit::Session;
use tokio::sync::{watch, OnceCell};
use url::Url;
use uuid::Uuid;

use crate::error::{DownloadError, Result};
use crate::hls::download_hls_job;
use crate::http_dl::{download_http_job, part_path_for, ControlSignal};
use crate::magnet_dl::{download_magnet_job, magnet_work_dir};
use crate::quota::{calculate_dir_usage, check_quota_allows};
use crate::store::DownloadStore;
use crate::tools::detect_download_tools;
use crate::types::{
    sanitize_filename, validate_download_source, DownloadJob, DownloadKind, DownloadQueueSnapshot,
    DownloadSettings, DownloadStatus, EnqueueDownloadRequest,
};

const KNOWN_MEDIA_EXTENSIONS: &[&str] = &["mp4", "mkv", "webm", "mov", "m4v", "avi", "ts"];

/// Coordinates persistent offline downloads with bounded concurrency (`1x`–`4x`).
pub struct DownloadManager {
    store: Arc<DownloadStore>,
    http: RwLock<reqwest::Client>,
    data_dir: PathBuf,
    p2p_session: Arc<OnceCell<Arc<Session>>>,
    active: Mutex<HashMap<String, watch::Sender<ControlSignal>>>,
    schedule_lock: Mutex<()>,
}

impl DownloadManager {
    /// Creates a [`DownloadManager`], recovering any interrupted jobs as `Paused`.
    pub fn new(
        store: DownloadStore,
        http: reqwest::Client,
        data_dir: PathBuf,
    ) -> Result<Arc<Self>> {
        let _ = store.reset_in_flight_to_paused()?;
        Ok(Arc::new(Self {
            store: Arc::new(store),
            http: RwLock::new(http),
            data_dir,
            p2p_session: Arc::new(OnceCell::new()),
            active: Mutex::new(HashMap::new()),
            schedule_lock: Mutex::new(()),
        }))
    }

    /// Updates the shared HTTP client, e.g. when DNS-over-HTTPS settings change.
    pub fn update_http_client(&self, http: reqwest::Client) {
        if let Ok(mut guard) = self.http.write() {
            *guard = http;
        }
    }

    /// Returns the complete queue snapshot, disk usage metrics, and detected external tools.
    pub fn snapshot(&self) -> Result<DownloadQueueSnapshot> {
        let settings = self.store.get_settings(&self.data_dir)?;
        let jobs = self.store.list_jobs()?;
        let disk_used_bytes = calculate_dir_usage(Path::new(&settings.download_dir));
        let disk_quota_bytes = settings.quota_bytes();
        let tools = detect_download_tools(&self.data_dir);
        Ok(DownloadQueueSnapshot {
            jobs,
            settings,
            disk_used_bytes,
            disk_quota_bytes,
            tools,
        })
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
        let settings = self.store.get_settings(&self.data_dir)?;
        let download_dir = PathBuf::from(&settings.download_dir);
        std::fs::create_dir_all(&download_dir)?;

        let disk_used = calculate_dir_usage(&download_dir);
        check_quota_allows(disk_used, 1, settings.quota_bytes())?;

        let existing_paths: HashSet<String> = self
            .store
            .list_jobs()?
            .into_iter()
            .map(|j| j.output_path)
            .collect();
        let mut reserved = existing_paths;
        let mut created = Vec::with_capacity(reqs.len());

        for req in reqs {
            let title = req.title.trim();
            if title.is_empty() {
                return Err(DownloadError::InvalidInput(
                    "download title cannot be empty".to_owned(),
                ));
            }
            let (normalized_url, kind) = validate_download_source(&req.url)?;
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

            let now = Utc::now().timestamp();
            let job = DownloadJob {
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
                created_at: now,
                updated_at: now,
            };
            self.store.insert_job(&job)?;
            created.push(job);
        }

        self.schedule_next()?;
        Ok(created)
    }

    /// Pauses an active or queued download job while keeping its `.part` file.
    pub fn pause(&self, id: &str) -> Result<DownloadJob> {
        let mut job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

        if let Ok(guard) = self.active.lock() {
            if let Some(tx) = guard.get(id) {
                let _ = tx.send(ControlSignal::Pause);
            }
        }

        if job.status == DownloadStatus::Queued || job.status == DownloadStatus::Downloading {
            job.status = DownloadStatus::Paused;
            job.updated_at = Utc::now().timestamp();
            self.store.update_job(&job)?;
        }
        Ok(job)
    }

    /// Re-queues a paused or failed download job and triggers scheduling.
    pub fn resume(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let mut job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        if job.status == DownloadStatus::Paused || job.status == DownloadStatus::Failed {
            job.status = DownloadStatus::Queued;
            job.error_message = None;
            job.updated_at = Utc::now().timestamp();
            self.store.update_job(&job)?;
            self.schedule_next()?;
        }
        self.store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))
    }

    /// Increments the retry counter and re-queues a failed or cancelled download job.
    pub fn retry(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let mut job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;
        job.retries = job.retries.saturating_add(1);
        job.status = DownloadStatus::Queued;
        job.error_message = None;
        job.updated_at = Utc::now().timestamp();
        self.store.update_job(&job)?;
        self.schedule_next()?;
        self.store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))
    }

    /// Cancels a download job and deletes any partial `.part` file.
    pub fn cancel(self: &Arc<Self>, id: &str) -> Result<DownloadJob> {
        let mut job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

        if let Ok(guard) = self.active.lock() {
            if let Some(tx) = guard.get(id) {
                let _ = tx.send(ControlSignal::Cancel);
            }
        }

        let part_path = part_path_for(Path::new(&job.output_path));
        if part_path.exists() {
            let _ = std::fs::remove_file(&part_path);
        }
        if job.kind == DownloadKind::Magnet {
            if let Ok(settings) = self.store.get_settings(&self.data_dir) {
                let p2p_dir = magnet_work_dir(Path::new(&settings.download_dir), id);
                if p2p_dir.exists() {
                    let _ = std::fs::remove_dir_all(&p2p_dir);
                }
            }
        }

        job.status = DownloadStatus::Cancelled;
        job.updated_at = Utc::now().timestamp();
        self.store.update_job(&job)?;
        self.schedule_next()?;
        Ok(job)
    }

    /// Removes a download job from SQLite and optionally deletes downloaded files.
    pub fn remove(self: &Arc<Self>, id: &str, delete_file: bool) -> Result<()> {
        let job = self
            .store
            .get_job(id)?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

        if let Ok(guard) = self.active.lock() {
            if let Some(tx) = guard.get(id) {
                let _ = tx.send(ControlSignal::Cancel);
            }
        }

        let output_path = PathBuf::from(&job.output_path);
        let part_path = part_path_for(&output_path);
        if part_path.exists() {
            let _ = std::fs::remove_file(&part_path);
        }
        if job.kind == DownloadKind::Magnet {
            if let Ok(settings) = self.store.get_settings(&self.data_dir) {
                let p2p_dir = magnet_work_dir(Path::new(&settings.download_dir), id);
                if p2p_dir.exists() {
                    let _ = std::fs::remove_dir_all(&p2p_dir);
                }
            }
        }
        if delete_file && output_path.exists() {
            let _ = std::fs::remove_file(&output_path);
        }

        self.store.delete_job(id)?;
        self.schedule_next()?;
        Ok(())
    }

    /// Removes all completed and cancelled jobs from the queue history.
    pub fn clear_completed(&self) -> Result<usize> {
        self.store.clear_completed()
    }

    /// Persists updated download settings (clamping concurrency `1..=4`) and fills free worker slots.
    pub fn update_settings(
        self: &Arc<Self>,
        settings: DownloadSettings,
    ) -> Result<DownloadSettings> {
        let normalized = settings.normalized(&self.data_dir);
        std::fs::create_dir_all(Path::new(&normalized.download_dir))?;
        self.store.save_settings(&normalized)?;
        self.schedule_next()?;
        Ok(normalized)
    }

    fn schedule_next(self: &Arc<Self>) -> Result<()> {
        let _sched = self
            .schedule_lock
            .lock()
            .map_err(|_| DownloadError::InvalidInput("scheduler mutex poisoned".to_owned()))?;
        let settings = self.store.get_settings(&self.data_dir)?;
        let max_workers = usize::from(settings.max_concurrent.clamp(1, 4));
        let download_dir = PathBuf::from(&settings.download_dir);
        let quota_bytes = settings.quota_bytes();

        loop {
            let running_count = self
                .active
                .lock()
                .map_err(|_| DownloadError::InvalidInput("active map mutex poisoned".to_owned()))?
                .len();
            if running_count >= max_workers {
                break;
            }
            let Some(mut job) = self.store.next_queued_job()? else {
                break;
            };
            let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
                DownloadError::InvalidInput("async download runtime is not active".to_owned())
            })?;

            job.status = DownloadStatus::Downloading;
            job.error_message = None;
            job.updated_at = Utc::now().timestamp();
            self.store.update_job(&job)?;

            let (tx, rx) = watch::channel(ControlSignal::Run);
            {
                let mut guard = self.active.lock().map_err(|_| {
                    DownloadError::InvalidInput("active map mutex poisoned".to_owned())
                })?;
                guard.insert(job.id.clone(), tx);
            }

            let manager = Arc::clone(self);
            let store = Arc::clone(&self.store);
            let http = self
                .http
                .read()
                .map_err(|_| DownloadError::InvalidInput("http lock poisoned".to_owned()))?
                .clone();
            let dir_for_job = download_dir.clone();
            let p2p_session = Arc::clone(&self.p2p_session);
            let data_dir_for_job = self.data_dir.clone();

            runtime.spawn(async move {
                let job_id = job.id.clone();
                let outcome = match job.kind {
                    DownloadKind::Http => {
                        download_http_job(&http, &store, job.clone(), &dir_for_job, quota_bytes, rx)
                            .await
                    }
                    DownloadKind::Hls => {
                        download_hls_job(&http, &store, job.clone(), &dir_for_job, quota_bytes, rx)
                            .await
                    }
                    DownloadKind::Magnet => {
                        download_magnet_job(
                            &p2p_session,
                            &data_dir_for_job,
                            &store,
                            job.clone(),
                            &dir_for_job,
                            quota_bytes,
                            rx,
                        )
                        .await
                    }
                };

                if let Err(err) = outcome {
                    if let Ok(Some(mut current)) = store.get_job(&job_id) {
                        if current.status == DownloadStatus::Downloading
                            || current.status == DownloadStatus::Queued
                        {
                            current.status = DownloadStatus::Failed;
                            current.error_message = Some(err.to_string());
                            current.updated_at = Utc::now().timestamp();
                            let _ = store.update_job(&current);
                        }
                    }
                }

                if let Ok(mut guard) = manager.active.lock() {
                    guard.remove(&job_id);
                }
                let _ = manager.schedule_next();
            });
        }

        Ok(())
    }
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
    if !reserved.contains(&candidate_str)
        && !candidate.exists()
        && !part_path_for(&candidate).exists()
    {
        reserved.insert(candidate_str.clone());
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
        if !reserved.contains(&alt_str) && !alt.exists() && !part_path_for(&alt).exists() {
            reserved.insert(alt_str.clone());
            return alt_str;
        }
        suffix = suffix.saturating_add(1);
    }
}
