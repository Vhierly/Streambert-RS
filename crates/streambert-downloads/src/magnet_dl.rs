use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, Session, SessionOptions,
};
use tokio::fs;
use tokio::sync::{watch, OnceCell};

use crate::error::{DownloadError, Result};
use crate::http_dl::ControlSignal;
use crate::quota::{calculate_dir_usage, check_quota_allows};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};
use streambert_media::torrent::{enrich_magnet_uri, select_video_file};

const MAGNET_METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const MAGNET_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Returns the staging directory inside `download_dir` for one magnet job.
pub fn magnet_work_dir(download_dir: &Path, job_id: &str) -> PathBuf {
    download_dir.join(".p2p").join(job_id)
}

/// Lazily initializes a shared `librqbit` session for permanent offline downloads.
pub async fn ensure_p2p_session(
    cell: &OnceCell<Arc<Session>>,
    data_dir: &Path,
) -> Result<Arc<Session>> {
    let session = cell
        .get_or_try_init(|| async {
            let root = data_dir.join("p2p-downloads-session");
            let _ = std::fs::create_dir_all(&root);
            let opts = SessionOptions {
                dht: Some(DhtSessionConfig {
                    persistence: None,
                    ..Default::default()
                }),
                persistence: None,
                fastresume: false,
                listen: None,
                ..Default::default()
            };
            Session::new_with_opts(root, opts)
                .await
                .map_err(|e| DownloadError::Http(format!("P2P session init failed: {e}")))
        })
        .await?;
    Ok(Arc::clone(session))
}

/// Downloads or resumes the main video file from a BitTorrent magnet URI permanently.
pub async fn download_magnet_job(
    session_cell: &Arc<OnceCell<Arc<Session>>>,
    data_dir: &Path,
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

    let session = ensure_p2p_session(session_cell, data_dir).await?;
    let add_resp = session
        .add_torrent(
            AddTorrent::from_url(enriched),
            Some(AddTorrentOptions {
                output_folder: Some(work_dir.to_string_lossy().into_owned()),
                overwrite: true,
                ..Default::default()
            }),
        )
        .await
        .map_err(|e| DownloadError::Http(format!("magnet add failed: {e}")))?;

    let handle = add_resp
        .into_handle()
        .ok_or_else(|| DownloadError::Http("magnet returned no torrent handle".to_owned()))?;
    let torrent_id = handle.id();

    let init_wait = tokio::time::timeout(MAGNET_METADATA_TIMEOUT, handle.wait_until_initialized());
    tokio::pin!(init_wait);

    loop {
        tokio::select! {
            _ = signal_rx.changed() => {
                let sig = *signal_rx.borrow();
                if sig == ControlSignal::Pause {
                    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;
                    job.status = DownloadStatus::Paused;
                    job.peers = 0;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    store.update_job(&job)?;
                    return Ok(DownloadStatus::Paused);
                }
                if sig == ControlSignal::Cancel {
                    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                    let _ = fs::remove_dir_all(&work_dir).await;
                    job.status = DownloadStatus::Cancelled;
                    job.peers = 0;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    store.update_job(&job)?;
                    return Ok(DownloadStatus::Cancelled);
                }
            }
            res = &mut init_wait => {
                match res {
                    Ok(Ok(())) => break,
                    Ok(Err(err)) => {
                        let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                        let _ = fs::remove_dir_all(&work_dir).await;
                        return Err(DownloadError::Http(err.to_string()));
                    }
                    Err(_) => {
                        let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
                        let _ = fs::remove_dir_all(&work_dir).await;
                        return Err(DownloadError::Http(
                            "Timed out waiting for P2P peers and magnet metadata (60s)".to_owned(),
                        ));
                    }
                }
            }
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
        let _ = fs::remove_dir_all(&work_dir).await;
        return Err(DownloadError::InvalidInput(
            "Torrent contains no supported video file".to_owned(),
        ));
    };

    let disk_used = calculate_dir_usage(download_dir);
    let staging_used = calculate_dir_usage(&work_dir);
    let baseline_other = disk_used.saturating_sub(staging_used);
    if let Err(err) = check_quota_allows(baseline_other, size_bytes, quota_bytes) {
        let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
        let _ = fs::remove_dir_all(&work_dir).await;
        return Err(err);
    }

    let mut only = HashSet::new();
    only.insert(file_id);
    let _ = session.update_only_files(&handle, &only).await;

    let final_output = align_output_extension(Path::new(&job.output_path), Path::new(&rel_file_name));
    job.output_path = final_output.to_string_lossy().into_owned();
    job.total_bytes = Some(size_bytes);
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job(&job);

    loop {
        let sig = *signal_rx.borrow();
        if sig == ControlSignal::Pause {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;
            job.status = DownloadStatus::Paused;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job(&job)?;
            return Ok(DownloadStatus::Paused);
        }
        if sig == ControlSignal::Cancel {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), true).await;
            let _ = fs::remove_dir_all(&work_dir).await;
            job.status = DownloadStatus::Cancelled;
            job.peers = 0;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job(&job)?;
            return Ok(DownloadStatus::Cancelled);
        }

        let stats = handle.stats();
        if let Some(err_msg) = stats.error.clone() {
            let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;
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

        job.bytes_downloaded = downloaded;
        job.peers = peers;
        job.speed_bps = speed_bps;
        job.updated_at = Utc::now().timestamp();
        let _ = store.update_job(&job);

        if stats.finished || (size_bytes > 0 && downloaded >= size_bytes) {
            break;
        }

        tokio::select! {
            _ = signal_rx.changed() => {}
            _ = tokio::time::sleep(MAGNET_POLL_INTERVAL) => {}
        }
    }

    let _ = session.delete(TorrentIdOrHash::Id(torrent_id), false).await;

    let src_file = work_dir.join(&rel_file_name);
    if let Some(parent) = final_output.parent() {
        fs::create_dir_all(parent).await?;
    }
    if final_output.exists() {
        let _ = fs::remove_file(&final_output).await;
    }
    if fs::rename(&src_file, &final_output).await.is_err() {
        fs::copy(&src_file, &final_output).await?;
        let _ = fs::remove_file(&src_file).await;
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
    store.update_job(&job)?;
    Ok(DownloadStatus::Completed)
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
        store.update_job(job)?;
        return Ok(Some(DownloadStatus::Paused));
    }
    if sig == ControlSignal::Cancel {
        let _ = fs::remove_dir_all(work_dir).await;
        job.status = DownloadStatus::Cancelled;
        job.peers = 0;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        store.update_job(job)?;
        return Ok(Some(DownloadStatus::Cancelled));
    }
    Ok(None)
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
