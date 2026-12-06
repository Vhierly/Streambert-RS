use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::{RANGE, REFERER};
use reqwest::StatusCode;
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::error::{DownloadError, Result};
use crate::quota::{calculate_dir_usage, check_quota_allows};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};

const PROGRESS_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const PROGRESS_FLUSH_BYTES: u64 = 256 * 1024;

/// Cooperative control signal sent from [`crate::manager::DownloadManager`] to a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlSignal {
    Run,
    Pause,
    Cancel,
}

/// Returns the temporary `.part` path paired with a final destination file.
pub fn part_path_for(output_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.part", output_path.display()))
}

/// Executes or resumes a single HTTP Range-capable download job.
pub async fn download_http_job(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    let output_path = PathBuf::from(&job.output_path);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let part_path = part_path_for(&output_path);
    let existing_len = match fs::metadata(&part_path).await {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };

    let mut req = http.get(&job.url);
    if existing_len > 0 {
        req = req.header(RANGE, format!("bytes={existing_len}-"));
    }
    if let Some(referer) = job.referer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header(REFERER, referer);
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| DownloadError::Http(e.to_string()))?;

    let status = resp.status();
    if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
        return Err(DownloadError::Http(format!("HTTP {status} from {}", job.url)));
    }

    let content_range_total = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total);
    let content_length = resp.content_length();

    let (mut written, total_bytes, append_mode) = if status == StatusCode::PARTIAL_CONTENT {
        let total = content_range_total.or_else(|| content_length.map(|cl| existing_len + cl));
        (existing_len, total, true)
    } else {
        (0u64, content_length, false)
    };

    let disk_used_at_start = calculate_dir_usage(download_dir);
    let baseline_other_bytes = disk_used_at_start.saturating_sub(existing_len);

    if let Some(total) = total_bytes {
        let needed_total = baseline_other_bytes.saturating_add(total);
        if let Some(limit) = quota_bytes {
            if needed_total > limit {
                let _ = fs::remove_file(&part_path).await;
                return Err(DownloadError::QuotaExceeded {
                    required_bytes: total.saturating_sub(existing_len),
                    available_bytes: limit.saturating_sub(disk_used_at_start),
                });
            }
        }
    }

    let mut file = if append_mode {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_path)
            .await?
    } else {
        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .await?
    };

    job.bytes_downloaded = written;
    job.total_bytes = total_bytes;
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job(&job);

    let mut last_flush = Instant::now();
    let mut bytes_since_flush = 0u64;

    loop {
        let signal = *signal_rx.borrow();
        match signal {
            ControlSignal::Pause => {
                file.flush().await?;
                job.status = DownloadStatus::Paused;
                job.bytes_downloaded = written;
                job.updated_at = Utc::now().timestamp();
                store.update_job(&job)?;
                return Ok(DownloadStatus::Paused);
            }
            ControlSignal::Cancel => {
                drop(file);
                let _ = fs::remove_file(&part_path).await;
                job.status = DownloadStatus::Cancelled;
                job.updated_at = Utc::now().timestamp();
                store.update_job(&job)?;
                return Ok(DownloadStatus::Cancelled);
            }
            ControlSignal::Run => {}
        }

        let maybe_chunk = resp
            .chunk()
            .await
            .map_err(|e| DownloadError::Http(e.to_string()))?;

        let Some(chunk) = maybe_chunk else {
            break;
        };

        let next_total_dir = baseline_other_bytes
            .saturating_add(written)
            .saturating_add(chunk.len() as u64);
        if let Err(err) = check_quota_allows(next_total_dir.saturating_sub(chunk.len() as u64), chunk.len() as u64, quota_bytes) {
            drop(file);
            let _ = fs::remove_file(&part_path).await;
            return Err(err);
        }

        file.write_all(&chunk).await?;
        written = written.saturating_add(chunk.len() as u64);
        bytes_since_flush = bytes_since_flush.saturating_add(chunk.len() as u64);

        if bytes_since_flush >= PROGRESS_FLUSH_BYTES || last_flush.elapsed() >= PROGRESS_FLUSH_INTERVAL
        {
            job.bytes_downloaded = written;
            job.updated_at = Utc::now().timestamp();
            let _ = store.update_job(&job);
            bytes_since_flush = 0;
            last_flush = Instant::now();
        }
    }

    file.flush().await?;
    drop(file);

    if output_path.exists() {
        let _ = fs::remove_file(&output_path).await;
    }
    fs::rename(&part_path, &output_path).await?;

    job.status = DownloadStatus::Completed;
    job.bytes_downloaded = written;
    job.total_bytes = Some(written);
    job.error_message = None;
    job.updated_at = Utc::now().timestamp();
    store.update_job(&job)?;
    Ok(DownloadStatus::Completed)
}

fn parse_content_range_total(header_value: &str) -> Option<u64> {
    let (_, total_part) = header_value.rsplit_once('/')?;
    let trimmed = total_part.trim();
    if trimmed == "*" {
        return None;
    }
    trimmed.parse::<u64>().ok()
}
