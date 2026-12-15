use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::header::{CONTENT_RANGE, RANGE, REFERER};
use reqwest::StatusCode;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinSet;
use url::Url;

use crate::error::{DownloadError, Result};
use crate::http_dl::{parse_content_range, part_path_for, ControlSignal};
use crate::magnet_dl::{align_output_for_job, OutputPathAligner};
use crate::quota::{check_quota_allows, DirUsageTracker, TrackedDir};
use crate::store::DownloadStore;
use crate::types::{DownloadJob, DownloadStatus};

const MAX_HLS_ATTEMPTS: usize = 3;
const HLS_PROGRESS_FLUSH_BYTES: u64 = 256 * 1024;
const HLS_PROGRESS_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const MAX_HLS_PLAYLIST_BYTES: usize = 8 * 1024 * 1024;
const MAX_HLS_SEGMENT_BYTES: usize = 128 * 1024 * 1024;
const MAX_HLS_FULL_FALLBACK_BYTES: u64 = 128 * 1024 * 1024;
const HLS_PREFETCH_WINDOW: usize = 4;
const MAX_HLS_INIT_MAP_CACHE_ENTRIES: usize = 16;
const MAX_HLS_INIT_MAP_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Byte range (`offset..offset + length`) within an HLS resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    let Ok(stripped) = strip_bom_and_validate_m3u_header(content) else {
        return None;
    };
    let mut best_bw: u64 = 0;
    let mut best_url: Option<Url> = None;
    let mut pending_bw: Option<u64> = None;

    for raw_line in stripped.lines() {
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
    let stripped = strip_bom_and_validate_m3u_header(content)?;
    let mut segments = Vec::new();
    let mut current_map: Option<HlsInitMap> = None;
    let mut pending_byterange: Option<(u64, Option<u64>)> = None;
    let mut last_byterange_end: Option<(Url, u64)> = None;
    let mut pending_discontinuity = false;

    for raw_line in stripped.lines() {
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

fn is_fmp4_hls_playlist(segments: &[HlsSegment]) -> bool {
    segments.iter().any(|s| s.init_map.is_some())
}

fn should_align_hls_to_mp4(segments: &[HlsSegment], output_path: &Path) -> bool {
    is_fmp4_hls_playlist(segments)
        && output_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
}

/// Downloads and concatenates an HLS stream while enforcing [`UrlPolicy`] on every URL.
pub async fn download_hls_job_with_policy(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<DownloadStatus> {
    download_hls_job_with_aligner(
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
pub(crate) async fn download_hls_job_with_aligner(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    aligner: Option<OutputPathAligner>,
    usage_tracker: Option<Arc<DirUsageTracker>>,
) -> Result<DownloadStatus> {
    let root_url = validate_http_url(&job.url, false, url_policy)?;
    let referer = job
        .referer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut output_path = PathBuf::from(&job.output_path);
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent).await?;
    }
    let part_path = part_path_for(&output_path);
    let dir_usage = usage_tracker
        .unwrap_or_else(|| Arc::new(DirUsageTracker::default()))
        .track_dir(download_dir);

    if let Some(sig) =
        handle_early_signal(&signal_rx, store, &mut job, &part_path, &dir_usage).await?
    {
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
            return apply_early_signal(sig, store, &mut job, &part_path, &dir_usage).await;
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
                return apply_early_signal(sig, store, &mut job, &part_path, &dir_usage).await;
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
        if existing_part_len > 0 {
            dir_usage.record_reclaimed(existing_part_len);
        }
        (f, 0u64)
    };

    job.bytes_downloaded = written;
    job.segments_done = u32::try_from(resume_idx).unwrap_or(0);
    job.speed_bps = 0;
    job.updated_at = Utc::now().timestamp();
    let _ = store.update_job_async(job.clone()).await;

    let mut bytes_since_flush = 0u64;
    let mut last_flush = Instant::now();
    let mut speed_window_start = Instant::now();
    let mut speed_window_bytes = 0u64;

    let init_cache = Arc::new(InitMapCache::new());
    let mut join_set: JoinSet<PrefetchTaskOutput> = JoinSet::new();
    let mut completed: BTreeMap<usize, Result<PrefetchedSegment>> = BTreeMap::new();
    let mut write_cursor = resume_idx;
    let mut next_spawn = resume_idx;
    let mut signal_open = true;

    while write_cursor < segments.len() {
        if let Some(sig) = check_signal_nonblocking(&signal_rx) {
            join_set.abort_all();
            return finish_signal(sig, file, &part_path, store, &mut job, written, &dir_usage)
                .await;
        }

        if next_spawn < segments.len()
            && next_spawn.saturating_sub(write_cursor) < HLS_PREFETCH_WINDOW
        {
            let remaining_quota = if let Some(limit) = quota_bytes {
                let mut current_used = dir_usage.usage_async().await;
                if current_used >= limit {
                    current_used = dir_usage.refresh_usage_async().await;
                }
                Some(limit.saturating_sub(current_used))
            } else {
                None
            };

            while next_spawn < segments.len()
                && next_spawn.saturating_sub(write_cursor) < HLS_PREFETCH_WINDOW
            {
                let idx = next_spawn;
                next_spawn += 1;
                let seg = segments[idx].clone();
                let need_init_map = segment_needs_init_map(&segments, idx);
                let http = http.clone();
                let referer = referer.clone();
                let mut task_signal_rx = signal_rx.clone();
                let task_cache = Arc::clone(&init_cache);

                join_set.spawn(async move {
                    let outcome = fetch_segment_with_init(
                        &http,
                        &seg,
                        need_init_map,
                        referer.as_deref(),
                        remaining_quota,
                        &mut task_signal_rx,
                        url_policy,
                        &task_cache,
                    )
                    .await;
                    PrefetchTaskOutput { idx, outcome }
                });
            }
        }

        tokio::select! {
            biased;
            res = signal_rx.changed(), if signal_open => {
                if res.is_err() {
                    signal_open = false;
                }
                if let Some(sig) = check_signal_nonblocking(&signal_rx) {
                    join_set.abort_all();
                    return finish_signal(
                        sig,
                        file,
                        &part_path,
                        store,
                        &mut job,
                        written,
                        &dir_usage,
                    )
                    .await;
                }
            }
            maybe_joined = join_set.join_next(), if !join_set.is_empty() => {
                match maybe_joined {
                    Some(Ok(PrefetchTaskOutput { idx, outcome })) => {
                        match outcome {
                            Ok(FetchOutcome::Data(seg_data)) => {
                                completed.insert(idx, Ok(seg_data));
                            }
                            Ok(FetchOutcome::Signal(sig)) => {
                                join_set.abort_all();
                                return finish_signal(
                                    sig,
                                    file,
                                    &part_path,
                                    store,
                                    &mut job,
                                    written,
                                    &dir_usage,
                                )
                                .await;
                            }
                            Err(err) => {
                                completed.insert(idx, Err(err));
                            }
                        }
                    }
                    Some(Err(join_err)) => {
                        tracing::error!(
                            job_id = %job.id,
                            error = %join_err,
                            "HLS segment prefetch task failed"
                        );
                        join_set.abort_all();
                        persist_hls_error_checkpoint(file, &part_path, store, &mut job, written, false).await;
                        return Err(DownloadError::Http(format!(
                            "HLS segment prefetch task failed: {join_err}"
                        )));
                    }
                    None => {}
                }
            }
        }

        while let Some(entry) = completed.remove(&write_cursor) {
            if let Some(sig) = check_signal_nonblocking(&signal_rx) {
                join_set.abort_all();
                return finish_signal(sig, file, &part_path, store, &mut job, written, &dir_usage)
                    .await;
            }

            let prefetched = match entry {
                Ok(data) => data,
                Err(err) => {
                    tracing::warn!(
                        job_id = %job.id,
                        segment_idx = write_cursor,
                        error = %err,
                        "HLS segment fetch failed"
                    );
                    join_set.abort_all();
                    persist_hls_error_checkpoint(
                        file,
                        &part_path,
                        store,
                        &mut job,
                        written,
                        matches!(err, DownloadError::QuotaExceeded { .. }),
                    )
                    .await;
                    return Err(err);
                }
            };

            let init_len = prefetched
                .init_bytes
                .as_ref()
                .map_or(0u64, |b| b.len() as u64);
            let combined_len = init_len.saturating_add(prefetched.segment_bytes.len() as u64);
            if let Err(err) = check_hls_quota(&dir_usage, combined_len, quota_bytes).await {
                tracing::warn!(
                    job_id = %job.id,
                    segment_idx = write_cursor,
                    error = %err,
                    "HLS download paused due to disk quota"
                );
                join_set.abort_all();
                persist_hls_error_checkpoint(file, &part_path, store, &mut job, written, true)
                    .await;
                return Err(err);
            }

            // Write optional #EXT-X-MAP init segment and media segment together so an I/O
            // failure never leaves a duplicate init block stranded in .part.
            let prev_written = written;
            if let Err(err) = write_hls_segment_atomic(
                &mut file,
                prev_written,
                prefetched.init_bytes.as_deref().map(Vec::as_slice),
                &prefetched.segment_bytes,
            )
            .await
            {
                tracing::warn!(
                    job_id = %job.id,
                    segment_idx = write_cursor,
                    rolled_back_len = prev_written,
                    error = %err,
                    "HLS atomic segment write failed; rolled back .part file"
                );
                join_set.abort_all();
                persist_hls_error_checkpoint(file, &part_path, store, &mut job, written, false)
                    .await;
                return Err(err.into());
            }

            dir_usage.record_written(combined_len);
            written = written.saturating_add(combined_len);
            bytes_since_flush = bytes_since_flush.saturating_add(combined_len);
            speed_window_bytes = speed_window_bytes.saturating_add(combined_len);

            let elapsed = speed_window_start.elapsed().as_secs_f64();
            if elapsed >= 0.05 {
                job.speed_bps = (speed_window_bytes as f64 / elapsed) as u64;
                if elapsed >= 0.5 {
                    speed_window_start = Instant::now();
                    speed_window_bytes = 0;
                }
            }
            job.bytes_downloaded = written;
            job.segments_done = u32::try_from(write_cursor + 1).unwrap_or(total_segments);
            job.updated_at = Utc::now().timestamp();
            if write_cursor == resume_idx
                || bytes_since_flush >= HLS_PROGRESS_FLUSH_BYTES
                || last_flush.elapsed() >= HLS_PROGRESS_FLUSH_INTERVAL
                || write_cursor + 1 == segments.len()
            {
                let _ = store.update_job_progress_async(job.clone()).await;
                bytes_since_flush = 0;
                last_flush = Instant::now();
            }

            write_cursor += 1;
        }
    }

    file.flush().await?;
    drop(file);

    if should_align_hls_to_mp4(&segments, &output_path) {
        let aligned = align_output_for_job(
            aligner.as_ref(),
            output_path.clone(),
            PathBuf::from("segment.mp4"),
            Arc::clone(store),
            job.id.clone(),
        )
        .await?;
        output_path = aligned;
        job.output_path = output_path.to_string_lossy().into_owned();
    }

    if let Some(limit) = quota_bytes {
        let existing_output_len = fs::metadata(&output_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let exact_used = dir_usage.refresh_usage_async().await;
        let final_dir_used = exact_used.saturating_sub(existing_output_len);
        if final_dir_used > limit {
            job.bytes_downloaded = written;
            job.speed_bps = 0;
            job.updated_at = Utc::now().timestamp();
            let _ = store.update_job_async(job.clone()).await;
            return Err(DownloadError::QuotaExceeded {
                required_bytes: final_dir_used.saturating_sub(limit),
                available_bytes: 0,
            });
        }
    }

    if output_path.exists() {
        let removed_len = fs::metadata(&output_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        if fs::remove_file(&output_path).await.is_ok() {
            dir_usage.record_reclaimed(removed_len);
        }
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

type InitMapKey = (Url, Option<HlsByteRange>);

struct InitMapCacheState {
    entries: VecDeque<(InitMapKey, Arc<Vec<u8>>)>,
    total_bytes: usize,
    in_flight: HashMap<InitMapKey, Arc<Mutex<()>>>,
}

impl InitMapCacheState {
    fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            total_bytes: 0,
            in_flight: HashMap::new(),
        }
    }

    fn get_lru(&mut self, key: &InitMapKey) -> Option<Arc<Vec<u8>>> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        let item = self.entries.remove(pos)?;
        let bytes = Arc::clone(&item.1);
        self.entries.push_back(item);
        Some(bytes)
    }

    fn insert_bounded(
        &mut self,
        key: InitMapKey,
        bytes: Arc<Vec<u8>>,
        max_entries: usize,
        max_bytes: usize,
    ) {
        let len = bytes.len();
        if len > max_bytes || max_entries == 0 {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            if let Some((_, old)) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        while self.entries.len() >= max_entries || self.total_bytes.saturating_add(len) > max_bytes
        {
            if let Some((_, evicted)) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(len);
        self.entries.push_back((key, bytes));
    }
}

struct InitMapCache {
    state: Mutex<InitMapCacheState>,
    max_entries: usize,
    max_bytes: usize,
}

impl InitMapCache {
    fn new() -> Self {
        Self::with_limits(MAX_HLS_INIT_MAP_CACHE_ENTRIES, MAX_HLS_INIT_MAP_CACHE_BYTES)
    }

    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(InitMapCacheState::new()),
            max_entries,
            max_bytes,
        }
    }

    async fn get_or_fetch(
        &self,
        http: &reqwest::Client,
        init_map: &HlsInitMap,
        referer: Option<&str>,
        remaining_quota: Option<u64>,
        signal_rx: &mut watch::Receiver<ControlSignal>,
        url_policy: UrlPolicy,
    ) -> Result<FetchOutcome<Arc<Vec<u8>>>> {
        let key = (init_map.url.clone(), init_map.byte_range);

        let key_lock = {
            let mut state = self.state.lock().await;
            if let Some(cached) = state.get_lru(&key) {
                return check_cached_init_quota(cached, remaining_quota).map(FetchOutcome::Data);
            }
            state
                .in_flight
                .entry(key.clone())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };

        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let _guard = loop {
            tokio::select! {
                biased;
                res = signal_rx.changed() => {
                    if let Some(sig) = check_signal_nonblocking(signal_rx) {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    if res.is_err() {
                        break key_lock.lock().await;
                    }
                }
                guard = key_lock.lock() => break guard,
            }
        };

        {
            let mut state = self.state.lock().await;
            if let Some(cached) = state.get_lru(&key) {
                return check_cached_init_quota(cached, remaining_quota).map(FetchOutcome::Data);
            }
        }

        let fetch_res = fetch_bytes_with_retry(
            http,
            &init_map.url,
            referer,
            init_map.byte_range,
            remaining_quota,
            signal_rx,
            url_policy,
        )
        .await;

        let mut state = self.state.lock().await;
        state.in_flight.remove(&key);
        match fetch_res {
            Ok(FetchOutcome::Data(bytes)) => {
                let arc_bytes = Arc::new(bytes);
                state.insert_bounded(
                    key,
                    Arc::clone(&arc_bytes),
                    self.max_entries,
                    self.max_bytes,
                );
                Ok(FetchOutcome::Data(arc_bytes))
            }
            Ok(FetchOutcome::Signal(sig)) => Ok(FetchOutcome::Signal(sig)),
            Err(err) => Err(err),
        }
    }
}

fn check_cached_init_quota(
    bytes: Arc<Vec<u8>>,
    remaining_quota: Option<u64>,
) -> Result<Arc<Vec<u8>>> {
    if let Some(avail) = remaining_quota {
        let len = bytes.len() as u64;
        if len > avail {
            return Err(DownloadError::QuotaExceeded {
                required_bytes: len,
                available_bytes: avail,
            });
        }
    }
    Ok(bytes)
}

fn segment_needs_init_map(segments: &[HlsSegment], idx: usize) -> bool {
    let seg = &segments[idx];
    let prev_map = idx
        .checked_sub(1)
        .and_then(|prev| segments.get(prev))
        .and_then(|s| s.init_map.as_ref());
    match (&seg.init_map, prev_map) {
        (Some(curr), Some(prev)) => curr != prev || seg.discontinuity_before,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

struct PrefetchedSegment {
    init_bytes: Option<Arc<Vec<u8>>>,
    segment_bytes: Vec<u8>,
}

struct PrefetchTaskOutput {
    idx: usize,
    outcome: Result<FetchOutcome<PrefetchedSegment>>,
}

#[allow(clippy::too_many_arguments)]
async fn fetch_segment_with_init(
    http: &reqwest::Client,
    seg: &HlsSegment,
    need_init_map: bool,
    referer: Option<&str>,
    remaining_quota: Option<u64>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    init_cache: &InitMapCache,
) -> Result<FetchOutcome<PrefetchedSegment>> {
    let init_bytes = if need_init_map {
        if let Some(init_map) = &seg.init_map {
            match init_cache
                .get_or_fetch(
                    http,
                    init_map,
                    referer,
                    remaining_quota,
                    signal_rx,
                    url_policy,
                )
                .await?
            {
                FetchOutcome::Data(bytes) => Some(bytes),
                FetchOutcome::Signal(sig) => return Ok(FetchOutcome::Signal(sig)),
            }
        } else {
            None
        }
    } else {
        None
    };

    let init_len = init_bytes.as_ref().map_or(0u64, |b| b.len() as u64);
    let seg_remaining_quota = remaining_quota.map(|avail| avail.saturating_sub(init_len));
    let segment_bytes = match fetch_bytes_with_retry(
        http,
        &seg.url,
        referer,
        seg.byte_range,
        seg_remaining_quota,
        signal_rx,
        url_policy,
    )
    .await?
    {
        FetchOutcome::Data(bytes) => bytes,
        FetchOutcome::Signal(sig) => return Ok(FetchOutcome::Signal(sig)),
    };

    Ok(FetchOutcome::Data(PrefetchedSegment {
        init_bytes,
        segment_bytes,
    }))
}

async fn check_hls_quota(
    dir_usage: &TrackedDir,
    next_bytes: u64,
    quota_bytes: Option<u64>,
) -> Result<()> {
    let Some(limit) = quota_bytes else {
        return Ok(());
    };
    let current_used = dir_usage.usage_async().await;
    if check_quota_allows(current_used, next_bytes, Some(limit)).is_err() {
        let exact_used = dir_usage.refresh_usage_async().await;
        return check_quota_allows(exact_used, next_bytes, Some(limit));
    }
    Ok(())
}

async fn persist_hls_error_checkpoint(
    mut file: tokio::fs::File,
    part_path: &Path,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    written: u64,
    remove_empty_part: bool,
) {
    let _ = file.flush().await;
    drop(file);
    if remove_empty_part && written == 0 {
        let _ = fs::remove_file(part_path).await;
    }
    job.bytes_downloaded = written;
    job.speed_bps = 0;
    job.updated_at = Utc::now().timestamp();
    if !matches!(store.update_job_progress_async(job.clone()).await, Ok(true)) {
        if let Ok(Some(current)) = store.get_job_async(job.id.clone()).await {
            if matches!(
                current.status,
                DownloadStatus::Downloading | DownloadStatus::Queued
            ) {
                job.status = current.status;
                let _ = store.update_job_async(job.clone()).await;
            }
        }
    }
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
    dir_usage: &TrackedDir,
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
            let removed_len = fs::metadata(part_path)
                .await
                .map(|m| m.len())
                .unwrap_or(written);
            if fs::remove_file(part_path).await.is_ok() {
                dir_usage.record_reclaimed(removed_len);
            }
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
    dir_usage: &TrackedDir,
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
            let removed_len = fs::metadata(part_path).await.map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(part_path).await.is_ok() {
                dir_usage.record_reclaimed(removed_len);
            }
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
    dir_usage: &TrackedDir,
) -> Result<Option<DownloadStatus>> {
    if let Some(sig) = check_signal_nonblocking(signal_rx) {
        let status = apply_early_signal(sig, store, job, part_path, dir_usage).await?;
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
    let host = url.host_str().unwrap_or("unknown").to_owned();
    'attempts: for attempt in 0..MAX_HLS_ATTEMPTS {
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

        let mut resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        error = %e,
                        "HLS playlist fetch failed; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                tracing::warn!(
                    host = %host,
                    attempt = attempt + 1,
                    error = %e,
                    "HLS playlist fetch failed permanently"
                );
                return Err(DownloadError::from_reqwest(&e));
            }
        };

        validate_http_url(resp.url().as_str(), false, url_policy)?;
        let status = resp.status();
        if !status.is_success() {
            let retryable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable && attempt + 1 < MAX_HLS_ATTEMPTS {
                tracing::warn!(
                    host = %host,
                    status = status.as_u16(),
                    attempt = attempt + 1,
                    "HLS playlist returned retryable status; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            tracing::warn!(
                host = %host,
                status = status.as_u16(),
                "HLS playlist returned non-success HTTP status"
            );
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let expected_len = resp.content_length();
        if let Some(cl) = expected_len {
            if cl > MAX_HLS_PLAYLIST_BYTES as u64 {
                return Err(DownloadError::Http(format!(
                    "HLS playlist exceeds maximum size ({cl} bytes > {MAX_HLS_PLAYLIST_BYTES}) for {url}"
                )));
            }
        }

        let final_url = resp.url().clone();
        let capacity = expected_len
            .and_then(|cl| usize::try_from(cl).ok())
            .unwrap_or(0)
            .min(MAX_HLS_PLAYLIST_BYTES);
        let mut buf = Vec::with_capacity(capacity);

        loop {
            let chunk_res = tokio::select! {
                _ = signal_rx.changed() => {
                    if let Some(sig) = check_signal_nonblocking(signal_rx) {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                res = resp.chunk() => res,
            };

            match chunk_res {
                Ok(Some(chunk)) => {
                    if buf.len().saturating_add(chunk.len()) > MAX_HLS_PLAYLIST_BYTES {
                        return Err(DownloadError::Http(format!(
                            "HLS playlist exceeds maximum size ({MAX_HLS_PLAYLIST_BYTES} bytes) for {url}"
                        )));
                    }
                    buf.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                        tracing::warn!(
                            host = %host,
                            attempt = attempt + 1,
                            error = %e,
                            "HLS playlist stream interrupted; retrying"
                        );
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue 'attempts;
                    }
                    return Err(DownloadError::from_reqwest(&e));
                }
            }
        }

        if let Some(expected) = expected_len {
            if (buf.len() as u64) != expected {
                if attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        received = buf.len(),
                        expected = expected,
                        "HLS playlist truncated; retrying"
                    );
                    if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                        return Ok(FetchOutcome::Signal(sig));
                    }
                    continue;
                }
                return Err(DownloadError::Http(format!(
                    "HLS playlist truncated: received {} of {expected} bytes for {url}",
                    buf.len()
                )));
            }
        }

        let text = String::from_utf8(buf)
            .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned());
        return Ok(FetchOutcome::Data((final_url, text)));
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
    remaining_quota: Option<u64>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
) -> Result<FetchOutcome<Vec<u8>>> {
    validate_http_url(url.as_str(), false, url_policy)?;
    if let Some(br) = byte_range {
        if br.length == 0 {
            return Ok(FetchOutcome::Data(Vec::new()));
        }
        if br.length > MAX_HLS_SEGMENT_BYTES as u64 || br.offset.checked_add(br.length).is_none() {
            return Err(DownloadError::Http(format!(
                "HLS byte-range {br:?} exceeds maximum segment limit for {url}"
            )));
        }
        if let Some(avail) = remaining_quota {
            if br.length > avail {
                return Err(DownloadError::QuotaExceeded {
                    required_bytes: br.length,
                    available_bytes: avail,
                });
            }
        }
    }

    let host = url.host_str().unwrap_or("unknown").to_owned();
    'attempts: for attempt in 0..MAX_HLS_ATTEMPTS {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            return Ok(FetchOutcome::Signal(sig));
        }

        let mut req = http.get(url.as_str());
        if let Some(ref_url) = referer {
            req = req.header(REFERER, ref_url);
        }
        if let Some(br) = byte_range {
            let end = br.offset + br.length - 1;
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

        let mut resp = match resp_res {
            Ok(r) => r,
            Err(e) => {
                if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                    tracing::warn!(
                        host = %host,
                        attempt = attempt + 1,
                        error = %e,
                        "HLS segment request failed; retrying"
                    );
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
                tracing::warn!(
                    host = %host,
                    status = status.as_u16(),
                    attempt = attempt + 1,
                    "HLS segment returned retryable status; retrying"
                );
                if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                    return Ok(FetchOutcome::Signal(sig));
                }
                continue;
            }
            return Err(DownloadError::Http(format!("HTTP {status} for {url}")));
        }

        let resp_content_length = resp.content_length();
        let content_range = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);

        match byte_range {
            Some(br) if status == StatusCode::PARTIAL_CONTENT => {
                if let Some(cr) = content_range {
                    if cr.start != Some(br.offset) {
                        return Err(DownloadError::Http(format!(
                            "HLS byte-range Content-Range start {:?} does not match requested offset {} for {url}",
                            cr.start, br.offset
                        )));
                    }
                    if let Some(end) = cr.end {
                        let cr_len = end.saturating_sub(br.offset).saturating_add(1);
                        if cr_len != br.length {
                            return Err(DownloadError::Http(format!(
                                "HLS byte-range Content-Range length {cr_len} does not match requested {} for {url}",
                                br.length
                            )));
                        }
                    }
                }
                if let Some(cl) = resp_content_length {
                    if cl > br.length {
                        return Err(DownloadError::Http(format!(
                            "HLS byte-range 206 Content-Length {cl} exceeds requested {} bytes for {url}",
                            br.length
                        )));
                    }
                    if cl < br.length {
                        if attempt + 1 < MAX_HLS_ATTEMPTS {
                            tracing::warn!(
                                host = %host,
                                attempt = attempt + 1,
                                content_length = cl,
                                expected = br.length,
                                "HLS byte-range 206 Content-Length shorter than requested; retrying"
                            );
                            if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await
                            {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        return Err(DownloadError::Http(format!(
                            "HLS byte-range 206 truncated: expected {} bytes, got {cl} for {url}",
                            br.length
                        )));
                    }
                }

                let cap = usize::try_from(br.length)
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);
                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            if (buf.len() as u64).saturating_add(chunk.len() as u64) > br.length {
                                return Err(DownloadError::Http(format!(
                                    "HLS byte-range 206 exceeded requested {} bytes for {url}",
                                    br.length
                                )));
                            }
                            buf.extend_from_slice(&chunk);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                tracing::warn!(
                                    host = %host,
                                    attempt = attempt + 1,
                                    error = %e,
                                    "HLS byte-range 206 stream interrupted; retrying"
                                );
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if (buf.len() as u64) != br.length {
                    if attempt + 1 < MAX_HLS_ATTEMPTS {
                        tracing::warn!(
                            host = %host,
                            attempt = attempt + 1,
                            received = buf.len(),
                            expected = br.length,
                            "HLS byte-range 206 response truncated; retrying"
                        );
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue;
                    }
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range 206 truncated: expected {} bytes, got {} for {url}",
                        br.length,
                        buf.len()
                    )));
                }
                return Ok(FetchOutcome::Data(buf));
            }
            Some(br) if status == StatusCode::OK => {
                let range_end = br.offset + br.length;
                if range_end > MAX_HLS_FULL_FALLBACK_BYTES {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} exceeds bounded 200 OK fallback limit ({MAX_HLS_FULL_FALLBACK_BYTES} bytes) for {url}"
                    )));
                }
                if resp_content_length.is_some_and(|cl| cl < range_end) {
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} out of bounds for {url}"
                    )));
                }

                let cap = usize::try_from(br.length)
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);
                let mut stream_pos = 0u64;

                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            let chunk_end = stream_pos.saturating_add(chunk.len() as u64);
                            let overlap_start = br.offset.max(stream_pos);
                            let overlap_end = range_end.min(chunk_end);
                            if overlap_start < overlap_end {
                                let s = (overlap_start - stream_pos) as usize;
                                let e = (overlap_end - stream_pos) as usize;
                                buf.extend_from_slice(&chunk[s..e]);
                            }
                            stream_pos = chunk_end;
                            if stream_pos >= range_end {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if (buf.len() as u64) != br.length {
                    if resp_content_length.is_some_and(|cl| cl >= range_end)
                        && attempt + 1 < MAX_HLS_ATTEMPTS
                    {
                        if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await {
                            return Ok(FetchOutcome::Signal(sig));
                        }
                        continue;
                    }
                    return Err(DownloadError::Http(format!(
                        "HLS byte-range {br:?} out of bounds for {url}"
                    )));
                }
                return Ok(FetchOutcome::Data(buf));
            }
            Some(_) => {
                return Err(DownloadError::Http(format!(
                    "unexpected HTTP {status} for byte-range {url}"
                )));
            }
            None => {
                if let Some(cl) = resp_content_length {
                    if cl > MAX_HLS_SEGMENT_BYTES as u64 {
                        return Err(DownloadError::Http(format!(
                            "HLS segment exceeds maximum size ({cl} bytes > {MAX_HLS_SEGMENT_BYTES}) for {url}"
                        )));
                    }
                    if let Some(avail) = remaining_quota {
                        if cl > avail {
                            return Err(DownloadError::QuotaExceeded {
                                required_bytes: cl,
                                available_bytes: avail,
                            });
                        }
                    }
                }

                let cap = resp_content_length
                    .and_then(|cl| usize::try_from(cl).ok())
                    .unwrap_or(0)
                    .min(MAX_HLS_SEGMENT_BYTES);
                let mut buf = Vec::with_capacity(cap);

                loop {
                    let chunk_res = tokio::select! {
                        _ = signal_rx.changed() => {
                            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        res = resp.chunk() => res,
                    };

                    match chunk_res {
                        Ok(Some(chunk)) => {
                            let next_len = buf.len().saturating_add(chunk.len());
                            if next_len > MAX_HLS_SEGMENT_BYTES {
                                return Err(DownloadError::Http(format!(
                                    "HLS segment exceeds maximum size ({MAX_HLS_SEGMENT_BYTES} bytes) for {url}"
                                )));
                            }
                            if let Some(avail) = remaining_quota {
                                if (next_len as u64) > avail {
                                    return Err(DownloadError::QuotaExceeded {
                                        required_bytes: next_len as u64,
                                        available_bytes: avail,
                                    });
                                }
                            }
                            buf.extend_from_slice(&chunk);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            if !e.is_redirect() && attempt + 1 < MAX_HLS_ATTEMPTS {
                                tracing::warn!(
                                    host = %host,
                                    attempt = attempt + 1,
                                    error = %e,
                                    "HLS segment stream interrupted; retrying"
                                );
                                if let Some(sig) =
                                    wait_backoff_or_signal(attempt + 1, signal_rx).await
                                {
                                    return Ok(FetchOutcome::Signal(sig));
                                }
                                continue 'attempts;
                            }
                            return Err(DownloadError::from_reqwest(&e));
                        }
                    }
                }

                if let Some(expected) = resp_content_length {
                    if (buf.len() as u64) != expected {
                        if attempt + 1 < MAX_HLS_ATTEMPTS {
                            tracing::warn!(
                                host = %host,
                                attempt = attempt + 1,
                                received = buf.len(),
                                expected = expected,
                                "HLS segment truncated at EOF; retrying"
                            );
                            if let Some(sig) = wait_backoff_or_signal(attempt + 1, signal_rx).await
                            {
                                return Ok(FetchOutcome::Signal(sig));
                            }
                            continue;
                        }
                        return Err(DownloadError::Http(format!(
                            "HLS segment truncated: received {} of {expected} bytes for {url}",
                            buf.len()
                        )));
                    }
                }
                return Ok(FetchOutcome::Data(buf));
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

fn strip_bom_and_validate_m3u_header(content: &str) -> Result<&str> {
    let stripped = content.trim_start_matches('\u{feff}');
    let first_non_empty = stripped
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty());
    if first_non_empty != Some("#EXTM3U") {
        return Err(DownloadError::Http(
            "invalid HLS playlist: missing #EXTM3U header".to_owned(),
        ));
    }
    Ok(stripped)
}

fn is_master_playlist(content: &str) -> bool {
    let Ok(stripped) = strip_bom_and_validate_m3u_header(content) else {
        return false;
    };
    stripped
        .lines()
        .any(|line| line.trim_start().starts_with("#EXT-X-STREAM-INF:"))
}

trait HlsPartSink {
    async fn write_all_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()>;
    async fn truncate_len(&mut self, len: u64) -> std::io::Result<()>;
    async fn flush_bytes(&mut self) -> std::io::Result<()>;
}

impl HlsPartSink for tokio::fs::File {
    async fn write_all_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.write_all(bytes).await
    }

    async fn truncate_len(&mut self, len: u64) -> std::io::Result<()> {
        self.set_len(len).await
    }

    async fn flush_bytes(&mut self) -> std::io::Result<()> {
        self.flush().await
    }
}

async fn write_hls_segment_atomic<W: HlsPartSink>(
    file: &mut W,
    prev_written: u64,
    init_bytes: Option<&[u8]>,
    segment_bytes: &[u8],
) -> std::io::Result<()> {
    let write_res: std::io::Result<()> = async {
        if let Some(init) = init_bytes {
            file.write_all_bytes(init).await?;
        }
        file.write_all_bytes(segment_bytes).await?;
        Ok(())
    }
    .await;
    if let Err(err) = write_res {
        let _ = file.truncate_len(prev_written).await;
        let _ = file.flush_bytes().await;
        return Err(err);
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::{write_hls_segment_atomic, HlsPartSink};

    struct FailingSink {
        data: Vec<u8>,
        fail_after_bytes: usize,
        flushed: bool,
    }

    impl FailingSink {
        fn new(initial: &[u8], fail_after_bytes: usize) -> Self {
            Self {
                data: initial.to_vec(),
                fail_after_bytes,
                flushed: false,
            }
        }
    }

    impl HlsPartSink for FailingSink {
        async fn write_all_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            if self.data.len() + bytes.len() > self.fail_after_bytes {
                let partial = self.fail_after_bytes.saturating_sub(self.data.len());
                self.data.extend_from_slice(&bytes[..partial]);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "simulated partial write error",
                ));
            }
            self.data.extend_from_slice(bytes);
            Ok(())
        }

        async fn truncate_len(&mut self, len: u64) -> std::io::Result<()> {
            self.data.truncate(len as usize);
            Ok(())
        }

        async fn flush_bytes(&mut self) -> std::io::Result<()> {
            self.flushed = true;
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_write_hls_segment_rolls_back_on_partial_init_or_segment_write_error() {
        // 1. Failure mid-init_bytes truncates back to prev_written and flushes.
        let mut init_fail = FailingSink::new(b"PREV", 7);
        let err1 = write_hls_segment_atomic(&mut init_fail, 4, Some(b"INITMAP"), b"SEGMENT")
            .await
            .unwrap_err();
        assert_eq!(err1.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(init_fail.data, b"PREV");
        assert!(init_fail.flushed);

        // 2. Failure mid-segment_bytes when init_bytes is None truncates back to prev_written and flushes.
        let mut seg_only_fail = FailingSink::new(b"PREV", 6);
        let err2 = write_hls_segment_atomic(&mut seg_only_fail, 4, None, b"SEGMENT")
            .await
            .unwrap_err();
        assert_eq!(err2.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(seg_only_fail.data, b"PREV");
        assert!(seg_only_fail.flushed);

        // 3. Failure mid-segment_bytes when init_bytes is Some truncates back to prev_written and flushes.
        let mut seg_after_init_fail = FailingSink::new(b"PREV", 13);
        let err3 =
            write_hls_segment_atomic(&mut seg_after_init_fail, 4, Some(b"INITMAP"), b"SEGMENT")
                .await
                .unwrap_err();
        assert_eq!(err3.kind(), std::io::ErrorKind::StorageFull);
        assert_eq!(seg_after_init_fail.data, b"PREV");
        assert!(seg_after_init_fail.flushed);
    }

    #[tokio::test]
    async fn test_persist_hls_error_checkpoint_flushes_progress_and_preserves_non_downloading_status(
    ) {
        use std::sync::Arc;
        use tokio::io::AsyncWriteExt;

        use super::persist_hls_error_checkpoint;
        use crate::store::DownloadStore;
        use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
        let part_path = dir.path().join("video.ts.part");
        let output_path = dir.path().join("video.ts");

        let mut job = DownloadJob {
            id: "hls-checkpoint-job".to_owned(),
            title: "Checkpoint Test".to_owned(),
            url: "https://example.com/playlist.m3u8".to_owned(),
            referer: None,
            kind: DownloadKind::Hls,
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
            segments_total: Some(5),
            peers: 0,
            speed_bps: 1024,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 100,
            updated_at: 100,
        };
        store.insert_job(&job).unwrap();

        let mut file = tokio::fs::File::create(&part_path).await.unwrap();
        file.write_all(b"SEG0SEG1SEG2").await.unwrap();
        job.segments_done = 3;

        persist_hls_error_checkpoint(file, &part_path, &store, &mut job, 12, false).await;

        let saved = store.get_job(&job.id).unwrap().unwrap();
        assert_eq!(saved.status, DownloadStatus::Downloading);
        assert_eq!(saved.segments_done, 3);
        assert_eq!(saved.bytes_downloaded, 12);
        assert_eq!(saved.speed_bps, 0);
        assert_eq!(std::fs::read(&part_path).unwrap(), b"SEG0SEG1SEG2");

        // Concurrent non-downloading transition (e.g. Paused) must not be clobbered.
        store
            .update_job_status(&job.id, DownloadStatus::Paused, None)
            .unwrap();
        let empty_keep = tokio::fs::File::create(&part_path).await.unwrap();
        job.segments_done = 4;
        persist_hls_error_checkpoint(empty_keep, &part_path, &store, &mut job, 0, false).await;
        let paused = store.get_job(&job.id).unwrap().unwrap();
        assert_eq!(paused.status, DownloadStatus::Paused);
        assert_eq!(paused.segments_done, 3);
        assert!(part_path.exists());

        // Quota-style cleanup removes 0-byte .part when remove_empty_part is true.
        let empty_remove = tokio::fs::File::create(&part_path).await.unwrap();
        persist_hls_error_checkpoint(empty_remove, &part_path, &store, &mut job, 0, true).await;
        assert!(!part_path.exists());
    }

    #[tokio::test]
    async fn test_fmp4_hls_playlist_aligns_ts_output_to_mp4_without_collision() {
        use std::path::PathBuf;
        use std::sync::Arc;
        use url::Url;

        use super::{should_align_hls_to_mp4, HlsInitMap, HlsSegment};
        use crate::magnet_dl::align_output_for_job;
        use crate::store::DownloadStore;
        use crate::types::{DownloadJob, DownloadKind, DownloadStatus};

        let fmp4_segments = vec![HlsSegment {
            url: Url::parse("https://cdn.example.com/seg0.m4s").unwrap(),
            byte_range: None,
            init_map: Some(HlsInitMap {
                url: Url::parse("https://cdn.example.com/init.mp4").unwrap(),
                byte_range: None,
            }),
            discontinuity_before: false,
        }];
        let ts_segments = vec![HlsSegment {
            url: Url::parse("https://cdn.example.com/seg0.ts").unwrap(),
            byte_range: None,
            init_map: None,
            discontinuity_before: false,
        }];

        assert!(should_align_hls_to_mp4(
            &fmp4_segments,
            &PathBuf::from("show.ts")
        ));
        assert!(!should_align_hls_to_mp4(
            &fmp4_segments,
            &PathBuf::from("show.mp4")
        ));
        assert!(!should_align_hls_to_mp4(
            &ts_segments,
            &PathBuf::from("show.ts")
        ));

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(DownloadStore::open(dir.path().join("dl.db")).unwrap());
        let existing_mp4 = dir.path().join("show.mp4");
        std::fs::write(&existing_mp4, b"EXISTING").unwrap();
        let initial_ts = dir.path().join("show.ts");

        let job = DownloadJob {
            id: "hls-fmp4-align".to_owned(),
            title: "Show".to_owned(),
            url: "https://cdn.example.com/master.m3u8".to_owned(),
            referer: None,
            kind: DownloadKind::Hls,
            status: DownloadStatus::Downloading,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
            output_path: initial_ts.to_string_lossy().into_owned(),
            bytes_downloaded: 0,
            total_bytes: None,
            segments_done: 1,
            segments_total: Some(1),
            peers: 0,
            speed_bps: 0,
            retries: 0,
            error_message: None,
            etag: None,
            last_modified: None,
            created_at: 100,
            updated_at: 100,
        };
        store.insert_job(&job).unwrap();

        let aligned = align_output_for_job(
            None,
            initial_ts,
            PathBuf::from("segment.mp4"),
            store,
            job.id,
        )
        .await
        .unwrap();
        assert_eq!(aligned, dir.path().join("show_2.mp4"));
        assert_eq!(std::fs::read(&existing_mp4).unwrap(), b"EXISTING");
    }

    #[test]
    fn test_init_map_cache_respects_lru_and_byte_limits() {
        use std::sync::Arc;
        use url::Url;

        use super::{HlsByteRange, InitMapCacheState};

        let mut cache = InitMapCacheState::new();
        let k1 = (
            Url::parse("https://cdn.example.com/init1.mp4").unwrap(),
            None,
        );
        let k2 = (
            Url::parse("https://cdn.example.com/init1.mp4").unwrap(),
            Some(HlsByteRange {
                offset: 0,
                length: 4,
            }),
        );
        let k3 = (
            Url::parse("https://cdn.example.com/init2.mp4").unwrap(),
            None,
        );

        cache.insert_bounded(k1.clone(), Arc::new(vec![1, 2, 3, 4]), 2, 10);
        cache.insert_bounded(k2.clone(), Arc::new(vec![5, 6, 7, 8]), 2, 10);
        // Touch k1 so k2 becomes least-recently used.
        assert!(cache.get_lru(&k1).is_some());
        // Inserting k3 (4 bytes) exceeds 10-byte limit if both k1 and k2 stay, so k2 is evicted.
        cache.insert_bounded(k3.clone(), Arc::new(vec![9, 10, 11, 12]), 2, 10);

        assert!(cache.get_lru(&k1).is_some());
        assert!(cache.get_lru(&k2).is_none());
        assert!(cache.get_lru(&k3).is_some());
        assert_eq!(cache.total_bytes, 8);
    }
}
