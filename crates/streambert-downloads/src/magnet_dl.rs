use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, Session, SessionPersistenceConfig, TorrentStatsState,
};
use tokio::fs;
use tokio::sync::{watch, OnceCell};

use crate::error::{DownloadError, Result};
use crate::http_dl::{part_path_for, ControlSignal};
use crate::quota::{calculate_dir_usage_async, check_quota_allows};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};
use streambert_media::torrent::{
    default_p2p_session_options, enrich_magnet_uri, p2p_privacy_notice, select_video_file,
};

const MAGNET_METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const MAGNET_POLL_INTERVAL: Duration = Duration::from_millis(500);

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

/// Lazily initializes a shared `librqbit` session (kept for API compatibility).
pub async fn ensure_p2p_session(
    cell: &OnceCell<Arc<Session>>,
    data_dir: &Path,
) -> Result<Arc<Session>> {
    let session = cell
        .get_or_try_init(|| async {
            let root = data_dir.join("p2p-downloads-session");
            let _ = std::fs::create_dir_all(&root);
            let opts = default_p2p_session_options();
            Session::new_with_opts(root, opts)
                .await
                .map_err(|e| DownloadError::Http(format!("P2P session init failed: {e}")))
        })
        .await?;
    Ok(Arc::clone(session))
}

async fn open_job_p2p_session(work_dir: &Path) -> Result<Arc<Session>> {
    let rqbit_dir = work_dir.join(".rqbit");
    fs::create_dir_all(&rqbit_dir).await?;
    let mut opts = default_p2p_session_options();
    opts.persistence = Some(SessionPersistenceConfig::Json {
        folder: Some(rqbit_dir),
    });
    opts.fastresume = true;
    Session::new_with_opts(work_dir.to_path_buf(), opts)
        .await
        .map_err(|e| DownloadError::Http(format!("P2P session init failed: {e}")))
}

/// Downloads or resumes the main video file from a BitTorrent magnet URI permanently.
pub async fn download_magnet_job(
    _session_cell: &Arc<OnceCell<Arc<Session>>>,
    _data_dir: &Path,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    let enriched =
        enrich_magnet_uri(&job.url).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let work_dir = magnet_work_dir(download_dir, &job.id);
    fs::create_dir_all(&work_dir).await?;

    if let Some(early) = check_early_signal(&signal_rx, store, &mut job, &work_dir).await? {
        return Ok(early);
    }

    let session = tokio::select! {
        _ = signal_rx.changed() => {
            if let Some(sig) = check_early_signal(&signal_rx, store, &mut job, &work_dir).await? {
                return Ok(sig);
            }
            open_job_p2p_session(&work_dir).await?
        }
        res = open_job_p2p_session(&work_dir) => res?,
    };
    let mut session_guard = SessionDropGuard {
        session: Some(Arc::clone(&session)),
    };

    if *signal_rx.borrow() == ControlSignal::Cancel {
        drop(session_guard);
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
                                return Err(DownloadError::Http(format!("magnet add failed: {err}")));
                            }
                            Err(_) => {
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
                job.status = DownloadStatus::Paused;
                job.peers = 0;
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                store.update_job_async(job.clone()).await?;
                return Ok(DownloadStatus::Paused);
            }
            AddOutcome::Signal(ControlSignal::Cancel) => {
                drop(session_guard);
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
                            let _ = session.pause(&handle).await;
                            return Err(DownloadError::Http(err.to_string()));
                        }
                        Err(_) => {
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
                drop(session_guard);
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

    let disk_used = calculate_dir_usage_async(download_dir.to_path_buf()).await;
    let staging_used = calculate_dir_usage_async(work_dir.clone()).await;
    let baseline_other = disk_used.saturating_sub(staging_used);
    if let Err(err) = check_quota_allows(baseline_other, size_bytes, quota_bytes) {
        let _ = session.pause(&handle).await;
        job.peers = 0;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        let _ = store.update_job_async(job.clone()).await;
        return Err(err);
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

    let final_output = resolve_unique_aligned_output_async(
        PathBuf::from(&job.output_path),
        PathBuf::from(&rel_file_name),
        store.clone(),
        job.id.clone(),
    )
    .await?;
    job.output_path = final_output.to_string_lossy().into_owned();
    job.total_bytes = Some(size_bytes);
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job_async(job.clone()).await;

    let mut poll_count: u64 = 0;
    loop {
        let sig = *signal_rx.borrow();
        if sig == ControlSignal::Pause {
            let _ = session.pause(&handle).await;
            job.status = DownloadStatus::Paused;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            return Ok(DownloadStatus::Paused);
        }
        if sig == ControlSignal::Cancel {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            drop(handle);
            drop(session_guard);
            let _ = fs::remove_dir_all(&work_dir).await;
            job.status = DownloadStatus::Cancelled;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            return Ok(DownloadStatus::Cancelled);
        }

        let stats = handle.stats();
        if let Some(err_msg) = stats.error.clone() {
            let _ = session.pause(&handle).await;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            let _ = store.update_job_async(job.clone()).await;
            return Err(DownloadError::Http(err_msg));
        }

        let downloaded = stats
            .file_progress
            .get(file_id)
            .copied()
            .unwrap_or(stats.progress_bytes);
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

        poll_count = poll_count.saturating_add(1);
        if let Some(limit) = quota_bytes {
            if poll_count.is_multiple_of(4) {
                let total_used = calculate_dir_usage_async(download_dir.to_path_buf()).await;
                if total_used > limit {
                    let _ = session.pause(&handle).await;
                    job.bytes_downloaded = downloaded;
                    job.peers = 0;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    let _ = store.update_job_async(job.clone()).await;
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
        let _ = store.update_job_async(job.clone()).await;

        if stats.finished {
            break;
        }

        tokio::select! {
            _ = signal_rx.changed() => {}
            _ = tokio::time::sleep(MAGNET_POLL_INTERVAL) => {}
        }
    }

    // Pause, remove from session (keeping files), cancel session background tasks, and drop handles
    // before moving the completed file out of `.p2p/{job_id}` (required on Windows to release file locks).
    let _ = session.pause(&handle).await;
    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;
    drop(handle);
    if let Some(sess) = session_guard.session.take() {
        sess.cancellation_token().cancel();
        drop(sess);
    }
    tokio::task::yield_now().await;

    let src_file = work_dir.join(&rel_file_name);
    if let Some(parent) = final_output.parent() {
        fs::create_dir_all(parent).await?;
    }

    move_completed_file(&src_file, &final_output).await?;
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
    store.update_job_async(job.clone()).await?;
    Ok(DownloadStatus::Completed)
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
        if fs::rename(src, dst).await.is_ok() {
            return Ok(());
        }
        if attempt < 4 {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    fs::copy(src, dst).await?;
    let _ = fs::remove_file(src).await;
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
    let aligned = align_output_extension(target, actual_rel);
    if aligned == target {
        return Ok(aligned);
    }

    let existing_paths: HashSet<String> = store
        .list_jobs()?
        .into_iter()
        .filter(|j| j.id != job_id)
        .map(|j| j.output_path)
        .collect();

    let aligned_str = aligned.to_string_lossy().into_owned();
    if !existing_paths.contains(&aligned_str)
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
        let cand_str = candidate.to_string_lossy().into_owned();
        if !existing_paths.contains(&cand_str)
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
