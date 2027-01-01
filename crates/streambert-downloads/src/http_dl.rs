use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::{CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE, REFERER};
use reqwest::StatusCode;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::error::{DownloadError, Result};
use crate::persist;
use crate::quota::{check_quota_allows, DirUsageTracker, TrackedDir};
use crate::store::DownloadStore;
use crate::throttle::BandwidthLimiter;
use crate::types::{DownloadJob, DownloadStatus};

const PROGRESS_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const PROGRESS_FLUSH_BYTES: u64 = 256 * 1024;
const MAX_HTTP_ATTEMPTS: usize = 3;
const MAX_PROGRESS_RESETS: usize = 16;
const MAX_FORCED_RESTARTS: usize = 3;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParsedContentRange {
    pub(crate) start: Option<u64>,
    pub(crate) end: Option<u64>,
    pub(crate) total: Option<u64>,
}

/// Executes or resumes a single HTTP Range-capable download job.
pub async fn download_http_job(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    download_http_job_with_policy(
        http,
        store,
        job,
        download_dir,
        quota_bytes,
        signal_rx,
        UrlPolicy::AllowLoopbackForTests,
    )
    .await
}

/// Executes or resumes a single HTTP Range-capable download job enforcing [`UrlPolicy`].
pub async fn download_http_job_with_policy(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<DownloadStatus> {
    download_http_job_with_tracker(
        http,
        store,
        job,
        download_dir,
        quota_bytes,
        signal_rx,
        url_policy,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_http_job_with_tracker(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    usage_tracker: Option<Arc<DirUsageTracker>>,
    rate_limiter: Option<Arc<BandwidthLimiter>>,
) -> Result<DownloadStatus> {
    validate_http_url(&job.url, false, url_policy)?;
    let output_path = PathBuf::from(&job.output_path);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let part_path = part_path_for(&output_path);
    let dir_usage = usage_tracker
        .unwrap_or_else(|| Arc::new(DirUsageTracker::default()))
        .track_dir(download_dir);

    let mut force_restart = false;
    let mut attempt: usize = 0;
    let mut progress_resets: usize = 0;
    let mut restart_count: usize = 0;

    loop {
        if let Some(early) =
            handle_early_signal(&signal_rx, store, &mut job, &part_path, &dir_usage).await?
        {
            return Ok(early);
        }

        if force_restart {
            restart_count += 1;
            if restart_count > MAX_FORCED_RESTARTS {
                tracing::warn!(
                    job_id = %job.id,
                    restart_count = restart_count,
                    "HTTP download exceeded maximum forced restarts"
                );
                return Err(DownloadError::Http(format!(
                    "HTTP download exceeded maximum restart attempts ({MAX_FORCED_RESTARTS}) from {}",
                    job.url
                )));
            }
            tracing::warn!(
                job_id = %job.id,
                restart_count = restart_count,
                "HTTP download restarting from byte 0 after backoff"
            );
            let removed_len = fs::metadata(&part_path).await.map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&part_path).await.is_ok() {
                dir_usage.record_reclaimed(removed_len);
            }
            job.bytes_downloaded = 0;
            job.total_bytes = None;
            job.etag = None;
            job.last_modified = None;
            force_restart = false;
            if let Some(sig) = wait_backoff_or_signal(
                restart_count,
                &mut signal_rx,
                store,
                &mut job,
                &part_path,
                &dir_usage,
            )
            .await?
            {
                return Ok(sig);
            }
        }

        let existing_len = match fs::metadata(&part_path).await {
            Ok(meta) => meta.len(),
            Err(_) => 0,
        };

        let mut req = http.get(&job.url);
        if existing_len > 0 {
            req = req.header(RANGE, format!("bytes={existing_len}-"));
            if let Some(etag) = job.etag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                req = req.header(IF_RANGE, etag);
            } else if let Some(lm) = job
                .last_modified
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                req = req.header(IF_RANGE, lm);
            }
        }
        if let Some(referer) = job
            .referer
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            req = req.header(REFERER, referer);
        }

        let resp = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) =
                    handle_early_signal(&signal_rx, store, &mut job, &part_path, &dir_usage).await?
                {
                    return Ok(sig);
                }
                continue;
            }
            res = req.send() => {
                match res {
                    Ok(r) => r,
                    Err(err) => {
                        if !err.is_redirect() {
                            attempt += 1;
                            if attempt < MAX_HTTP_ATTEMPTS {
                                tracing::warn!(
                                    job_id = %job.id,
                                    attempt = attempt,
                                    error = %err,
                                    "HTTP download request failed; retrying after backoff"
                                );
                                if let Some(sig) = wait_backoff_or_signal(
                                    attempt,
                                    &mut signal_rx,
                                    store,
                                    &mut job,
                                    &part_path,
                                    &dir_usage,
                                )
                                .await?
                                {
                                    return Ok(sig);
                                }
                                continue;
                            }
                        }
                        tracing::warn!(
                            job_id = %job.id,
                            attempt = attempt,
                            error = %err,
                            "HTTP download request failed permanently"
                        );
                        return Err(DownloadError::from_reqwest(&err));
                    }
                }
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();

        if status == StatusCode::RANGE_NOT_SATISFIABLE && existing_len > 0 {
            let cr = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            if let Some(parsed) = cr {
                if parsed.total == Some(existing_len) {
                    return finalize_completed(
                        &part_path,
                        &output_path,
                        store,
                        &mut job,
                        existing_len,
                        &dir_usage,
                    )
                    .await;
                }
            }
            tracing::warn!(
                job_id = %job.id,
                existing_len = existing_len,
                "HTTP 416 Range Not Satisfiable; restarting download from byte 0"
            );
            force_restart = true;
            continue;
        }

        if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::SERVICE_UNAVAILABLE;
            if retryable && attempt + 1 < MAX_HTTP_ATTEMPTS {
                attempt += 1;
                tracing::warn!(
                    job_id = %job.id,
                    status = status.as_u16(),
                    attempt = attempt,
                    "HTTP download received retryable status; backing off"
                );
                if let Some(sig) = wait_backoff_or_signal(
                    attempt,
                    &mut signal_rx,
                    store,
                    &mut job,
                    &part_path,
                    &dir_usage,
                )
                .await?
                {
                    return Ok(sig);
                }
                continue;
            }
            tracing::warn!(
                job_id = %job.id,
                status = status.as_u16(),
                "HTTP download failed with non-success status"
            );
            return Err(DownloadError::Http(format!(
                "HTTP {status} from {}",
                job.url
            )));
        }

        let resp_etag = header_str(resp.headers(), ETAG);
        let resp_last_modified = header_str(resp.headers(), LAST_MODIFIED);
        let content_range = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);
        let content_length = resp.content_length();

        let (mut written, total_bytes, append_mode) = if status == StatusCode::PARTIAL_CONTENT {
            if existing_len == 0 {
                return Err(DownloadError::Http(format!(
                    "unexpected HTTP 206 Partial Content without Range request from {}",
                    job.url
                )));
            }
            let Some(cr) = content_range else {
                // Server returned 206 without a valid Content-Range; restart cleanly from byte 0.
                tracing::warn!(
                    job_id = %job.id,
                    existing_len = existing_len,
                    "HTTP 206 missing Content-Range; restarting download from byte 0"
                );
                force_restart = true;
                continue;
            };
            if cr.start != Some(existing_len) {
                tracing::warn!(
                    job_id = %job.id,
                    existing_len = existing_len,
                    range_start = ?cr.start,
                    "HTTP 206 Content-Range start mismatch; restarting download from byte 0"
                );
                force_restart = true;
                continue;
            }
            if let Some(t) = cr.total {
                if existing_len > t {
                    tracing::warn!(
                        job_id = %job.id,
                        existing_len = existing_len,
                        total = t,
                        "HTTP 206 partial file exceeds upstream total; restarting from byte 0"
                    );
                    force_restart = true;
                    continue;
                }
            }
            if let (Some(prev_etag), Some(new_etag)) = (job.etag.as_deref(), resp_etag.as_deref()) {
                if prev_etag != new_etag {
                    tracing::warn!(
                        job_id = %job.id,
                        "HTTP 206 ETag changed; restarting download from byte 0"
                    );
                    force_restart = true;
                    continue;
                }
            } else if job.etag.is_none() {
                if let (Some(prev_lm), Some(new_lm)) =
                    (job.last_modified.as_deref(), resp_last_modified.as_deref())
                {
                    if prev_lm != new_lm {
                        tracing::warn!(
                            job_id = %job.id,
                            "HTTP 206 Last-Modified changed; restarting download from byte 0"
                        );
                        force_restart = true;
                        continue;
                    }
                }
            }
            let total = match cr.total {
                Some(t) => Some(t),
                None => match content_length {
                    Some(cl) => Some(existing_len.checked_add(cl).ok_or_else(|| {
                        DownloadError::Http(format!(
                            "invalid HTTP 206 Content-Length overflow from {}",
                            job.url
                        ))
                    })?),
                    None => None,
                },
            };
            if let (Some(prev_total), Some(new_total)) = (job.total_bytes, total) {
                if prev_total != new_total {
                    force_restart = true;
                    continue;
                }
            }
            (existing_len, total, true)
        } else {
            (0u64, content_length, false)
        };
        let expected_response_bytes = content_length.or_else(|| {
            if append_mode {
                content_range.and_then(|cr| match (cr.start, cr.end) {
                    (Some(s), Some(e)) if e >= s => {
                        e.checked_sub(s).and_then(|diff| diff.checked_add(1))
                    }
                    _ => None,
                })
            } else {
                None
            }
        });

        if let (Some(limit), Some(total)) = (quota_bytes, total_bytes) {
            let current_used = dir_usage.usage_async().await;
            if current_used
                .saturating_sub(existing_len)
                .saturating_add(total)
                > limit
            {
                let exact_used = dir_usage.refresh_usage_async().await;
                let baseline_other_bytes = exact_used.saturating_sub(existing_len);
                if baseline_other_bytes.saturating_add(total) > limit {
                    if written == 0 {
                        let removed_len =
                            fs::metadata(&part_path).await.map(|m| m.len()).unwrap_or(0);
                        if fs::remove_file(&part_path).await.is_ok() {
                            dir_usage.record_reclaimed(removed_len);
                        }
                    }
                    job.bytes_downloaded = written;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    drop(persist::update_job_async(store, "http_quota_initial", &job).await);
                    return Err(DownloadError::QuotaExceeded {
                        required_bytes: total.saturating_sub(written),
                        available_bytes: limit
                            .saturating_sub(baseline_other_bytes.saturating_add(written)),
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
            let f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .await?;
            if existing_len > 0 {
                dir_usage.record_reclaimed(existing_len);
            }
            f
        };

        if append_mode {
            if let Some(etag) = resp_etag {
                job.etag = Some(etag);
            }
            if let Some(lm) = resp_last_modified {
                job.last_modified = Some(lm);
            }
        } else {
            job.etag = resp_etag;
            job.last_modified = resp_last_modified;
        }
        job.bytes_downloaded = written;
        job.total_bytes = total_bytes;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        persist::update_job_async(store, "http_start_state", &job).await?;

        let mut resp = resp;
        let mut last_flush = Instant::now();
        let mut bytes_since_flush = 0u64;
        let mut response_bytes_written = 0u64;
        let mut speed_window_start = Instant::now();
        let mut speed_window_bytes = 0u64;
        let mut stream_err: Option<DownloadError> = None;

        loop {
            if let Some(sig) = check_signal_nonblocking(&signal_rx) {
                match sig {
                    ControlSignal::Pause => {
                        file.flush().await?;
                        drop(file);
                        job.status = DownloadStatus::Paused;
                        job.bytes_downloaded = written;
                        job.speed_bps = 0;
                        job.peers = 0;
                        job.updated_at = Utc::now().timestamp();
                        persist::update_job_async(store, "http_signal_pause", &job).await?;
                        return Ok(DownloadStatus::Paused);
                    }
                    ControlSignal::Cancel => {
                        drop(file);
                        let removed_len = fs::metadata(&part_path)
                            .await
                            .map(|m| m.len())
                            .unwrap_or(written);
                        if fs::remove_file(&part_path).await.is_ok() {
                            dir_usage.record_reclaimed(removed_len);
                        }
                        job.status = DownloadStatus::Cancelled;
                        job.speed_bps = 0;
                        job.peers = 0;
                        job.updated_at = Utc::now().timestamp();
                        persist::update_job_async(store, "http_signal_cancel", &job).await?;
                        return Ok(DownloadStatus::Cancelled);
                    }
                    ControlSignal::Run => {}
                }
            }

            let maybe_chunk = tokio::select! {
                _ = signal_rx.changed() => {
                    continue;
                }
                chunk_res = resp.chunk() => {
                    match chunk_res {
                        Ok(chunk) => chunk,
                        Err(err) => {
                            stream_err = Some(DownloadError::Http(err.to_string()));
                            break;
                        }
                    }
                }
            };

            let Some(chunk) = maybe_chunk else {
                break;
            };

            let chunk_len = chunk.len() as u64;
            if let Some(limit) = quota_bytes {
                let current_dir_used = dir_usage.usage_async().await;
                if check_quota_allows(current_dir_used, chunk_len, Some(limit)).is_err() {
                    let exact_dir_used = dir_usage.refresh_usage_async().await;
                    if let Err(err) = check_quota_allows(exact_dir_used, chunk_len, Some(limit)) {
                        file.flush().await?;
                        drop(file);
                        if written == 0 {
                            let removed_len =
                                fs::metadata(&part_path).await.map(|m| m.len()).unwrap_or(0);
                            if fs::remove_file(&part_path).await.is_ok() {
                                dir_usage.record_reclaimed(removed_len);
                            }
                        }
                        job.bytes_downloaded = written;
                        job.speed_bps = 0;
                        job.updated_at = Utc::now().timestamp();
                        drop(persist::update_job_async(store, "http_quota_stream", &job).await);
                        return Err(err);
                    }
                }
            }

            file.write_all(&chunk).await?;
            dir_usage.record_written(chunk_len);
            written = written.saturating_add(chunk_len);
            response_bytes_written = response_bytes_written.saturating_add(chunk_len);
            bytes_since_flush = bytes_since_flush.saturating_add(chunk_len);
            speed_window_bytes = speed_window_bytes.saturating_add(chunk_len);

            if bytes_since_flush >= PROGRESS_FLUSH_BYTES
                || last_flush.elapsed() >= PROGRESS_FLUSH_INTERVAL
            {
                let elapsed_secs = speed_window_start.elapsed().as_secs_f64();
                if elapsed_secs >= 0.05 {
                    job.speed_bps = (speed_window_bytes as f64 / elapsed_secs) as u64;
                    speed_window_start = Instant::now();
                    speed_window_bytes = 0;
                }
                job.bytes_downloaded = written;
                job.updated_at = Utc::now().timestamp();
                drop(persist::update_job_progress_async(store, "http_progress", &job).await);
                bytes_since_flush = 0;
                last_flush = Instant::now();
            }

            if let Some(limiter) = rate_limiter.as_ref() {
                if limiter.acquire(chunk_len, &mut signal_rx).await.is_some() {
                    continue;
                }
            }
        }

        file.flush().await?;
        drop(file);
        job.bytes_downloaded = written;
        job.speed_bps = 0;
        job.updated_at = Utc::now().timestamp();
        drop(persist::update_job_async(store, "http_stream_state", &job).await);

        if let Some(err) = stream_err {
            if response_bytes_written > 0 && progress_resets < MAX_PROGRESS_RESETS {
                attempt = 0;
                progress_resets += 1;
                tracing::warn!(
                    job_id = %job.id,
                    progress_resets = progress_resets,
                    written = written,
                    error = %err,
                    "HTTP download stream interrupted after progress; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(
                    1,
                    &mut signal_rx,
                    store,
                    &mut job,
                    &part_path,
                    &dir_usage,
                )
                .await?
                {
                    return Ok(sig);
                }
                continue;
            }
            attempt += 1;
            if attempt < MAX_HTTP_ATTEMPTS {
                tracing::warn!(
                    job_id = %job.id,
                    attempt = attempt,
                    written = written,
                    error = %err,
                    "HTTP download stream failed; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(
                    attempt,
                    &mut signal_rx,
                    store,
                    &mut job,
                    &part_path,
                    &dir_usage,
                )
                .await?
                {
                    return Ok(sig);
                }
                continue;
            }
            tracing::warn!(
                job_id = %job.id,
                written = written,
                error = %err,
                "HTTP download stream failed permanently"
            );
            return Err(err);
        }

        if let Some(expected_resp) = expected_response_bytes {
            if response_bytes_written != expected_resp {
                attempt += 1;
                if attempt < MAX_HTTP_ATTEMPTS && response_bytes_written < expected_resp {
                    tracing::warn!(
                        job_id = %job.id,
                        attempt = attempt,
                        received = response_bytes_written,
                        expected = expected_resp,
                        "HTTP response truncated at EOF; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(
                        attempt,
                        &mut signal_rx,
                        store,
                        &mut job,
                        &part_path,
                        &dir_usage,
                    )
                    .await?
                    {
                        return Ok(sig);
                    }
                    continue;
                }
                tracing::warn!(
                    job_id = %job.id,
                    received = response_bytes_written,
                    expected = expected_resp,
                    "HTTP response truncated permanently"
                );
                return Err(DownloadError::Http(format!(
                    "HTTP response truncated: received {response_bytes_written} of {expected_resp} bytes"
                )));
            }
        }

        if let Some(expected) = total_bytes {
            if written != expected {
                if written < expected
                    && response_bytes_written > 0
                    && progress_resets < MAX_PROGRESS_RESETS
                {
                    progress_resets += 1;
                    tracing::warn!(
                        job_id = %job.id,
                        progress_resets = progress_resets,
                        written = written,
                        expected = expected,
                        "HTTP download ended early after progress; resuming remaining range after backoff"
                    );
                    if let Some(sig) = wait_backoff_or_signal(
                        1,
                        &mut signal_rx,
                        store,
                        &mut job,
                        &part_path,
                        &dir_usage,
                    )
                    .await?
                    {
                        return Ok(sig);
                    }
                    continue;
                }
                attempt += 1;
                if attempt < MAX_HTTP_ATTEMPTS && written < expected {
                    tracing::warn!(
                        job_id = %job.id,
                        attempt = attempt,
                        written = written,
                        expected = expected,
                        "HTTP download truncated; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(
                        attempt,
                        &mut signal_rx,
                        store,
                        &mut job,
                        &part_path,
                        &dir_usage,
                    )
                    .await?
                    {
                        return Ok(sig);
                    }
                    continue;
                }
                tracing::warn!(
                    job_id = %job.id,
                    written = written,
                    expected = expected,
                    "HTTP download truncated permanently"
                );
                return Err(DownloadError::Http(format!(
                    "HTTP download truncated: received {written} of {expected} bytes"
                )));
            }
        }

        if let Some(limit) = quota_bytes {
            let existing_output_len = fs::metadata(&output_path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let exact_used = dir_usage.refresh_usage_async().await;
            let final_dir_used = exact_used.saturating_sub(existing_output_len);
            if final_dir_used > limit {
                return Err(DownloadError::QuotaExceeded {
                    required_bytes: final_dir_used.saturating_sub(limit),
                    available_bytes: 0,
                });
            }
        }

        return finalize_completed(
            &part_path,
            &output_path,
            store,
            &mut job,
            written,
            &dir_usage,
        )
        .await;
    }
}

fn output_backup_path(output_path: &Path) -> PathBuf {
    let mut os = output_path.as_os_str().to_os_string();
    os.push(".twbak");
    PathBuf::from(os)
}

/// Moves an existing output aside, promotes `part_path`, and restores the old output if the
/// promotion fails so a locked/failed rename never destroys a prior complete file.
pub(crate) async fn promote_part_preserving_output(
    part_path: &Path,
    output_path: &Path,
    dir_usage: &TrackedDir,
) -> Result<()> {
    let backup_path = output_backup_path(output_path);
    let existing_len = match fs::symlink_metadata(output_path).await {
        Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => Some(meta.len()),
        _ => None,
    };
    let mut backup_moved = false;
    if existing_len.is_some() {
        if fs::symlink_metadata(&backup_path).await.is_ok() {
            let _ = fs::remove_file(&backup_path).await;
        }
        fs::rename(output_path, &backup_path).await?;
        backup_moved = true;
    }
    match fs::rename(part_path, output_path).await {
        Ok(()) => {
            if let (Some(old_len), true) = (existing_len, backup_moved) {
                if fs::remove_file(&backup_path).await.is_ok() {
                    dir_usage.record_reclaimed(old_len);
                } else {
                    tracing::warn!(
                        backup = %backup_path.display(),
                        "failed to remove previous output backup after finalize"
                    );
                }
            }
            Ok(())
        }
        Err(err) => {
            if backup_moved {
                if let Err(restore_err) = fs::rename(&backup_path, output_path).await {
                    tracing::error!(
                        backup = %backup_path.display(),
                        output = %output_path.display(),
                        error = %restore_err,
                        "failed to restore previous output after finalize rename failure"
                    );
                }
            }
            Err(err.into())
        }
    }
}

async fn finalize_completed(
    part_path: &Path,
    output_path: &Path,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    written: u64,
    dir_usage: &TrackedDir,
) -> Result<DownloadStatus> {
    promote_part_preserving_output(part_path, output_path, dir_usage).await?;

    job.status = DownloadStatus::Completed;
    job.bytes_downloaded = written;
    job.total_bytes = Some(written);
    job.speed_bps = 0;
    job.peers = 0;
    job.error_message = None;
    job.updated_at = Utc::now().timestamp();
    persist::update_job_async(store, "http_finalize_completed", job).await?;
    Ok(DownloadStatus::Completed)
}

async fn handle_early_signal(
    signal_rx: &watch::Receiver<ControlSignal>,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    part_path: &Path,
    dir_usage: &TrackedDir,
) -> Result<Option<DownloadStatus>> {
    let sig = *signal_rx.borrow();
    match sig {
        ControlSignal::Pause => {
            job.status = DownloadStatus::Paused;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "http_early_signal_pause", job).await?;
            Ok(Some(DownloadStatus::Paused))
        }
        ControlSignal::Cancel => {
            let removed_len = fs::metadata(part_path).await.map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(part_path).await.is_ok() {
                dir_usage.record_reclaimed(removed_len);
            }
            job.status = DownloadStatus::Cancelled;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "http_early_signal_cancel", job).await?;
            Ok(Some(DownloadStatus::Cancelled))
        }
        ControlSignal::Run => Ok(None),
    }
}

fn check_signal_nonblocking(signal_rx: &watch::Receiver<ControlSignal>) -> Option<ControlSignal> {
    let sig = *signal_rx.borrow();
    if sig == ControlSignal::Run {
        None
    } else {
        Some(sig)
    }
}

async fn wait_backoff_or_signal(
    attempt: usize,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    part_path: &Path,
    dir_usage: &TrackedDir,
) -> Result<Option<DownloadStatus>> {
    let delay = Duration::from_millis(300 * (attempt as u64));
    tokio::select! {
        _ = signal_rx.changed() => {
            handle_early_signal(signal_rx, store, job, part_path, dir_usage).await
        }
        _ = tokio::time::sleep(delay) => Ok(None),
    }
}

fn header_str(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn parse_content_range(header_value: &str) -> Option<ParsedContentRange> {
    let trimmed = header_value.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))
        .or_else(|| {
            let lower = trimmed.to_ascii_lowercase();
            lower.starts_with("bytes ").then(|| &trimmed[6..])
        })?
        .trim();

    let (range_part, total_part) = rest.split_once('/')?;
    let total = match total_part.trim() {
        "*" => None,
        v => Some(v.parse::<u64>().ok()?),
    };

    let range_trimmed = range_part.trim();
    if range_trimmed == "*" {
        return Some(ParsedContentRange {
            start: None,
            end: None,
            total,
        });
    }

    let (start_s, end_s) = range_trimmed.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if end < start || end.checked_add(1).is_none() {
        return None;
    }
    if let Some(t) = total {
        if end >= t {
            return None;
        }
    }

    Some(ParsedContentRange {
        start: Some(start),
        end: Some(end),
        total,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use chrono::Utc;

    use super::{finalize_completed, parse_content_range};
    use crate::quota::DirUsageTracker;
    use crate::store::DownloadStore;
    use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

    fn test_job(output_path: &std::path::Path) -> DownloadJob {
        DownloadJob {
            id: "http-finalize-test".to_owned(),
            title: "Finalize Test".to_owned(),
            url: "https://example.com/video.mp4".to_owned(),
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
            created_at: Utc::now().timestamp(),
            updated_at: Utc::now().timestamp(),
        }
    }

    #[test]
    fn test_parse_content_range_rejects_u64_max_end_and_inconsistent_total() {
        assert!(parse_content_range("bytes 0-18446744073709551615/*").is_none());
        assert!(parse_content_range("bytes 4-18446744073709551615/*").is_none());
        assert!(parse_content_range("bytes 0-10/5").is_none());
        assert!(parse_content_range("bytes 0-9/10").is_some());
        assert!(parse_content_range("bytes 4-9/*").is_some());
    }

    #[tokio::test]
    async fn test_http_finalize_failure_preserves_existing_output_and_success_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().join("downloads");
        std::fs::create_dir_all(&dir_path).unwrap();
        let output_path = dir_path.join("movie.mp4");
        let part_path = dir_path.join("movie.mp4.part");
        let store = Arc::new(DownloadStore::open_in_memory().unwrap());
        let tracker = DirUsageTracker::default();
        let dir_usage = tracker.track_dir(&dir_path);
        let mut job = test_job(&output_path);
        store.insert_job(&job).unwrap();

        // Rename fails (part missing): existing output must survive.
        std::fs::write(&output_path, b"OLD").unwrap();
        let err = finalize_completed(&part_path, &output_path, &store, &mut job, 3, &dir_usage)
            .await
            .unwrap_err();
        assert!(
            matches!(err, crate::error::DownloadError::Io(_)),
            "got {err:?}"
        );
        assert_eq!(std::fs::read(&output_path).unwrap(), b"OLD");
        assert!(!PathBuf::from(format!("{}.twbak", output_path.display())).exists());

        // Successful finalization promotes the part file and removes the backup.
        std::fs::write(&part_path, b"NEW").unwrap();
        let status = finalize_completed(&part_path, &output_path, &store, &mut job, 3, &dir_usage)
            .await
            .unwrap();
        assert_eq!(status, DownloadStatus::Completed);
        assert_eq!(std::fs::read(&output_path).unwrap(), b"NEW");
        assert!(!part_path.exists());
        assert!(!PathBuf::from(format!("{}.twbak", output_path.display())).exists());
    }
}
