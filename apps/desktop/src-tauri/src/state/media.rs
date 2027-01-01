use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use streambert_core::discover::MediaKind;
use streambert_core::error::CoreError;
use streambert_core::privacy::{
    check_and_record_urls, FilterDecision, PrivacyFilter, PrivacyFilterSettings,
};
use streambert_downloads::normalize_for_prefix_cmp;
use streambert_library::WatchCompletionInput;
use streambert_media::error::MediaError;
use streambert_media::external::{
    detect_external_players as detect_host_players, is_allowed_local_media_url,
    launch_external_player_with_allowed_origin, ExternalPlayerInfo, ExternalPlayerKind,
};
use streambert_media::ffmpeg::{
    container_requires_remux, ensure_ffmpeg as download_or_resolve_ffmpeg,
    extract_embedded_subtitle_vtt, filename_suggests_audio_remux, probe_media, resolve_ffmpeg_path,
    FfmpegStatus,
};
use streambert_media::progress::{
    clear_watch_progress as wipe_watch_progress, get_watch_progress as read_watch_progress,
    list_watch_progress as read_all_watch_progress, progress_key,
    remove_watch_progress as delete_watch_progress, save_watch_progress as write_watch_progress,
    WatchProgress,
};
use streambert_media::server::{LocalMediaServer, RegisteredMedia};
use streambert_media::skip::SkipSegment;
use streambert_media::stremio::{
    load_addons, normalize_addon_url, remove_addon, toggle_addon, upsert_addon, AddonHealthResult,
    ResolvedStream, StremioAddon,
};
use streambert_media::subtitles::{srt_to_vtt, OnlineSubtitleItem};
use streambert_media::torrent::{
    extract_magnet_network_urls, sanitize_magnet_uri_with_filter, MagnetStreamInfo,
    MagnetStreamStatus,
};

use super::{AppState, FfmpegLookup};

/// Optional external identifiers and episode totals used for Library 2.0 auto-updates and cloud scrobbling.
#[derive(Debug, Clone, Default)]
pub struct WatchProgressSyncMeta {
    pub imdb_id: Option<String>,
    pub anilist_id: Option<u64>,
    pub is_anime: bool,
    pub total_episodes: Option<u32>,
}

/// Sanitizes a stream's magnet URI against blocked network URLs.
/// Returns `false` when sanitization fails so the caller drops the stream fail-closed.
fn apply_blocked_magnet_filter(
    stream: &mut ResolvedStream,
    blocked_magnet_urls: &HashSet<&str>,
) -> bool {
    let Some(ref magnet) = stream.magnet_uri else {
        return true;
    };
    if blocked_magnet_urls.is_empty() {
        return true;
    }
    match sanitize_magnet_uri_with_filter(magnet, |u| !blocked_magnet_urls.contains(u)) {
        Ok(clean) => {
            stream.magnet_uri = Some(clean);
            true
        }
        Err(_) => false,
    }
}

impl AppState {
    /// Returns all persisted Stremio addons.
    pub fn list_stremio_addons(&self) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        load_addons(&self.storage)
    }

    /// Fetches, validates, and saves a Stremio addon manifest URL.
    pub async fn add_stremio_addon(
        &self,
        url: &str,
    ) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        let (manifest_url, _) = normalize_addon_url(url)?;
        let state_check = self.clone();
        let url_owned = manifest_url.clone();
        tokio::task::spawn_blocking(move || state_check.enforce_privacy_url_media(&url_owned))
            .await
            .map_err(|err| CoreError::Storage(format!("privacy check task failed: {err}")))??;

        let stremio = self
            .stremio
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let addon = stremio.fetch_manifest(&manifest_url).await?;
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || upsert_addon(&storage, addon))
            .await
            .map_err(|err| CoreError::Storage(format!("addon upsert task failed: {err}")))?
    }

    /// Removes an installed Stremio addon by ID.
    pub fn remove_stremio_addon(
        &self,
        addon_id: &str,
    ) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        remove_addon(&self.storage, addon_id)
    }

    /// Toggles whether a Stremio addon is enabled.
    pub fn toggle_stremio_addon(
        &self,
        addon_id: &str,
        enabled: bool,
    ) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        toggle_addon(&self.storage, addon_id, enabled)
    }

    /// Probes latency and health of an installed Stremio addon manifest endpoint.
    pub async fn ping_stremio_addon(
        &self,
        addon_id: &str,
    ) -> std::result::Result<AddonHealthResult, MediaError> {
        let storage = self.storage.clone();
        let addons = tokio::task::spawn_blocking(move || load_addons(&storage))
            .await
            .map_err(|err| CoreError::Storage(format!("addon load task failed: {err}")))??;
        let addon = addons
            .into_iter()
            .find(|a| a.id == addon_id)
            .ok_or_else(|| MediaError::NotFound(format!("addon not found: {addon_id}")))?;
        let stremio = self
            .stremio
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(stremio.ping_addon(&addon).await)
    }

    /// Queries enabled Stremio addons for matching streams for a movie or episode.
    pub async fn fetch_stremio_streams(
        &self,
        media_kind: MediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> std::result::Result<Vec<ResolvedStream>, MediaError> {
        let storage = self.storage.clone();
        let addons = tokio::task::spawn_blocking(move || load_addons(&storage))
            .await
            .map_err(|err| CoreError::Storage(format!("addon load task failed: {err}")))??;
        let stremio = self
            .stremio
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let streams = stremio
            .fetch_streams(&addons, media_kind, imdb_id, season, episode)
            .await?;

        let storage_privacy = self.storage.clone();
        tokio::task::spawn_blocking(move || {
            let privacy = PrivacyFilterSettings::load(&storage_privacy)?;
            let now = Utc::now().timestamp();
            let mut urls_to_check: Vec<String> = Vec::with_capacity(streams.len() * 2);
            let mut magnet_url_counts: Vec<usize> = Vec::with_capacity(streams.len());
            for stream in &streams {
                if let Some(ref url) = stream.url {
                    urls_to_check.push(url.clone());
                }
                if let Some(ref ext_url) = stream.external_url {
                    urls_to_check.push(ext_url.clone());
                }
                let magnet_urls = stream
                    .magnet_uri
                    .as_deref()
                    .map(extract_magnet_network_urls)
                    .unwrap_or_default();
                magnet_url_counts.push(magnet_urls.len());
                urls_to_check.extend(magnet_urls);
            }
            let url_refs: Vec<&str> = urls_to_check.iter().map(String::as_str).collect();
            let decisions = check_and_record_urls(&storage_privacy, &privacy, &url_refs, now)?;
            let mut idx = 0usize;
            let mut filtered = Vec::with_capacity(streams.len());
            for (mut stream, magnet_count) in streams.into_iter().zip(magnet_url_counts) {
                let mut blocked = false;
                if stream.url.is_some() {
                    if matches!(decisions[idx], FilterDecision::Blocked { .. }) {
                        blocked = true;
                    }
                    idx += 1;
                }
                if stream.external_url.is_some() {
                    if matches!(decisions[idx], FilterDecision::Blocked { .. }) {
                        blocked = true;
                    }
                    idx += 1;
                }
                let mut blocked_magnet_urls = HashSet::new();
                for offset in 0..magnet_count {
                    if matches!(decisions[idx + offset], FilterDecision::Blocked { .. }) {
                        blocked_magnet_urls.insert(urls_to_check[idx + offset].as_str());
                    }
                }
                idx += magnet_count;

                if !blocked && apply_blocked_magnet_filter(&mut stream, &blocked_magnet_urls) {
                    filtered.push(stream);
                }
            }
            Ok(filtered)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("privacy filter task failed: {err}")))?
    }

    /// Fetches Intro/Outro/Recap/Preview skip segments via AniSkip, SkipDB, and TheIntroDB.
    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_skip_segments(
        &self,
        tmdb_id: u64,
        season: u32,
        episode: u32,
        mal_id: Option<u64>,
        episode_length_secs: Option<u32>,
        imdb_id: Option<&str>,
        is_anime: Option<bool>,
    ) -> Vec<SkipSegment> {
        let skip = self.skip.read().unwrap_or_else(|e| e.into_inner()).clone();
        let anime_mode = is_anime.unwrap_or(false) || mal_id.is_some();

        if anime_mode {
            if let Some(mal) = mal_id {
                let anime_skips = skip.fetch_aniskip(mal, episode, episode_length_secs).await;
                if !anime_skips.is_empty() {
                    return anime_skips;
                }
            }
            if let Some(imdb) = imdb_id {
                let skipdb_skips = skip
                    .fetch_skipdb(imdb, season, episode, episode_length_secs)
                    .await;
                if !skipdb_skips.is_empty() {
                    return skipdb_skips;
                }
            }
            return skip.fetch_introdb(tmdb_id, season, episode).await;
        }

        if let Some(imdb) = imdb_id {
            let skipdb_skips = skip
                .fetch_skipdb(imdb, season, episode, episode_length_secs)
                .await;
            if !skipdb_skips.is_empty() {
                return skipdb_skips;
            }
        }
        let introdb_skips = skip.fetch_introdb(tmdb_id, season, episode).await;
        if !introdb_skips.is_empty() {
            return introdb_skips;
        }
        if let Some(mal) = mal_id {
            return skip.fetch_aniskip(mal, episode, episode_length_secs).await;
        }
        Vec::new()
    }

    /// Lazily starts the loopback HTTP 206 media server and registers a validated local video file.
    pub async fn register_local_media(
        &self,
        file_path: &str,
    ) -> std::result::Result<RegisteredMedia, MediaError> {
        let state_check = self.clone();
        let path_owned = file_path.to_owned();
        let validated_path =
            tokio::task::spawn_blocking(move || state_check.validate_local_media_path(&path_owned))
                .await
                .map_err(|err| {
                    CoreError::Storage(format!("local media validation task failed: {err}"))
                })??;
        let server = self.ensure_media_server().await?;
        let mut ffmpeg_setup_error: Option<String> = None;
        if server.ffmpeg_bin().is_none() {
            if let Some(ffmpeg_bin) = self.resolve_ffmpeg_bin() {
                server.set_ffmpeg_bin(ffmpeg_bin);
            } else if !self.url_policy.allows_loopback() {
                if let Err(err) = self.ensure_ffmpeg().await {
                    ffmpeg_setup_error = Some(err.to_string());
                }
            }
        }
        let file_name = validated_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let container_needs_remux =
            container_requires_remux(&file_name) || filename_suggests_audio_remux(&file_name);
        if container_needs_remux && server.ffmpeg_bin().is_none() {
            let reason = ffmpeg_setup_error.unwrap_or_else(|| {
                "FFmpeg executable was not found on PATH or app storage".to_owned()
            });
            return Err(MediaError::Process(format!(
                "FFmpeg setup failed for remux of '{file_name}': {reason}"
            )));
        }
        let server_reg = Arc::clone(server);
        let reg_path = validated_path.clone();
        let mut reg =
            tokio::task::spawn_blocking(move || server_reg.register_media_file(&reg_path))
                .await
                .map_err(|err| {
                    CoreError::Storage(format!("media registration task failed: {err}"))
                })??;
        let probe_path = validated_path.to_string_lossy().into_owned();
        if let Some(ffmpeg_bin) = server.ffmpeg_bin() {
            let probe = probe_media(&ffmpeg_bin, &probe_path).await;
            if !probe.video_codec.is_empty() {
                server.set_token_video_codec(&reg.token, &probe.video_codec);
            }
            if !probe.audio_tracks.is_empty() {
                server.set_token_audio_tracks(&reg.token, &probe.audio_tracks);
            }
            reg.duration_secs = probe.duration_secs;
            reg.needs_audio_remux = probe.needs_audio_remux
                || probe.audio_tracks.len() > 1
                || container_requires_remux(&reg.file_name)
                || (probe.audio_tracks.is_empty() && filename_suggests_audio_remux(&reg.file_name));
            reg.needs_video_transcode = probe.needs_video_transcode;
            reg.audio_tracks = probe.audio_tracks;
            reg.embedded_subs = probe.embedded_subs;
        } else {
            if container_needs_remux {
                reg.needs_audio_remux = true;
            }
            reg.remux_url = None;
        }
        Ok(reg)
    }

    /// Starts sequential P2P streaming for a magnet URI and returns its loopback HTTP URL.
    pub async fn start_magnet_stream(
        &self,
        magnet_uri: &str,
        file_idx: Option<usize>,
    ) -> std::result::Result<MagnetStreamInfo, MediaError> {
        let storage_privacy = self.storage.clone();
        let magnet_owned = magnet_uri.to_owned();
        let privacy = tokio::task::spawn_blocking(
            move || -> std::result::Result<PrivacyFilterSettings, CoreError> {
                let settings = PrivacyFilterSettings::load(&storage_privacy)?;
                let urls = extract_magnet_network_urls(&magnet_owned);
                if !urls.is_empty() {
                    let url_refs: Vec<&str> = urls.iter().map(String::as_str).collect();
                    check_and_record_urls(
                        &storage_privacy,
                        &settings,
                        &url_refs,
                        Utc::now().timestamp(),
                    )?;
                }
                Ok(settings)
            },
        )
        .await
        .map_err(|err| CoreError::Storage(format!("privacy check task failed: {err}")))??;

        let server = self.ensure_media_server().await?;
        let mut ffmpeg_setup_error: Option<String> = None;
        if server.ffmpeg_bin().is_none() {
            if let Err(err) = self.ensure_ffmpeg().await {
                ffmpeg_setup_error = Some(err.to_string());
            }
        }
        let mut info = self
            .magnet_streamer
            .start_stream_with_filter(magnet_uri, file_idx, server, |url| {
                matches!(
                    PrivacyFilter::evaluate_url(&privacy, url),
                    FilterDecision::Allowed
                )
            })
            .await?;
        let requires_ffmpeg =
            info.needs_audio_remux || info.needs_video_transcode || !info.embedded_subs.is_empty();
        if requires_ffmpeg && server.ffmpeg_bin().is_none() {
            let reason = ffmpeg_setup_error.unwrap_or_else(|| {
                "FFmpeg executable was not found on PATH or app storage".to_owned()
            });
            if let Err(stop_err) = self.stop_magnet_stream(&info.token).await {
                tracing::warn!(
                    error = %stop_err,
                    "failed to stop magnet stream after FFmpeg setup failure"
                );
            }
            return Err(MediaError::Process(format!(
                "FFmpeg setup failed for magnet stream remux/subtitles: {reason}"
            )));
        }
        if server.ffmpeg_bin().is_none() {
            info.remux_url = None;
        }
        if let Ok(status) = self.magnet_streamer.get_status(&info.token) {
            if let Ok(payload) = serde_json::to_value(&status) {
                self.emit_event("magnet://status", payload);
            }
        }
        self.spawn_magnet_watcher(info.token.clone());
        Ok(info)
    }

    pub(super) fn spawn_magnet_watcher(&self, token: String) {
        if !self.has_event_emitter() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let state_for_task = self.clone();
        let token_for_task = token.clone();
        let mut shutdown_rx = self.background_shutdown.subscribe();
        let mut watchers = self
            .magnet_watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.is_shutting_down() {
            return;
        }

        let join = runtime.spawn(async move {
            let mut last_sent: Option<MagnetStreamStatus> = None;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_millis(1000)) => {}
                }
                if *shutdown_rx.borrow() || state_for_task.is_shutting_down() {
                    break;
                }
                let Ok(status) = state_for_task.magnet_streamer.get_status(&token_for_task) else {
                    break;
                };
                let changed = last_sent.as_ref().is_none_or(|prev| prev != &status);
                if changed {
                    if let Ok(payload) = serde_json::to_value(&status) {
                        state_for_task.emit_event("magnet://status", payload);
                    }
                    last_sent = Some(status);
                }
            }
            if let Ok(mut guard) = state_for_task.magnet_watchers.lock() {
                guard.remove(&token_for_task);
            }
        });

        if let Some(previous) = watchers.insert(token, join) {
            previous.abort();
        }
    }

    /// Reads live peer count and download speed for an active magnet stream.
    pub fn get_magnet_stream_status(
        &self,
        token: &str,
    ) -> std::result::Result<MagnetStreamStatus, MediaError> {
        self.magnet_streamer.get_status(token)
    }

    /// Stops an active magnet stream and releases its HTTP token and temporary P2P files.
    pub async fn stop_magnet_stream(&self, token: &str) -> std::result::Result<(), MediaError> {
        let watcher = self
            .magnet_watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token);
        if let Some(handle) = watcher {
            handle.abort();
            let _ = handle.await;
        }
        let server = self.media_server.get().map(|arc| arc.as_ref());
        self.magnet_streamer.stop_stream(token, server).await?;
        let stopped = MagnetStreamStatus {
            token: token.to_owned(),
            file_name: String::new(),
            peers: 0,
            download_speed_bps: 0,
            downloaded_bytes: 0,
            total_bytes: 0,
            progress_pct: 0.0,
            state: "stopped".to_owned(),
        };
        if let Ok(payload) = serde_json::to_value(&stopped) {
            self.emit_event("magnet://status", payload);
        }
        Ok(())
    }

    fn resolve_ffmpeg_bin(&self) -> Option<PathBuf> {
        match &*self.ffmpeg_lookup.read().unwrap_or_else(|e| e.into_inner()) {
            FfmpegLookup::Default => resolve_ffmpeg_path(&self.data_dir),
            FfmpegLookup::Fixed(path) => path.clone(),
        }
    }

    fn ffmpeg_lookup_is_fixed(&self) -> bool {
        matches!(
            &*self.ffmpeg_lookup.read().unwrap_or_else(|e| e.into_inner()),
            FfmpegLookup::Fixed(_)
        )
    }

    /// Overrides FFmpeg executable lookup for deterministic tests.
    #[doc(hidden)]
    pub fn set_ffmpeg_resolver_for_tests(&self, path: Option<PathBuf>) {
        *self
            .ffmpeg_lookup
            .write()
            .unwrap_or_else(|e| e.into_inner()) = FfmpegLookup::Fixed(path);
    }

    /// Checks whether FFmpeg is currently available on the host or inside app storage.
    pub fn get_ffmpeg_status(&self) -> FfmpegStatus {
        let path = self.resolve_ffmpeg_bin();
        FfmpegStatus {
            available: path.is_some(),
            executable_path: path.map(|p| p.to_string_lossy().into_owned()),
        }
    }

    /// Resolves or downloads the standalone FFmpeg binary and attaches it to the media server.
    pub async fn ensure_ffmpeg(&self) -> std::result::Result<FfmpegStatus, MediaError> {
        let bin = if let Some(path) = self.resolve_ffmpeg_bin() {
            path
        } else if self.ffmpeg_lookup_is_fixed() {
            return Err(MediaError::Process(
                "FFmpeg executable was not found on PATH or app storage".to_owned(),
            ));
        } else {
            let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
            download_or_resolve_ffmpeg(&http, &self.data_dir).await?
        };
        if let Some(server) = self.media_server.get() {
            server.set_ffmpeg_bin(bin.clone());
        }
        self.downloads.invalidate_tools_cache();
        self.downloads.notify_snapshot();
        Ok(FfmpegStatus {
            available: true,
            executable_path: Some(bin.to_string_lossy().into_owned()),
        })
    }

    /// Searches free OpenSubtitles v3 and enabled Stremio addon subtitle endpoints.
    pub async fn search_online_subtitles(
        &self,
        media_kind: MediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> Vec<OnlineSubtitleItem> {
        let storage = self.storage.clone();
        let extra_bases: Vec<String> = tokio::task::spawn_blocking(move || {
            load_addons(&storage)
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a.enabled)
                .map(|a| a.base_url)
                .collect()
        })
        .await
        .unwrap_or_default();
        let client = self
            .subtitles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        client
            .search(media_kind, imdb_id, season, episode, &extra_bases)
            .await
    }

    /// Downloads an online subtitle URL and converts SRT/ASS to WebVTT.
    pub async fn fetch_subtitle_vtt(&self, url: &str) -> std::result::Result<String, MediaError> {
        let state_check = self.clone();
        let url_owned = url.to_owned();
        tokio::task::spawn_blocking(move || state_check.enforce_privacy_url_media(&url_owned))
            .await
            .map_err(|err| CoreError::Storage(format!("privacy check task failed: {err}")))??;
        let client = self
            .subtitles
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        client.fetch_vtt(url).await
    }

    /// Extracts an embedded subtitle track from an active registered media or torrent token.
    pub async fn extract_embedded_subtitle(
        &self,
        token: &str,
        sub_idx: usize,
    ) -> std::result::Result<String, MediaError> {
        let server = self.ensure_media_server().await?;
        let Some(ffmpeg_bin) = server.ffmpeg_bin() else {
            return Err(MediaError::Process(
                "FFmpeg executable not found".to_owned(),
            ));
        };
        let Some(source_url) = server.resolve_token_loopback_url(token) else {
            return Err(MediaError::NotFound(format!(
                "media stream token not found: {token}"
            )));
        };
        let _ffmpeg_permit = server.acquire_ffmpeg_permit().await?;
        extract_embedded_subtitle_vtt(&ffmpeg_bin, &source_url, sub_idx).await
    }

    /// Converts SRT/ASS/VTT subtitle text into WebVTT.
    pub fn convert_subtitle_text(&self, raw: &str) -> String {
        srt_to_vtt(raw)
    }

    /// Detects locally installed external media players (MPV and VLC).
    pub fn detect_external_players(&self) -> Vec<ExternalPlayerInfo> {
        detect_host_players()
    }

    /// Launches MPV or VLC cleanly in the background.
    pub fn launch_external_player(
        &self,
        kind: ExternalPlayerKind,
        target: &str,
        start_secs: Option<f64>,
        title: Option<&str>,
        referer: Option<&str>,
    ) -> std::result::Result<(), MediaError> {
        let allowed_origin = self.media_server.get().map(|s| s.base_url());
        let trimmed_target = target.trim();
        let lower_target = trimmed_target.to_ascii_lowercase();
        if lower_target.starts_with("http://") || lower_target.starts_with("https://") {
            let is_local_stream = allowed_origin
                .as_deref()
                .is_some_and(|origin| is_allowed_local_media_url(trimmed_target, origin));
            if !is_local_stream {
                self.enforce_privacy_url_media(trimmed_target)?;
            }
        } else {
            let _ = self.validate_local_media_path(trimmed_target)?;
        }
        if let Some(ref_url) = referer {
            let trimmed_ref = ref_url.trim();
            if !trimmed_ref.is_empty() {
                self.enforce_privacy_url_media(trimmed_ref)?;
            }
        }
        launch_external_player_with_allowed_origin(
            kind,
            target,
            start_secs,
            title,
            referer,
            allowed_origin.as_deref(),
        )
    }

    /// Lists all saved watch progress entries ordered most-recent first.
    pub fn list_watch_progress(&self) -> std::result::Result<Vec<WatchProgress>, MediaError> {
        read_all_watch_progress(&self.storage)
    }

    /// Removes a watch progress entry by canonical key.
    pub fn remove_watch_progress(
        &self,
        key: &str,
    ) -> std::result::Result<Vec<WatchProgress>, MediaError> {
        let remaining = delete_watch_progress(&self.storage, key)?;
        self.invalidate_new_episodes_cache();
        Ok(remaining)
    }

    /// Clears all persisted watch progress entries.
    pub fn clear_watch_progress(&self) -> std::result::Result<Vec<WatchProgress>, MediaError> {
        wipe_watch_progress(&self.storage)?;
        self.invalidate_new_episodes_cache();
        Ok(Vec::new())
    }

    /// Reads saved watch progress for a movie or episode.
    pub fn get_watch_progress(
        &self,
        media_kind: MediaKind,
        tmdb_id: u64,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> std::result::Result<Option<WatchProgress>, MediaError> {
        let key = progress_key(media_kind, tmdb_id, season, episode);
        read_watch_progress(&self.storage, &key)
    }

    /// Persists watch progress and rich card metadata for Continue Watching.
    #[allow(clippy::too_many_arguments)]
    pub fn save_watch_progress(
        &self,
        media_kind: MediaKind,
        tmdb_id: u64,
        season: Option<u32>,
        episode: Option<u32>,
        position_secs: f64,
        duration_secs: f64,
        title: Option<String>,
        poster_path: Option<String>,
        backdrop_path: Option<String>,
        episode_name: Option<String>,
    ) -> std::result::Result<WatchProgress, MediaError> {
        self.save_watch_progress_with_meta(
            media_kind,
            tmdb_id,
            season,
            episode,
            position_secs,
            duration_secs,
            title,
            poster_path,
            backdrop_path,
            episode_name,
            WatchProgressSyncMeta::default(),
        )
    }

    /// Persists watch progress and triggers automatic Library 2.0 updates and outbound scrobbles
    /// when playback crosses the configured completion threshold.
    #[allow(clippy::too_many_arguments)]
    pub fn save_watch_progress_with_meta(
        &self,
        media_kind: MediaKind,
        tmdb_id: u64,
        season: Option<u32>,
        episode: Option<u32>,
        position_secs: f64,
        duration_secs: f64,
        title: Option<String>,
        poster_path: Option<String>,
        backdrop_path: Option<String>,
        episode_name: Option<String>,
        sync_meta: WatchProgressSyncMeta,
    ) -> std::result::Result<WatchProgress, MediaError> {
        let now = Utc::now().timestamp();
        let entry = WatchProgress {
            key: progress_key(media_kind, tmdb_id, season, episode),
            media_kind,
            tmdb_id,
            season,
            episode,
            position_secs,
            duration_secs,
            updated_at: now,
            title: title.clone().unwrap_or_default(),
            poster_path: poster_path.clone(),
            backdrop_path: backdrop_path.clone(),
            episode_name,
        };
        let saved = write_watch_progress(&self.storage, entry)?;
        self.invalidate_new_episodes_cache();

        let threshold_pct = self
            .library
            .get_scrobble_settings()
            .unwrap_or_default()
            .completion_threshold_pct;
        let completed = tmdb_id > 0
            && duration_secs.is_finite()
            && duration_secs > 0.0
            && position_secs.is_finite()
            && position_secs >= 0.0
            && ((position_secs / duration_secs) * 100.0) >= f64::from(threshold_pct);

        if completed {
            let completion_input = WatchCompletionInput {
                media_kind,
                tmdb_id,
                season,
                episode,
                title,
                poster_path,
                backdrop_path,
                imdb_id: sync_meta.imdb_id,
                anilist_id: sync_meta.anilist_id,
                is_anime: sync_meta.is_anime,
                total_episodes: sync_meta.total_episodes,
                runtime_mins: (media_kind == MediaKind::Movie || duration_secs >= 60.0)
                    .then(|| (duration_secs / 60.0).round() as u32)
                    .filter(|&m| m > 0),
                watched_at: now,
            };
            match self.library.record_watch_completion(completion_input) {
                Ok(outcome) if !outcome.already_completed => {
                    if outcome.library_entry.is_some() {
                        self.emit_event(
                            "library://scrobble-updated",
                            serde_json::json!({ "tmdb_id": tmdb_id }),
                        );
                    }
                    if !outcome.queued_providers.is_empty() {
                        self.flush_scrobble_queue_background(outcome.queued_providers);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(
                        tmdb_id = tmdb_id,
                        error = %err,
                        "Failed recording automatic watch completion in Library 2.0"
                    );
                }
            }
        }

        Ok(saved)
    }

    pub(super) async fn ensure_media_server(
        &self,
    ) -> std::result::Result<&Arc<LocalMediaServer>, MediaError> {
        self.media_server
            .get_or_try_init(|| async {
                let server = LocalMediaServer::start().await?;
                if let Some(ffmpeg_bin) = self.resolve_ffmpeg_bin() {
                    server.set_ffmpeg_bin(ffmpeg_bin);
                }
                Ok::<_, MediaError>(Arc::new(server))
            })
            .await
    }

    pub(super) fn validate_local_media_path(
        &self,
        file_path: &str,
    ) -> std::result::Result<PathBuf, MediaError> {
        let trimmed = file_path.trim();
        if trimmed.is_empty() || file_path.contains('\0') {
            return Err(CoreError::InvalidConfig(
                "media file path must not be empty or contain null bytes".to_owned(),
            )
            .into());
        }
        let raw = Path::new(trimmed);
        if !raw.is_absolute() {
            return Err(
                CoreError::InvalidConfig("media file path must be absolute".to_owned()).into(),
            );
        }
        if raw.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(CoreError::InvalidConfig(
                "media file path must not contain '..' components".to_owned(),
            )
            .into());
        }
        let canonical = std::fs::canonicalize(raw)
            .map_err(|err| CoreError::InvalidConfig(format!("cannot access media file: {err}")))?;
        if !canonical.is_file() {
            return Err(CoreError::InvalidConfig(
                "media path must point to an existing file".to_owned(),
            )
            .into());
        }
        if is_forbidden_system_path(&canonical) {
            return Err(CoreError::InvalidConfig(
                "access to system directory files is not permitted".to_owned(),
            )
            .into());
        }
        let norm_canonical = normalize_for_prefix_cmp(&canonical);
        let data_dir_canon =
            std::fs::canonicalize(&self.data_dir).unwrap_or_else(|_| self.data_dir.clone());
        let norm_data_dir = normalize_for_prefix_cmp(&data_dir_canon);
        if norm_canonical.starts_with(&norm_data_dir) {
            let norm_downloads = norm_data_dir.join("downloads");
            if !norm_canonical.starts_with(&norm_downloads)
                || norm_canonical
                    .strip_prefix(&norm_downloads)
                    .is_ok_and(has_p2p_staging_component)
            {
                return Err(CoreError::InvalidConfig(
                    "access to internal application data files is not permitted".to_owned(),
                )
                .into());
            }
        }
        if let Ok(dl_settings) = self.downloads.settings() {
            let active_dl_raw = PathBuf::from(&dl_settings.download_dir);
            let active_dl_canon = std::fs::canonicalize(&active_dl_raw).unwrap_or(active_dl_raw);
            let norm_active_dl = normalize_for_prefix_cmp(&active_dl_canon);
            if norm_canonical
                .strip_prefix(&norm_active_dl)
                .is_ok_and(has_p2p_staging_component)
            {
                return Err(CoreError::InvalidConfig(
                    "access to internal application data files is not permitted".to_owned(),
                )
                .into());
            }
        }
        Ok(canonical)
    }
}

fn has_p2p_staging_component(relative: &Path) -> bool {
    relative.components().any(|component| match component {
        Component::Normal(name) => name.to_string_lossy().eq_ignore_ascii_case(".p2p"),
        _ => false,
    })
}

fn is_forbidden_system_path(canonical: &Path) -> bool {
    let raw_str = canonical.to_string_lossy();
    let normalized = raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str);

    #[cfg(windows)]
    {
        let lower = normalized.replace('/', "\\").to_ascii_lowercase();
        let mut forbidden: Vec<String> = vec![
            r"c:\windows".to_owned(),
            r"c:\program files".to_owned(),
            r"c:\program files (x86)".to_owned(),
            r"c:\programdata".to_owned(),
            r"c:\$recycle.bin".to_owned(),
            r"c:\system volume information".to_owned(),
        ];
        if let Ok(sys_root) = std::env::var("SystemRoot") {
            let clean = sys_root.trim().replace('/', "\\").to_ascii_lowercase();
            if !clean.is_empty() && !forbidden.contains(&clean) {
                forbidden.push(clean);
            }
        }
        forbidden
            .iter()
            .any(|prefix| lower == *prefix || lower.starts_with(&format!("{prefix}\\")))
    }

    #[cfg(not(windows))]
    {
        const UNIX_FORBIDDEN: &[&str] = &[
            "/etc",
            "/private/etc",
            "/proc",
            "/sys",
            "/dev",
            "/boot",
            "/sbin",
            "/usr/sbin",
            "/bin",
            "/usr/bin",
            "/System",
            "/Library",
        ];
        UNIX_FORBIDDEN
            .iter()
            .any(|prefix| normalized == *prefix || normalized.starts_with(&format!("{prefix}/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sample_stream(magnet_uri: Option<&str>) -> ResolvedStream {
        ResolvedStream {
            id: "org.streambert.test:0".to_owned(),
            addon_id: "org.streambert.test".to_owned(),
            addon_name: "Test Addon".to_owned(),
            title: "Test Stream".to_owned(),
            description: String::new(),
            quality: "1080p".to_owned(),
            url: None,
            external_url: None,
            info_hash: None,
            magnet_uri: magnet_uri.map(ToOwned::to_owned),
            file_idx: None,
            headers: HashMap::new(),
            is_hls: false,
            seeds: 0,
            score: 0,
        }
    }

    #[test]
    fn blocked_btihless_magnet_is_dropped_fail_closed() {
        let blocked_url = "udp://sub.blocked.tracker.invalid:1337/announce";
        let blocked: HashSet<&str> = HashSet::from([blocked_url]);
        let mut stream = sample_stream(Some(
            "magnet:?dn=no-hash&tr=udp%3A%2F%2Fsub.blocked.tracker.invalid%3A1337%2Fannounce",
        ));

        assert!(
            !apply_blocked_magnet_filter(&mut stream, &blocked),
            "stream with unsanitizable blocked magnet must be dropped"
        );
    }

    #[test]
    fn blocked_magnet_is_stripped_and_clean_magnet_survives() {
        let blocked_url = "udp://sub.blocked.tracker.invalid:1337/announce";
        let blocked: HashSet<&str> = HashSet::from([blocked_url]);
        let mut stream = sample_stream(Some(concat!(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
            "&tr=udp%3A%2F%2Fsub.blocked.tracker.invalid%3A1337%2Fannounce",
            "&tr=udp%3A%2F%2Ftracker.clean.example%3A1337%2Fannounce"
        )));

        assert!(apply_blocked_magnet_filter(&mut stream, &blocked));
        let magnet = stream
            .magnet_uri
            .as_deref()
            .expect("sanitized magnet must remain playable");
        assert!(!magnet.contains("blocked.tracker.invalid"));
        assert!(magnet.contains("tracker.clean.example"));
    }
}
