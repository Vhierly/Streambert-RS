use chrono::Utc;
use serde_json::Value;
use streambert_core::discover::{ExploreFilters, MediaKind, SearchTab};
use streambert_core::discord_rpc::{DiscordActivity, DiscordRpcSettings, DiscordRpcStatus};
use streambert_core::doh::DohSettings;
use streambert_core::privacy::{PrivacyBlockStats, PrivacyFilterSettings};
use streambert_downloads::{
    DownloadJob, DownloadQueueSnapshot, DownloadSettings, EnqueueDownloadRequest,
};
use streambert_library::{
    AiringCalendarItem, CustomCollection, ImportFormat, ImportSummary, LibraryEntry, LibraryStats,
    LibraryStatus, OAuthStartResult, SyncProvider, SyncProviderStatus, SyncRunResult,
    UpsertLibraryEntryRequest,
};
use streambert_media::external::{ExternalPlayerInfo, ExternalPlayerKind};
use streambert_media::ffmpeg::FfmpegStatus;
use streambert_media::progress::WatchProgress;
use streambert_media::server::RegisteredMedia;
use streambert_media::skip::SkipSegment;
use streambert_media::stremio::{AddonHealthResult, ResolvedStream, StremioAddon};
use streambert_media::subtitles::OnlineSubtitleItem;
use streambert_media::torrent::{MagnetStreamInfo, MagnetStreamStatus};
use tauri::State;

use crate::state::{
    AppState, BootstrapStatus, DiscoverResponse, DohApplyResult, DohProbeDto, HomeTrendingResponse,
    NewEpisodeAlert, SmartSearchResponse,
};

/// Returns bootstrap status without exposing stored secrets.
#[tauri::command]
pub fn bootstrap(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    state.bootstrap().map_err(|e| e.to_string())
}

/// Validates and saves the TMDB read access token in the OS secret store.
#[tauri::command]
pub fn set_tmdb_token(
    state: State<'_, AppState>,
    token: String,
) -> Result<BootstrapStatus, String> {
    state.set_tmdb_token(&token).map_err(|e| e.to_string())
}

/// Clears the stored TMDB token and resets the cached TMDB client.
#[tauri::command]
pub fn clear_tmdb_token(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    state.clear_tmdb_token().map_err(|e| e.to_string())
}

/// Persists and applies the preferred TMDB response language.
#[tauri::command]
pub fn set_tmdb_language(state: State<'_, AppState>, language: String) -> Result<String, String> {
    state
        .set_tmdb_language(&language)
        .map_err(|e| e.to_string())
}

/// Loads persisted DNS-over-HTTPS settings.
#[tauri::command]
pub fn get_doh_settings(state: State<'_, AppState>) -> Result<DohSettings, String> {
    state.get_doh_settings().map_err(|e| e.to_string())
}

/// Validates, persists, and immediately applies DNS-over-HTTPS settings.
#[tauri::command]
pub fn set_doh_settings(
    state: State<'_, AppState>,
    settings: DohSettings,
) -> Result<DohApplyResult, String> {
    state.set_doh_settings(settings).map_err(|e| e.to_string())
}

/// Runs a live connectivity probe using the active HTTP client and DoH settings.
#[tauri::command]
pub async fn test_doh_connection(state: State<'_, AppState>) -> Result<DohProbeDto, String> {
    Ok(state.test_doh_connection().await)
}

/// Fetches daily trending feeds and hero selection for the Home view.
#[tauri::command]
pub async fn fetch_home_trending(
    state: State<'_, AppState>,
) -> Result<HomeTrendingResponse, String> {
    state.fetch_home_trending().await.map_err(|e| e.to_string())
}

/// Executes a filtered TMDB Discover query.
#[tauri::command]
pub async fn discover_catalog(
    state: State<'_, AppState>,
    filters: ExploreFilters,
    page: u32,
    watch_region: String,
    today_ymd: Option<String>,
) -> Result<DiscoverResponse, String> {
    let today = today_ymd.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    state
        .discover_catalog(&filters, page, &watch_region, &today)
        .await
        .map_err(|e| e.to_string())
}

/// Executes a tab-filtered TMDB multi-search query.
#[tauri::command]
pub async fn smart_search(
    state: State<'_, AppState>,
    query: String,
    page: u32,
    tab: SearchTab,
) -> Result<SmartSearchResponse, String> {
    state
        .smart_search(&query, page, tab)
        .await
        .map_err(|e| e.to_string())
}

/// Fetches media details and enriches Japanese animation entries with AniList seasons.
#[tauri::command]
pub async fn fetch_media_detail(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    id: u64,
) -> Result<Value, String> {
    state
        .fetch_media_detail(media_kind, id, Utc::now().timestamp())
        .await
        .map_err(|e| e.to_string())
}

/// Fetches TMDB episode metadata for a TV season.
#[tauri::command]
pub async fn fetch_tv_season(
    state: State<'_, AppState>,
    tv_id: u64,
    season_number: u32,
) -> Result<Value, String> {
    state
        .fetch_tv_season(tv_id, season_number)
        .await
        .map_err(|e| e.to_string())
}

/// Fetches a person's profile and combined filmography credits.
#[tauri::command]
pub async fn fetch_person_credits(
    state: State<'_, AppState>,
    person_id: u64,
) -> Result<Value, String> {
    state
        .fetch_person_credits(person_id)
        .await
        .map_err(|e| e.to_string())
}

/// Lists installed Stremio addon manifests.
#[tauri::command]
pub fn list_stremio_addons(state: State<'_, AppState>) -> Result<Vec<StremioAddon>, String> {
    state.list_stremio_addons().map_err(|e| e.to_string())
}

/// Validates and installs a Stremio addon manifest URL.
#[tauri::command]
pub async fn add_stremio_addon(
    state: State<'_, AppState>,
    url: String,
) -> Result<Vec<StremioAddon>, String> {
    state
        .add_stremio_addon(&url)
        .await
        .map_err(|e| e.to_string())
}

/// Removes an installed Stremio addon by ID.
#[tauri::command]
pub fn remove_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
) -> Result<Vec<StremioAddon>, String> {
    state
        .remove_stremio_addon(&addon_id)
        .map_err(|e| e.to_string())
}

/// Enables or disables an installed Stremio addon.
#[tauri::command]
pub fn toggle_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
    enabled: bool,
) -> Result<Vec<StremioAddon>, String> {
    state
        .toggle_stremio_addon(&addon_id, enabled)
        .map_err(|e| e.to_string())
}

/// Pings an installed Stremio addon manifest endpoint.
#[tauri::command]
pub async fn ping_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
) -> Result<AddonHealthResult, String> {
    state
        .ping_stremio_addon(&addon_id)
        .await
        .map_err(|e| e.to_string())
}

/// Queries enabled Stremio addons for stream candidates matching an IMDb ID.
#[tauri::command]
pub async fn fetch_stremio_streams(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    imdb_id: String,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<Vec<ResolvedStream>, String> {
    state
        .fetch_stremio_streams(media_kind, &imdb_id, season, episode)
        .await
        .map_err(|e| e.to_string())
}

/// Fetches Intro/Outro/Recap/Preview timestamps from SkipDB, AniSkip, or TheIntroDB.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn fetch_skip_segments(
    state: State<'_, AppState>,
    tmdb_id: u64,
    season: u32,
    episode: u32,
    mal_id: Option<u64>,
    episode_length_secs: Option<u32>,
    imdb_id: Option<String>,
    is_anime: Option<bool>,
) -> Result<Vec<SkipSegment>, String> {
    Ok(state
        .fetch_skip_segments(
            tmdb_id,
            season,
            episode,
            mal_id,
            episode_length_secs,
            imdb_id.as_deref(),
            is_anime,
        )
        .await)
}

/// Registers a local video file with the loopback HTTP 206 server.
#[tauri::command]
pub async fn register_local_media(
    state: State<'_, AppState>,
    file_path: String,
) -> Result<RegisteredMedia, String> {
    state
        .register_local_media(&file_path)
        .await
        .map_err(|e| e.to_string())
}

/// Converts raw SRT, ASS, or VTT subtitle text into WebVTT.
#[tauri::command]
pub fn convert_subtitle_text(state: State<'_, AppState>, raw: String) -> String {
    state.convert_subtitle_text(&raw)
}

/// Detects installed MPV and VLC binaries on the host machine.
#[tauri::command]
pub fn detect_external_players(state: State<'_, AppState>) -> Vec<ExternalPlayerInfo> {
    state.detect_external_players()
}

/// Launches MPV or VLC with validated URL/file and optional resume time.
#[tauri::command]
pub fn launch_external_player(
    state: State<'_, AppState>,
    kind: ExternalPlayerKind,
    target: String,
    start_secs: Option<f64>,
    title: Option<String>,
    referer: Option<String>,
) -> Result<(), String> {
    state
        .launch_external_player(
            kind,
            &target,
            start_secs,
            title.as_deref(),
            referer.as_deref(),
        )
        .map_err(|e| e.to_string())
}

/// Reads saved playback position for resuming a movie or episode.
#[tauri::command]
pub fn get_watch_progress(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    tmdb_id: u64,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<Option<WatchProgress>, String> {
    state
        .get_watch_progress(media_kind, tmdb_id, season, episode)
        .map_err(|e| e.to_string())
}

/// Saves playback position and metadata for a movie or episode.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn save_watch_progress(
    state: State<'_, AppState>,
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
) -> Result<WatchProgress, String> {
    state
        .save_watch_progress(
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
        )
        .map_err(|e| e.to_string())
}

/// Lists all Continue Watching entries ordered most-recent first.
#[tauri::command]
pub fn list_watch_progress(state: State<'_, AppState>) -> Result<Vec<WatchProgress>, String> {
    state.list_watch_progress().map_err(|e| e.to_string())
}

/// Deletes a Continue Watching entry by key.
#[tauri::command]
pub fn remove_watch_progress(
    state: State<'_, AppState>,
    key: String,
) -> Result<Vec<WatchProgress>, String> {
    state.remove_watch_progress(&key).map_err(|e| e.to_string())
}

/// Clears all Continue Watching watch history entries.
#[tauri::command]
pub fn clear_watch_progress(state: State<'_, AppState>) -> Result<Vec<WatchProgress>, String> {
    state.clear_watch_progress().map_err(|e| e.to_string())
}

/// Checks tracked TV/anime shows for newly aired episodes.
#[tauri::command]
pub async fn check_new_episodes(
    state: State<'_, AppState>,
    force: Option<bool>,
) -> Result<Vec<NewEpisodeAlert>, String> {
    state
        .check_new_episodes(force.unwrap_or(false))
        .await
        .map_err(|e| e.to_string())
}

/// Checks whether FFmpeg is installed on PATH or in local app bin storage.
#[tauri::command]
pub fn get_ffmpeg_status(state: State<'_, AppState>) -> FfmpegStatus {
    state.get_ffmpeg_status()
}

/// Ensures FFmpeg binary is available (downloading static build on Windows if missing).
#[tauri::command]
pub async fn ensure_ffmpeg(state: State<'_, AppState>) -> Result<FfmpegStatus, String> {
    state.ensure_ffmpeg().await.map_err(|e| e.to_string())
}

/// Searches OpenSubtitles v3 and enabled Stremio addon subtitle endpoints.
#[tauri::command]
pub async fn search_online_subtitles(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    imdb_id: String,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<Vec<OnlineSubtitleItem>, String> {
    Ok(state
        .search_online_subtitles(media_kind, &imdb_id, season, episode)
        .await)
}

/// Downloads and converts an online SRT/ASS/VTT subtitle URL into WebVTT.
#[tauri::command]
pub async fn fetch_subtitle_vtt(state: State<'_, AppState>, url: String) -> Result<String, String> {
    state
        .fetch_subtitle_vtt(&url)
        .await
        .map_err(|e| e.to_string())
}

/// Extracts an embedded text subtitle track from an active local or torrent stream token.
#[tauri::command]
pub async fn extract_embedded_subtitle(
    state: State<'_, AppState>,
    token: String,
    sub_idx: usize,
) -> Result<String, String> {
    state
        .extract_embedded_subtitle(&token, sub_idx)
        .await
        .map_err(|e| e.to_string())
}

/// Resolves a magnet URI sequentially via librqbit and returns a loopback HTTP 206 URL.
#[tauri::command]
pub async fn start_magnet_stream(
    state: State<'_, AppState>,
    magnet_uri: String,
    file_idx: Option<usize>,
) -> Result<MagnetStreamInfo, String> {
    state
        .start_magnet_stream(&magnet_uri, file_idx)
        .await
        .map_err(|e| e.to_string())
}

/// Returns live swarm stats for an active magnet playback session.
#[tauri::command]
pub fn get_magnet_stream_status(
    state: State<'_, AppState>,
    token: String,
) -> Result<MagnetStreamStatus, String> {
    state
        .get_magnet_stream_status(&token)
        .map_err(|e| e.to_string())
}

/// Stops an active magnet playback session and removes temporary P2P files.
#[tauri::command]
pub async fn stop_magnet_stream(state: State<'_, AppState>, token: String) -> Result<(), String> {
    state
        .stop_magnet_stream(&token)
        .await
        .map_err(|e| e.to_string())
}

/// Returns the offline download queue snapshot, disk usage metrics, and detected tools.
#[tauri::command]
pub async fn get_downloads_snapshot(
    state: State<'_, AppState>,
) -> Result<DownloadQueueSnapshot, String> {
    state.get_downloads_snapshot().map_err(|e| e.to_string())
}

/// Queues a single HTTP or HLS download job.
#[tauri::command]
pub async fn enqueue_download(
    state: State<'_, AppState>,
    req: EnqueueDownloadRequest,
) -> Result<DownloadJob, String> {
    state.enqueue_download(req).map_err(|e| e.to_string())
}

/// Queues a batch of episode or movie download jobs.
#[tauri::command]
pub async fn enqueue_batch_downloads(
    state: State<'_, AppState>,
    reqs: Vec<EnqueueDownloadRequest>,
) -> Result<Vec<DownloadJob>, String> {
    state
        .enqueue_batch_downloads(reqs)
        .map_err(|e| e.to_string())
}

/// Pauses an active or queued download job.
#[tauri::command]
pub async fn pause_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    state.pause_download(&id).map_err(|e| e.to_string())
}

/// Resumes a paused or failed download job.
#[tauri::command]
pub async fn resume_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    state.resume_download(&id).map_err(|e| e.to_string())
}

/// Retries a failed or cancelled download job.
#[tauri::command]
pub async fn retry_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    state.retry_download(&id).map_err(|e| e.to_string())
}

/// Cancels a download job and deletes partial files.
#[tauri::command]
pub async fn cancel_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    state.cancel_download(&id).map_err(|e| e.to_string())
}

/// Removes a download job from history and optionally deletes its file.
#[tauri::command]
pub async fn remove_download(
    state: State<'_, AppState>,
    id: String,
    delete_file: bool,
) -> Result<(), String> {
    state
        .remove_download(&id, delete_file)
        .map_err(|e| e.to_string())
}

/// Clears completed and cancelled download jobs from the queue.
#[tauri::command]
pub async fn clear_completed_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    state
        .clear_completed_downloads()
        .map_err(|e| e.to_string())
}

/// Updates download directory, concurrency cap (1x-4x), and disk quota settings.
#[tauri::command]
pub async fn update_download_settings(
    state: State<'_, AppState>,
    settings: DownloadSettings,
) -> Result<DownloadSettings, String> {
    state
        .update_download_settings(settings)
        .map_err(|e| e.to_string())
}

/// Lists Library 2.0 entries optionally filtered by status.
#[tauri::command]
pub fn list_library_entries(
    state: State<'_, AppState>,
    status: Option<LibraryStatus>,
) -> Result<Vec<LibraryEntry>, String> {
    state
        .list_library_entries(status)
        .map_err(|e| e.to_string())
}

/// Retrieves a single Library 2.0 entry by ID.
#[tauri::command]
pub fn get_library_entry(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<LibraryEntry>, String> {
    state.get_library_entry(&id).map_err(|e| e.to_string())
}

/// Creates or updates a Library 2.0 entry.
#[tauri::command]
pub fn upsert_library_entry(
    state: State<'_, AppState>,
    req: UpsertLibraryEntryRequest,
) -> Result<LibraryEntry, String> {
    state.upsert_library_entry(req).map_err(|e| e.to_string())
}

/// Deletes a Library 2.0 entry and removes collection links.
#[tauri::command]
pub fn delete_library_entry(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.delete_library_entry(&id).map_err(|e| e.to_string())
}

/// Lists all custom collections.
#[tauri::command]
pub fn list_custom_collections(
    state: State<'_, AppState>,
) -> Result<Vec<CustomCollection>, String> {
    state.list_custom_collections().map_err(|e| e.to_string())
}

/// Creates a new custom collection.
#[tauri::command]
pub fn create_custom_collection(
    state: State<'_, AppState>,
    name: String,
    description: Option<String>,
) -> Result<CustomCollection, String> {
    state
        .create_custom_collection(&name, description.as_deref())
        .map_err(|e| e.to_string())
}

/// Deletes a custom collection.
#[tauri::command]
pub fn delete_custom_collection(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<(), String> {
    state
        .delete_custom_collection(&collection_id)
        .map_err(|e| e.to_string())
}

/// Adds a library entry to a custom collection.
#[tauri::command]
pub fn add_entry_to_collection(
    state: State<'_, AppState>,
    collection_id: String,
    entry_id: String,
) -> Result<(), String> {
    state
        .add_entry_to_collection(&collection_id, &entry_id)
        .map_err(|e| e.to_string())
}

/// Removes a library entry from a custom collection.
#[tauri::command]
pub fn remove_entry_from_collection(
    state: State<'_, AppState>,
    collection_id: String,
    entry_id: String,
) -> Result<(), String> {
    state
        .remove_entry_from_collection(&collection_id, &entry_id)
        .map_err(|e| e.to_string())
}

/// Computes Library 2.0 statistics.
#[tauri::command]
pub fn get_library_stats(state: State<'_, AppState>) -> Result<LibraryStats, String> {
    state.get_library_stats().map_err(|e| e.to_string())
}

/// Returns upcoming airings sorted chronologically.
#[tauri::command]
pub fn get_airing_calendar(
    state: State<'_, AppState>,
    from_ymd: Option<String>,
    to_ymd: Option<String>,
) -> Result<Vec<AiringCalendarItem>, String> {
    state
        .get_airing_calendar(from_ymd.as_deref(), to_ymd.as_deref())
        .map_err(|e| e.to_string())
}

/// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into Library 2.0.
#[tauri::command]
pub fn import_library_file(
    state: State<'_, AppState>,
    format: ImportFormat,
    content: String,
) -> Result<ImportSummary, String> {
    state
        .import_library_file(format, &content)
        .map_err(|e| e.to_string())
}

/// Returns connection status and last sync timestamps for cloud sync providers.
#[tauri::command]
pub fn get_sync_statuses(state: State<'_, AppState>) -> Result<Vec<SyncProviderStatus>, String> {
    state.get_sync_statuses().map_err(|e| e.to_string())
}

/// Starts a loopback OAuth 2.0 PKCE session and returns the browser authorize URL.
#[tauri::command]
pub async fn start_oauth_pkce(
    state: State<'_, AppState>,
    provider: SyncProvider,
    client_id: String,
) -> Result<OAuthStartResult, String> {
    state
        .start_oauth_pkce(provider, &client_id)
        .await
        .map_err(|e| e.to_string())
}

/// Exchanges a manual OAuth authorization code using the pending PKCE verifier.
#[tauri::command]
pub async fn complete_oauth_code(
    state: State<'_, AppState>,
    provider: SyncProvider,
    code: String,
) -> Result<(), String> {
    state
        .complete_oauth_code(provider, &code)
        .await
        .map_err(|e| e.to_string())
}

/// Synchronizes AniList or Trakt list entries into Library 2.0.
#[tauri::command]
pub async fn sync_cloud_provider(
    state: State<'_, AppState>,
    provider: SyncProvider,
    client_id: String,
) -> Result<SyncRunResult, String> {
    state
        .sync_cloud_provider(provider, &client_id)
        .await
        .map_err(|e| e.to_string())
}

/// Disconnects a cloud sync provider and deletes its stored OAuth token.
#[tauri::command]
pub fn disconnect_cloud_provider(
    state: State<'_, AppState>,
    provider: SyncProvider,
) -> Result<(), String> {
    state
        .disconnect_cloud_provider(provider)
        .map_err(|e| e.to_string())
}

/// Returns current privacy filter settings and blocked request counter.
#[tauri::command]
pub async fn get_privacy_stats(state: State<'_, AppState>) -> Result<PrivacyBlockStats, String> {
    state.get_privacy_stats().map_err(|e| e.to_string())
}

/// Persists updated privacy filter settings and custom blocklist domains.
#[tauri::command]
pub async fn set_privacy_settings(
    state: State<'_, AppState>,
    settings: PrivacyFilterSettings,
) -> Result<PrivacyBlockStats, String> {
    state
        .set_privacy_settings(settings)
        .map_err(|e| e.to_string())
}

/// Resets the persistent ad/tracker blocked request counter.
#[tauri::command]
pub async fn reset_privacy_stats(state: State<'_, AppState>) -> Result<PrivacyBlockStats, String> {
    state.reset_privacy_stats().map_err(|e| e.to_string())
}

/// Checks one URL against the privacy filter and records a block when matched.
#[tauri::command]
pub async fn check_privacy_url(state: State<'_, AppState>, url: String) -> Result<bool, String> {
    state.check_privacy_url(&url).map_err(|e| e.to_string())
}

/// Returns the live Discord Rich Presence connection state.
#[tauri::command]
pub async fn get_discord_rpc_status(
    state: State<'_, AppState>,
) -> Result<DiscordRpcStatus, String> {
    Ok(state.get_discord_rpc_status())
}

/// Persists and applies Discord Rich Presence settings.
#[tauri::command]
pub async fn set_discord_rpc_settings(
    state: State<'_, AppState>,
    settings: DiscordRpcSettings,
) -> Result<DiscordRpcStatus, String> {
    state
        .set_discord_rpc_settings(settings)
        .map_err(|e| e.to_string())
}

/// Updates Discord Rich Presence with active playback metadata.
#[tauri::command]
pub async fn update_discord_activity(
    state: State<'_, AppState>,
    activity: DiscordActivity,
) -> Result<DiscordRpcStatus, String> {
    Ok(state.update_discord_activity(activity))
}

/// Clears active Discord Rich Presence status.
#[tauri::command]
pub async fn clear_discord_activity(
    state: State<'_, AppState>,
) -> Result<DiscordRpcStatus, String> {
    Ok(state.clear_discord_activity())
}
