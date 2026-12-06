use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::{RANGE, REFERER};
use reqwest::StatusCode;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use url::Url;

use crate::error::{DownloadError, Result};
use crate::http_dl::{part_path_for, ControlSignal};
use crate::quota::{calculate_dir_usage_async, check_quota_allows};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};

const MAX_HLS_ATTEMPTS: usize = 3;
const QUOTA_RECHECK_BYTES: u64 = 512 * 1024;

/// Byte range (`offset..offset + length`) within an HLS resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HlsByteRange {
    pub offset: u64,
    pub length: u64,
}

/// Initialization segment metadata from `#EXT-X-MAP`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsInitMap {
    pub url: Url,
    pub byte_range: Option<HlsByteRange>,
}

/// Parsed HLS media segment with optional byte-range, init map, and discontinuity marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: Url,
    pub byte_range: Option<HlsByteRange>,
    pub init_map: Option<HlsInitMap>,
    pub discontinuity_before: bool,
}

/// Parses an HLS master playlist and returns the highest-bandwidth variant URL.
pub fn parse_master_playlist(base_url: &Url, content: &str) -> Option<Url> {
    parse_master_playlist_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses an HLS master playlist and returns the highest-bandwidth variant URL allowed by `policy`.
pub fn parse_master_playlist_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Option<Url> {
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
            if let Ok(resolved) = resolve_http_url_with_policy(base_url, line, policy) {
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
    Ok(parse_media_playlist_segments(base_url, content)?
        .into_iter()
        .map(|s| s.url)
        .collect())
}

/// Parses an HLS media playlist into segments with `#EXT-X-MAP`, `#EXT-X-BYTERANGE`, and `#EXT-X-DISCONTINUITY`.
pub fn parse_media_playlist_segments(base_url: &Url, content: &str) -> Result<Vec<HlsSegment>> {
    parse_media_playlist_segments_with_policy(base_url, content, UrlPolicy::AllowLoopbackForTests)
}

/// Parses an HLS media playlist into segments while enforcing [`UrlPolicy`] on every URL.
pub fn parse_media_playlist_segments_with_policy(
    base_url: &Url,
    content: &str,
    policy: UrlPolicy,
) -> Result<Vec<HlsSegment>> {
    let mut segments = Vec::new();
    let mut current_map: Option<HlsInitMap> = None;
    let mut pending_byterange: Option<(u64, Option<u64>)> = None;
    let mut last_byterange_end: Option<(Url, u64)> = None;
    let mut pending_discontinuity = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(key_attrs) = line.strip_prefix("#EXT-X-KEY:") {
            if let Some(key_uri) = extract_attr(key_attrs, "URI") {
                if !key_uri.trim().is_empty() {
                    let _ = resolve_http_url_with_policy(base_url, &key_uri, policy)?;
                }
            }
            let method = extract_attr(key_attrs, "METHOD").unwrap_or_default();
            if !method.eq_ignore_ascii_case("NONE") {
                return Err(DownloadError::UnsupportedProtocol(
                    "encrypted HLS streams are not supported for offline download".to_owned(),
                ));
            }
            continue;
        }
        if let Some(map_attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let raw_uri = extract_attr(map_attrs, "URI").ok_or_else(|| {
                DownloadError::Http("HLS #EXT-X-MAP tag missing URI attribute".to_owned())
            })?;
            let map_url = resolve_http_url_with_policy(base_url, &raw_uri, policy)?;
            let map_range = match extract_attr(map_attrs, "BYTERANGE") {
                Some(raw_range) => {
                    let (len, maybe_offset) = parse_byterange_spec(&raw_range)?;
                    let offset = maybe_offset.unwrap_or(0);
                    Some(HlsByteRange {
                        offset,
                        length: len,
                    })
                }
                None => None,
            };
            current_map = Some(HlsInitMap {
                url: map_url,
                byte_range: map_range,
            });
            continue;
        }
        if let Some(raw_range) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            let (length, maybe_offset) = parse_byterange_spec(raw_range)?;
            pending_byterange = Some((length, maybe_offset));
            continue;
        }
        if line == "#EXT-X-DISCONTINUITY" {
            pending_discontinuity = true;
            last_byterange_end = None;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let resolved = resolve_http_url_with_policy(base_url, line, policy)?;
        let byte_range = match pending_byterange.take() {
            Some((length, maybe_offset)) => {
                let offset = match maybe_offset {
                    Some(off) => off,
                    None => last_byterange_end
                        .as_ref()
                        .filter(|(prev_url, _)| *prev_url == resolved)
                        .map(|(_, end)| *end)
                        .unwrap_or(0),
                };
                let next_end = offset.saturating_add(length);
                last_byterange_end = Some((resolved.clone(), next_end));
                Some(HlsByteRange { offset, length })
            }
            None => None,
        };

        segments.push(HlsSegment {
            url: resolved,
            byte_range,
            init_map: current_map.clone(),
            discontinuity_before: pending_discontinuity,
        });
        pending_discontinuity = false;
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
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
) -> Result<DownloadStatus> {
    download_hls_job_with_policy(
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

/// Downloads and concatenates an HLS stream while enforcing [`UrlPolicy`] on every URL.
pub async fn download_hls_job_with_policy(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<DownloadStatus> {
    let root_url = validate_http_url(&job.url, false, url_policy)?;
    let referer = job
        .referer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let output_path = PathBuf::from(&job.output_path);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let part_path = part_path_for(&output_path);

    if let Some(sig) = handle_early_signal(&signal_rx, store, &mut job, &part_path).await? {
        return Ok(sig);
    }

    let (final_root_url, root_text) = match fetch_text_with_retry(
        http,
        &root_url,
        referer.as_deref(),
        &mut signal_rx,
        url_policy,
    )
    .await?
    {
        FetchOutcome::Data(val) => val,
        FetchOutcome::Signal(sig) => {
            return apply_early_signal(sig, store, &mut job, &part_path).await;
        }
    };

    let (media_url, media_text) = if is_master_playlist(&root_text) {
        let variant_url = parse_master_playlist_with_policy(
            &final_root_url,
            &root_text,
            url_policy,
        )
        .ok_or_else(|| {
            DownloadError::Http("HLS master playlist has no playable stream variants".to_owned())
        })?;
        match fetch_text_with_retry(
            http,
            &variant_url,
            referer.as_deref(),
            &mut signal_rx,
            url_policy,
        )
        .await?
        {
            FetchOutcome::Data(val) => val,
            FetchOutcome::Signal(sig) => {
                return apply_early_signal(sig, store, &mut job, &part_path).await;
            }
        }
    } else {
        (final_root_url, root_text)
    };

    let segments = parse_media_playlist_segments_with_policy(&media_url, &media_text, url_policy)?;
    let total_segments = u32::try_from(segments.len()).unwrap_or(u32::MAX);
    job.segments_total = Some(total_segments);

    let existing_part_len = match fs::metadata(&part_path).await {
        Ok(meta) => meta.len(),
        Err(_) => 0,
    };

    let resume_idx = if job.segments_done > 0 && part_path.exists() && existing_part_len > 0 {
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

    let disk_used_at_start = calculate_dir_usage_async(download_dir.to_path_buf()).await;
    let baseline_other_bytes = if resume_idx > 0 {
        disk_used_at_start.saturating_sub(existing_part_len)
    } else {
        disk_used_at_start
    };

    job.bytes_downloaded = written;
    job.segments_done = u32::try_from(resume_idx).unwrap_or(0);
    job.speed_bps = 0;
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job_async(job.clone()).await;

    let mut written_map: Option<HlsInitMap> = if resume_idx > 0 {
        segments
            .get(resume_idx - 1)
            .and_then(|s| s.init_map.clone())
    } else {
        None
    };

    let mut bytes_since_quota_check = 0u64;
    let mut speed_window_start = Instant::now();
    let mut speed_window_bytes = 0u64;

    for (idx, seg) in segments.iter().enumerate().skip(resume_idx) {
        if let Some(sig) = check_signal_nonblocking(&signal_rx) {
            return finish_signal(sig, file, &part_path, store, &mut job, written).await;
        }

        // Write #EXT-X-MAP init segment when entering a new map or after a discontinuity with a map.
        let need_init_map = match (&seg.init_map, &written_map) {
            (Some(curr), Some(prev)) => curr != prev || seg.discontinuity_before,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if need_init_map {
            if let Some(init_map) = &seg.init_map {
                let init_bytes = match fetch_bytes_with_retry(
                    http,
                    &init_map.url,
                    referer.as_deref(),
                    init_map.byte_range,
                    &mut signal_rx,
                    url_policy,
                )
                .await?
                {
                    FetchOutcome::Data(b) => b,
                    FetchOutcome::Signal(sig) => {
                        return finish_signal(sig, file, &part_path, store, &mut job, written)
                            .await;
                    }
                };

                if let Err(err) = check_hls_quota(
                    download_dir,
                    baseline_other_bytes,
                    written,
                    init_bytes.len() as u64,
                    quota_bytes,
                    &mut bytes_since_quota_check,
                )
                .await
                {
                    file.flush().await?;
                    drop(file);
                    if written == 0 {
                        let _ = fs::remove_file(&part_path).await;
                    }
                    job.bytes_downloaded = written;
                    job.speed_bps = 0;
                    job.updated_at = Utc::now().timestamp();
                    let _ = store.update_job_async(job.clone()).await;
                    return Err(err);
                }

                file.write_all(&init_bytes).await?;
                let len = init_bytes.len() as u64;
                written = written.saturating_add(len);
                bytes_since_quota_check = bytes_since_quota_check.saturating_add(len);
                speed_window_bytes = speed_window_bytes.saturating_add(len);
                written_map = Some(init_map.clone());
            }
        } else if seg.init_map.is_none() {
            written_map = None;
        }

        let bytes = match fetch_bytes_with_retry(
            http,
            &seg.url,
            referer.as_deref(),
            seg.byte_range,
            &mut signal_rx,
            url_policy,
        )
        .await?
        {
            FetchOutcome::Data(b) => b,
            FetchOutcome::Signal(sig) => {
                return finish_signal(sig, file, &part_path, store, &mut job, written).await;
            }
        };

        if let Err(err) = check_hls_quota(
            download_dir,
            baseline_other_bytes,
            written,
            bytes.len() as u64,
            quota_bytes,
            &mut bytes_since_quota_check,
        )
        .await
        {
            file.flush().await?;
            drop(file);
            if written == 0 {
                let _ = fs::remove_file(&part_path).await;
            }
            job.bytes_downloaded = written;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            let _ = store.update_job_async(job.clone()).await;
            return Err(err);
        }

        file.write_all(&bytes).await?;
        let seg_len = bytes.len() as u64;
        written = written.saturating_add(seg_len);
        bytes_since_quota_check = bytes_since_quota_check.saturating_add(seg_len);
        speed_window_bytes = speed_window_bytes.saturating_add(seg_len);

        let elapsed = speed_window_start.elapsed().as_secs_f64();
        if elapsed >= 0.05 {
            job.speed_bps = (speed_window_bytes as f64 / elapsed) as u64;
            if elapsed >= 0.5 {
                speed_window_start = Instant::now();
                speed_window_bytes = 0;
            }
        }
        job.bytes_downloaded = written;
        job.segments_done = u32::try_from(idx + 1).unwrap_or(total_segments);
        job.updated_at = Utc::now().timestamp();
        let _ = store.update_job_async(job.clone()).await;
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
    job.speed_bps = 0;
    job.peers = 0;
    job.error_message = None;
    job.updated_at = Utc::now().timestamp();
    store.update_job_async(job.clone()).await?;
    Ok(DownloadStatus::Completed)
}

async fn check_hls_quota(
    download_dir: &Path,
    baseline_other_bytes: u64,
    written: u64,
    next_bytes: u64,
    quota_bytes: Option<u64>,
    bytes_since_quota_check: &mut u64,
) -> Result<()> {
    let Some(limit) = quota_bytes else {
        return Ok(());
    };
    let current_used = if *bytes_since_quota_check >= QUOTA_RECHECK_BYTES {
        *bytes_since_quota_check = 0;
        calculate_dir_usage_async(download_dir.to_path_buf()).await
    } else {
        baseline_other_bytes.saturating_add(written)
    };
    check_quota_allows(current_used, next_bytes, Some(limit))
}

enum FetchOutcome<T> {
    Data(T),
    Signal(ControlSignal),
}

async fn finish_signal(
    sig: ControlSignal,
    mut file: tokio::fs::File,
    part_path: &Path,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    written: u64,
) -> Result<DownloadStatus> {
    match sig {
        ControlSignal::Pause => {
            file.flush().await?;
            drop(file);
            job.status = DownloadStatus::Paused;
            job.bytes_downloaded = written;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            Ok(DownloadStatus::Paused)
        }
        ControlSignal::Cancel => {
            drop(file);
            let _ = fs::remove_file(part_path).await;
            job.status = DownloadStatus::Cancelled;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            Ok(DownloadStatus::Cancelled)
        }
        ControlSignal::Run => unreachable!(),
    }
}

async fn apply_early_signal(
    sig: ControlSignal,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    part_path: &Path,
) -> Result<DownloadStatus> {
    match sig {
        ControlSignal::Pause => {
            job.status = DownloadStatus::Paused;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            Ok(DownloadStatus::Paused)
        }
        ControlSignal::Cancel => {
            let _ = fs::remove_file(part_path).await;
            job.status = DownloadStatus::Cancelled;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            store.update_job_async(job.clone()).await?;
            Ok(DownloadStatus::Cancelled)
        }
        ControlSignal::Run => unreachable!(),
    }
}

async fn handle_early_signal(
    signal_rx: &watch::Receiver<ControlSignal>,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    part_path: &Path,
) -> Result<Option<DownloadStatus>> {
    if let Some(sig) = check_signal_nonblocking(signal_rx) {
        let status = apply_early_signal(sig, store, job, part_path).await?;
        return Ok(Some(status));
    }
    Ok(None)
}

fn check_signal_nonblocking(signal_rx: &watch::Receiver<ControlSignal>) -> Option<ControlSignal> {
    let sig = *signal_rx.borrow();
    if sig == ControlSignal::Run {
        None
    } else {
        Some(sig)
    }
}

async fn fetch_text_with_retry(
    http: &reqwest::Client,
    url: &Url,
    referer: Option<&str>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<FetchOutcome<(Url, String)>> {
    validate_http_url(url.as_str(), false, url_policy)?;
    for attempt in 0..MAX_HLS_ATTEMPTS {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let mut req = http.get(url.as_str());
        if let Some(ref_url) = referer {
            req = req.header(REFERER, ref_url);
        }

        let resp_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = req.send() => res,
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::from_reqwest(&e));
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();
        if !status.is_success() {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt + 1 < MAX_HLS_ATTEMPTS {
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let final_url = resp.url().clone();
        let text_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = resp.text() => res,
        };

        match text_res {
            Ok(text) => return Ok(FetchOutcome::Data((final_url, text))),
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::from_reqwest(&e));
            }
        }
    }

    Err(DownloadError::Http(format!(
        "failed to fetch HLS playlist {url}"
    )))
}

async fn fetch_bytes_with_retry(
    http: &reqwest::Client,
    url: &Url,
    referer: Option<&str>,
    byte_range: Option<HlsByteRange>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<FetchOutcome<Vec<u8>>> {
    validate_http_url(url.as_str(), false, url_policy)?;
    for attempt in 0..MAX_HLS_ATTEMPTS {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let mut req = http.get(url.as_str());
        if let Some(ref_url) = referer {
            req = req.header(REFERER, ref_url);
        }
        if let Some(br) = byte_range {
            if br.length == 0 {
                return Ok(FetchOutcome::Data(Vec::new()));
            }
            let end = br.offset.saturating_add(br.length).saturating_sub(1);
            req = req.header(RANGE, format!("bytes={}-{end}", br.offset));
        }

        let resp_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = req.send() => res,
        };

        let resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::from_reqwest(&e));
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();
        if !status.is_success() {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt + 1 < MAX_HLS_ATTEMPTS {
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let bytes_res = tokio::select! {
            _ = signal_rx.changed() => {
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            res = resp.bytes() => res,
        };

        match bytes_res {
            Ok(bytes) => {
                let mut vec = bytes.to_vec();
                if let Some(br) = byte_range {
                    if status == StatusCode::OK {
                        let start = usize::try_from(br.offset).unwrap_or(usize::MAX);
                        let len = usize::try_from(br.length).unwrap_or(usize::MAX);
                        if start >= vec.len() || start.saturating_add(len) > vec.len() {
                            return Err(DownloadError::Http(format!(
                                "HLS byte-range {br:?} out of bounds for {url}"
                            )));
                        }
                        vec = vec[start..start + len].to_vec();
                    }
                }
                return Ok(FetchOutcome::Data(vec));
            }
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::from_reqwest(&e));
            }
        }
    }

    Err(DownloadError::Http(format!(
        "failed to fetch HLS segment {url}"
    )))
}

async fn wait_backoff_or_signal(
    attempt: usize,
    signal_rx: &mut watch::Receiver<ControlSignal>,
) -> Option<ControlSignal> {
    let delay = Duration::from_millis(250 * (attempt as u64));
    tokio::select! {
        _ = signal_rx.changed() => check_signal_nonblocking(signal_rx),
        _ = tokio::time::sleep(delay) => None,
    }
}

fn is_master_playlist(content: &str) -> bool {
    content
        .lines()
        .any(|line| line.trim_start().starts_with("#EXT-X-STREAM-INF:"))
}

fn resolve_http_url_with_policy(base_url: &Url, raw: &str, policy: UrlPolicy) -> Result<Url> {
    let resolved = base_url
        .join(raw.trim())
        .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let scheme = resolved.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(DownloadError::UnsupportedProtocol(scheme));
    }
    validate_http_url(resolved.as_str(), false, policy)?;
    Ok(resolved)
}

fn parse_byterange_spec(raw: &str) -> Result<(u64, Option<u64>)> {
    let trimmed = raw.trim().trim_matches('"');
    if let Some((len_s, off_s)) = trimmed.split_once('@') {
        let len = len_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        let off = off_s
            .trim()
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE offset: {e}")))?;
        Ok((len, Some(off)))
    } else {
        let len = trimmed
            .parse::<u64>()
            .map_err(|e| DownloadError::Http(format!("invalid HLS BYTERANGE length: {e}")))?;
        Ok((len, None))
    }
}

fn extract_attr(attrs: &str, key: &str) -> Option<String> {
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        let eq_pos = rest.find('=')?;
        let k = rest[..eq_pos].trim();
        rest = rest[eq_pos + 1..].trim_start();
        let (val, after) = if let Some(after_quote) = rest.strip_prefix('"') {
            let end_quote = after_quote.find('"')?;
            let v = &after_quote[..end_quote];
            let rem = after_quote[end_quote + 1..].trim_start();
            let rem = rem.strip_prefix(',').unwrap_or(rem).trim_start();
            (v, rem)
        } else if let Some(comma_pos) = rest.find(',') {
            let v = rest[..comma_pos].trim();
            let rem = rest[comma_pos + 1..].trim_start();
            (v, rem)
        } else {
            (rest.trim(), "")
        };

        if k.eq_ignore_ascii_case(key) {
            return Some(val.to_owned());
        }
        rest = after;
    }
    None
}

fn extract_bandwidth(attrs: &str) -> Option<u64> {
    extract_attr(attrs, "BANDWIDTH")?.trim().parse::<u64>().ok()
}
