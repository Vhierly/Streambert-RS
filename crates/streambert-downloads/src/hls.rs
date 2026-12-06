use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use reqwest::header::REFERER;
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use url::Url;

use crate::error::{DownloadError, Result};
use crate::http_dl::{part_path_for, ControlSignal};
use crate::quota::{calculate_dir_usage, check_quota_allows};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};

/// Parses an HLS master playlist and returns the highest-bandwidth variant URL.
pub fn parse_master_playlist(base_url: &Url, content: &str) -> Option<Url> {
    let mut best_bw: u64 = 0;
    let mut best_url: Option<Url> = None;
    let mut pending_bw: Option<u64> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            pending_bw = extract_bandwidth(attrs).or(Some(1));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(bw) = pending_bw.take() {
            if let Ok(resolved) = base_url.join(line) {
                if bw >= best_bw || best_url.is_none() {
                    best_bw = bw;
                    best_url = Some(resolved);
                }
            }
        }
    }

    best_url
}

/// Parses an HLS media playlist into ordered segment URLs, rejecting encrypted streams.
pub fn parse_media_playlist(base_url: &Url, content: &str) -> Result<Vec<Url>> {
    let mut segments = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(key_attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let upper = key_attrs.to_ascii_uppercase();
            if !upper.contains("METHOD=NONE") {
                return Err(DownloadError::UnsupportedProtocol(
                    "encrypted HLS streams are not supported for offline download".to_owned(),
                ));
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let resolved = base_url
            .join(line)
            .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
        let scheme = resolved.scheme().to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(DownloadError::UnsupportedProtocol(scheme));
        }
        segments.push(resolved);
    }

    if segments.is_empty() {
        return Err(DownloadError::Http(
            "HLS playlist contained no media segments".to_owned(),
        ));
    }

    Ok(segments)
}

/// Downloads and concatenates an HLS stream into the target output file with segment resume.
pub async fn download_hls_job(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    let root_url = Url::parse(&job.url).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let referer = job
        .referer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let root_text = fetch_text(http, &root_url, referer).await?;
    let (media_url, media_text) = if root_text.contains("#EXT-X-STREAM-INF:") {
        let variant_url = parse_master_playlist(&root_url, &root_text).ok_or_else(|| {
            DownloadError::Http("HLS master playlist has no playable stream variants".to_owned())
        })?;
        let text = fetch_text(http, &variant_url, referer).await?;
        (variant_url, text)
    } else {
        (root_url, root_text)
    };

    let segments = parse_media_playlist(&media_url, &media_text)?;
    let total_segments = u32::try_from(segments.len()).unwrap_or(u32::MAX);
    job.segments_total = Some(total_segments);

    let output_path = PathBuf::from(&job.output_path);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let part_path = part_path_for(&output_path);

    let existing_part_len = match fs::metadata(&part_path).await {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };

    let resume_idx = if job.segments_done > 0 && part_path.exists() {
        usize::try_from(job.segments_done)
            .unwrap_or(0)
            .min(segments.len())
    } else {
        0
    };

    let (mut file, mut written) = if resume_idx > 0 {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part_path)
            .await?;
        (f, existing_part_len)
    } else {
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .await?;
        (f, 0u64)
    };

    let disk_used_at_start = calculate_dir_usage(download_dir);
    let baseline_other_bytes = disk_used_at_start.saturating_sub(existing_part_len);

    job.bytes_downloaded = written;
    job.segments_done = u32::try_from(resume_idx).unwrap_or(0);
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job(&job);

    for (idx, seg_url) in segments.iter().enumerate().skip(resume_idx) {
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

        let bytes = fetch_bytes(http, seg_url, referer).await?;
        let current_used = baseline_other_bytes.saturating_add(written);
        if let Err(err) = check_quota_allows(current_used, bytes.len() as u64, quota_bytes) {
            drop(file);
            let _ = fs::remove_file(&part_path).await;
            return Err(err);
        }

        file.write_all(&bytes).await?;
        written = written.saturating_add(bytes.len() as u64);
        job.bytes_downloaded = written;
        job.segments_done = u32::try_from(idx + 1).unwrap_or(total_segments);
        job.updated_at = Utc::now().timestamp();
        let _ = store.update_job(&job);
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

async fn fetch_text(http: &reqwest::Client, url: &Url, referer: Option<&str>) -> Result<String> {
    let mut req = http.get(url.as_str());
    if let Some(ref_url) = referer {
        req = req.header(REFERER, ref_url);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| DownloadError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DownloadError::Http(format!("HTTP {} for {url}", resp.status())));
    }
    resp.text()
        .await
        .map_err(|e| DownloadError::Http(e.to_string()))
}

async fn fetch_bytes(http: &reqwest::Client, url: &Url, referer: Option<&str>) -> Result<Vec<u8>> {
    let mut req = http.get(url.as_str());
    if let Some(ref_url) = referer {
        req = req.header(REFERER, ref_url);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| DownloadError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DownloadError::Http(format!("HTTP {} for {url}", resp.status())));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| DownloadError::Http(e.to_string()))?;
    Ok(bytes.to_vec())
}

fn extract_bandwidth(attrs: &str) -> Option<u64> {
    for part in attrs.split(',') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix("BANDWIDTH=") {
            if let Ok(bw) = val.trim().parse::<u64>() {
                return Some(bw);
            }
        }
    }
    None
}
