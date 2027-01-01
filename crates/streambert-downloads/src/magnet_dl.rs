use std::collections::HashSet;
use std::num::NonZeroU32;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, Session, SessionPersistenceConfig, TorrentStatsState,
};
use streambert_core::privacy::{FilterDecision, PrivacyFilter, PrivacyFilterSettings};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::error::{DownloadError, Result};
use crate::http_dl::{part_path_for, ControlSignal};
use crate::persist;
use crate::quota::{calculate_dir_usage_async, check_quota_allows, DirUsageTracker};
use crate::store::DownloadStore;
use crate::throttle::BandwidthLimiter;
use crate::types::{DownloadJob, DownloadStatus};
use streambert_media::torrent::{
    default_p2p_session_options, enrich_magnet_uri_with_filter, p2p_privacy_notice,
    select_video_file,
};

const MAGNET_METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const MAGNET_POLL_INTERVAL: Duration = Duration::from_millis(500);

pub(crate) type OutputPathAligner = Arc<dyn Fn(PathBuf) -> Result<PathBuf> + Send + Sync>;

/// Returns the shared BitTorrent DoH privacy boundary notice from `streambert-media`.
pub fn p2p_doh_privacy_note() -> &'static str {
    p2p_privacy_notice()
}

/// Returns the staging directory inside `download_dir` for one magnet job.
pub fn magnet_work_dir(download_dir: &Path, job_id: &str) -> PathBuf {
    download_dir.join(".p2p").join(job_id)
}

/// Drops/cancels a per-job `librqbit::Session` cleanly even if the worker future is aborted.
struct SessionDropGuard {
    session: Option<Arc<Session>>,
}

impl Drop for SessionDropGuard {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            session.cancellation_token().cancel();
        }
    }
}

async fn stop_session_gracefully(session: &Arc<Session>) {
    session.cancellation_token().cancel();
    if tokio::time::timeout(Duration::from_secs(1), session.stop())
        .await
        .is_err()
    {
        tracing::warn!("Timed out waiting for magnet download P2P session to stop");
    }
}

fn magnet_download_limit(bps: Option<u64>) -> Option<NonZeroU32> {
    match bps {
        None | Some(0) => None,
        Some(v) => NonZeroU32::new(v.clamp(32_768, u32::MAX as u64) as u32),
    }
}

async fn build_job_p2p_session(work_dir: &Path, limit_bps: Option<u64>) -> Result<Arc<Session>> {
    let rqbit_dir = work_dir.join(".rqbit");
    fs::create_dir_all(&rqbit_dir).await?;
    let mut opts = default_p2p_session_options();
    opts.persistence = Some(SessionPersistenceConfig::Json {
        folder: Some(rqbit_dir),
    });
    opts.fastresume = true;
    opts.ratelimits = LimitsConfig {
        download_bps: magnet_download_limit(limit_bps),
        upload_bps: None,
    };
    Session::new_with_opts(work_dir.to_path_buf(), opts)
        .await
        .map_err(|e| DownloadError::Http(format!("P2P session init failed: {e}")))
}

async fn open_job_p2p_session(work_dir: &Path, limit_bps: Option<u64>) -> Result<Arc<Session>> {
    match build_job_p2p_session(work_dir, limit_bps).await {
        Ok(session) => Ok(session),
        Err(first_err) => {
            let rqbit_dir = work_dir.join(".rqbit");
            if !rqbit_dir.exists() {
                return Err(first_err);
            }
            let quarantine =
                work_dir.join(format!(".rqbit.corrupt-{}", Utc::now().timestamp_millis()));
            match fs::rename(&rqbit_dir, &quarantine).await {
                Ok(()) => {
                    tracing::warn!(
                        work_dir = %work_dir.display(),
                        quarantine = %quarantine.display(),
                        error = %first_err,
                        "Quarantined corrupt P2P session state and retrying with fresh state"
                    );
                    build_job_p2p_session(work_dir, limit_bps).await
                }
                Err(rename_err) => Err(DownloadError::Http(format!(
                    "{first_err}; failed to quarantine corrupt P2P session state: {rename_err}"
                ))),
            }
        }
    }
}

/// Downloads or resumes the main video file from a BitTorrent magnet URI permanently.
pub async fn download_magnet_job(
    store: &Arc<DownloadStore>,
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    download_magnet_job_with_aligner(
        store,
        job,
        download_dir,
        quota_bytes,
        signal_rx,
        None,
        None,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_magnet_job_with_aligner(
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
    aligner: Option<OutputPathAligner>,
    usage_tracker: Option<Arc<DirUsageTracker>>,
    privacy_settings: Option<PrivacyFilterSettings>,
    rate_limiter: Option<Arc<BandwidthLimiter>>,
) -> Result<DownloadStatus> {
    let enriched = enrich_magnet_uri_with_filter(&job.url, |url| {
        privacy_settings.as_ref().is_none_or(|cfg| {
            matches!(
                PrivacyFilter::evaluate_url(cfg, url),
                FilterDecision::Allowed
            )
        })
    })
    .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let work_dir = magnet_work_dir(download_dir, &job.id);
    fs::create_dir_all(&work_dir).await?;
    let dir_usage = usage_tracker
        .unwrap_or_else(|| Arc::new(DirUsageTracker::default()))
        .track_dir(download_dir);

    if let Some(early) = check_early_signal(&signal_rx, store, &mut job, &work_dir).await? {
        return Ok(early);
    }

    let initial_limit_bps = rate_limiter.as_ref().and_then(|l| l.limit_bps());
    let session = tokio::select! {
        _ = signal_rx.changed() => {
            if let Some(sig) = check_early_signal(&signal_rx, store, &mut job, &work_dir).await? {
                return Ok(sig);
            }
            open_job_p2p_session(&work_dir, initial_limit_bps).await?
        }
        res = open_job_p2p_session(&work_dir, initial_limit_bps) => res?,
    };
    let mut session_guard = SessionDropGuard {
        session: Some(Arc::clone(&session)),
    };

    if *signal_rx.borrow() == ControlSignal::Cancel {
        if let Some(sess) = session_guard.session.take() {
            stop_session_gracefully(&sess).await;
        }
        drop(session);
        tokio::task::yield_now().await;
        let _ = fs::remove_dir_all(&work_dir).await;
        job.status = DownloadStatus::Cancelled;
        job.peers = 0;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        store.update_job_async(job.clone()).await?;
        return Ok(DownloadStatus::Cancelled);
    }

    if let Some(early) = check_early_signal(&signal_rx, store, &mut job, &work_dir).await? {
        return Ok(early);
    }

    let existing_handle = session.with_torrents(|iter| iter.next().map(|(_, h)| h.clone()));
    let handle = if let Some(h) = existing_handle {
        h
    } else {
        enum AddOutcome {
            Added(Box<librqbit::AddTorrentResponse>),
            Signal(ControlSignal),
        }

        let add_outcome = {
            let add_fut = tokio::time::timeout(
                MAGNET_METADATA_TIMEOUT,
                session.add_torrent(
                    AddTorrent::from_url(enriched),
                    Some(AddTorrentOptions {
                        paused: true,
                        output_folder: Some(work_dir.to_string_lossy().into_owned()),
                        overwrite: true,
                        ..Default::default()
                    }),
                ),
            );
            tokio::pin!(add_fut);

            loop {
                tokio::select! {
                    _ = signal_rx.changed() => {
                        let sig = *signal_rx.borrow();
                        if sig == ControlSignal::Pause || sig == ControlSignal::Cancel {
                            break AddOutcome::Signal(sig);
                        }
                    }
                    res = &mut add_fut => {
                        match res {
                            Ok(Ok(resp)) => break AddOutcome::Added(Box::new(resp)),
                            Ok(Err(err)) => {
                                tracing::warn!(
                                    job_id = %job.id,
                                    error = %err,
                                    "Failed adding magnet to download P2P session"
                                );
                                return Err(DownloadError::Http(format!("magnet add failed: {err}")));
                            }
                            Err(_) => {
                                tracing::warn!(
                                    job_id = %job.id,
                                    "Timed out waiting for P2P peers and magnet metadata while adding torrent (60s)"
                                );
                                return Err(DownloadError::Http(
                                    "Timed out waiting for P2P peers and magnet metadata (60s)"
                                        .to_owned(),
                                ));
                            }
                        }
                    }
                }
            }
        };

        let add_resp = match add_outcome {
            AddOutcome::Added(resp) => *resp,
            AddOutcome::Signal(ControlSignal::Pause) => {
                if let Some(sess) = session_guard.session.take() {
                    stop_session_gracefully(&sess).await;
                }
                job.status = DownloadStatus::Paused;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                store.update_job_async(job.clone()).await?;
                return Ok(DownloadStatus::Paused);
            }
            AddOutcome::Signal(ControlSignal::Cancel) => {
                if let Some(sess) = session_guard.session.take() {
                    stop_session_gracefully(&sess).await;
                }
                drop(session);
                tokio::task::yield_now().await;
                let _ = fs::remove_dir_all(&work_dir).await;
                job.status = DownloadStatus::Cancelled;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                store.update_job_async(job.clone()).await?;
                return Ok(DownloadStatus::Cancelled);
            }
            AddOutcome::Signal(ControlSignal::Run) => {
                unreachable!("only Pause or Cancel signals exit add loop")
            }
        };

        add_resp
            .into_handle()
            .ok_or_else(|| DownloadError::Http("magnet returned no torrent handle".to_owned()))?
    };

    let torrent_id = handle.id();

    let init_outcome = {
        let init_wait =
            tokio::time::timeout(MAGNET_METADATA_TIMEOUT, handle.wait_until_initialized());
        tokio::pin!(init_wait);

        loop {
            tokio::select! {
                _ = signal_rx.changed() => {
                    let sig = *signal_rx.borrow();
                    if sig == ControlSignal::Pause {
                        break Some(ControlSignal::Pause);
                    }
                    if sig == ControlSignal::Cancel {
                        break Some(ControlSignal::Cancel);
                    }
                }
                res = &mut init_wait => {
                    match res {
                        Ok(Ok(())) => break None,
                        Ok(Err(err)) => {
                            tracing::warn!(
                                job_id = %job.id,
                                torrent_id = torrent_id,
                                error = %err,
                                "Magnet download initialization failed"
                            );
                            let _ = session.pause(&handle).await;
                            return Err(DownloadError::Http(err.to_string()));
                        }
                        Err(_) => {
                            tracing::warn!(
                                job_id = %job.id,
                                torrent_id = torrent_id,
                                "Timed out waiting for P2P peers and magnet metadata (60s)"
                            );
                            let _ = session.pause(&handle).await;
                            return Err(DownloadError::Http(
                                "Timed out waiting for P2P peers and magnet metadata (60s)".to_owned(),
                            ));
                        }
                    }
                }
            }
        }
    };

    if let Some(sig) = init_outcome {
        match sig {
            ControlSignal::Pause => {
                let _ = session.pause(&handle).await;
                drop(handle);
                if let Some(sess) = session_guard.session.take() {
                    stop_session_gracefully(&sess).await;
                }
                job.status = DownloadStatus::Paused;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                store.update_job_async(job.clone()).await?;
                return Ok(DownloadStatus::Paused);
            }
            ControlSignal::Cancel => {
                let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                drop(handle);
                if let Some(sess) = session_guard.session.take() {
                    stop_session_gracefully(&sess).await;
                }
                drop(session);
                tokio::task::yield_now().await;
                let _ = fs::remove_dir_all(&work_dir).await;
                job.status = DownloadStatus::Cancelled;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                store.update_job_async(job.clone()).await?;
                return Ok(DownloadStatus::Cancelled);
            }
            ControlSignal::Run => {}
        }
    }

    let files = handle
        .with_metadata(|meta| {
            meta.file_infos
                .iter()
                .enumerate()
                .map(|(id, fi)| {
                    (
                        id,
                        fi.relative_filename.to_string_lossy().into_owned(),
                        fi.len,
                    )
                })
                .collect::<Vec<_>>()
        })
        .map_err(|e| DownloadError::Http(e.to_string()))?;

    let Some((file_id, rel_file_name, size_bytes)) = select_video_file(&files, job.file_idx) else {
        let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
        drop(handle);
        drop(session_guard);
        let _ = fs::remove_dir_all(&work_dir).await;
        return Err(DownloadError::InvalidInput(
            "Torrent contains no supported video file".to_owned(),
        ));
    };

    if !is_safe_relative_path(Path::new(&rel_file_name)) {
        let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
        drop(handle);
        drop(session_guard);
        let _ = fs::remove_dir_all(&work_dir).await;
        return Err(DownloadError::InvalidInput(
            "Torrent file path contains unsafe traversal components".to_owned(),
        ));
    }

    if let Some(limit) = quota_bytes {
        let disk_used = dir_usage.usage_async().await;
        let staging_used = calculate_dir_usage_async(work_dir.clone()).await;
        let baseline_other = disk_used.saturating_sub(staging_used);
        if check_quota_allows(baseline_other, size_bytes, Some(limit)).is_err() {
            let exact_used = dir_usage.refresh_usage_async().await;
            let exact_baseline = exact_used.saturating_sub(staging_used);
            if let Err(err) = check_quota_allows(exact_baseline, size_bytes, Some(limit)) {
                let _ = session.pause(&handle).await;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                drop(persist::update_job_async(store, "magnet_quota_initial", &job).await);
                return Err(err);
            }
        }
    }

    let mut only = HashSet::new();
    only.insert(file_id);
    session
        .update_only_files(&handle, &only)
        .await
        .map_err(|e| DownloadError::Http(format!("failed to select torrent file: {e}")))?;

    if matches!(handle.stats().state, TorrentStatsState::Paused) {
        session
            .unpause(&handle)
            .await
            .map_err(|e| DownloadError::Http(format!("failed to start torrent: {e}")))?;
    }

    let mut final_output = align_output_for_job(
        aligner.as_ref(),
        PathBuf::from(&job.output_path),
        PathBuf::from(&rel_file_name),
        store.clone(),
        job.id.clone(),
    )
    .await?;
    job.output_path = final_output.to_string_lossy().into_owned();
    job.total_bytes = Some(size_bytes);
    job.updated_at = Utc::now().timestamp();
    persist::update_job_async(store, "magnet_start_state", &job).await?;

    let initial_stats = handle.stats();
    let mut last_downloaded = initial_stats
        .file_progress
        .get(file_id)
        .copied()
        .unwrap_or(initial_stats.progress_bytes);
    let mut limit_rx = rate_limiter.as_ref().map(|l| {
        let mut rx = l.subscribe();
        let _ = *rx.borrow_and_update();
        rx
    });
    loop {
        let sig = *signal_rx.borrow();
        if sig == ControlSignal::Pause {
            let _ = session.pause(&handle).await;
            drop(handle);
            if let Some(sess) = session_guard.session.take() {
                stop_session_gracefully(&sess).await;
            }
            job.status = DownloadStatus::Paused;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "magnet_signal_pause", &job).await?;
            return Ok(DownloadStatus::Paused);
        }
        if sig == ControlSignal::Cancel {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            drop(handle);
            if let Some(sess) = session_guard.session.take() {
                stop_session_gracefully(&sess).await;
            }
            drop(session);
            let _ = fs::remove_dir_all(&work_dir).await;
            dir_usage.invalidate();
            job.status = DownloadStatus::Cancelled;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "magnet_signal_cancel", &job).await?;
            return Ok(DownloadStatus::Cancelled);
        }

        let stats = handle.stats();
        if let Some(err_msg) = stats.error.clone() {
            tracing::warn!(
                job_id = %job.id,
                torrent_id = torrent_id,
                error = %err_msg,
                "Magnet download torrent reported error"
            );
            let _ = session.pause(&handle).await;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            drop(persist::update_job_async(store, "magnet_torrent_error", &job).await);
            return Err(DownloadError::Http(err_msg));
        }

        let downloaded = stats
            .file_progress
            .get(file_id)
            .copied()
            .unwrap_or(stats.progress_bytes);
        if downloaded > last_downloaded {
            dir_usage.record_written(downloaded.saturating_sub(last_downloaded));
            last_downloaded = downloaded;
        }
        let peers = stats
            .live
            .as_ref()
            .map(|l| l.snapshot.peer_stats.live)
            .unwrap_or(0);
        let speed_bps = stats
            .live
            .as_ref()
            .map(|l| l.download_speed.as_bytes())
            .unwrap_or(0);

        if let Some(limit) = quota_bytes {
            let total_used = dir_usage.usage_async().await;
            if total_used > limit {
                let exact_used = dir_usage.refresh_usage_async().await;
                if exact_used > limit {
                    let _ = session.pause(&handle).await;
                    job.bytes_downloaded = downloaded;
                    job.peers = 0;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    drop(persist::update_job_async(store, "magnet_quota_stream", &job).await);
                    return Err(DownloadError::QuotaExceeded {
                        required_bytes: downloaded,
                        available_bytes: 0,
                    });
                }
            }
        }

        job.bytes_downloaded = downloaded;
        job.peers = peers;
        job.speed_bps = speed_bps;
        job.updated_at = Utc::now().timestamp();
        drop(persist::update_job_progress_async(store, "magnet_progress", &job).await);

        if stats.finished {
            break;
        }

        tokio::select! {
            _ = signal_rx.changed() => {}
            res = async {
                match limit_rx.as_mut() {
                    Some(rx) => rx.changed().await,
                    None => std::future::pending().await,
                }
            }, if limit_rx.is_some() => {
                if let (Ok(()), Some(rx)) = (res, limit_rx.as_mut()) {
                    let next_bps = *rx.borrow_and_update();
                    session
                        .ratelimits
                        .set_download_bps(magnet_download_limit(Some(next_bps)));
                }
            }
            _ = tokio::time::sleep(MAGNET_POLL_INTERVAL) => {}
        }
    }

    // Pause, remove from session (keeping files), cancel session background tasks, and drop handles
    // before moving the completed file out of `.p2p/{job_id}` (required on Windows to release file locks).
    let _ = session.pause(&handle).await;
    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;
    drop(handle);
    if let Some(sess) = session_guard.session.take() {
        stop_session_gracefully(&sess).await;
        drop(sess);
    }
    tokio::task::yield_now().await;

    if let Some(limit) = quota_bytes {
        let exact_used = dir_usage.refresh_usage_async().await;
        if exact_used > limit {
            job.bytes_downloaded = last_downloaded;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            drop(persist::update_job_async(store, "magnet_quota_complete", &job).await);
            return Err(DownloadError::QuotaExceeded {
                required_bytes: exact_used.saturating_sub(limit),
                available_bytes: 0,
            });
        }
    }

    let src_file = work_dir.join(&rel_file_name);
    if let Some(parent) = final_output.parent() {
        fs::create_dir_all(parent).await?;
    }

    match move_completed_file(&src_file, &final_output).await {
        Ok(()) => {}
        Err(DownloadError::Io(ref err)) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            tracing::debug!(
                job_id = %job.id,
                "Magnet completion target already exists; re-aligning output path"
            );
            final_output = align_output_for_job(
                aligner.as_ref(),
                final_output,
                PathBuf::from(&rel_file_name),
                store.clone(),
                job.id.clone(),
            )
            .await?;
            if let Some(parent) = final_output.parent() {
                fs::create_dir_all(parent).await?;
            }
            job.output_path = final_output.to_string_lossy().into_owned();
            move_completed_file(&src_file, &final_output).await?;
        }
        Err(err) => {
            tracing::warn!(
                job_id = %job.id,
                error = %err,
                "Failed moving completed magnet download"
            );
            return Err(err);
        }
    }
    let _ = fs::remove_dir_all(&work_dir).await;

    let final_len = fs::metadata(&final_output)
        .await
        .map(|m| m.len())
        .unwrap_or(size_bytes);

    job.status = DownloadStatus::Completed;
    job.bytes_downloaded = final_len;
    job.total_bytes = Some(final_len);
    job.peers = 0;
    job.speed_bps = 0;
    job.error_message = None;
    job.updated_at = Utc::now().timestamp();
    persist::update_job_async(store, "magnet_finalize_completed", &job).await?;
    Ok(DownloadStatus::Completed)
}

pub(crate) async fn align_output_for_job(
    aligner: Option<&OutputPathAligner>,
    target: PathBuf,
    actual_rel: PathBuf,
    store: Arc<DownloadStore>,
    job_id: String,
) -> Result<PathBuf> {
    if let Some(align_fn) = aligner {
        let align_fn = Arc::clone(align_fn);
        tokio::task::spawn_blocking(move || align_fn(actual_rel))
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking align task failed: {e}")))?
    } else {
        resolve_unique_aligned_output_async(target, actual_rel, store, job_id).await
    }
}

async fn resolve_unique_aligned_output_async(
    target: PathBuf,
    actual_rel: PathBuf,
    store: Arc<DownloadStore>,
    job_id: String,
) -> Result<PathBuf> {
    tokio::task::spawn_blocking(move || {
        resolve_unique_aligned_output(&target, &actual_rel, &store, &job_id)
    })
    .await
    .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
}

async fn move_completed_file(src: &Path, dst: &Path) -> Result<()> {
    for attempt in 0..5 {
        match fs::hard_link(src, dst).await {
            Ok(()) => {
                let _ = fs::remove_file(src).await;
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(err.into());
            }
            Err(_) if attempt < 4 => {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
            Err(_) => break,
        }
    }

    let mut src_file = fs::File::open(src).await?;
    let dst_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .await?;
    copy_fallback_into(&mut src_file, dst, dst_file).await?;
    drop(src_file);
    let _ = fs::remove_file(src).await;
    Ok(())
}

trait DestinationFile: tokio::io::AsyncWrite + Unpin {
    async fn sync_all(&mut self) -> std::io::Result<()>;
}

impl DestinationFile for fs::File {
    async fn sync_all(&mut self) -> std::io::Result<()> {
        fs::File::sync_all(self).await
    }
}

/// Copies into an already-created destination and removes it if any write,
/// flush, or sync step fails so retries see the expected final filename.
async fn copy_fallback_into<W: DestinationFile>(
    src_file: &mut fs::File,
    dst: &Path,
    mut dst_file: W,
) -> Result<()> {
    let outcome = async {
        tokio::io::copy(src_file, &mut dst_file).await?;
        dst_file.flush().await?;
        dst_file.sync_all().await?;
        Ok::<(), std::io::Error>(())
    }
    .await;
    if let Err(err) = outcome {
        drop(dst_file);
        let _ = fs::remove_file(dst).await;
        return Err(err.into());
    }
    Ok(())
}

async fn check_early_signal(
    signal_rx: &watch::Receiver<ControlSignal>,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    work_dir: &Path,
) -> Result<Option<DownloadStatus>> {
    let sig = *signal_rx.borrow();
    if sig == ControlSignal::Pause {
        job.status = DownloadStatus::Paused;
        job.peers = 0;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        store.update_job_async(job.clone()).await?;
        return Ok(Some(DownloadStatus::Paused));
    }
    if sig == ControlSignal::Cancel {
        let _ = fs::remove_dir_all(work_dir).await;
        job.status = DownloadStatus::Cancelled;
        job.peers = 0;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        store.update_job_async(job.clone()).await?;
        return Ok(Some(DownloadStatus::Cancelled));
    }
    Ok(None)
}

fn is_safe_relative_path(rel: &Path) -> bool {
    !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

/// Aligns the output file extension to the selected torrent video file without overwriting existing files.
pub fn resolve_unique_aligned_output(
    target: &Path,
    actual_rel: &Path,
    store: &DownloadStore,
    job_id: &str,
) -> Result<PathBuf> {
    resolve_unique_aligned_output_with_reserved(target, actual_rel, store, job_id, &HashSet::new())
}

/// Canonical comparison key for output path reservations (case-insensitive on Windows).
fn path_reservation_key(path: &Path) -> String {
    crate::manager::normalize_for_prefix_cmp(path)
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn resolve_unique_aligned_output_with_reserved(
    target: &Path,
    actual_rel: &Path,
    store: &DownloadStore,
    job_id: &str,
    extra_reserved: &HashSet<String>,
) -> Result<PathBuf> {
    let aligned = align_output_extension(target, actual_rel);
    let mut existing_paths: HashSet<String> = store
        .list_jobs()?
        .into_iter()
        .filter(|j| j.id != job_id)
        .map(|j| path_reservation_key(Path::new(&j.output_path)))
        .collect();
    existing_paths.extend(
        extra_reserved
            .iter()
            .map(|p| path_reservation_key(Path::new(p))),
    );

    let aligned_key = path_reservation_key(&aligned);
    if !existing_paths.contains(&aligned_key)
        && !aligned.exists()
        && !part_path_for(&aligned).exists()
    {
        return Ok(aligned);
    }

    let parent = aligned.parent().unwrap_or_else(|| Path::new(""));
    let stem = aligned
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = aligned
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("mkv");

    let mut suffix: u32 = 2;
    loop {
        let candidate = parent.join(format!("{stem}_{suffix}.{ext}"));
        let cand_key = path_reservation_key(&candidate);
        if !existing_paths.contains(&cand_key)
            && !candidate.exists()
            && !part_path_for(&candidate).exists()
        {
            return Ok(candidate);
        }
        suffix = suffix.saturating_add(1);
    }
}

fn align_output_extension(target: &Path, actual_rel: &Path) -> PathBuf {
    let Some(ext) = actual_rel.extension().and_then(|e| e.to_str()) else {
        return target.to_path_buf();
    };
    let clean_ext = ext.trim().to_ascii_lowercase();
    if clean_ext.is_empty() {
        return target.to_path_buf();
    }
    target.with_extension(clean_ext)
}

#[cfg(test)]
mod tests {
    use super::{copy_fallback_into, move_completed_file, open_job_p2p_session, DestinationFile};
    use crate::error::DownloadError;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::AsyncWrite;

    #[tokio::test]
    async fn test_move_completed_file_refuses_to_overwrite_existing_destination() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("staged.mp4");
        let dst = dir.path().join("Movie.mp4");
        std::fs::write(&src, b"NEW-VIDEO").expect("write src");
        std::fs::write(&dst, b"EXISTING-VIDEO").expect("write dst");

        let err = move_completed_file(&src, &dst)
            .await
            .expect_err("must refuse overwriting existing dst");
        assert!(matches!(
            err,
            DownloadError::Io(ref io_err) if io_err.kind() == std::io::ErrorKind::AlreadyExists
        ));
        assert_eq!(std::fs::read(&dst).unwrap(), b"EXISTING-VIDEO");
        assert_eq!(std::fs::read(&src).unwrap(), b"NEW-VIDEO");

        let fresh_dst = dir.path().join("Movie_2.mp4");
        move_completed_file(&src, &fresh_dst)
            .await
            .expect("move to free path");
        assert_eq!(std::fs::read(&fresh_dst).unwrap(), b"NEW-VIDEO");
        assert!(!src.exists());
    }

    struct FailingFinalizeWriter {
        fail_flush: bool,
    }

    impl AsyncWrite for FailingFinalizeWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            if self.fail_flush {
                Poll::Ready(Err(std::io::Error::other("simulated flush failure")))
            } else {
                Poll::Ready(Ok(()))
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    impl DestinationFile for FailingFinalizeWriter {
        async fn sync_all(&mut self) -> std::io::Result<()> {
            if self.fail_flush {
                Ok(())
            } else {
                Err(std::io::Error::other("simulated sync failure"))
            }
        }
    }

    #[tokio::test]
    async fn test_copy_fallback_removes_destination_when_flush_or_sync_fails() {
        for fail_flush in [true, false] {
            let dir = tempfile::tempdir().expect("tempdir");
            let src = dir.path().join("staged.mp4");
            let dst = dir.path().join("Movie.mp4");
            std::fs::write(&src, b"SOURCE-DATA").expect("write src");
            std::fs::write(&dst, b"partial").expect("write partial dst");
            let mut src_file = tokio::fs::File::open(&src).await.expect("open src");

            let err = copy_fallback_into(&mut src_file, &dst, FailingFinalizeWriter { fail_flush })
                .await
                .expect_err("finalize failure must surface");
            assert!(matches!(err, DownloadError::Io(_)));
            assert!(
                !dst.exists(),
                "partial destination must be removed after finalize failure"
            );
            assert_eq!(
                std::fs::read(&src).expect("read src"),
                b"SOURCE-DATA",
                "source must remain intact until copy succeeds"
            );
        }
    }

    #[tokio::test]
    async fn test_copy_fallback_success_leaves_destination_and_source_for_caller() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("staged.mp4");
        let dst = dir.path().join("Movie.mp4");
        std::fs::write(&src, b"SOURCE-DATA").expect("write src");
        let mut src_file = tokio::fs::File::open(&src).await.expect("open src");
        let dst_file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dst)
            .await
            .expect("create dst");

        copy_fallback_into(&mut src_file, &dst, dst_file)
            .await
            .expect("copy should succeed");
        assert_eq!(std::fs::read(&dst).expect("read dst"), b"SOURCE-DATA");
        assert_eq!(std::fs::read(&src).expect("read src"), b"SOURCE-DATA");
    }

    #[tokio::test]
    async fn test_open_job_p2p_session_recovers_from_corrupt_session_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let work_dir = dir.path().join("job");
        let rqbit_dir = work_dir.join(".rqbit");
        std::fs::create_dir_all(&rqbit_dir).expect("create rqbit dir");
        std::fs::write(rqbit_dir.join("session.json"), b"{not valid json")
            .expect("write corrupt session");

        let session = open_job_p2p_session(&work_dir, None)
            .await
            .expect("corrupt state should be quarantined and retried");
        drop(session);

        assert!(!rqbit_dir.join("session.json").exists());
        let quarantined = std::fs::read_dir(&work_dir)
            .expect("read work dir")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(".rqbit.corrupt-"))
            })
            .expect("quarantined directory should exist");
        assert!(quarantined.join("session.json").exists());
    }

    #[cfg(windows)]
    #[test]
    fn test_resolve_unique_aligned_output_respects_case_insensitive_reservations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = crate::store::DownloadStore::open(dir.path().join("dl.db")).expect("store");
        let target = dir.path().join("movie.mp4");
        let mut reserved = std::collections::HashSet::new();
        reserved.insert(dir.path().join("MOVIE.MKV").to_string_lossy().into_owned());

        let resolved = super::resolve_unique_aligned_output_with_reserved(
            &target,
            std::path::Path::new("MOVIE.mkv"),
            &store,
            "job-1",
            &reserved,
        )
        .expect("resolve");
        assert_eq!(
            resolved.file_name().and_then(|n| n.to_str()),
            Some("movie_2.mkv")
        );
    }
}
