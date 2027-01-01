mod fetcher;
mod init_map;
mod mux;
mod playlist;
#[cfg(test)]
mod tests;

pub(crate) use mux::{hls_audio_part_path, hls_mux_part_path};
pub use playlist::{
    parse_master_playlist, parse_master_playlist_selection_with_policy,
    parse_master_playlist_variants, parse_master_playlist_variants_with_policy,
    parse_master_playlist_with_policy, parse_media_playlist, parse_media_playlist_segments,
    parse_media_playlist_segments_with_policy, HlsAudioRendition, HlsByteRange, HlsInitMap,
    HlsMasterSelection, HlsMasterVariant, HlsSegment,
};

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::error::{DownloadError, Result};
use crate::http_dl::{part_path_for, promote_part_preserving_output, ControlSignal};
use crate::magnet_dl::{align_output_for_job, OutputPathAligner};
use crate::persist;
use crate::quota::{check_quota_allows, DirUsageTracker, TrackedDir};
use crate::store::{DownloadStore, HlsCheckpointSlot, HlsStreamCheckpoint};
use crate::throttle::BandwidthLimiter;
use crate::types::{DownloadJob, DownloadStatus};
use fetcher::{
    fetch_segment_with_init, fetch_text_with_retry, FetchOutcome, PrefetchTaskOutput,
    PrefetchedSegment,
};
use init_map::{segment_needs_init_map, InitMapCache};
use mux::{FfmpegMuxer, HlsMuxer, MuxOutcome};
use playlist::{is_master_playlist, playlist_identity};

pub(super) const MAX_HLS_ATTEMPTS: usize = 3;
pub(super) const HLS_PROGRESS_FLUSH_BYTES: u64 = 256 * 1024;
pub(super) const HLS_PROGRESS_FLUSH_INTERVAL: Duration = Duration::from_millis(250);
pub(super) const MAX_HLS_PLAYLIST_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_HLS_SEGMENT_BYTES: usize = 128 * 1024 * 1024;
pub(super) const MAX_HLS_FULL_FALLBACK_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const HLS_PREFETCH_WINDOW: usize = 4;
pub(super) const MAX_HLS_INIT_MAP_CACHE_ENTRIES: usize = 16;
pub(super) const MAX_HLS_INIT_MAP_CACHE_BYTES: usize = 16 * 1024 * 1024;

struct QuotaPoolState {
    budget: u64,
    reserved: u64,
}

impl QuotaPoolState {
    fn available(&self) -> u64 {
        self.budget.saturating_sub(self.reserved)
    }
}

/// Shared quota reservations for concurrent HLS segment prefetches.
pub(super) struct QuotaPool {
    limit: u64,
    state: Mutex<QuotaPoolState>,
}

impl QuotaPool {
    fn new(limit: u64, disk_used: u64) -> Self {
        Self {
            limit,
            state: Mutex::new(QuotaPoolState {
                budget: limit.saturating_sub(disk_used),
                reserved: 0,
            }),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, QuotaPoolState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn reconcile(&self, disk_used: u64) {
        let mut state = self.lock_state();
        state.budget = self.limit.saturating_sub(disk_used);
    }

    fn reserve(&self, bytes: u64) -> Result<()> {
        let mut state = self.lock_state();
        let available = state.available();
        if bytes > available {
            return Err(DownloadError::QuotaExceeded {
                required_bytes: bytes,
                available_bytes: available,
            });
        }
        state.reserved = state.reserved.saturating_add(bytes);
        Ok(())
    }

    fn release(&self, bytes: u64) {
        let mut state = self.lock_state();
        state.reserved = state.reserved.saturating_sub(bytes);
    }

    fn commit(&self, bytes: u64) {
        let mut state = self.lock_state();
        state.budget = state.budget.saturating_sub(bytes);
        state.reserved = state.reserved.saturating_sub(bytes);
    }

    #[cfg(test)]
    fn available(&self) -> u64 {
        self.lock_state().available()
    }

    #[cfg(test)]
    fn reserved(&self) -> u64 {
        self.lock_state().reserved
    }
}

/// RAII quota reservation released on drop and kept consumed on commit.
pub(super) struct QuotaReservation {
    pool: Option<Arc<QuotaPool>>,
    held: u64,
}

impl QuotaReservation {
    pub(super) fn new(pool: Option<&Arc<QuotaPool>>) -> Self {
        Self {
            pool: pool.cloned(),
            held: 0,
        }
    }

    pub(super) fn reserve(&mut self, bytes: u64) -> Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        if let Some(pool) = &self.pool {
            pool.reserve(bytes)?;
        }
        self.held = self.held.saturating_add(bytes);
        Ok(())
    }

    pub(super) fn commit(mut self) {
        if let Some(pool) = self.pool.take() {
            pool.commit(self.held);
        }
        self.held = 0;
    }
}

impl Drop for QuotaReservation {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            pool.release(self.held);
        }
    }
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
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_hls_job_with_aligner(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    aligner: Option<OutputPathAligner>,
    usage_tracker: Option<Arc<DirUsageTracker>>,
    ffmpeg_bin: Option<PathBuf>,
    rate_limiter: Option<Arc<BandwidthLimiter>>,
) -> Result<DownloadStatus> {
    let muxer = ffmpeg_bin.map(|bin| FfmpegMuxer { bin });
    download_hls_job_inner(
        http,
        store,
        job,
        download_dir,
        quota_bytes,
        signal_rx,
        url_policy,
        aligner,
        usage_tracker,
        muxer.as_ref(),
        rate_limiter,
    )
    .await
}

enum SegmentStreamOutcome {
    Completed(u64),
    Signal(DownloadStatus),
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_job_inner<M: HlsMuxer>(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    mut job: DownloadJob,
    download_dir: &Path,
    quota_bytes: Option<u64>,
    mut signal_rx: watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    aligner: Option<OutputPathAligner>,
    usage_tracker: Option<Arc<DirUsageTracker>>,
    muxer: Option<&M>,
    rate_limiter: Option<Arc<BandwidthLimiter>>,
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
    let audio_part_path = hls_audio_part_path(&output_path);
    let mux_part_path = hls_mux_part_path(&output_path);
    let all_temp_paths = [
        part_path.as_path(),
        audio_part_path.as_path(),
        mux_part_path.as_path(),
    ];

    let dir_usage = usage_tracker
        .unwrap_or_else(|| Arc::new(DirUsageTracker::default()))
        .track_dir(download_dir);

    if let Some(sig) =
        handle_early_signal(&signal_rx, store, &mut job, &all_temp_paths, &dir_usage).await?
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
            return apply_early_signal(sig, store, &mut job, &all_temp_paths, &dir_usage).await;
        }
    };

    let (media_url, media_text, audio_playlist_url) = if is_master_playlist(&root_text) {
        let selection = parse_master_playlist_selection_with_policy(
            &final_root_url,
            &root_text,
            url_policy,
            muxer.is_some(),
        )?;
        let (video_url, video_text) = match fetch_text_with_retry(
            http,
            &selection.video_url,
            referer.as_deref(),
            &mut signal_rx,
            url_policy,
        )
        .await?
        {
            FetchOutcome::Data(val) => val,
            FetchOutcome::Signal(sig) => {
                return apply_early_signal(sig, store, &mut job, &all_temp_paths, &dir_usage).await;
            }
        };
        (video_url, video_text, selection.audio_url)
    } else {
        (final_root_url, root_text, None)
    };

    let video_segments =
        parse_media_playlist_segments_with_policy(&media_url, &media_text, url_policy)?;

    if let Some(audio_url) = audio_playlist_url {
        let muxer = muxer.ok_or_else(|| {
            DownloadError::ToolMissing(
                "FFmpeg is required to mux demuxed HLS streams with separate audio tracks (#EXT-X-MEDIA:TYPE=AUDIO); install FFmpeg and retry".to_owned(),
            )
        })?;

        let (audio_media_url, audio_media_text) = match fetch_text_with_retry(
            http,
            &audio_url,
            referer.as_deref(),
            &mut signal_rx,
            url_policy,
        )
        .await?
        {
            FetchOutcome::Data(val) => val,
            FetchOutcome::Signal(sig) => {
                return apply_early_signal(sig, store, &mut job, &all_temp_paths, &dir_usage).await;
            }
        };
        let audio_segments = parse_media_playlist_segments_with_policy(
            &audio_media_url,
            &audio_media_text,
            url_policy,
        )?;
        let video_identity = playlist_identity(&media_url, &video_segments);
        let audio_identity = playlist_identity(&audio_media_url, &audio_segments);

        remove_file_and_record(&mux_part_path, &dir_usage).await;

        let total_segments_usize = video_segments.len().saturating_add(audio_segments.len());
        let total_segments = u32::try_from(total_segments_usize).unwrap_or(u32::MAX);
        job.segments_total = Some(total_segments);

        let checkpoint = store.get_hls_checkpoint_async(job.id.clone()).await?;
        let (video_resume_idx, video_part_len, audio_resume_idx, audio_part_len) = {
            let video_resume = align_stream_part_to_checkpoint(
                &part_path,
                checkpoint.video,
                video_segments.len(),
                &video_identity,
                &dir_usage,
            )
            .await?;
            match video_resume {
                Some((v_idx, v_len)) if v_idx < video_segments.len() => {
                    remove_file_and_record(&audio_part_path, &dir_usage).await;
                    store
                        .clear_hls_audio_checkpoint_async(job.id.clone())
                        .await?;
                    (v_idx, v_len, 0, 0)
                }
                Some((v_idx, v_len)) => {
                    let audio_resume = align_stream_part_to_checkpoint(
                        &audio_part_path,
                        checkpoint.audio,
                        audio_segments.len(),
                        &audio_identity,
                        &dir_usage,
                    )
                    .await?;
                    match audio_resume {
                        Some((a_idx, a_len)) => (v_idx, v_len, a_idx, a_len),
                        None => {
                            store
                                .clear_hls_audio_checkpoint_async(job.id.clone())
                                .await?;
                            (v_idx, v_len, 0, 0)
                        }
                    }
                }
                None => {
                    remove_file_and_record(&audio_part_path, &dir_usage).await;
                    store
                        .clear_hls_audio_checkpoint_async(job.id.clone())
                        .await?;
                    (0, 0, 0, 0)
                }
            }
        };

        let video_cleanup = [audio_part_path.as_path(), mux_part_path.as_path()];
        let video_written = if video_resume_idx < video_segments.len() {
            match download_hls_segment_stream(
                http,
                store,
                &mut job,
                &video_segments,
                &part_path,
                &video_cleanup,
                video_resume_idx,
                0,
                0,
                HlsCheckpointSlot::Video,
                &video_identity,
                total_segments,
                referer.as_deref(),
                quota_bytes,
                &mut signal_rx,
                url_policy,
                &dir_usage,
                rate_limiter.as_ref(),
            )
            .await?
            {
                SegmentStreamOutcome::Completed(bytes) => bytes,
                SegmentStreamOutcome::Signal(sig) => return Ok(sig),
            }
        } else {
            video_part_len
        };

        let audio_cleanup = [part_path.as_path(), mux_part_path.as_path()];
        let audio_written = if audio_resume_idx < audio_segments.len() {
            match download_hls_segment_stream(
                http,
                store,
                &mut job,
                &audio_segments,
                &audio_part_path,
                &audio_cleanup,
                audio_resume_idx,
                video_segments.len(),
                video_written,
                HlsCheckpointSlot::Audio,
                &audio_identity,
                total_segments,
                referer.as_deref(),
                quota_bytes,
                &mut signal_rx,
                url_policy,
                &dir_usage,
                rate_limiter.as_ref(),
            )
            .await?
            {
                SegmentStreamOutcome::Completed(bytes) => bytes,
                SegmentStreamOutcome::Signal(sig) => return Ok(sig),
            }
        } else {
            audio_part_len
        };

        let align_to_mp4 = should_align_hls_to_mp4(&video_segments, &output_path)
            || should_align_hls_to_mp4(&audio_segments, &output_path);
        let format_target = if align_to_mp4 {
            Path::new("aligned.mp4")
        } else {
            output_path.as_path()
        };

        let mux_len = match muxer
            .mux(
                &part_path,
                &audio_part_path,
                &mux_part_path,
                format_target,
                &mut signal_rx,
            )
            .await?
        {
            MuxOutcome::Completed(len) => len,
            MuxOutcome::Signal(ControlSignal::Pause) => {
                job.status = DownloadStatus::Paused;
                job.bytes_downloaded = video_written.saturating_add(audio_written);
                job.speed_bps = 0;
                job.peers = 0;
                job.updated_at = Utc::now().timestamp();
                persist::update_job_async(store, "hls_mux_signal_pause", &job).await?;
                return Ok(DownloadStatus::Paused);
            }
            MuxOutcome::Signal(ControlSignal::Cancel) => {
                remove_file_and_record(&part_path, &dir_usage).await;
                remove_file_and_record(&audio_part_path, &dir_usage).await;
                remove_file_and_record(&mux_part_path, &dir_usage).await;
                job.status = DownloadStatus::Cancelled;
                job.speed_bps = 0;
                job.peers = 0;
                job.updated_at = Utc::now().timestamp();
                persist::update_job_async(store, "hls_mux_signal_cancel", &job).await?;
                return Ok(DownloadStatus::Cancelled);
            }
            MuxOutcome::Signal(ControlSignal::Run) => unreachable!(),
        };

        dir_usage.record_written(mux_len);

        if align_to_mp4 {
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
            let video_part_len = fs::metadata(&part_path).await.map(|m| m.len()).unwrap_or(0);
            let audio_part_len = fs::metadata(&audio_part_path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            let exact_used = dir_usage.refresh_usage_async().await;
            let reclaimed_on_finalize = existing_output_len
                .saturating_add(video_part_len)
                .saturating_add(audio_part_len);
            let final_dir_used = exact_used.saturating_sub(reclaimed_on_finalize);
            if final_dir_used > limit {
                remove_file_and_record(&mux_part_path, &dir_usage).await;
                job.bytes_downloaded = video_written.saturating_add(audio_written);
                job.speed_bps = 0;
                job.updated_at = Utc::now().timestamp();
                drop(persist::update_job_async(store, "hls_mux_quota", &job).await);
                return Err(DownloadError::QuotaExceeded {
                    required_bytes: final_dir_used.saturating_sub(limit),
                    available_bytes: 0,
                });
            }
        }

        promote_part_preserving_output(&mux_part_path, &output_path, &dir_usage).await?;
        remove_file_and_record(&part_path, &dir_usage).await;
        remove_file_and_record(&audio_part_path, &dir_usage).await;

        job.status = DownloadStatus::Completed;
        job.bytes_downloaded = mux_len;
        job.total_bytes = Some(mux_len);
        job.speed_bps = 0;
        job.peers = 0;
        job.error_message = None;
        job.updated_at = Utc::now().timestamp();
        persist::update_job_async(store, "hls_mux_complete", &job).await?;
        return Ok(DownloadStatus::Completed);
    }

    // Muxed single-stream HLS download: guard against stale demuxed temp files from earlier runs.
    let had_stale_demuxed = fs::try_exists(&audio_part_path).await.unwrap_or(false)
        || fs::try_exists(&mux_part_path).await.unwrap_or(false);
    remove_file_and_record(&audio_part_path, &dir_usage).await;
    remove_file_and_record(&mux_part_path, &dir_usage).await;

    let total_segments = u32::try_from(video_segments.len()).unwrap_or(u32::MAX);
    job.segments_total = Some(total_segments);
    let video_identity = playlist_identity(&media_url, &video_segments);

    let checkpoint = store.get_hls_checkpoint_async(job.id.clone()).await?;
    store
        .clear_hls_audio_checkpoint_async(job.id.clone())
        .await?;
    let (resume_idx, part_len) = if had_stale_demuxed {
        remove_file_and_record(&part_path, &dir_usage).await;
        (0, 0)
    } else {
        match align_stream_part_to_checkpoint(
            &part_path,
            checkpoint.video,
            video_segments.len(),
            &video_identity,
            &dir_usage,
        )
        .await?
        {
            Some((idx, len)) => (idx, len),
            None => (0, 0),
        }
    };

    let written = if resume_idx < video_segments.len() {
        match download_hls_segment_stream(
            http,
            store,
            &mut job,
            &video_segments,
            &part_path,
            &[],
            resume_idx,
            0,
            0,
            HlsCheckpointSlot::Video,
            &video_identity,
            total_segments,
            referer.as_deref(),
            quota_bytes,
            &mut signal_rx,
            url_policy,
            &dir_usage,
            rate_limiter.as_ref(),
        )
        .await?
        {
            SegmentStreamOutcome::Completed(bytes) => bytes,
            SegmentStreamOutcome::Signal(sig) => return Ok(sig),
        }
    } else {
        part_len
    };

    if should_align_hls_to_mp4(&video_segments, &output_path) {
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
            drop(persist::update_job_async(store, "hls_single_quota", &job).await);
            return Err(DownloadError::QuotaExceeded {
                required_bytes: final_dir_used.saturating_sub(limit),
                available_bytes: 0,
            });
        }
    }

    promote_part_preserving_output(&part_path, &output_path, &dir_usage).await?;

    job.status = DownloadStatus::Completed;
    job.bytes_downloaded = written;
    job.total_bytes = Some(written);
    job.speed_bps = 0;
    job.peers = 0;
    job.error_message = None;
    job.updated_at = Utc::now().timestamp();
    persist::update_job_async(store, "hls_single_complete", &job).await?;
    Ok(DownloadStatus::Completed)
}

#[allow(clippy::too_many_arguments)]
async fn download_hls_segment_stream(
    http: &reqwest::Client,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    segments: &[HlsSegment],
    part_path: &Path,
    extra_cleanup_paths: &[&Path],
    resume_idx: usize,
    segment_offset: usize,
    prior_bytes: u64,
    checkpoint_slot: HlsCheckpointSlot,
    playlist_id: &str,
    total_segments: u32,
    referer: Option<&str>,
    quota_bytes: Option<u64>,
    signal_rx: &mut watch::Receiver<ControlSignal>,
    url_policy: UrlPolicy,
    dir_usage: &TrackedDir,
    rate_limiter: Option<&Arc<BandwidthLimiter>>,
) -> Result<SegmentStreamOutcome> {
    let existing_part_len = fs::metadata(part_path).await.map(|m| m.len()).unwrap_or(0);

    let (mut file, mut written) = if resume_idx > 0 {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(part_path)
            .await?;
        (f, existing_part_len)
    } else {
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(part_path)
            .await?;
        if existing_part_len > 0 {
            dir_usage.record_reclaimed(existing_part_len);
        }
        (f, 0u64)
    };

    job.bytes_downloaded = prior_bytes.saturating_add(written);
    job.segments_done =
        u32::try_from(segment_offset.saturating_add(resume_idx)).unwrap_or(total_segments);
    job.speed_bps = 0;
    job.updated_at = Utc::now().timestamp();
    persist::update_job_async(store, "hls_stream_start_state", job).await?;
    let stream_segments_done = u32::try_from(resume_idx).unwrap_or(total_segments);
    persist::save_hls_checkpoint_async(
        store,
        "hls_stream_initial_checkpoint",
        &job.id,
        checkpoint_slot,
        stream_segments_done,
        written,
        playlist_id,
    )
    .await?;

    let mut bytes_since_flush = 0u64;
    let mut last_flush = Instant::now();
    let mut speed_window_start = Instant::now();
    let mut speed_window_bytes = 0u64;

    let init_cache = Arc::new(InitMapCache::new());
    let quota_pool = match quota_bytes {
        Some(limit) => {
            let mut disk_used = dir_usage.usage_async().await;
            if disk_used >= limit {
                disk_used = dir_usage.refresh_usage_async().await;
            }
            Some(Arc::new(QuotaPool::new(limit, disk_used)))
        }
        None => None,
    };
    let mut join_set: JoinSet<PrefetchTaskOutput> = JoinSet::new();
    let mut completed: BTreeMap<usize, Result<PrefetchedSegment>> = BTreeMap::new();
    let mut write_cursor = resume_idx;
    let mut next_spawn = resume_idx;
    let mut signal_open = true;

    while write_cursor < segments.len() {
        if let Some(sig) = check_signal_nonblocking(signal_rx) {
            join_set.abort_all();
            let status = finish_signal(
                sig,
                file,
                part_path,
                extra_cleanup_paths,
                store,
                job,
                prior_bytes.saturating_add(written),
                checkpoint_slot,
                playlist_id,
                u32::try_from(write_cursor).unwrap_or(total_segments),
                written,
                dir_usage,
            )
            .await?;
            return Ok(SegmentStreamOutcome::Signal(status));
        }

        while next_spawn < segments.len()
            && next_spawn.saturating_sub(write_cursor) < HLS_PREFETCH_WINDOW
        {
            if let (Some(limit), Some(pool)) = (quota_bytes, quota_pool.as_ref()) {
                let mut disk_used = dir_usage.usage_async().await;
                if disk_used >= limit {
                    disk_used = dir_usage.refresh_usage_async().await;
                }
                pool.reconcile(disk_used);
            }

            let idx = next_spawn;
            next_spawn += 1;
            let seg = segments[idx].clone();
            let need_init_map = segment_needs_init_map(segments, idx);
            let http = http.clone();
            let referer = referer.map(ToOwned::to_owned);
            let mut task_signal_rx = signal_rx.clone();
            let task_cache = Arc::clone(&init_cache);
            let task_quota = quota_pool.clone();
            let task_limiter = rate_limiter.cloned();

            join_set.spawn(async move {
                let outcome = fetch_segment_with_init(
                    &http,
                    &seg,
                    need_init_map,
                    referer.as_deref(),
                    task_quota.as_ref(),
                    &mut task_signal_rx,
                    url_policy,
                    &task_cache,
                    task_limiter.as_deref(),
                )
                .await;
                PrefetchTaskOutput { idx, outcome }
            });
        }

        tokio::select! {
            biased;
            res = signal_rx.changed(), if signal_open => {
                if res.is_err() {
                    signal_open = false;
                }
                if let Some(sig) = check_signal_nonblocking(signal_rx) {
                    join_set.abort_all();
                    let status = finish_signal(
                        sig,
                        file,
                        part_path,
                        extra_cleanup_paths,
                        store,
                        job,
                        prior_bytes.saturating_add(written),
                        checkpoint_slot,
                        playlist_id,
                        u32::try_from(write_cursor).unwrap_or(total_segments),
                        written,
                        dir_usage,
                    )
                    .await?;
                    return Ok(SegmentStreamOutcome::Signal(status));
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
                                let status = finish_signal(
                                    sig,
                                    file,
                                    part_path,
                                    extra_cleanup_paths,
                                    store,
                                    job,
                                    prior_bytes.saturating_add(written),
                                    checkpoint_slot,
                                    playlist_id,
                                    u32::try_from(write_cursor).unwrap_or(total_segments),
                                    written,
                                    dir_usage,
                                )
                                .await?;
                                return Ok(SegmentStreamOutcome::Signal(status));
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
                        if let Err(checkpoint_err) = persist_hls_error_checkpoint_with_total(
                            file,
                            part_path,
                            store,
                            job,
                            written,
                            prior_bytes.saturating_add(written),
                            checkpoint_slot,
                            playlist_id,
                            u32::try_from(write_cursor).unwrap_or(total_segments),
                            false,
                        )
                        .await
                        {
                            tracing::error!(
                                job_id = %job.id,
                                error = %checkpoint_err,
                                "failed to persist HLS error checkpoint after prefetch task failure"
                            );
                        }
                        return Err(DownloadError::Http(format!(
                            "HLS segment prefetch task failed: {join_err}"
                        )));
                    }
                    None => {}
                }
            }
        }

        while let Some(entry) = completed.remove(&write_cursor) {
            if let Some(sig) = check_signal_nonblocking(signal_rx) {
                join_set.abort_all();
                let status = finish_signal(
                    sig,
                    file,
                    part_path,
                    extra_cleanup_paths,
                    store,
                    job,
                    prior_bytes.saturating_add(written),
                    checkpoint_slot,
                    playlist_id,
                    u32::try_from(write_cursor).unwrap_or(total_segments),
                    written,
                    dir_usage,
                )
                .await?;
                return Ok(SegmentStreamOutcome::Signal(status));
            }

            let prefetched = match entry {
                Ok(data) => data,
                Err(err) => {
                    tracing::warn!(
                        job_id = %job.id,
                        segment_idx = segment_offset + write_cursor,
                        error = %err,
                        "HLS segment fetch failed"
                    );
                    join_set.abort_all();
                    if let Err(checkpoint_err) = persist_hls_error_checkpoint_with_total(
                        file,
                        part_path,
                        store,
                        job,
                        written,
                        prior_bytes.saturating_add(written),
                        checkpoint_slot,
                        playlist_id,
                        u32::try_from(write_cursor).unwrap_or(total_segments),
                        matches!(err, DownloadError::QuotaExceeded { .. }),
                    )
                    .await
                    {
                        tracing::error!(
                            job_id = %job.id,
                            error = %checkpoint_err,
                            "failed to persist HLS error checkpoint after segment fetch failure"
                        );
                    }
                    return Err(err);
                }
            };

            let init_len = prefetched
                .init_bytes
                .as_ref()
                .map_or(0u64, |b| b.len() as u64);
            let combined_len = init_len.saturating_add(prefetched.segment_bytes.len() as u64);
            if let Err(err) = check_hls_quota(dir_usage, combined_len, quota_bytes).await {
                tracing::warn!(
                    job_id = %job.id,
                    segment_idx = segment_offset + write_cursor,
                    error = %err,
                    "HLS download paused due to disk quota"
                );
                join_set.abort_all();
                if let Err(checkpoint_err) = persist_hls_error_checkpoint_with_total(
                    file,
                    part_path,
                    store,
                    job,
                    written,
                    prior_bytes.saturating_add(written),
                    checkpoint_slot,
                    playlist_id,
                    u32::try_from(write_cursor).unwrap_or(total_segments),
                    true,
                )
                .await
                {
                    tracing::error!(
                        job_id = %job.id,
                        error = %checkpoint_err,
                        "failed to persist HLS error checkpoint after quota pause"
                    );
                }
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
                    segment_idx = segment_offset + write_cursor,
                    rolled_back_len = prev_written,
                    error = %err,
                    "HLS atomic segment write failed; rolled back .part file"
                );
                join_set.abort_all();
                if let Err(checkpoint_err) = persist_hls_error_checkpoint_with_total(
                    file,
                    part_path,
                    store,
                    job,
                    written,
                    prior_bytes.saturating_add(written),
                    checkpoint_slot,
                    playlist_id,
                    u32::try_from(write_cursor).unwrap_or(total_segments),
                    false,
                )
                .await
                {
                    tracing::error!(
                        job_id = %job.id,
                        error = %checkpoint_err,
                        "failed to persist HLS error checkpoint after segment write failure"
                    );
                }
                return Err(err.into());
            }

            dir_usage.record_written(combined_len);
            for reservation in prefetched.reservations {
                reservation.commit();
            }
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
            job.bytes_downloaded = prior_bytes.saturating_add(written);
            job.segments_done =
                u32::try_from(segment_offset + write_cursor + 1).unwrap_or(total_segments);
            job.updated_at = Utc::now().timestamp();
            if write_cursor == resume_idx
                || bytes_since_flush >= HLS_PROGRESS_FLUSH_BYTES
                || last_flush.elapsed() >= HLS_PROGRESS_FLUSH_INTERVAL
                || write_cursor + 1 == segments.len()
            {
                drop(persist::update_job_progress_async(store, "hls_stream_progress", job).await);
                drop(
                    persist::save_hls_checkpoint_async(
                        store,
                        "hls_stream_checkpoint",
                        &job.id,
                        checkpoint_slot,
                        u32::try_from(write_cursor + 1).unwrap_or(total_segments),
                        written,
                        playlist_id,
                    )
                    .await,
                );
                bytes_since_flush = 0;
                last_flush = Instant::now();
            }

            write_cursor += 1;
        }
    }

    file.flush().await?;
    drop(file);
    Ok(SegmentStreamOutcome::Completed(written))
}

async fn remove_file_and_record(path: &Path, dir_usage: &TrackedDir) {
    let removed_len = fs::metadata(path).await.map(|m| m.len()).unwrap_or(0);
    if fs::remove_file(path).await.is_ok() && removed_len > 0 {
        dir_usage.record_reclaimed(removed_len);
    }
}

/// Truncates a `.part` file back to its persisted checkpoint offset. Returns `None` when the
/// file is shorter than the checkpoint (or already removed) so the caller restarts cleanly.
async fn align_part_to_checkpoint(
    part_path: &Path,
    existing_len: u64,
    checkpoint_bytes: u64,
    dir_usage: &TrackedDir,
) -> Result<Option<u64>> {
    if existing_len == checkpoint_bytes {
        return Ok(Some(existing_len));
    }
    if existing_len > checkpoint_bytes {
        let file = OpenOptions::new().write(true).open(part_path).await?;
        file.set_len(checkpoint_bytes).await?;
        dir_usage.record_reclaimed(existing_len - checkpoint_bytes);
        return Ok(Some(checkpoint_bytes));
    }
    remove_file_and_record(part_path, dir_usage).await;
    Ok(None)
}

/// Validates a persisted checkpoint against the current playlist and `.part` length.
/// Returns `Some((segment_idx, byte_offset))` only when the file can be safely truncated/aligned
/// to a persisted segment boundary; otherwise removes the unusable `.part` and returns `None`.
async fn align_stream_part_to_checkpoint(
    part_path: &Path,
    checkpoint: Option<HlsStreamCheckpoint>,
    stream_segments: usize,
    expected_playlist_identity: &str,
    dir_usage: &TrackedDir,
) -> Result<Option<(usize, u64)>> {
    let existing_len = fs::metadata(part_path).await.map(|m| m.len()).unwrap_or(0);
    let Some(cp) = checkpoint else {
        remove_file_and_record(part_path, dir_usage).await;
        return Ok(None);
    };
    if cp.playlist_identity != expected_playlist_identity {
        remove_file_and_record(part_path, dir_usage).await;
        return Ok(None);
    }
    let idx = usize::try_from(cp.segments_done).unwrap_or(usize::MAX);
    if idx > stream_segments {
        remove_file_and_record(part_path, dir_usage).await;
        return Ok(None);
    }
    if idx == 0 && cp.bytes == 0 {
        remove_file_and_record(part_path, dir_usage).await;
        return Ok(Some((0, 0)));
    }
    if idx == 0 || cp.bytes == 0 || existing_len == 0 {
        remove_file_and_record(part_path, dir_usage).await;
        return Ok(None);
    }
    match align_part_to_checkpoint(part_path, existing_len, cp.bytes, dir_usage).await? {
        Some(aligned) if aligned > 0 => Ok(Some((idx, aligned))),
        _ => {
            remove_file_and_record(part_path, dir_usage).await;
            Ok(None)
        }
    }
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

#[cfg(test)]
async fn persist_hls_error_checkpoint(
    file: tokio::fs::File,
    part_path: &Path,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    written: u64,
    remove_empty_part: bool,
) -> Result<()> {
    persist_hls_error_checkpoint_with_total(
        file,
        part_path,
        store,
        job,
        written,
        written,
        HlsCheckpointSlot::Video,
        "test-playlist",
        job.segments_done,
        remove_empty_part,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn persist_hls_error_checkpoint_with_total(
    mut file: tokio::fs::File,
    part_path: &Path,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    part_written: u64,
    total_written: u64,
    checkpoint_slot: HlsCheckpointSlot,
    playlist_id: &str,
    stream_segments_done: u32,
    remove_empty_part: bool,
) -> Result<()> {
    let mut flush_error: Option<DownloadError> = None;
    if let Err(err) = file.flush().await {
        tracing::warn!(
            job_id = %job.id,
            error = %err,
            "failed to flush HLS .part before error checkpoint"
        );
        flush_error = Some(DownloadError::Io(err));
    }
    drop(file);
    if remove_empty_part && part_written == 0 {
        if let Err(err) = fs::remove_file(part_path).await {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    job_id = %job.id,
                    path = %part_path.display(),
                    error = %err,
                    "failed to remove empty HLS .part during error checkpoint"
                );
            }
        }
    }
    job.bytes_downloaded = total_written;
    job.speed_bps = 0;
    job.updated_at = Utc::now().timestamp();

    let mut progress_error: Option<DownloadError> = None;
    match persist::update_job_progress_async(store, "hls_error_progress", job).await {
        Ok(true) => {}
        Ok(false) => match store.get_job_async(job.id.clone()).await {
            Ok(Some(current)) => {
                if matches!(
                    current.status,
                    DownloadStatus::Downloading | DownloadStatus::Queued
                ) {
                    job.status = current.status;
                    if let Err(err) =
                        persist::update_job_async(store, "hls_error_fallback_status", job).await
                    {
                        tracing::error!(
                            job_id = %job.id,
                            error = %err,
                            "HLS error fallback job persistence failed"
                        );
                        progress_error = Some(err);
                    }
                }
            }
            Ok(None) => {
                tracing::warn!(
                    job_id = %job.id,
                    "job row missing during HLS error checkpoint fallback"
                );
            }
            Err(err) => {
                tracing::error!(
                    job_id = %job.id,
                    error = %err,
                    "failed to read job during HLS error checkpoint fallback"
                );
                progress_error = Some(err);
            }
        },
        Err(err) => {
            tracing::error!(
                job_id = %job.id,
                error = %err,
                "HLS error progress persistence failed"
            );
            progress_error = Some(err);
            match store.get_job_async(job.id.clone()).await {
                Ok(Some(current)) => {
                    if matches!(
                        current.status,
                        DownloadStatus::Downloading | DownloadStatus::Queued
                    ) {
                        job.status = current.status;
                        if let Err(fallback_err) =
                            persist::update_job_async(store, "hls_error_fallback_status", job).await
                        {
                            tracing::error!(
                                job_id = %job.id,
                                error = %fallback_err,
                                "HLS error fallback job persistence failed"
                            );
                        }
                    }
                }
                Ok(None) => {
                    tracing::warn!(
                        job_id = %job.id,
                        "job row missing during HLS error checkpoint fallback"
                    );
                }
                Err(read_err) => {
                    tracing::error!(
                        job_id = %job.id,
                        error = %read_err,
                        "failed to read job during HLS error checkpoint fallback"
                    );
                }
            }
        }
    }
    if let Some(err) = progress_error {
        return Err(err);
    }

    if let Err(err) = persist::save_hls_checkpoint_async(
        store,
        "hls_error_checkpoint",
        &job.id,
        checkpoint_slot,
        stream_segments_done,
        part_written,
        playlist_id,
    )
    .await
    {
        tracing::error!(
            job_id = %job.id,
            error = %err,
            "failed to save HLS error checkpoint"
        );
        return Err(err);
    }
    if let Some(err) = flush_error {
        return Err(err);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn finish_signal(
    sig: ControlSignal,
    mut file: tokio::fs::File,
    part_path: &Path,
    extra_cleanup_paths: &[&Path],
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    total_written: u64,
    checkpoint_slot: HlsCheckpointSlot,
    playlist_id: &str,
    stream_segments_done: u32,
    stream_written: u64,
    dir_usage: &TrackedDir,
) -> Result<DownloadStatus> {
    match sig {
        ControlSignal::Pause => {
            file.flush().await?;
            drop(file);
            job.status = DownloadStatus::Paused;
            job.bytes_downloaded = total_written;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "hls_signal_pause", job).await?;
            persist::save_hls_checkpoint_async(
                store,
                "hls_signal_pause_checkpoint",
                &job.id,
                checkpoint_slot,
                stream_segments_done,
                stream_written,
                playlist_id,
            )
            .await?;
            Ok(DownloadStatus::Paused)
        }
        ControlSignal::Cancel => {
            drop(file);
            remove_file_and_record(part_path, dir_usage).await;
            for path in extra_cleanup_paths {
                remove_file_and_record(path, dir_usage).await;
            }
            job.status = DownloadStatus::Cancelled;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "hls_signal_cancel", job).await?;
            Ok(DownloadStatus::Cancelled)
        }
        ControlSignal::Run => unreachable!(),
    }
}

async fn apply_early_signal(
    sig: ControlSignal,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    cleanup_paths: &[&Path],
    dir_usage: &TrackedDir,
) -> Result<DownloadStatus> {
    match sig {
        ControlSignal::Pause => {
            job.status = DownloadStatus::Paused;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "hls_early_signal_pause", job).await?;
            Ok(DownloadStatus::Paused)
        }
        ControlSignal::Cancel => {
            for path in cleanup_paths {
                remove_file_and_record(path, dir_usage).await;
            }
            job.status = DownloadStatus::Cancelled;
            job.speed_bps = 0;
            job.peers = 0;
            job.updated_at = Utc::now().timestamp();
            persist::update_job_async(store, "hls_early_signal_cancel", job).await?;
            Ok(DownloadStatus::Cancelled)
        }
        ControlSignal::Run => unreachable!(),
    }
}

async fn handle_early_signal(
    signal_rx: &watch::Receiver<ControlSignal>,
    store: &Arc<DownloadStore>,
    job: &mut DownloadJob,
    cleanup_paths: &[&Path],
    dir_usage: &TrackedDir,
) -> Result<Option<DownloadStatus>> {
    if let Some(sig) = check_signal_nonblocking(signal_rx) {
        let status = apply_early_signal(sig, store, job, cleanup_paths, dir_usage).await?;
        return Ok(Some(status));
    }
    Ok(None)
}

pub(super) fn check_signal_nonblocking(
    signal_rx: &watch::Receiver<ControlSignal>,
) -> Option<ControlSignal> {
    let sig = *signal_rx.borrow();
    if sig == ControlSignal::Run {
        None
    } else {
        Some(sig)
    }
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
