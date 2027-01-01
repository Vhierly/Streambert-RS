use chrono::Utc;
use serde_json::Value;
use streambert_core::discord_rpc::{DiscordActivity, DiscordRpcSettings, DiscordRpcStatus};
use streambert_core::discover::{ExploreFilters, MediaKind, SearchTab};
use streambert_core::doh::DohSettings;
use streambert_core::privacy::{PrivacyBlockStats, PrivacyFilterSettings};
use streambert_downloads::{
    DownloadJob, DownloadQueueSnapshot, DownloadSettings, EnqueueDownloadRequest,
};
use streambert_library::{
    AiringCalendarItem, CustomCollection, ImportFormat, ImportSummary, LibraryEntry, LibraryStats,
    LibraryStatus, OAuthStartResult, ScrobbleFlushResult, ScrobbleSettings, SyncProvider,
    SyncProviderStatus, SyncRunResult, UpsertLibraryEntryRequest,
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

use crate::logging::{sanitize_ipc_error, DiagnosticLogExport};
use crate::state::{
    AppBackupExport, AppBackupPreview, AppBackupRestoreResult, AppState, AutoBackupSettings,
    BootstrapStatus, DiscoverResponse, DohApplyResult, DohProbeDto, HomeTrendingResponse,
    LocalBackupEntry, NewEpisodeAlert, SmartSearchResponse, WatchProgressSyncMeta,
};

const MAX_ID_LEN: usize = 256;
const MAX_QUERY_LEN: usize = 512;
const MAX_TOKEN_LEN: usize = 2048;
const MAX_URL_LEN: usize = 4096;
const MAX_TEXT_LEN: usize = 4096;
const MAX_MAGNET_LEN: usize = 8192;
const MAX_SUBTITLE_RAW_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMPORT_BYTES: usize = 16 * 1024 * 1024;
const MAX_BATCH_DOWNLOADS: usize = 500;
const MAX_BLOCKED_DOMAINS: usize = 2000;
const MAX_TMDB_PAGE: u32 = 500;
const MAX_TV_SEASON_NUMBER: u32 = 1000;
const MAX_TV_EPISODE_NUMBER: u32 = 10_000;
const MAX_EPISODE_LENGTH_SECS: u32 = 86_400;
const MAX_LIBRARY_GENRES: usize = 100;

async fn run_blocking<T, F>(state: &State<'_, AppState>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(AppState) -> T + Send + 'static,
{
    let app_state = state.inner().clone();
    tokio::task::spawn_blocking(move || f(app_state))
        .await
        .map_err(sanitize_ipc_error)
}

async fn run_blocking_result<T, E, F>(state: &State<'_, AppState>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    E: std::fmt::Display + Send + 'static,
    F: FnOnce(AppState) -> Result<T, E> + Send + 'static,
{
    let app_state = state.inner().clone();
    tokio::task::spawn_blocking(move || f(app_state))
        .await
        .map_err(sanitize_ipc_error)?
        .map_err(sanitize_ipc_error)
}

fn validate_non_empty_bounded(value: &str, field: &str, max_len: usize) -> Result<(), String> {
    if value.contains('\0') {
        return Err(format!("{field} contains invalid null byte"));
    }
    if value.trim().is_empty() {
        return Err(format!("{field} cannot be empty"));
    }
    if value.len() > max_len {
        return Err(format!("{field} exceeds maximum length of {max_len} bytes"));
    }
    Ok(())
}

fn validate_optional_bounded(
    value: Option<&str>,
    field: &str,
    max_len: usize,
) -> Result<(), String> {
    let Some(raw) = value else {
        return Ok(());
    };
    if raw.contains('\0') {
        return Err(format!("{field} contains invalid null byte"));
    }
    if raw.len() > max_len {
        return Err(format!("{field} exceeds maximum length of {max_len} bytes"));
    }
    Ok(())
}

fn validate_finite_non_negative(value: f64, field: &str) -> Result<(), String> {
    if !value.is_finite() || value < 0.0 {
        return Err(format!("{field} must be a finite non-negative number"));
    }
    Ok(())
}

fn validate_positive_id(value: u64, field: &str) -> Result<(), String> {
    if value == 0 {
        return Err(format!("{field} must be a positive integer"));
    }
    Ok(())
}

fn validate_tmdb_page(page: u32, field: &str) -> Result<(), String> {
    if !(1..=MAX_TMDB_PAGE).contains(&page) {
        return Err(format!("{field} must be between 1 and {MAX_TMDB_PAGE}"));
    }
    Ok(())
}

fn validate_tv_season_number(season_number: u32) -> Result<(), String> {
    if season_number > MAX_TV_SEASON_NUMBER {
        return Err(format!(
            "season_number exceeds maximum of {MAX_TV_SEASON_NUMBER}"
        ));
    }
    Ok(())
}

fn validate_tv_episode_number(episode_number: u32) -> Result<(), String> {
    if episode_number > MAX_TV_EPISODE_NUMBER {
        return Err(format!(
            "episode_number exceeds maximum of {MAX_TV_EPISODE_NUMBER}"
        ));
    }
    Ok(())
}

fn validate_optional_tv_season_number(season_number: Option<u32>) -> Result<(), String> {
    match season_number {
        Some(value) => validate_tv_season_number(value),
        None => Ok(()),
    }
}

fn validate_optional_tv_episode_number(episode_number: Option<u32>) -> Result<(), String> {
    match episode_number {
        Some(value) => validate_tv_episode_number(value),
        None => Ok(()),
    }
}

fn validate_watch_progress_coordinates(
    tmdb_id: u64,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<(), String> {
    validate_positive_id(tmdb_id, "tmdb_id")?;
    validate_optional_tv_season_number(season)?;
    validate_optional_tv_episode_number(episode)
}

fn validate_stremio_stream_coordinates(
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<(), String> {
    validate_optional_tv_season_number(season)?;
    validate_optional_tv_episode_number(episode)
}

fn validate_optional_positive_id(value: Option<u64>, field: &str) -> Result<(), String> {
    match value {
        Some(id) => validate_positive_id(id, field),
        None => Ok(()),
    }
}

fn validate_optional_episode_length_secs(value: Option<u32>) -> Result<(), String> {
    if let Some(secs) = value {
        if secs > MAX_EPISODE_LENGTH_SECS {
            return Err(format!(
                "episode_length_secs exceeds maximum of {MAX_EPISODE_LENGTH_SECS}"
            ));
        }
    }
    Ok(())
}

fn validate_optional_imdb_id(value: Option<&str>, field: &str) -> Result<(), String> {
    validate_optional_bounded(value, field, MAX_ID_LEN)?;
    let Some(raw) = value else {
        return Ok(());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let Some(digits) = trimmed.strip_prefix("tt") else {
        return Err(format!("{field} must be a tt-prefixed IMDb ID"));
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("{field} must be a tt-prefixed IMDb ID"));
    }
    Ok(())
}

fn validate_watch_progress_metadata(
    imdb_id: Option<&str>,
    anilist_id: Option<u64>,
    total_episodes: Option<u32>,
) -> Result<(), String> {
    validate_optional_imdb_id(imdb_id, "imdb_id")?;
    validate_optional_positive_id(anilist_id, "anilist_id")?;
    if let Some(total) = total_episodes {
        if total > MAX_TV_EPISODE_NUMBER {
            return Err(format!(
                "total_episodes exceeds maximum of {MAX_TV_EPISODE_NUMBER}"
            ));
        }
    }
    Ok(())
}

fn validate_upsert_library_entry_request(req: &UpsertLibraryEntryRequest) -> Result<(), String> {
    validate_non_empty_bounded(&req.title, "library title", MAX_TEXT_LEN)?;
    validate_optional_bounded(req.id.as_deref(), "library entry ID", MAX_ID_LEN)?;
    validate_optional_bounded(req.external_id.as_deref(), "external ID", MAX_ID_LEN)?;
    validate_optional_bounded(req.poster_path.as_deref(), "poster_path", MAX_URL_LEN)?;
    validate_optional_bounded(req.backdrop_path.as_deref(), "backdrop_path", MAX_URL_LEN)?;
    validate_optional_bounded(req.notes.as_deref(), "notes", MAX_TEXT_LEN)?;
    if req.genres.len() > MAX_LIBRARY_GENRES {
        return Err(format!(
            "genres exceeds maximum count of {MAX_LIBRARY_GENRES}"
        ));
    }
    for genre in &req.genres {
        validate_non_empty_bounded(genre, "genre", MAX_ID_LEN)?;
    }
    validate_optional_bounded(req.next_air_date.as_deref(), "next_air_date", MAX_ID_LEN)?;
    validate_optional_bounded(req.source.as_deref(), "source", MAX_ID_LEN)?;
    Ok(())
}

fn validate_skip_segment_request(
    tmdb_id: u64,
    season: u32,
    episode: u32,
    mal_id: Option<u64>,
    episode_length_secs: Option<u32>,
    imdb_id: Option<&str>,
) -> Result<(), String> {
    validate_positive_id(tmdb_id, "tmdb_id")?;
    validate_tv_season_number(season)?;
    validate_tv_episode_number(episode)?;
    validate_optional_positive_id(mal_id, "mal_id")?;
    validate_optional_episode_length_secs(episode_length_secs)?;
    validate_optional_imdb_id(imdb_id, "imdb_id")
}

fn validate_backup_json(backup_json: &str) -> Result<(), String> {
    validate_non_empty_bounded(backup_json, "backup JSON", MAX_IMPORT_BYTES)
}

fn validate_backup_filename(file_name: &str) -> Result<(), String> {
    validate_non_empty_bounded(file_name, "backup filename", MAX_ID_LEN)?;
    let trimmed = file_name.trim();
    if trimmed.starts_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains(':')
        || !trimmed.to_ascii_lowercase().ends_with(".json")
        || trimmed.len() <= ".json".len()
    {
        return Err("invalid backup filename".to_owned());
    }
    Ok(())
}

fn validate_download_request(req: &EnqueueDownloadRequest) -> Result<(), String> {
    validate_non_empty_bounded(&req.title, "download title", MAX_TEXT_LEN)?;
    validate_non_empty_bounded(&req.url, "download URL", MAX_MAGNET_LEN)?;
    validate_optional_bounded(req.referer.as_deref(), "download referer", MAX_URL_LEN)?;
    validate_optional_bounded(req.filename.as_deref(), "download filename", MAX_ID_LEN)?;
    validate_optional_bounded(req.poster_path.as_deref(), "poster path", MAX_URL_LEN)?;
    Ok(())
}

/// Returns bootstrap status without exposing stored secrets.
#[tauri::command]
pub async fn bootstrap(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    run_blocking_result(&state, |s| s.bootstrap()).await
}

/// Validates and saves the TMDB read access token in the OS secret store.
#[tauri::command]
pub async fn set_tmdb_token(
    state: State<'_, AppState>,
    token: String,
) -> Result<BootstrapStatus, String> {
    validate_non_empty_bounded(&token, "TMDB token", MAX_TOKEN_LEN)?;
    run_blocking_result(&state, move |s| s.set_tmdb_token(&token)).await
}

/// Validates an explicit TMDB token, or the stored token when omitted, without saving it.
#[tauri::command]
pub async fn test_tmdb_token(
    state: State<'_, AppState>,
    token: Option<String>,
) -> Result<(), String> {
    validate_optional_bounded(token.as_deref(), "TMDB token", MAX_TOKEN_LEN)?;
    state
        .test_tmdb_token(token.as_deref())
        .await
        .map_err(sanitize_ipc_error)
}

/// Clears the stored TMDB token and resets the cached TMDB client.
#[tauri::command]
pub async fn clear_tmdb_token(state: State<'_, AppState>) -> Result<BootstrapStatus, String> {
    run_blocking_result(&state, |s| s.clear_tmdb_token()).await
}

/// Persists and applies the preferred TMDB response language.
#[tauri::command]
pub async fn set_tmdb_language(
    state: State<'_, AppState>,
    language: String,
) -> Result<String, String> {
    validate_non_empty_bounded(&language, "TMDB language", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.set_tmdb_language(&language)).await
}

/// Loads persisted DNS-over-HTTPS settings.
#[tauri::command]
pub async fn get_doh_settings(state: State<'_, AppState>) -> Result<DohSettings, String> {
    run_blocking_result(&state, |s| s.get_doh_settings()).await
}

/// Validates, persists, and immediately applies DNS-over-HTTPS settings.
#[tauri::command]
pub async fn set_doh_settings(
    state: State<'_, AppState>,
    settings: DohSettings,
) -> Result<DohApplyResult, String> {
    validate_optional_bounded(
        Some(settings.custom_url.as_str()),
        "DoH custom URL",
        MAX_URL_LEN,
    )?;
    run_blocking_result(&state, move |s| s.set_doh_settings(settings)).await
}

/// Runs a live connectivity probe using the active HTTP client and DoH settings.
#[tauri::command]
pub async fn test_doh_connection(state: State<'_, AppState>) -> Result<DohProbeDto, String> {
    let mut probe = state.test_doh_connection().await;
    probe.error = probe.error.map(sanitize_ipc_error);
    Ok(probe)
}

/// Fetches daily trending feeds and hero selection for the Home view.
#[tauri::command]
pub async fn fetch_home_trending(
    state: State<'_, AppState>,
) -> Result<HomeTrendingResponse, String> {
    state
        .fetch_home_trending()
        .await
        .map_err(sanitize_ipc_error)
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
    validate_non_empty_bounded(&watch_region, "watch region", MAX_ID_LEN)?;
    validate_optional_bounded(today_ymd.as_deref(), "today_ymd", MAX_ID_LEN)?;
    validate_tmdb_page(page, "page")?;
    let today = today_ymd.unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    state
        .discover_catalog(&filters, page, &watch_region, &today)
        .await
        .map_err(sanitize_ipc_error)
}

/// Executes a tab-filtered TMDB multi-search query.
#[tauri::command]
pub async fn smart_search(
    state: State<'_, AppState>,
    query: String,
    page: u32,
    tab: SearchTab,
) -> Result<SmartSearchResponse, String> {
    validate_optional_bounded(Some(query.as_str()), "search query", MAX_QUERY_LEN)?;
    validate_tmdb_page(page, "page")?;
    state
        .smart_search(&query, page, tab)
        .await
        .map_err(sanitize_ipc_error)
}

/// Fetches media details and enriches Japanese animation entries with AniList seasons.
#[tauri::command]
pub async fn fetch_media_detail(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    id: u64,
) -> Result<Value, String> {
    validate_positive_id(id, "media ID")?;
    state
        .fetch_media_detail(media_kind, id, Utc::now().timestamp())
        .await
        .map_err(sanitize_ipc_error)
}

/// Fetches TMDB episode metadata for a TV season.
#[tauri::command]
pub async fn fetch_tv_season(
    state: State<'_, AppState>,
    tv_id: u64,
    season_number: u32,
) -> Result<Value, String> {
    validate_positive_id(tv_id, "TV ID")?;
    validate_tv_season_number(season_number)?;
    state
        .fetch_tv_season(tv_id, season_number)
        .await
        .map_err(sanitize_ipc_error)
}

/// Fetches a person's profile and combined filmography credits.
#[tauri::command]
pub async fn fetch_person_credits(
    state: State<'_, AppState>,
    person_id: u64,
) -> Result<Value, String> {
    validate_positive_id(person_id, "person ID")?;
    state
        .fetch_person_credits(person_id)
        .await
        .map_err(sanitize_ipc_error)
}

/// Lists installed Stremio addon manifests.
#[tauri::command]
pub async fn list_stremio_addons(state: State<'_, AppState>) -> Result<Vec<StremioAddon>, String> {
    run_blocking_result(&state, |s| s.list_stremio_addons()).await
}

/// Validates and installs a Stremio addon manifest URL.
#[tauri::command]
pub async fn add_stremio_addon(
    state: State<'_, AppState>,
    url: String,
) -> Result<Vec<StremioAddon>, String> {
    validate_non_empty_bounded(&url, "addon URL", MAX_URL_LEN)?;
    state
        .add_stremio_addon(&url)
        .await
        .map_err(sanitize_ipc_error)
}

/// Removes an installed Stremio addon by ID.
#[tauri::command]
pub async fn remove_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
) -> Result<Vec<StremioAddon>, String> {
    validate_non_empty_bounded(&addon_id, "addon ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.remove_stremio_addon(&addon_id)).await
}

/// Enables or disables an installed Stremio addon.
#[tauri::command]
pub async fn toggle_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
    enabled: bool,
) -> Result<Vec<StremioAddon>, String> {
    validate_non_empty_bounded(&addon_id, "addon ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.toggle_stremio_addon(&addon_id, enabled)).await
}

/// Pings an installed Stremio addon manifest endpoint.
#[tauri::command]
pub async fn ping_stremio_addon(
    state: State<'_, AppState>,
    addon_id: String,
) -> Result<AddonHealthResult, String> {
    validate_non_empty_bounded(&addon_id, "addon ID", MAX_ID_LEN)?;
    state
        .ping_stremio_addon(&addon_id)
        .await
        .map_err(sanitize_ipc_error)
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
    validate_non_empty_bounded(&imdb_id, "IMDb ID", MAX_QUERY_LEN)?;
    validate_stremio_stream_coordinates(season, episode)?;
    state
        .fetch_stremio_streams(media_kind, &imdb_id, season, episode)
        .await
        .map_err(sanitize_ipc_error)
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
    validate_skip_segment_request(
        tmdb_id,
        season,
        episode,
        mal_id,
        episode_length_secs,
        imdb_id.as_deref(),
    )?;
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
    validate_non_empty_bounded(&file_path, "file path", MAX_TEXT_LEN)?;
    state
        .register_local_media(&file_path)
        .await
        .map_err(sanitize_ipc_error)
}

/// Converts raw SRT, ASS, or VTT subtitle text into WebVTT.
#[tauri::command]
pub async fn convert_subtitle_text(
    state: State<'_, AppState>,
    raw: String,
) -> Result<String, String> {
    if subtitle_payload_exceeds_limit(&raw) {
        return Err(format!(
            "subtitle payload exceeds maximum of {MAX_SUBTITLE_RAW_BYTES} bytes"
        ));
    }
    run_blocking(&state, move |s| s.convert_subtitle_text(&raw)).await
}

fn subtitle_payload_exceeds_limit(raw: &str) -> bool {
    raw.len() > MAX_SUBTITLE_RAW_BYTES
}

/// Detects installed MPV and VLC binaries on the host machine.
#[tauri::command]
pub async fn detect_external_players(
    state: State<'_, AppState>,
) -> Result<Vec<ExternalPlayerInfo>, String> {
    run_blocking(&state, |s| s.detect_external_players()).await
}

/// Launches MPV or VLC with validated URL/file and optional resume time.
#[tauri::command]
pub async fn launch_external_player(
    state: State<'_, AppState>,
    kind: ExternalPlayerKind,
    target: String,
    start_secs: Option<f64>,
    title: Option<String>,
    referer: Option<String>,
) -> Result<(), String> {
    validate_non_empty_bounded(&target, "playback target", MAX_URL_LEN)?;
    if let Some(secs) = start_secs {
        validate_finite_non_negative(secs, "start_secs")?;
    }
    validate_optional_bounded(title.as_deref(), "title", MAX_TEXT_LEN)?;
    validate_optional_bounded(referer.as_deref(), "referer", MAX_URL_LEN)?;
    run_blocking_result(&state, move |s| {
        s.launch_external_player(
            kind,
            &target,
            start_secs,
            title.as_deref(),
            referer.as_deref(),
        )
    })
    .await
}

/// Reads saved playback position for resuming a movie or episode.
#[tauri::command]
pub async fn get_watch_progress(
    state: State<'_, AppState>,
    media_kind: MediaKind,
    tmdb_id: u64,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<Option<WatchProgress>, String> {
    validate_watch_progress_coordinates(tmdb_id, season, episode)?;
    run_blocking_result(&state, move |s| {
        s.get_watch_progress(media_kind, tmdb_id, season, episode)
    })
    .await
}

/// Saves playback position and metadata for a movie or episode.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn save_watch_progress(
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
    imdb_id: Option<String>,
    anilist_id: Option<u64>,
    is_anime: Option<bool>,
    total_episodes: Option<u32>,
) -> Result<WatchProgress, String> {
    validate_watch_progress_coordinates(tmdb_id, season, episode)?;
    validate_finite_non_negative(position_secs, "position_secs")?;
    validate_finite_non_negative(duration_secs, "duration_secs")?;
    validate_optional_bounded(title.as_deref(), "title", MAX_TEXT_LEN)?;
    validate_optional_bounded(poster_path.as_deref(), "poster_path", MAX_URL_LEN)?;
    validate_optional_bounded(backdrop_path.as_deref(), "backdrop_path", MAX_URL_LEN)?;
    validate_optional_bounded(episode_name.as_deref(), "episode_name", MAX_TEXT_LEN)?;
    validate_watch_progress_metadata(imdb_id.as_deref(), anilist_id, total_episodes)?;
    let sync_meta = WatchProgressSyncMeta {
        imdb_id,
        anilist_id,
        is_anime: is_anime.unwrap_or(false),
        total_episodes,
    };
    run_blocking_result(&state, move |s| {
        s.save_watch_progress_with_meta(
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
            sync_meta,
        )
    })
    .await
}

/// Lists all Continue Watching entries ordered most-recent first.
#[tauri::command]
pub async fn list_watch_progress(state: State<'_, AppState>) -> Result<Vec<WatchProgress>, String> {
    run_blocking_result(&state, |s| s.list_watch_progress()).await
}

/// Deletes a Continue Watching entry by key.
#[tauri::command]
pub async fn remove_watch_progress(
    state: State<'_, AppState>,
    key: String,
) -> Result<Vec<WatchProgress>, String> {
    validate_non_empty_bounded(&key, "watch progress key", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.remove_watch_progress(&key)).await
}

/// Clears all Continue Watching watch history entries.
#[tauri::command]
pub async fn clear_watch_progress(
    state: State<'_, AppState>,
) -> Result<Vec<WatchProgress>, String> {
    run_blocking_result(&state, |s| s.clear_watch_progress()).await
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
        .map_err(sanitize_ipc_error)
}

/// Checks whether FFmpeg is installed on PATH or in local app bin storage.
#[tauri::command]
pub async fn get_ffmpeg_status(state: State<'_, AppState>) -> Result<FfmpegStatus, String> {
    run_blocking(&state, |s| s.get_ffmpeg_status()).await
}

/// Ensures FFmpeg binary is available (downloading static build on Windows if missing).
#[tauri::command]
pub async fn ensure_ffmpeg(state: State<'_, AppState>) -> Result<FfmpegStatus, String> {
    state.ensure_ffmpeg().await.map_err(sanitize_ipc_error)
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
    validate_non_empty_bounded(&imdb_id, "IMDb ID", MAX_QUERY_LEN)?;
    validate_optional_imdb_id(Some(&imdb_id), "IMDb ID")?;
    validate_stremio_stream_coordinates(season, episode)?;
    Ok(state
        .search_online_subtitles(media_kind, &imdb_id, season, episode)
        .await)
}

/// Downloads and converts an online SRT/ASS/VTT subtitle URL into WebVTT.
#[tauri::command]
pub async fn fetch_subtitle_vtt(state: State<'_, AppState>, url: String) -> Result<String, String> {
    validate_non_empty_bounded(&url, "subtitle URL", MAX_URL_LEN)?;
    state
        .fetch_subtitle_vtt(&url)
        .await
        .map_err(sanitize_ipc_error)
}

/// Extracts an embedded text subtitle track from an active local or torrent stream token.
#[tauri::command]
pub async fn extract_embedded_subtitle(
    state: State<'_, AppState>,
    token: String,
    sub_idx: usize,
) -> Result<String, String> {
    validate_non_empty_bounded(&token, "stream token", MAX_ID_LEN)?;
    state
        .extract_embedded_subtitle(&token, sub_idx)
        .await
        .map_err(sanitize_ipc_error)
}

/// Resolves a magnet URI sequentially via librqbit and returns a loopback HTTP 206 URL.
#[tauri::command]
pub async fn start_magnet_stream(
    state: State<'_, AppState>,
    magnet_uri: String,
    file_idx: Option<usize>,
) -> Result<MagnetStreamInfo, String> {
    validate_non_empty_bounded(&magnet_uri, "magnet URI", MAX_MAGNET_LEN)?;
    state
        .start_magnet_stream(&magnet_uri, file_idx)
        .await
        .map_err(sanitize_ipc_error)
}

/// Returns live swarm stats for an active magnet playback session.
#[tauri::command]
pub async fn get_magnet_stream_status(
    state: State<'_, AppState>,
    token: String,
) -> Result<MagnetStreamStatus, String> {
    validate_non_empty_bounded(&token, "stream token", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.get_magnet_stream_status(&token)).await
}

/// Stops an active magnet playback session and removes temporary P2P files.
#[tauri::command]
pub async fn stop_magnet_stream(state: State<'_, AppState>, token: String) -> Result<(), String> {
    validate_non_empty_bounded(&token, "stream token", MAX_ID_LEN)?;
    state
        .stop_magnet_stream(&token)
        .await
        .map_err(sanitize_ipc_error)
}

/// Returns the offline download queue snapshot, disk usage metrics, and detected tools.
#[tauri::command]
pub async fn get_downloads_snapshot(
    state: State<'_, AppState>,
) -> Result<DownloadQueueSnapshot, String> {
    run_blocking_result(&state, |s| s.get_downloads_snapshot()).await
}

/// Queues a single HTTP or HLS download job.
#[tauri::command]
pub async fn enqueue_download(
    state: State<'_, AppState>,
    req: EnqueueDownloadRequest,
) -> Result<DownloadJob, String> {
    validate_download_request(&req)?;
    run_blocking_result(&state, move |s| s.enqueue_download(req)).await
}

/// Queues a batch of episode or movie download jobs.
#[tauri::command]
pub async fn enqueue_batch_downloads(
    state: State<'_, AppState>,
    reqs: Vec<EnqueueDownloadRequest>,
) -> Result<Vec<DownloadJob>, String> {
    if reqs.is_empty() {
        return Err("at least one download item is required".to_owned());
    }
    if reqs.len() > MAX_BATCH_DOWNLOADS {
        return Err(format!(
            "batch download count exceeds maximum of {MAX_BATCH_DOWNLOADS}"
        ));
    }
    for req in &reqs {
        validate_download_request(req)?;
    }
    run_blocking_result(&state, move |s| s.enqueue_batch_downloads(reqs)).await
}

/// Pauses an active or queued download job.
#[tauri::command]
pub async fn pause_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.pause_download(&id)).await
}

/// Resumes a paused or failed download job.
#[tauri::command]
pub async fn resume_download(
    state: State<'_, AppState>,
    id: String,
) -> Result<DownloadJob, String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.resume_download(&id)).await
}

/// Retries a failed or cancelled download job.
#[tauri::command]
pub async fn retry_download(state: State<'_, AppState>, id: String) -> Result<DownloadJob, String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.retry_download(&id)).await
}

/// Cancels a download job and deletes partial files.
#[tauri::command]
pub async fn cancel_download(
    state: State<'_, AppState>,
    id: String,
) -> Result<DownloadJob, String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.cancel_download(&id)).await
}

/// Removes a download job from history and optionally deletes its file.
#[tauri::command]
pub async fn remove_download(
    state: State<'_, AppState>,
    id: String,
    delete_file: bool,
) -> Result<(), String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.remove_download(&id, delete_file)).await
}

/// Clears completed and cancelled download jobs from the queue.
#[tauri::command]
pub async fn clear_completed_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    run_blocking_result(&state, |s| s.clear_completed_downloads()).await
}

/// Atomically pauses all queued and downloading jobs.
#[tauri::command]
pub async fn pause_all_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    run_blocking_result(&state, |s| s.pause_all_downloads()).await
}

/// Atomically resumes all paused download jobs.
#[tauri::command]
pub async fn resume_all_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    run_blocking_result(&state, |s| s.resume_all_downloads()).await
}

/// Atomically retries all failed download jobs.
#[tauri::command]
pub async fn retry_all_failed_downloads(state: State<'_, AppState>) -> Result<usize, String> {
    run_blocking_result(&state, |s| s.retry_all_failed_downloads()).await
}

/// Moves a queued download job to the top of the queue.
#[tauri::command]
pub async fn move_download_to_top(
    state: State<'_, AppState>,
    id: String,
) -> Result<DownloadJob, String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.move_download_to_top(&id)).await
}

/// Reveals a completed download file in the OS file manager.
#[tauri::command]
pub async fn open_download_folder(state: State<'_, AppState>, id: String) -> Result<(), String> {
    validate_non_empty_bounded(&id, "download ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.open_download_folder(&id)).await
}

/// Updates download directory, concurrency cap (1x-4x), and disk quota settings.
#[tauri::command]
pub async fn update_download_settings(
    state: State<'_, AppState>,
    settings: DownloadSettings,
) -> Result<DownloadSettings, String> {
    validate_optional_bounded(
        Some(settings.download_dir.as_str()),
        "download_dir",
        MAX_TEXT_LEN,
    )?;
    run_blocking_result(&state, move |s| s.update_download_settings(settings)).await
}

/// Confirms exiting the application when active downloads prompted a close guard.
#[tauri::command]
pub async fn confirm_app_exit(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    close_guard: State<'_, crate::CloseGuardState>,
    pause_downloads: bool,
) -> Result<(), String> {
    if pause_downloads {
        run_blocking_result(&state, |s| s.pause_all_downloads()).await?;
    }
    close_guard.allow_close();
    app.exit(0);
    Ok(())
}

/// Lists Library 2.0 entries optionally filtered by status.
#[tauri::command]
pub async fn list_library_entries(
    state: State<'_, AppState>,
    status: Option<LibraryStatus>,
) -> Result<Vec<LibraryEntry>, String> {
    run_blocking_result(&state, move |s| s.list_library_entries(status)).await
}

/// Retrieves a single Library 2.0 entry by ID.
#[tauri::command]
pub async fn get_library_entry(
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<LibraryEntry>, String> {
    validate_non_empty_bounded(&id, "library entry ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.get_library_entry(&id)).await
}

/// Creates or updates a Library 2.0 entry.
#[tauri::command]
pub async fn upsert_library_entry(
    state: State<'_, AppState>,
    req: UpsertLibraryEntryRequest,
) -> Result<LibraryEntry, String> {
    validate_upsert_library_entry_request(&req)?;
    run_blocking_result(&state, move |s| s.upsert_library_entry(req)).await
}

/// Deletes a Library 2.0 entry and removes collection links.
#[tauri::command]
pub async fn delete_library_entry(state: State<'_, AppState>, id: String) -> Result<(), String> {
    validate_non_empty_bounded(&id, "library entry ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.delete_library_entry(&id)).await
}

/// Lists all custom collections.
#[tauri::command]
pub async fn list_custom_collections(
    state: State<'_, AppState>,
) -> Result<Vec<CustomCollection>, String> {
    run_blocking_result(&state, |s| s.list_custom_collections()).await
}

/// Creates a new custom collection.
#[tauri::command]
pub async fn create_custom_collection(
    state: State<'_, AppState>,
    name: String,
    description: Option<String>,
) -> Result<CustomCollection, String> {
    validate_non_empty_bounded(&name, "collection name", MAX_ID_LEN)?;
    validate_optional_bounded(
        description.as_deref(),
        "collection description",
        MAX_TEXT_LEN,
    )?;
    run_blocking_result(&state, move |s| {
        s.create_custom_collection(&name, description.as_deref())
    })
    .await
}

/// Deletes a custom collection.
#[tauri::command]
pub async fn delete_custom_collection(
    state: State<'_, AppState>,
    collection_id: String,
) -> Result<(), String> {
    validate_non_empty_bounded(&collection_id, "collection ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| s.delete_custom_collection(&collection_id)).await
}

/// Adds a library entry to a custom collection.
#[tauri::command]
pub async fn add_entry_to_collection(
    state: State<'_, AppState>,
    collection_id: String,
    entry_id: String,
) -> Result<(), String> {
    validate_non_empty_bounded(&collection_id, "collection ID", MAX_ID_LEN)?;
    validate_non_empty_bounded(&entry_id, "entry ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| {
        s.add_entry_to_collection(&collection_id, &entry_id)
    })
    .await
}

/// Removes a library entry from a custom collection.
#[tauri::command]
pub async fn remove_entry_from_collection(
    state: State<'_, AppState>,
    collection_id: String,
    entry_id: String,
) -> Result<(), String> {
    validate_non_empty_bounded(&collection_id, "collection ID", MAX_ID_LEN)?;
    validate_non_empty_bounded(&entry_id, "entry ID", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| {
        s.remove_entry_from_collection(&collection_id, &entry_id)
    })
    .await
}

/// Computes Library 2.0 statistics.
#[tauri::command]
pub async fn get_library_stats(state: State<'_, AppState>) -> Result<LibraryStats, String> {
    run_blocking_result(&state, |s| s.get_library_stats()).await
}

/// Returns upcoming airings sorted chronologically.
#[tauri::command]
pub async fn get_airing_calendar(
    state: State<'_, AppState>,
    from_ymd: Option<String>,
    to_ymd: Option<String>,
) -> Result<Vec<AiringCalendarItem>, String> {
    validate_optional_bounded(from_ymd.as_deref(), "from_ymd", MAX_ID_LEN)?;
    validate_optional_bounded(to_ymd.as_deref(), "to_ymd", MAX_ID_LEN)?;
    run_blocking_result(&state, move |s| {
        s.get_airing_calendar(from_ymd.as_deref(), to_ymd.as_deref())
    })
    .await
}

/// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into Library 2.0.
#[tauri::command]
pub async fn import_library_file(
    state: State<'_, AppState>,
    format: ImportFormat,
    content: String,
) -> Result<ImportSummary, String> {
    validate_non_empty_bounded(&content, "import content", MAX_IMPORT_BYTES)?;
    run_blocking_result(&state, move |s| s.import_library_file(format, &content)).await
}

/// Returns connection status and last sync timestamps for cloud sync providers.
#[tauri::command]
pub async fn get_sync_statuses(
    state: State<'_, AppState>,
) -> Result<Vec<SyncProviderStatus>, String> {
    run_blocking_result(&state, |s| s.get_sync_statuses()).await
}

/// Starts a loopback OAuth 2.0 PKCE session and returns the browser authorize URL.
#[tauri::command]
pub async fn start_oauth_pkce(
    state: State<'_, AppState>,
    provider: SyncProvider,
    client_id: String,
    client_secret: Option<String>,
) -> Result<OAuthStartResult, String> {
    validate_non_empty_bounded(&client_id, "OAuth client ID", MAX_ID_LEN)?;
    validate_optional_bounded(
        client_secret.as_deref(),
        "OAuth client secret",
        MAX_TOKEN_LEN,
    )?;
    let client_secret = client_secret
        .as_deref()
        .map(str::trim)
        .filter(|secret| !secret.is_empty());
    state
        .start_oauth_pkce(provider, &client_id, client_secret)
        .await
        .map_err(sanitize_ipc_error)
}

/// Exchanges a manual OAuth authorization code using the pending PKCE verifier.
#[tauri::command]
pub async fn complete_oauth_code(
    state: State<'_, AppState>,
    provider: SyncProvider,
    code: String,
) -> Result<(), String> {
    validate_non_empty_bounded(&code, "OAuth authorization code", MAX_TOKEN_LEN)?;
    state
        .complete_oauth_code(provider, &code)
        .await
        .map_err(sanitize_ipc_error)
}

/// Synchronizes AniList or Trakt list entries into Library 2.0.
#[tauri::command]
pub async fn sync_cloud_provider(
    state: State<'_, AppState>,
    provider: SyncProvider,
    client_id: String,
) -> Result<SyncRunResult, String> {
    validate_optional_bounded(Some(&client_id), "OAuth client ID", MAX_ID_LEN)?;
    state
        .sync_cloud_provider(provider, &client_id)
        .await
        .map_err(sanitize_ipc_error)
}

/// Disconnects a cloud sync provider and deletes its stored OAuth token.
#[tauri::command]
pub async fn disconnect_cloud_provider(
    state: State<'_, AppState>,
    provider: SyncProvider,
) -> Result<(), String> {
    run_blocking_result(&state, move |s| s.disconnect_cloud_provider(provider)).await
}

/// Returns persisted watch completion threshold and per-provider auto-scrobble settings.
#[tauri::command]
pub async fn get_scrobble_settings(state: State<'_, AppState>) -> Result<ScrobbleSettings, String> {
    run_blocking_result(&state, |s| s.get_scrobble_settings()).await
}

/// Updates persisted watch completion threshold and per-provider auto-scrobble settings.
#[tauri::command]
pub async fn update_scrobble_settings(
    state: State<'_, AppState>,
    settings: ScrobbleSettings,
) -> Result<ScrobbleSettings, String> {
    run_blocking_result(&state, move |s| s.update_scrobble_settings(settings)).await
}

/// Flushes queued outbound scrobbles for one provider or all connected providers.
#[tauri::command]
pub async fn flush_scrobble_queue(
    state: State<'_, AppState>,
    provider: Option<SyncProvider>,
) -> Result<ScrobbleFlushResult, String> {
    state
        .flush_scrobble_queue(provider)
        .await
        .map_err(sanitize_ipc_error)
}

/// Returns current privacy filter settings and blocked request counter.
#[tauri::command]
pub async fn get_privacy_stats(state: State<'_, AppState>) -> Result<PrivacyBlockStats, String> {
    run_blocking_result(&state, |s| s.get_privacy_stats()).await
}

/// Persists updated privacy filter settings and custom blocklist domains.
#[tauri::command]
pub async fn set_privacy_settings(
    state: State<'_, AppState>,
    settings: PrivacyFilterSettings,
) -> Result<PrivacyBlockStats, String> {
    if settings.custom_blocked_domains.len() > MAX_BLOCKED_DOMAINS {
        return Err(format!(
            "custom blocked domains exceed maximum of {MAX_BLOCKED_DOMAINS}"
        ));
    }
    for domain in &settings.custom_blocked_domains {
        validate_optional_bounded(Some(domain.as_str()), "custom blocked domain", MAX_ID_LEN)?;
    }
    run_blocking_result(&state, move |s| s.set_privacy_settings(settings)).await
}

/// Resets the persistent ad/tracker blocked request counter.
#[tauri::command]
pub async fn reset_privacy_stats(state: State<'_, AppState>) -> Result<PrivacyBlockStats, String> {
    run_blocking_result(&state, |s| s.reset_privacy_stats()).await
}

/// Checks one URL against the privacy filter and records a block when matched.
#[tauri::command]
pub async fn check_privacy_url(state: State<'_, AppState>, url: String) -> Result<bool, String> {
    validate_non_empty_bounded(&url, "URL", MAX_URL_LEN)?;
    run_blocking_result(&state, move |s| s.check_privacy_url(&url)).await
}

/// Returns the live Discord Rich Presence connection state.
#[tauri::command]
pub async fn get_discord_rpc_status(
    state: State<'_, AppState>,
) -> Result<DiscordRpcStatus, String> {
    run_blocking(&state, |s| s.get_discord_rpc_status()).await
}

/// Persists and applies Discord Rich Presence settings.
#[tauri::command]
pub async fn set_discord_rpc_settings(
    state: State<'_, AppState>,
    settings: DiscordRpcSettings,
) -> Result<DiscordRpcStatus, String> {
    validate_optional_bounded(
        Some(settings.client_id.as_str()),
        "Discord client ID",
        MAX_ID_LEN,
    )?;
    run_blocking_result(&state, move |s| s.set_discord_rpc_settings(settings)).await
}

/// Updates Discord Rich Presence with active playback metadata.
#[tauri::command]
pub async fn update_discord_activity(
    state: State<'_, AppState>,
    activity: DiscordActivity,
) -> Result<DiscordRpcStatus, String> {
    validate_non_empty_bounded(&activity.details, "Discord activity details", MAX_QUERY_LEN)?;
    validate_optional_bounded(
        activity.state.as_deref(),
        "Discord activity state",
        MAX_QUERY_LEN,
    )?;
    validate_optional_bounded(
        activity.large_text.as_deref(),
        "Discord large_text",
        MAX_QUERY_LEN,
    )?;
    validate_optional_bounded(
        activity.large_image.as_deref(),
        "Discord large_image",
        MAX_URL_LEN,
    )?;
    validate_optional_bounded(
        activity.small_image.as_deref(),
        "Discord small_image",
        MAX_URL_LEN,
    )?;
    validate_optional_bounded(
        activity.small_text.as_deref(),
        "Discord small_text",
        MAX_QUERY_LEN,
    )?;
    run_blocking(&state, move |s| s.update_discord_activity(activity)).await
}

/// Clears active Discord Rich Presence status.
#[tauri::command]
pub async fn clear_discord_activity(
    state: State<'_, AppState>,
) -> Result<DiscordRpcStatus, String> {
    run_blocking(&state, |s| s.clear_discord_activity()).await
}

/// Exports settings, Library 2.0, and download settings into a checksummed JSON backup.
#[tauri::command]
pub async fn export_app_backup(state: State<'_, AppState>) -> Result<AppBackupExport, String> {
    state.export_app_backup().await.map_err(sanitize_ipc_error)
}

/// Validates and summarizes a backup JSON payload without mutating any database.
#[tauri::command]
pub async fn preview_app_backup(
    state: State<'_, AppState>,
    backup_json: String,
) -> Result<AppBackupPreview, String> {
    validate_backup_json(&backup_json)?;
    state
        .preview_app_backup(&backup_json)
        .await
        .map_err(sanitize_ipc_error)
}

/// Restores settings, Library 2.0, and download settings from a validated backup JSON payload.
#[tauri::command]
pub async fn restore_app_backup(
    state: State<'_, AppState>,
    backup_json: String,
    replace_existing: bool,
) -> Result<AppBackupRestoreResult, String> {
    validate_backup_json(&backup_json)?;
    state
        .restore_app_backup(&backup_json, replace_existing)
        .await
        .map_err(sanitize_ipc_error)
}

/// Lists local `.json` backup files stored in the application backups directory.
#[tauri::command]
pub async fn list_local_backups(
    state: State<'_, AppState>,
) -> Result<Vec<LocalBackupEntry>, String> {
    state.list_local_backups().await.map_err(sanitize_ipc_error)
}

/// Restores a local backup `.json` file from the application backups directory.
#[tauri::command]
pub async fn restore_local_backup(
    state: State<'_, AppState>,
    file_name: String,
    replace_existing: bool,
) -> Result<AppBackupRestoreResult, String> {
    validate_backup_filename(&file_name)?;
    state
        .restore_local_backup(&file_name, replace_existing)
        .await
        .map_err(sanitize_ipc_error)
}

/// Validates and summarizes a local backup file from the application backups directory.
#[tauri::command]
pub async fn preview_local_backup(
    state: State<'_, AppState>,
    file_name: String,
) -> Result<AppBackupPreview, String> {
    validate_backup_filename(&file_name)?;
    state
        .preview_local_backup(&file_name)
        .await
        .map_err(sanitize_ipc_error)
}

/// Deletes a local backup file from the application backups directory.
#[tauri::command]
pub async fn delete_local_backup(
    state: State<'_, AppState>,
    file_name: String,
) -> Result<(), String> {
    validate_backup_filename(&file_name)?;
    state
        .delete_local_backup(&file_name)
        .await
        .map_err(sanitize_ipc_error)
}

/// Returns persisted automatic local backup schedule settings.
#[tauri::command]
pub async fn get_auto_backup_settings(
    state: State<'_, AppState>,
) -> Result<AutoBackupSettings, String> {
    state
        .get_auto_backup_settings()
        .await
        .map_err(sanitize_ipc_error)
}

/// Validates and persists automatic local backup schedule settings.
#[tauri::command]
pub async fn set_auto_backup_settings(
    state: State<'_, AppState>,
    settings: AutoBackupSettings,
) -> Result<AutoBackupSettings, String> {
    state
        .set_auto_backup_settings(settings)
        .await
        .map_err(sanitize_ipc_error)
}

/// Exports redacted diagnostic logs from the application logs directory.
#[tauri::command]
pub async fn export_diagnostic_logs(
    state: State<'_, AppState>,
) -> Result<DiagnosticLogExport, String> {
    state
        .export_diagnostic_logs()
        .await
        .map_err(sanitize_ipc_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_non_empty_bounded_enforces_null_empty_and_len() {
        assert!(validate_non_empty_bounded("ok", "field", 10).is_ok());
        assert!(validate_non_empty_bounded("", "field", 10).is_err());
        assert!(validate_non_empty_bounded("   ", "field", 10).is_err());
        assert!(validate_non_empty_bounded("a\0b", "field", 10).is_err());
        assert!(validate_non_empty_bounded("0123456789a", "field", 10).is_err());
    }

    #[test]
    fn validate_optional_bounded_and_numbers() {
        assert!(validate_optional_bounded(None, "opt", 4).is_ok());
        assert!(validate_optional_bounded(Some(""), "opt", 4).is_ok());
        assert!(validate_optional_bounded(Some("a\0"), "opt", 4).is_err());
        assert!(validate_optional_bounded(Some("12345"), "opt", 4).is_err());

        assert!(validate_finite_non_negative(0.0, "pos").is_ok());
        assert!(validate_finite_non_negative(12.5, "pos").is_ok());
        assert!(validate_finite_non_negative(-0.1, "pos").is_err());
        assert!(validate_finite_non_negative(f64::NAN, "pos").is_err());
        assert!(validate_finite_non_negative(f64::INFINITY, "pos").is_err());
    }

    #[test]
    fn validate_numeric_ipc_bounds() {
        assert!(validate_positive_id(1, "id").is_ok());
        assert!(validate_positive_id(0, "id").is_err());

        assert!(validate_tmdb_page(1, "page").is_ok());
        assert!(validate_tmdb_page(MAX_TMDB_PAGE, "page").is_ok());
        assert!(validate_tmdb_page(0, "page").is_err());
        assert!(validate_tmdb_page(MAX_TMDB_PAGE + 1, "page").is_err());

        assert!(validate_tv_season_number(0).is_ok());
        assert!(validate_tv_season_number(MAX_TV_SEASON_NUMBER).is_ok());
        assert!(validate_tv_season_number(MAX_TV_SEASON_NUMBER + 1).is_err());

        assert!(validate_tv_episode_number(0).is_ok());
        assert!(validate_tv_episode_number(MAX_TV_EPISODE_NUMBER).is_ok());
        assert!(validate_tv_episode_number(MAX_TV_EPISODE_NUMBER + 1).is_err());
    }

    #[test]
    fn validate_watch_progress_and_stremio_coordinates_reject_invalid_inputs() {
        assert!(validate_watch_progress_coordinates(1, None, None).is_ok());
        assert!(validate_watch_progress_coordinates(
            1,
            Some(MAX_TV_SEASON_NUMBER),
            Some(MAX_TV_EPISODE_NUMBER)
        )
        .is_ok());

        assert!(validate_watch_progress_coordinates(0, None, None).is_err());
        assert!(validate_watch_progress_coordinates(0, Some(1), Some(1)).is_err());
        assert!(
            validate_watch_progress_coordinates(1, Some(MAX_TV_SEASON_NUMBER + 1), None).is_err()
        );
        assert!(validate_watch_progress_coordinates(1, Some(u32::MAX), Some(1)).is_err());
        assert!(
            validate_watch_progress_coordinates(1, Some(1), Some(MAX_TV_EPISODE_NUMBER + 1))
                .is_err()
        );
        assert!(validate_watch_progress_coordinates(1, None, Some(u32::MAX)).is_err());

        assert!(validate_stremio_stream_coordinates(None, None).is_ok());
        assert!(validate_stremio_stream_coordinates(
            Some(MAX_TV_SEASON_NUMBER),
            Some(MAX_TV_EPISODE_NUMBER)
        )
        .is_ok());
        assert!(validate_stremio_stream_coordinates(Some(MAX_TV_SEASON_NUMBER + 1), None).is_err());
        assert!(validate_stremio_stream_coordinates(Some(u32::MAX), Some(1)).is_err());
        assert!(
            validate_stremio_stream_coordinates(Some(1), Some(MAX_TV_EPISODE_NUMBER + 1)).is_err()
        );
        assert!(validate_stremio_stream_coordinates(None, Some(u32::MAX)).is_err());
    }

    #[test]
    fn validate_skip_segment_request_rejects_invalid_coordinates() {
        assert!(validate_skip_segment_request(1, 1, 1, Some(1), Some(1440), Some("tt123")).is_ok());
        assert!(validate_skip_segment_request(1, 0, 0, None, None, None).is_ok());

        assert!(validate_skip_segment_request(0, 1, 1, None, None, None).is_err());
        assert!(
            validate_skip_segment_request(1, MAX_TV_SEASON_NUMBER + 1, 1, None, None, None)
                .is_err()
        );
        assert!(
            validate_skip_segment_request(1, 1, MAX_TV_EPISODE_NUMBER + 1, None, None, None)
                .is_err()
        );
        assert!(validate_skip_segment_request(1, 1, 1, Some(0), None, None).is_err());
        assert!(validate_skip_segment_request(
            1,
            1,
            1,
            None,
            Some(MAX_EPISODE_LENGTH_SECS + 1),
            None
        )
        .is_err());
        assert!(validate_skip_segment_request(1, 1, 1, None, None, Some("bad")).is_err());
        assert!(validate_skip_segment_request(1, 1, 1, None, None, Some("tt")).is_err());
        assert!(validate_skip_segment_request(1, 1, 1, None, None, Some("tt12ab")).is_err());
        let oversized = format!("tt{}", "1".repeat(MAX_ID_LEN));
        assert!(validate_skip_segment_request(1, 1, 1, None, None, Some(&oversized)).is_err());
    }

    #[test]
    fn validate_watch_progress_metadata_rejects_invalid_identifiers_and_totals() {
        assert!(validate_watch_progress_metadata(None, None, None).is_ok());
        assert!(validate_watch_progress_metadata(
            Some("tt0903747"),
            Some(1),
            Some(MAX_TV_EPISODE_NUMBER)
        )
        .is_ok());
        assert!(validate_watch_progress_metadata(Some("not-an-imdb-id"), None, None).is_err());
        assert!(validate_watch_progress_metadata(Some("tt"), None, None).is_err());
        assert!(validate_watch_progress_metadata(Some("tt12ab"), None, None).is_err());
        assert!(validate_watch_progress_metadata(None, Some(0), None).is_err());
        assert!(
            validate_watch_progress_metadata(None, None, Some(MAX_TV_EPISODE_NUMBER + 1)).is_err()
        );
    }

    #[tokio::test]
    async fn skip_and_subtitle_commands_reject_invalid_inputs_before_dispatch() {
        use std::sync::Arc;
        use tauri::Manager;

        let state = AppState::new(
            streambert_core::storage::Storage::open_in_memory().unwrap(),
            Arc::new(streambert_core::secrets::MemorySecretStore::new()),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .unwrap();
        let app = tauri::test::mock_builder()
            .manage(state)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<AppState>();

        for (tmdb_id, season, episode, mal_id, length, imdb_id) in [
            (0u64, 1u32, 1u32, None, None, None),
            (1, MAX_TV_SEASON_NUMBER + 1, 1, None, None, None),
            (1, 1, MAX_TV_EPISODE_NUMBER + 1, None, None, None),
            (1, 1, 1, Some(0), None, None),
            (1, 1, 1, None, Some(u32::MAX), None),
            (1, 1, 1, None, None, Some("not-an-imdb".to_owned())),
            (1, 1, 1, None, None, Some("x".repeat(MAX_ID_LEN + 10))),
        ] {
            let err = fetch_skip_segments(
                state.clone(),
                tmdb_id,
                season,
                episode,
                mal_id,
                length,
                imdb_id,
                None,
            )
            .await
            .expect_err("invalid skip coordinates must be rejected");
            assert!(!err.is_empty());
        }

        let err = search_online_subtitles(
            state.clone(),
            MediaKind::Tv,
            "tt0903747".to_owned(),
            Some(MAX_TV_SEASON_NUMBER + 1),
            Some(1),
        )
        .await
        .expect_err("invalid subtitle season must be rejected");
        assert!(err.contains("season_number"));

        let err = search_online_subtitles(
            state.clone(),
            MediaKind::Tv,
            "tt0903747".to_owned(),
            Some(1),
            Some(MAX_TV_EPISODE_NUMBER + 1),
        )
        .await
        .expect_err("invalid subtitle episode must be rejected");
        assert!(err.contains("episode_number"));

        let err =
            search_online_subtitles(state, MediaKind::Movie, "bad-imdb".to_owned(), None, None)
                .await
                .expect_err("invalid subtitle IMDb ID must be rejected");
        assert!(err.contains("IMDb ID"));
    }

    #[tokio::test]
    async fn upsert_library_entry_rejects_unbounded_fields_before_dispatch() {
        use std::sync::Arc;
        use tauri::Manager;

        let state = AppState::new(
            streambert_core::storage::Storage::open_in_memory().unwrap(),
            Arc::new(streambert_core::secrets::MemorySecretStore::new()),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .unwrap();
        let app = tauri::test::mock_builder()
            .manage(state)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<AppState>();

        let base = UpsertLibraryEntryRequest {
            id: None,
            media_kind: MediaKind::Movie,
            tmdb_id: Some(1),
            external_id: None,
            title: "Bounded Entry".to_owned(),
            poster_path: None,
            backdrop_path: None,
            status: LibraryStatus::PlanToWatch,
            rating: None,
            episodes_watched: 0,
            total_episodes: None,
            runtime_mins: None,
            genres: vec!["Action".to_owned()],
            next_air_date: None,
            notes: None,
            source: None,
        };

        let mut too_many_genres = base.clone();
        too_many_genres.genres = vec!["Action".to_owned(); MAX_LIBRARY_GENRES + 1];
        assert!(
            upsert_library_entry(state.clone(), too_many_genres)
                .await
                .is_err(),
            "genre count above {MAX_LIBRARY_GENRES} must be rejected"
        );

        let mut oversized_genre = base.clone();
        oversized_genre.genres = vec!["g".repeat(MAX_ID_LEN + 1)];
        assert!(
            upsert_library_entry(state.clone(), oversized_genre)
                .await
                .is_err(),
            "oversized genre must be rejected"
        );

        let mut oversized_next_air_date = base.clone();
        oversized_next_air_date.next_air_date = Some("d".repeat(MAX_ID_LEN + 1));
        assert!(
            upsert_library_entry(state.clone(), oversized_next_air_date)
                .await
                .is_err(),
            "oversized next_air_date must be rejected"
        );

        let mut oversized_source = base.clone();
        oversized_source.source = Some("s".repeat(MAX_ID_LEN + 1));
        assert!(
            upsert_library_entry(state.clone(), oversized_source)
                .await
                .is_err(),
            "oversized source must be rejected"
        );

        upsert_library_entry(state.clone(), base)
            .await
            .expect("bounded library entry must still be accepted");
    }

    #[tokio::test]
    async fn save_watch_progress_rejects_invalid_metadata_before_dispatch() {
        use std::sync::Arc;
        use tauri::Manager;

        let state = AppState::new(
            streambert_core::storage::Storage::open_in_memory().unwrap(),
            Arc::new(streambert_core::secrets::MemorySecretStore::new()),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        )
        .unwrap();
        let app = tauri::test::mock_builder()
            .manage(state)
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<AppState>();

        let cases = [
            (
                "malformed imdb_id",
                Some("not-an-imdb-id".to_owned()),
                None,
                None,
            ),
            ("zero anilist_id", None, Some(0), None),
            ("huge total_episodes", None, None, Some(u32::MAX)),
        ];
        for (label, imdb_id, anilist_id, total_episodes) in cases {
            let err = save_watch_progress(
                state.clone(),
                MediaKind::Tv,
                1,
                Some(1),
                Some(1),
                10.0,
                100.0,
                Some("Title".to_owned()),
                None,
                None,
                Some("Episode".to_owned()),
                imdb_id,
                anilist_id,
                Some(false),
                total_episodes,
            )
            .await
            .expect_err("invalid watch progress metadata must be rejected");
            assert!(!err.is_empty(), "{label}: error must have a message");
        }
    }

    #[test]
    fn validate_download_request_rejects_oversized_and_nulls() {
        let valid = EnqueueDownloadRequest {
            title: "Movie".to_owned(),
            url: "https://cdn.example.invalid/movie.mp4".to_owned(),
            referer: None,
            filename: None,
            media_kind: None,
            tmdb_id: None,
            season: None,
            episode: None,
            file_idx: None,
            poster_path: None,
        };
        assert!(validate_download_request(&valid).is_ok());

        let mut bad = valid.clone();
        bad.title = "   ".to_owned();
        assert!(validate_download_request(&bad).is_err());

        let mut null_url = valid;
        null_url.url = "https://cdn.example.invalid/\0movie.mp4".to_owned();
        assert!(validate_download_request(&null_url).is_err());
    }

    #[test]
    fn validate_backup_json_and_filename_reject_invalid_inputs() {
        assert!(validate_backup_json("{\"version\":2}").is_ok());
        assert!(validate_backup_json("").is_err());
        assert!(validate_backup_json("   ").is_err());
        assert!(validate_backup_json("{\"a\":\"\0\"}").is_err());
        assert!(validate_backup_json(&"a".repeat(MAX_IMPORT_BYTES + 1)).is_err());

        assert!(validate_backup_filename("streambert-full-backup-2026.json").is_ok());
        assert!(validate_backup_filename("").is_err());
        assert!(validate_backup_filename(".json").is_err());
        assert!(validate_backup_filename(".hidden.json").is_err());
        assert!(validate_backup_filename("../secret.json").is_err());
        assert!(validate_backup_filename("dir/backup.json").is_err());
        assert!(validate_backup_filename("dir\\backup.json").is_err());
        assert!(validate_backup_filename("C:backup.json").is_err());
        assert!(validate_backup_filename("backup\0.json").is_err());
        assert!(validate_backup_filename("backup.txt").is_err());
        assert!(validate_backup_filename(&format!("{}.json", "a".repeat(MAX_ID_LEN))).is_err());
    }

    #[test]
    fn sanitize_ipc_error_redacts_secrets_collapses_controls_and_truncates() {
        let msg = "HTTP 401:\n\tAuthorization: Bearer secret-jwt-123\r\n{\"access_token\":\"tok_abc\",\"client_secret\":\"sec_xyz\",token=raw_999}";
        let clean = sanitize_ipc_error(msg);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\t'));
        assert!(!clean.contains("secret-jwt-123"));
        assert!(!clean.contains("tok_abc"));
        assert!(!clean.contains("sec_xyz"));
        assert!(!clean.contains("raw_999"));
        assert!(clean.contains("[REDACTED]"));

        let long = "x".repeat(crate::logging::MAX_IPC_ERROR_CHARS + 100);
        let truncated = sanitize_ipc_error(long);
        assert_eq!(
            truncated.chars().count(),
            crate::logging::MAX_IPC_ERROR_CHARS
        );
        assert!(truncated.ends_with("..."));
    }

    #[test]
    fn sanitize_ipc_error_fully_redacts_authorization_schemes_and_proxy_authorization() {
        let basic = sanitize_ipc_error("HTTP 401\nAuthorization: Basic dXNlcjpwYXNz\nstatus=401");
        assert_eq!(basic, "HTTP 401 Authorization: [REDACTED] status=401");

        let bearer =
            sanitize_ipc_error("HTTP 401\nAuthorization: Bearer jwt-secret-token\nstatus=401");
        assert_eq!(bearer, "HTTP 401 Authorization: [REDACTED] status=401");

        let digest = sanitize_ipc_error(
            "Proxy-Authorization: Digest username=\"Mufasa\", \
             response=\"digest-secret\"",
        );
        assert_eq!(digest, "Proxy-Authorization: [REDACTED]");

        let proxy_basic = sanitize_ipc_error("Proxy-Authorization: Basic cHJveHk6c2VjcmV0");
        assert_eq!(proxy_basic, "Proxy-Authorization: [REDACTED]");
    }

    #[test]
    fn subtitle_payload_limit_rejects_oversized_inputs() {
        assert!(!subtitle_payload_exceeds_limit("WEBVTT\n\n"));
        assert!(subtitle_payload_exceeds_limit(
            &"a".repeat(MAX_SUBTITLE_RAW_BYTES + 1)
        ));
    }
}
