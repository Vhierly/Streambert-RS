use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use streambert_core::catalog::anilist::{
    build_anilist_seasons, AniListClient, DEFAULT_ANILIST_URL,
};
use streambert_core::catalog::tmdb::{TmdbClient, DEFAULT_TMDB_BASE};
use streambert_core::discover::{
    build_discover_path, filter_search_results, is_anime_content, ExploreFilters, MediaKind,
    SearchResultItem, SearchTab,
};
use streambert_core::discord_rpc::{
    DiscordActivity, DiscordRpcManager, DiscordRpcSettings, DiscordRpcStatus,
    DEFAULT_DISCORD_APP_ICON_URL,
};
use streambert_core::doh::resolver::{
    build_http_client, probe_doh_connection, DohProbeResult, DEFAULT_PROBE_URL,
};
use streambert_core::doh::DohSettings;
use streambert_core::error::{CoreError, Result};
use streambert_core::privacy::{
    check_and_record_url, load_privacy_stats, reset_privacy_stats, FilterDecision,
    PrivacyBlockStats, PrivacyFilterSettings,
};
use streambert_core::secrets::{
    FallbackSecretStore, FileSecretStore, KeyringSecretStore, SecretStore, SecretString,
    TMDB_TOKEN_KEY,
};
use streambert_core::storage::Storage;
use streambert_downloads::{
    DownloadError, DownloadJob, DownloadManager, DownloadQueueSnapshot, DownloadSettings,
    DownloadStore, EnqueueDownloadRequest,
};
use streambert_library::{
    build_airing_calendar, compute_library_stats, disconnect_provider,
    exchange_authorization_code, get_sync_statuses as read_sync_statuses, import_into_store,
    start_loopback_oauth, sync_provider as run_cloud_sync, AiringCalendarItem, CustomCollection,
    ImportFormat, ImportSummary, LibraryEntry, LibraryError, LibraryStats, LibraryStatus,
    LibraryStore, OAuthEndpoints, OAuthStartResult, PendingOAuthSession, SyncProvider,
    SyncProviderStatus, SyncRunResult, UpsertLibraryEntryRequest,
};
use streambert_media::error::MediaError;
use streambert_media::external::{
    detect_external_players as detect_host_players,
    launch_external_player as spawn_external_player, ExternalPlayerInfo, ExternalPlayerKind,
};
use streambert_media::ffmpeg::{
    ensure_ffmpeg as download_or_resolve_ffmpeg, extract_embedded_subtitle_vtt,
    filename_suggests_audio_remux, probe_media, resolve_ffmpeg_path, FfmpegStatus,
};
use streambert_media::progress::{
    clear_watch_progress as wipe_watch_progress, get_watch_progress as read_watch_progress,
    list_watch_progress as read_all_watch_progress, progress_key,
    remove_watch_progress as delete_watch_progress, save_watch_progress as write_watch_progress,
    WatchProgress,
};
use streambert_media::server::{LocalMediaServer, RegisteredMedia};
use streambert_media::skip::{SkipClient, SkipSegment};
use streambert_media::stremio::{
    load_addons, remove_addon, toggle_addon, upsert_addon, AddonHealthResult, ResolvedStream,
    StremioAddon, StremioClient,
};
use streambert_media::subtitles::{srt_to_vtt, OnlineSubtitleItem, SubtitleSearchClient};
use streambert_media::torrent::{MagnetStreamInfo, MagnetStreamStatus, MagnetStreamer};
use tokio::sync::OnceCell;

const TMDB_LANGUAGE_KEY: &str = "tmdb_language";
const DEFAULT_TMDB_LANGUAGE: &str = "en-US";
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);

/// Bootstrap configuration and capability flags returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapStatus {
    pub has_tmdb_token: bool,
    pub tmdb_language: String,
    pub doh: DohSettings,
    pub app_version: String,
}

/// Result returned after applying DNS-over-HTTPS settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DohApplyResult {
    pub ok: bool,
    pub active_server: Option<String>,
    pub settings: DohSettings,
}

/// Serializable diagnostic probe result for DoH connectivity checks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DohProbeDto {
    pub ok: bool,
    pub latency_ms: u64,
    pub active_server: Option<String>,
    pub error: Option<String>,
}

impl From<DohProbeResult> for DohProbeDto {
    fn from(value: DohProbeResult) -> Self {
        Self {
            ok: value.ok,
            latency_ms: value.latency_ms,
            active_server: value.active_server,
            error: value.error,
        }
    }
}

/// Paginated response returned by TMDB discover queries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoverResponse {
    pub media_kind: MediaKind,
    pub page: u32,
    pub total_pages: u32,
    pub results: Vec<Value>,
}

/// Aggregated trending catalog rows and hero selection for the Home view.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeTrendingResponse {
    pub hero: Option<Value>,
    pub trending_all: Vec<Value>,
    pub trending_movies: Vec<Value>,
    pub trending_tv: Vec<Value>,
}

/// Newly aired TV/anime episode detected for a tracked show in Library or Continue Watching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewEpisodeAlert {
    pub tmdb_id: u64,
    pub title: String,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub season_number: u32,
    pub episode_number: u32,
    pub episode_name: String,
    pub air_date: String,
    pub next_air_date: Option<String>,
}

const NEW_EPISODES_CACHE_TTL_SECS: i64 = 900;
/// Filtered multi-search response returned by Smart Search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSearchResponse {
    pub page: u32,
    pub total_pages: u32,
    pub results: Vec<Value>,
}

/// Window-independent application state backing Tauri IPC commands.
pub struct AppState {
    storage: Storage,
    secrets: Arc<dyn SecretStore>,
    http: RwLock<reqwest::Client>,
    tmdb: RwLock<Option<Arc<TmdbClient>>>,
    anilist: RwLock<AniListClient>,
    stremio: RwLock<StremioClient>,
    skip: RwLock<SkipClient>,
    subtitles: RwLock<SubtitleSearchClient>,
    media_server: OnceCell<Arc<LocalMediaServer>>,
    magnet_streamer: Arc<MagnetStreamer>,
    downloads: Arc<DownloadManager>,
    library: Arc<LibraryStore>,
    discord_rpc: Arc<DiscordRpcManager>,
    oauth_sessions: Arc<Mutex<HashMap<SyncProvider, PendingOAuthSession>>>,
    new_episodes_cache: RwLock<Option<(i64, Vec<NewEpisodeAlert>)>>,
    data_dir: PathBuf,
    tmdb_base_url: String,
    anilist_url: String,
    probe_url: String,
}

impl fmt::Debug for AppState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has_tmdb_client = self
            .tmdb
            .read()
            .map(|guard| guard.is_some())
            .unwrap_or(false);
        f.debug_struct("AppState")
            .field("tmdb_base_url", &self.tmdb_base_url)
            .field("anilist_url", &self.anilist_url)
            .field("probe_url", &self.probe_url)
            .field("has_tmdb_client", &has_tmdb_client)
            .finish_non_exhaustive()
    }
}

impl AppState {
    /// Creates an [`AppState`] with explicit storage, secret store, and upstream endpoints.
    pub fn new(
        storage: Storage,
        secrets: Arc<dyn SecretStore>,
        tmdb_base_url: impl Into<String>,
        anilist_url: impl Into<String>,
        probe_url: impl Into<String>,
    ) -> Result<Self> {
        let download_store =
            DownloadStore::open_in_memory().map_err(|e| CoreError::Storage(e.to_string()))?;
        let library_store =
            LibraryStore::open_in_memory().map_err(|e| CoreError::Storage(e.to_string()))?;
        Self::init_with_data_dir(
            storage,
            secrets,
            tmdb_base_url,
            anilist_url,
            probe_url,
            download_store,
            library_store,
            std::env::temp_dir().join("streambert-rs-app"),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn init_with_data_dir(
        storage: Storage,
        secrets: Arc<dyn SecretStore>,
        tmdb_base_url: impl Into<String>,
        anilist_url: impl Into<String>,
        probe_url: impl Into<String>,
        download_store: DownloadStore,
        library_store: LibraryStore,
        data_dir: PathBuf,
    ) -> Result<Self> {
        let tmdb_base_url = tmdb_base_url.into();
        let anilist_url = anilist_url.into();
        let probe_url = probe_url.into();

        let doh = DohSettings::load(&storage)?;
        let language = read_tmdb_language(&storage)?;
        let http = build_http_client(&doh, HTTP_TIMEOUT)?;
        let tmdb_client = match secrets.get(TMDB_TOKEN_KEY) {
            Ok(Some(token)) if !token.expose().trim().is_empty() => Some(Arc::new(
                TmdbClient::new(http.clone(), tmdb_base_url.clone(), token, language),
            )),
            Ok(_) | Err(_) => None,
        };
        let anilist_client = AniListClient::new(http.clone(), anilist_url.clone());
        let stremio_client = StremioClient::new(http.clone());
        let skip_client = SkipClient::new(http.clone());
        let subtitle_client = SubtitleSearchClient::new(http.clone());
        let downloads = DownloadManager::new(download_store, http.clone(), data_dir.clone())
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let discord_settings = DiscordRpcSettings::load(&storage)?;
        let discord_rpc = Arc::new(DiscordRpcManager::new(discord_settings));

        Ok(Self {
            storage,
            secrets,
            http: RwLock::new(http),
            tmdb: RwLock::new(tmdb_client),
            anilist: RwLock::new(anilist_client),
            stremio: RwLock::new(stremio_client),
            skip: RwLock::new(skip_client),
            subtitles: RwLock::new(subtitle_client),
            media_server: OnceCell::new(),
            magnet_streamer: Arc::new(MagnetStreamer::new()),
            downloads,
            library: Arc::new(library_store),
            discord_rpc,
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            new_episodes_cache: RwLock::new(None),
            data_dir,
            tmdb_base_url,
            anilist_url,
            probe_url,
        })
    }

    /// Initializes [`AppState`] inside the OS app data directory using SQLite and keyring storage.
    pub fn for_app_data_dir(dir: &Path) -> Result<Self> {
        let storage = Storage::open(dir.join("streambert.db"))?;
        let download_store = DownloadStore::open(dir.join("downloads.db"))
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let library_store = LibraryStore::open(dir.join("library.db"))
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let secrets: Arc<dyn SecretStore> = Arc::new(FallbackSecretStore::new(
            KeyringSecretStore::default(),
            FileSecretStore::new(dir.join(".secrets.json")),
        ));
        Self::init_with_data_dir(
            storage,
            secrets,
            DEFAULT_TMDB_BASE,
            DEFAULT_ANILIST_URL,
            DEFAULT_PROBE_URL,
            download_store,
            library_store,
            dir.to_path_buf(),
        )
    }

    /// Returns bootstrap metadata without exposing any stored credentials.
    pub fn bootstrap(&self) -> Result<BootstrapStatus> {
        let has_tmdb_token = self
            .tmdb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        let tmdb_language = read_tmdb_language(&self.storage)?;
        let doh = DohSettings::load(&self.storage)?;
        Ok(BootstrapStatus {
            has_tmdb_token,
            tmdb_language,
            doh,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }

    /// Validates, stores, and activates the TMDB read access token.
    pub fn set_tmdb_token(&self, token: &str) -> Result<BootstrapStatus> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidConfig(
                "TMDB token cannot be empty".to_owned(),
            ));
        }

        self.secrets.set(TMDB_TOKEN_KEY, trimmed)?;
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let language = read_tmdb_language(&self.storage)?;
        let client = Arc::new(TmdbClient::new(
            http,
            self.tmdb_base_url.clone(),
            SecretString::from(trimmed),
            language,
        ));
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = Some(client);

        self.bootstrap()
    }

    /// Deletes the stored TMDB token and clears the cached [`TmdbClient`].
    pub fn clear_tmdb_token(&self) -> Result<BootstrapStatus> {
        self.secrets.delete(TMDB_TOKEN_KEY)?;
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.bootstrap()
    }

    /// Persists the preferred TMDB language and updates the active client if present.
    pub fn set_tmdb_language(&self, language: &str) -> Result<String> {
        let trimmed = language.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidConfig(
                "TMDB language cannot be empty".to_owned(),
            ));
        }

        self.storage
            .set_setting(TMDB_LANGUAGE_KEY, &trimmed.to_owned())?;
        if let Some(client) = self.tmdb.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            client.set_language(trimmed);
        }
        Ok(trimmed.to_owned())
    }

    /// Reads persisted DNS-over-HTTPS settings.
    pub fn get_doh_settings(&self) -> Result<DohSettings> {
        DohSettings::load(&self.storage)
    }

    /// Validates, persists, and immediately applies new DNS-over-HTTPS settings to HTTP clients.
    pub fn set_doh_settings(&self, settings: DohSettings) -> Result<DohApplyResult> {
        let endpoint = settings.resolve_endpoint()?;
        let new_http = build_http_client(&settings, HTTP_TIMEOUT)?;
        settings.save(&self.storage)?;
        let normalized = DohSettings::load(&self.storage)?;

        *self.http.write().unwrap_or_else(|e| e.into_inner()) = new_http.clone();
        *self.anilist.write().unwrap_or_else(|e| e.into_inner()) =
            AniListClient::new(new_http.clone(), self.anilist_url.clone());
        *self.stremio.write().unwrap_or_else(|e| e.into_inner()) =
            StremioClient::new(new_http.clone());
        *self.skip.write().unwrap_or_else(|e| e.into_inner()) = SkipClient::new(new_http.clone());
        *self.subtitles.write().unwrap_or_else(|e| e.into_inner()) =
            SubtitleSearchClient::new(new_http.clone());
        self.downloads.update_http_client(new_http.clone());

        let language = read_tmdb_language(&self.storage)?;
        let rebuilt_tmdb =
            match self.secrets.get(TMDB_TOKEN_KEY)? {
                Some(token) if !token.expose().trim().is_empty() => Some(Arc::new(
                    TmdbClient::new(new_http, self.tmdb_base_url.clone(), token, language),
                )),
                _ => None,
            };
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = rebuilt_tmdb;

        Ok(DohApplyResult {
            ok: true,
            active_server: endpoint.map(|u| u.to_string()),
            settings: normalized,
        })
    }

    /// Probes connectivity using the active HTTP client and DoH configuration.
    pub async fn test_doh_connection(&self) -> DohProbeDto {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let active_server = DohSettings::load(&self.storage)
            .ok()
            .and_then(|s| s.resolve_endpoint().ok().flatten())
            .map(|u| u.to_string());
        probe_doh_connection(&http, &self.probe_url, active_server, HTTP_TIMEOUT)
            .await
            .into()
    }

    /// Fetches daily trending feeds for all, movies, and TV and selects a hero item.
    pub async fn fetch_home_trending(&self) -> Result<HomeTrendingResponse> {
        let tmdb = self.require_tmdb()?;
        let (all_val, movies_val, tv_val) = tokio::try_join!(
            tmdb.fetch_value("/trending/all/day"),
            tmdb.fetch_value("/trending/movie/day"),
            tmdb.fetch_value("/trending/tv/day"),
        )?;

        let trending_all = extract_results(&all_val);
        let trending_movies = extract_results(&movies_val);
        let trending_tv = extract_results(&tv_val);

        let hero = trending_all
            .iter()
            .find(|item| {
                item.get("backdrop_path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| !p.trim().is_empty())
            })
            .cloned()
            .or_else(|| trending_all.first().cloned());

        Ok(HomeTrendingResponse {
            hero,
            trending_all,
            trending_movies,
            trending_tv,
        })
    }

    /// Executes a TMDB `/discover` query using [`ExploreFilters`].
    pub async fn discover_catalog(
        &self,
        filters: &ExploreFilters,
        page: u32,
        watch_region: &str,
        today_ymd: &str,
    ) -> Result<DiscoverResponse> {
        let tmdb = self.require_tmdb()?;
        let query = build_discover_path(filters, page, watch_region, today_ymd);
        let payload = tmdb.fetch_value(&query.path).await?;

        Ok(DiscoverResponse {
            media_kind: query.media_kind,
            page: extract_u32(&payload, "page", page.max(1)),
            total_pages: extract_u32(&payload, "total_pages", 1),
            results: extract_results(&payload),
        })
    }

    /// Searches TMDB multi-search and filters results by [`SearchTab`] without losing raw fields.
    pub async fn smart_search(
        &self,
        query: &str,
        page: u32,
        tab: SearchTab,
    ) -> Result<SmartSearchResponse> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(SmartSearchResponse {
                page: page.max(1),
                total_pages: 0,
                results: Vec::new(),
            });
        }

        let tmdb = self.require_tmdb()?;
        let search_path = build_search_multi_path(trimmed, page)?;
        let payload = tmdb.fetch_value(&search_path).await?;
        let resp_page = extract_u32(&payload, "page", page.max(1));
        let total_pages = extract_u32(&payload, "total_pages", 1);

        let filtered = extract_results(&payload)
            .into_iter()
            .filter(|item| {
                let candidate = to_search_result_item(item);
                !filter_search_results(&[candidate], tab).is_empty()
            })
            .collect();

        Ok(SmartSearchResponse {
            page: resp_page,
            total_pages,
            results: filtered,
        })
    }

    /// Fetches TMDB media details, detects anime metadata, and attaches AniList seasons when available.
    pub async fn fetch_media_detail(
        &self,
        media_kind: MediaKind,
        id: u64,
        now_unix_secs: i64,
    ) -> Result<Value> {
        let tmdb = self.require_tmdb()?;
        let path = match media_kind {
            MediaKind::Movie => {
                format!(
                    "/movie/{id}?append_to_response=credits,recommendations,videos,external_ids"
                )
            }
            MediaKind::Tv => {
                format!("/tv/{id}?append_to_response=credits,recommendations,videos,episode_groups,external_ids")
            }
        };

        let mut detail = tmdb.fetch_value(&path).await?;
        let genre_ids = extract_detail_genre_ids(&detail);
        let original_language = detail
            .get("original_language")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let origin_country = extract_detail_origin_countries(&detail);

        let is_anime = is_anime_content(&genre_ids, original_language.as_deref(), &origin_country);

        let anilist_seasons = if is_anime {
            if let Some(title) = extract_detail_title(&detail) {
                let anilist = self
                    .anilist
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let media_opt = anilist
                    .fetch_media(title, "ANIME", Some(id), &self.storage, now_unix_secs)
                    .await
                    .ok()
                    .flatten();

                media_opt.map(|media| {
                    build_anilist_seasons(&media)
                        .into_iter()
                        .map(|s| {
                            json!({
                                "season_num": s.season_num,
                                "id": s.id,
                                "mal_id": s.mal_id,
                                "title": s.title,
                                "episodes": s.episodes,
                                "year": s.year,
                                "month": s.month,
                            })
                        })
                        .collect::<Vec<Value>>()
                })
            } else {
                None
            }
        } else {
            None
        };

        if let Some(obj) = detail.as_object_mut() {
            obj.insert("is_anime".to_owned(), Value::Bool(is_anime));
            if let Some(seasons) = anilist_seasons {
                obj.insert("anilist_seasons".to_owned(), Value::Array(seasons));
            }
        }

        Ok(detail)
    }

    /// Fetches TMDB episode details for a specific TV season.
    pub async fn fetch_tv_season(&self, tv_id: u64, season_number: u32) -> Result<Value> {
        let tmdb = self.require_tmdb()?;
        tmdb.fetch_value(&format!("/tv/{tv_id}/season/{season_number}"))
            .await
    }

    /// Fetches TMDB person profile and combined credits.
    pub async fn fetch_person_credits(&self, person_id: u64) -> Result<Value> {
        let tmdb = self.require_tmdb()?;
        tmdb.fetch_value(&format!(
            "/person/{person_id}?append_to_response=combined_credits"
        ))
        .await
    }

    /// Returns all persisted Stremio addons.
    pub fn list_stremio_addons(&self) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        load_addons(&self.storage)
    }

    /// Fetches, validates, and saves a Stremio addon manifest URL.
    pub async fn add_stremio_addon(
        &self,
        url: &str,
    ) -> std::result::Result<Vec<StremioAddon>, MediaError> {
        let stremio = self
            .stremio
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let addon = stremio.fetch_manifest(url).await?;
        upsert_addon(&self.storage, addon)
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
        let addons = load_addons(&self.storage)?;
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
        let addons = load_addons(&self.storage)?;
        let stremio = self
            .stremio
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut streams = stremio
            .fetch_streams(&addons, media_kind, imdb_id, season, episode)
            .await?;
        if let Ok(privacy) = PrivacyFilterSettings::load(&self.storage) {
            let now = Utc::now().timestamp();
            streams.retain(|stream| {
                let Some(ref url) = stream.url else {
                    return true;
                };
                !matches!(
                    check_and_record_url(&self.storage, &privacy, url, now),
                    Ok(FilterDecision::Blocked { .. })
                )
            });
        }
        Ok(streams)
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

    /// Lazily starts the loopback HTTP 206 media server and registers a local video file.
    pub async fn register_local_media(
        &self,
        file_path: &str,
    ) -> std::result::Result<RegisteredMedia, MediaError> {
        let server = self.ensure_media_server().await?;
        let mut reg = server.register_media_file(&PathBuf::from(file_path))?;
        if let Some(ffmpeg_bin) = server.ffmpeg_bin() {
            let probe = probe_media(&ffmpeg_bin, file_path).await;
            if !probe.video_codec.is_empty() {
                server.set_token_video_codec(&reg.token, &probe.video_codec);
            }
            reg.duration_secs = probe.duration_secs;
            reg.needs_audio_remux = probe.needs_audio_remux
                || probe.audio_tracks.len() > 1
                || (probe.audio_tracks.is_empty() && filename_suggests_audio_remux(&reg.file_name));
            reg.needs_video_transcode = probe.needs_video_transcode;
            reg.audio_tracks = probe.audio_tracks;
            reg.embedded_subs = probe.embedded_subs;
        } else if filename_suggests_audio_remux(&reg.file_name) {
            reg.needs_audio_remux = true;
        }
        Ok(reg)
    }

    /// Starts sequential P2P streaming for a magnet URI and returns its loopback HTTP URL.
    pub async fn start_magnet_stream(
        &self,
        magnet_uri: &str,
        file_idx: Option<usize>,
    ) -> std::result::Result<MagnetStreamInfo, MediaError> {
        let server = self.ensure_media_server().await?;
        if server.ffmpeg_bin().is_none() {
            let _ = self.ensure_ffmpeg().await;
        }
        self.magnet_streamer
            .start_stream(magnet_uri, file_idx, server)
            .await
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
        let server = self.media_server.get().map(|arc| arc.as_ref());
        self.magnet_streamer.stop_stream(token, server).await
    }

    /// Checks whether FFmpeg is currently available on the host or inside app storage.
    pub fn get_ffmpeg_status(&self) -> FfmpegStatus {
        let path = resolve_ffmpeg_path(&self.data_dir);
        FfmpegStatus {
            available: path.is_some(),
            executable_path: path.map(|p| p.to_string_lossy().into_owned()),
        }
    }

    /// Resolves or downloads the standalone FFmpeg binary and attaches it to the media server.
    pub async fn ensure_ffmpeg(&self) -> std::result::Result<FfmpegStatus, MediaError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let bin = download_or_resolve_ffmpeg(&http, &self.data_dir).await?;
        if let Some(server) = self.media_server.get() {
            server.set_ffmpeg_bin(bin.clone());
        }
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
        let extra_bases: Vec<String> = load_addons(&self.storage)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.enabled)
            .map(|a| a.base_url)
            .collect();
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
        spawn_external_player(kind, target, start_secs, title, referer)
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
        delete_watch_progress(&self.storage, key)
    }

    /// Clears all persisted watch progress entries.
    pub fn clear_watch_progress(&self) -> std::result::Result<Vec<WatchProgress>, MediaError> {
        wipe_watch_progress(&self.storage)?;
        Ok(Vec::new())
    }

    /// Checks Library Watching/On-Hold series and Continue Watching shows for newly aired episodes.
    pub async fn check_new_episodes(&self, force: bool) -> Result<Vec<NewEpisodeAlert>> {
        let now = Utc::now();
        let today = now.format("%Y-%m-%d").to_string();
        self.check_new_episodes_on_date(force, &today, now.timestamp())
            .await
    }

    /// Date-parameterized implementation of [`AppState::check_new_episodes`] for deterministic tests.
    pub async fn check_new_episodes_on_date(
        &self,
        force: bool,
        today_ymd: &str,
        now_unix_secs: i64,
    ) -> Result<Vec<NewEpisodeAlert>> {
        let Some(tmdb) = self
            .tmdb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        else {
            return Ok(Vec::new());
        };

        if !force {
            if let Some((cached_at, cached)) = self
                .new_episodes_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if now_unix_secs - *cached_at < NEW_EPISODES_CACHE_TTL_SECS {
                    return Ok(cached.clone());
                }
            }
        }

        #[derive(Clone)]
        struct TrackedShow {
            tmdb_id: u64,
            watched_se: Option<(u32, u32)>,
            lib_watched: Option<u32>,
            updated_at: i64,
            fallback_title: String,
            fallback_poster: Option<String>,
            fallback_backdrop: Option<String>,
        }

        let mut tracked: HashMap<u64, TrackedShow> = HashMap::new();

        if let Ok(entries) = self.library.list_entries(None) {
            for entry in entries {
                if entry.media_kind != MediaKind::Tv {
                    continue;
                }
                if !matches!(entry.status, LibraryStatus::Watching | LibraryStatus::OnHold) {
                    continue;
                }
                let Some(tmdb_id) = entry.tmdb_id else {
                    continue;
                };
                tracked.insert(
                    tmdb_id,
                    TrackedShow {
                        tmdb_id,
                        watched_se: None,
                        lib_watched: Some(entry.episodes_watched),
                        updated_at: entry.updated_at,
                        fallback_title: entry.title,
                        fallback_poster: entry.poster_path,
                        fallback_backdrop: entry.backdrop_path,
                    },
                );
            }
        }

        if let Ok(progress_list) = read_all_watch_progress(&self.storage) {
            for prog in progress_list {
                if prog.media_kind != MediaKind::Tv {
                    continue;
                }
                let se = (prog.season.unwrap_or(1).max(1), prog.episode.unwrap_or(1).max(1));
                tracked
                    .entry(prog.tmdb_id)
                    .and_modify(|existing| {
                        existing.watched_se = Some(match existing.watched_se {
                            Some(prev) if prev >= se => prev,
                            _ => se,
                        });
                        if prog.updated_at > existing.updated_at {
                            existing.updated_at = prog.updated_at;
                        }
                        if existing.fallback_title.is_empty() && !prog.title.is_empty() {
                            existing.fallback_title = prog.title.clone();
                        }
                        if existing.fallback_poster.is_none() {
                            existing.fallback_poster = prog.poster_path.clone();
                        }
                        if existing.fallback_backdrop.is_none() {
                            existing.fallback_backdrop = prog.backdrop_path.clone();
                        }
                    })
                    .or_insert_with(|| TrackedShow {
                        tmdb_id: prog.tmdb_id,
                        watched_se: Some(se),
                        lib_watched: None,
                        updated_at: prog.updated_at,
                        fallback_title: prog.title,
                        fallback_poster: prog.poster_path,
                        fallback_backdrop: prog.backdrop_path,
                    });
            }
        }

        if tracked.is_empty() {
            *self
                .new_episodes_cache
                .write()
                .unwrap_or_else(|e| e.into_inner()) = Some((now_unix_secs, Vec::new()));
            return Ok(Vec::new());
        }

        let mut candidates: Vec<TrackedShow> = tracked.into_values().collect();
        candidates.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        candidates.truncate(20);

        let semaphore = Arc::new(tokio::sync::Semaphore::new(4));
        let mut join_set = tokio::task::JoinSet::new();
        for show in candidates {
            let client = Arc::clone(&tmdb);
            let permit = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let _acquired = permit.acquire().await.ok()?;
                let detail = client.fetch_value(&format!("/tv/{}", show.tmdb_id)).await.ok()?;
                Some((show, detail))
            });
        }

        let today_date = NaiveDate::parse_from_str(today_ymd, "%Y-%m-%d").ok();
        let mut alerts = Vec::new();

        while let Some(res) = join_set.join_next().await {
            let Ok(Some((show, detail))) = res else {
                continue;
            };
            let Some(last_ep) = detail.get("last_episode_to_air").filter(|v| !v.is_null()) else {
                continue;
            };
            let Some(air_date) = last_ep
                .get("air_date")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if air_date > today_ymd {
                continue;
            }

            let last_s = extract_u32(last_ep, "season_number", 1);
            let last_e = extract_u32(last_ep, "episode_number", 1);
            let total_episodes = detail
                .get("number_of_episodes")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());

            let has_unwatched_new = if let Some(watched_se) = show.watched_se {
                (last_s, last_e) > watched_se
            } else if let Some(lib_watched) = show.lib_watched {
                let recent_air = match (today_date, NaiveDate::parse_from_str(air_date, "%Y-%m-%d")) {
                    (Some(today_d), Ok(air_d)) => (today_d - air_d).num_days() <= 45,
                    _ => false,
                };
                let behind_total = total_episodes.map(|tot| lib_watched < tot).unwrap_or(true);
                recent_air && behind_total
            } else {
                false
            };

            if !has_unwatched_new {
                continue;
            }

            let title = detail
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&show.fallback_title)
                .to_owned();
            let episode_name = last_ep
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("New Episode")
                .to_owned();
            let poster_path = detail
                .get("poster_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(show.fallback_poster);
            let backdrop_path = detail
                .get("backdrop_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(show.fallback_backdrop);
            let next_air_date = detail
                .get("next_episode_to_air")
                .and_then(|v| v.get("air_date"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            alerts.push(NewEpisodeAlert {
                tmdb_id: show.tmdb_id,
                title,
                poster_path,
                backdrop_path,
                season_number: last_s,
                episode_number: last_e,
                episode_name,
                air_date: air_date.to_owned(),
                next_air_date,
            });
        }

        alerts.sort_by(|a, b| {
            b.air_date
                .cmp(&a.air_date)
                .then_with(|| a.tmdb_id.cmp(&b.tmdb_id))
        });

        *self
            .new_episodes_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some((now_unix_secs, alerts.clone()));
        Ok(alerts)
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
        let entry = WatchProgress {
            key: progress_key(media_kind, tmdb_id, season, episode),
            media_kind,
            tmdb_id,
            season,
            episode,
            position_secs,
            duration_secs,
            updated_at: Utc::now().timestamp(),
            title: title.unwrap_or_default(),
            poster_path,
            backdrop_path,
            episode_name,
        };
        write_watch_progress(&self.storage, entry)
    }

    /// Returns the offline download queue snapshot, disk usage metrics, and detected tools.
    pub fn get_downloads_snapshot(
        &self,
    ) -> std::result::Result<DownloadQueueSnapshot, DownloadError> {
        self.downloads.snapshot()
    }

    /// Queues a single HTTP or HLS download job.
    pub fn enqueue_download(
        &self,
        req: EnqueueDownloadRequest,
    ) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.enqueue(req)
    }

    /// Queues multiple episode or movie downloads in one batch.
    pub fn enqueue_batch_downloads(
        &self,
        reqs: Vec<EnqueueDownloadRequest>,
    ) -> std::result::Result<Vec<DownloadJob>, DownloadError> {
        self.downloads.enqueue_batch(reqs)
    }

    /// Pauses an active or queued download while keeping partial `.part` data.
    pub fn pause_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.pause(id)
    }

    /// Resumes a paused or failed download job.
    pub fn resume_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.resume(id)
    }

    /// Retries a failed or cancelled download job and increments its retry counter.
    pub fn retry_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.retry(id)
    }

    /// Cancels a download job and cleans up partial files.
    pub fn cancel_download(&self, id: &str) -> std::result::Result<DownloadJob, DownloadError> {
        self.downloads.cancel(id)
    }

    /// Removes a download job record and optionally deletes its output file.
    pub fn remove_download(
        &self,
        id: &str,
        delete_file: bool,
    ) -> std::result::Result<(), DownloadError> {
        self.downloads.remove(id, delete_file)
    }

    /// Clears completed and cancelled jobs from the queue list.
    pub fn clear_completed_downloads(&self) -> std::result::Result<usize, DownloadError> {
        self.downloads.clear_completed()
    }

    /// Updates offline download queue settings (folder, 1x-4x concurrency, and disk quota).
    pub fn update_download_settings(
        &self,
        settings: DownloadSettings,
    ) -> std::result::Result<DownloadSettings, DownloadError> {
        self.downloads.update_settings(settings)
    }

    /// Lists Library 2.0 entries optionally filtered by watch status.
    pub fn list_library_entries(
        &self,
        status: Option<LibraryStatus>,
    ) -> std::result::Result<Vec<LibraryEntry>, LibraryError> {
        self.library.list_entries(status)
    }

    /// Retrieves a single Library 2.0 entry by canonical ID.
    pub fn get_library_entry(
        &self,
        id: &str,
    ) -> std::result::Result<Option<LibraryEntry>, LibraryError> {
        self.library.get_entry(id)
    }

    /// Creates or updates a Library 2.0 entry.
    pub fn upsert_library_entry(
        &self,
        req: UpsertLibraryEntryRequest,
    ) -> std::result::Result<LibraryEntry, LibraryError> {
        self.library.upsert_entry(req)
    }

    /// Deletes a Library 2.0 entry and cascades out of custom collections.
    pub fn delete_library_entry(&self, id: &str) -> std::result::Result<(), LibraryError> {
        self.library.delete_entry(id)
    }

    /// Lists all user-created custom collections.
    pub fn list_custom_collections(
        &self,
    ) -> std::result::Result<Vec<CustomCollection>, LibraryError> {
        self.library.list_collections()
    }

    /// Creates a new custom collection.
    pub fn create_custom_collection(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> std::result::Result<CustomCollection, LibraryError> {
        self.library.create_collection(name, description)
    }

    /// Deletes a custom collection without deleting library entries.
    pub fn delete_custom_collection(
        &self,
        collection_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.delete_collection(collection_id)
    }

    /// Links a library entry into a custom collection.
    pub fn add_entry_to_collection(
        &self,
        collection_id: &str,
        entry_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.add_to_collection(collection_id, entry_id)
    }

    /// Unlinks a library entry from a custom collection.
    pub fn remove_entry_from_collection(
        &self,
        collection_id: &str,
        entry_id: &str,
    ) -> std::result::Result<(), LibraryError> {
        self.library.remove_from_collection(collection_id, entry_id)
    }

    /// Computes watch time, status distribution, average rating, and top genres.
    pub fn get_library_stats(&self) -> std::result::Result<LibraryStats, LibraryError> {
        let entries = self.library.list_entries(None)?;
        Ok(compute_library_stats(&entries))
    }

    /// Builds an ordered airing calendar across library entries.
    pub fn get_airing_calendar(
        &self,
        from_ymd: Option<&str>,
        to_ymd: Option<&str>,
    ) -> std::result::Result<Vec<AiringCalendarItem>, LibraryError> {
        let entries = self.library.list_entries(None)?;
        Ok(build_airing_calendar(&entries, from_ymd, to_ymd))
    }

    /// Imports IMDb CSV, Letterboxd CSV, or MyAnimeList XML content into Library 2.0.
    pub fn import_library_file(
        &self,
        format: ImportFormat,
        content: &str,
    ) -> std::result::Result<ImportSummary, LibraryError> {
        import_into_store(&self.library, format, content)
    }

    /// Returns cloud sync connection status without exposing tokens.
    pub fn get_sync_statuses(&self) -> std::result::Result<Vec<SyncProviderStatus>, LibraryError> {
        read_sync_statuses(&self.library, self.secrets.as_ref())
    }

    /// Starts a local loopback OAuth 2.0 PKCE session and returns the browser authorize URL.
    pub async fn start_oauth_pkce(
        &self,
        provider: SyncProvider,
        client_id: &str,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let started = start_loopback_oauth(
            provider,
            client_id,
            OAuthEndpoints::production(provider),
            http,
            Arc::clone(&self.secrets),
        )
        .await?;
        if let Ok(mut guard) = self.oauth_sessions.lock() {
            guard.insert(provider, started.session);
        }
        Ok(started.result)
    }

    /// Completes a pending OAuth PKCE session manually from an authorization code.
    pub async fn complete_oauth_code(
        &self,
        provider: SyncProvider,
        code: &str,
    ) -> std::result::Result<(), LibraryError> {
        let session = {
            let guard = self
                .oauth_sessions
                .lock()
                .map_err(|_| LibraryError::InvalidInput("oauth session mutex poisoned".to_owned()))?;
            guard
                .get(&provider)
                .cloned()
                .ok_or_else(|| LibraryError::OAuth("no active OAuth PKCE session".to_owned()))?
        };
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        exchange_authorization_code(
            provider,
            &session.client_id,
            code.trim(),
            &session.verifier,
            &session.redirect_uri,
            &session.token_url,
            &http,
            self.secrets.as_ref(),
        )
        .await
    }

    /// Pulls list updates from AniList or Trakt using the stored OAuth token.
    pub async fn sync_cloud_provider(
        &self,
        provider: SyncProvider,
        client_id: &str,
    ) -> std::result::Result<SyncRunResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        run_cloud_sync(
            provider,
            client_id,
            &self.library,
            self.secrets.as_ref(),
            &http,
        )
        .await
    }

    /// Removes stored OAuth credentials and sync metadata for a cloud provider.
    pub fn disconnect_cloud_provider(
        &self,
        provider: SyncProvider,
    ) -> std::result::Result<(), LibraryError> {
        disconnect_provider(provider, &self.library, self.secrets.as_ref())
    }

    /// Loads current privacy filter rules and persistent blocked-request stats.
    pub fn get_privacy_stats(&self) -> Result<PrivacyBlockStats> {
        load_privacy_stats(&self.storage)
    }

    /// Saves normalized privacy filter settings and returns updated stats.
    pub fn set_privacy_settings(
        &self,
        settings: PrivacyFilterSettings,
    ) -> Result<PrivacyBlockStats> {
        settings.save(&self.storage)?;
        load_privacy_stats(&self.storage)
    }

    /// Resets the persistent privacy block counter and recent blocked log.
    pub fn reset_privacy_stats(&self) -> Result<PrivacyBlockStats> {
        reset_privacy_stats(&self.storage)
    }

    /// Evaluates one URL against active privacy rules and records any block event.
    pub fn check_privacy_url(&self, url: &str) -> Result<bool> {
        let settings = PrivacyFilterSettings::load(&self.storage)?;
        let decision = check_and_record_url(&self.storage, &settings, url, Utc::now().timestamp())?;
        Ok(matches!(decision, FilterDecision::Blocked { .. }))
    }

    /// Returns the live Discord Rich Presence connection status.
    pub fn get_discord_rpc_status(&self) -> DiscordRpcStatus {
        self.discord_rpc.status()
    }

    /// Persists, applies, and immediately connects Discord Rich Presence when enabled.
    pub fn set_discord_rpc_settings(
        &self,
        settings: DiscordRpcSettings,
    ) -> Result<DiscordRpcStatus> {
        let saved = settings.save(&self.storage)?;
        let enabled = saved.enabled;
        let status = self.discord_rpc.apply_settings(saved);
        if enabled {
            return Ok(self.discord_rpc.update_activity(DiscordActivity {
                details: "Idling".to_owned(),
                state: Some("Browsing Streambert-RS".to_owned()),
                large_text: Some("Streambert-RS".to_owned()),
                large_image: Some(DEFAULT_DISCORD_APP_ICON_URL.to_owned()),
                small_image: None,
                small_text: None,
                start_timestamp: Some(Utc::now().timestamp()),
                end_timestamp: None,
            }));
        }
        Ok(status)
    }

    /// Publishes an active playback status to Discord Rich Presence if enabled.
    pub fn update_discord_activity(&self, activity: DiscordActivity) -> DiscordRpcStatus {
        self.discord_rpc.update_activity(activity)
    }

    /// Clears the current Discord Rich Presence status.
    pub fn clear_discord_activity(&self) -> DiscordRpcStatus {
        self.discord_rpc.clear_activity()
    }

    async fn ensure_media_server(&self) -> std::result::Result<&Arc<LocalMediaServer>, MediaError> {
        self.media_server
            .get_or_try_init(|| async {
                let server = LocalMediaServer::start().await?;
                if let Some(ffmpeg_bin) = resolve_ffmpeg_path(&self.data_dir) {
                    server.set_ffmpeg_bin(ffmpeg_bin);
                }
                Ok::<_, MediaError>(Arc::new(server))
            })
            .await
    }

    fn require_tmdb(&self) -> Result<Arc<TmdbClient>> {
        self.tmdb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(CoreError::Unauthorized(401))
    }
}

fn build_search_multi_path(query: &str, page: u32) -> Result<String> {
    let page_str = page.max(1).to_string();
    let url = reqwest::Url::parse_with_params(
        "https://tmdb.invalid/search/multi",
        &[("query", query), ("page", page_str.as_str())],
    )
    .map_err(|err| CoreError::InvalidConfig(format!("invalid search query: {err}")))?;
    Ok(match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    })
}

fn read_tmdb_language(storage: &Storage) -> Result<String> {
    Ok(storage
        .get_setting::<String>(TMDB_LANGUAGE_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TMDB_LANGUAGE.to_owned()))
}

fn extract_results(payload: &Value) -> Vec<Value> {
    payload
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn extract_u32(payload: &Value, key: &str, default: u32) -> u32 {
    payload
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(default)
}

fn extract_u32_array(value: Option<&Value>) -> Vec<u32> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default()
}

fn extract_string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn to_search_result_item(item: &Value) -> SearchResultItem {
    SearchResultItem {
        id: item.get("id").and_then(Value::as_u64).unwrap_or(0),
        media_type: item
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        genre_ids: extract_u32_array(item.get("genre_ids")),
        original_language: item
            .get("original_language")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        origin_country: extract_string_array(item.get("origin_country")),
    }
}

fn extract_detail_genre_ids(detail: &Value) -> Vec<u32> {
    if let Some(genres) = detail.get("genres").and_then(Value::as_array) {
        let ids: Vec<u32> = genres
            .iter()
            .filter_map(|g| g.get("id").and_then(Value::as_u64))
            .filter_map(|id| u32::try_from(id).ok())
            .collect();
        if !ids.is_empty() {
            return ids;
        }
    }
    extract_u32_array(detail.get("genre_ids"))
}

fn extract_detail_origin_countries(detail: &Value) -> Vec<String> {
    let direct = extract_string_array(detail.get("origin_country"));
    if !direct.is_empty() {
        return direct;
    }
    detail
        .get("production_countries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.get("iso_3166_1").and_then(Value::as_str))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_detail_title(detail: &Value) -> Option<&str> {
    ["title", "name", "original_title", "original_name"]
        .into_iter()
        .filter_map(|key| detail.get(key).and_then(Value::as_str))
        .map(str::trim)
        .find(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use streambert_core::secrets::FileSecretStore;
    use tempfile::TempDir;

    #[test]
    fn test_tmdb_token_persists_locally_across_app_state_restarts_and_history_clears() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("streambert.db");
        let secrets_path = dir.path().join(".secrets.json");

        {
            let storage = Storage::open(&db_path).unwrap();
            let secrets: Arc<dyn SecretStore> = Arc::new(FileSecretStore::new(&secrets_path));
            let state = AppState::new(
                storage,
                secrets,
                DEFAULT_TMDB_BASE,
                DEFAULT_ANILIST_URL,
                DEFAULT_PROBE_URL,
            )
            .unwrap();
            assert!(!state.bootstrap().unwrap().has_tmdb_token);
            let updated = state.set_tmdb_token("local-persist-token").unwrap();
            assert!(updated.has_tmdb_token);

            state
                .save_watch_progress(
                    MediaKind::Movie,
                    693134,
                    None,
                    None,
                    120.0,
                    3600.0,
                    Some("Dune: Part Two".to_owned()),
                    None,
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(state.list_watch_progress().unwrap().len(), 1);
            assert!(state.clear_watch_progress().unwrap().is_empty());
        }

        let reopened_storage = Storage::open(&db_path).unwrap();
        let reopened_secrets: Arc<dyn SecretStore> = Arc::new(FileSecretStore::new(&secrets_path));
        let reopened = AppState::new(
            reopened_storage,
            reopened_secrets,
            DEFAULT_TMDB_BASE,
            DEFAULT_ANILIST_URL,
            DEFAULT_PROBE_URL,
        )
        .unwrap();
        assert!(
            reopened.bootstrap().unwrap().has_tmdb_token,
            "TMDB token should persist after AppState restart"
        );
        assert!(
            reopened.list_watch_progress().unwrap().is_empty(),
            "cleared watch history should stay empty"
        );
    }

    #[tokio::test]
    async fn test_check_new_episodes_detects_only_newly_aired_unwatched_episodes() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        // Show 101: user watched S1 E1; last_episode_to_air is S1 E2 on 2026-12-01 (aired!) -> alerted.
        Mock::given(method("GET"))
            .and(path("/tv/101"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 101,
                "name": "Severance",
                "poster_path": "/sev.jpg",
                "backdrop_path": "/sev-bg.jpg",
                "number_of_episodes": 10,
                "last_episode_to_air": {
                    "season_number": 1,
                    "episode_number": 2,
                    "name": "Half Loop",
                    "air_date": "2026-12-01"
                },
                "next_episode_to_air": {
                    "air_date": "2026-12-10"
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        // Show 102: user already watched S2 E5 == last_episode_to_air -> not alerted.
        Mock::given(method("GET"))
            .and(path("/tv/102"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 102,
                "name": "Caught Up Show",
                "number_of_episodes": 15,
                "last_episode_to_air": {
                    "season_number": 2,
                    "episode_number": 5,
                    "name": "Finale",
                    "air_date": "2026-11-20"
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let dir = TempDir::new().unwrap();
        let storage = Storage::open(dir.path().join("streambert.db")).unwrap();
        let secrets: Arc<dyn SecretStore> =
            Arc::new(FileSecretStore::new(dir.path().join(".secrets.json")));
        let state = AppState::new(
            storage,
            secrets,
            server.uri(),
            DEFAULT_ANILIST_URL,
            DEFAULT_PROBE_URL,
        )
        .unwrap();
        state.set_tmdb_token("test-token").unwrap();

        state
            .save_watch_progress(
                MediaKind::Tv,
                101,
                Some(1),
                Some(1),
                600.0,
                3000.0,
                Some("Severance".to_owned()),
                None,
                None,
                Some("Good News About Hell".to_owned()),
            )
            .unwrap();
        state
            .save_watch_progress(
                MediaKind::Tv,
                102,
                Some(2),
                Some(5),
                1000.0,
                2500.0,
                Some("Caught Up Show".to_owned()),
                None,
                None,
                None,
            )
            .unwrap();

        let alerts = state
            .check_new_episodes_on_date(true, "2026-12-07", 1_796_550_000)
            .await
            .unwrap();
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].tmdb_id, 101);
        assert_eq!(alerts[0].season_number, 1);
        assert_eq!(alerts[0].episode_number, 2);
        assert_eq!(alerts[0].episode_name, "Half Loop");
        assert_eq!(alerts[0].next_air_date.as_deref(), Some("2026-12-10"));

        // Second call within TTL hits in-memory cache (expect(1) on mocks).
        let cached = state
            .check_new_episodes_on_date(false, "2026-12-07", 1_796_550_060)
            .await
            .unwrap();
        assert_eq!(cached, alerts);
    }
}
