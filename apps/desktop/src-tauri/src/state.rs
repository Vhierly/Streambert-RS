use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use streambert_core::catalog::anilist::{
    build_anilist_seasons, AniListClient, DEFAULT_ANILIST_URL,
};
use streambert_core::catalog::tmdb::{TmdbClient, DEFAULT_TMDB_BASE, TMDB_CACHE_KEY_PREFIX};
use streambert_core::discord_rpc::{
    DiscordActivity, DiscordRpcManager, DiscordRpcSettings, DiscordRpcStatus,
    DEFAULT_DISCORD_APP_ICON_URL,
};
use streambert_core::discover::{
    build_discover_path, filter_search_results, is_anime_content, ExploreFilters, MediaKind,
    SearchResultItem, SearchTab,
};
use streambert_core::doh::resolver::{
    build_doh_resolver_with_policy, build_download_http_client_with_resolver,
    build_http_client_with_policy, build_http_client_with_resolver, probe_doh_connection,
    DohProbeResult, DohResolver, DEFAULT_PROBE_URL,
};
use streambert_core::doh::DohSettings;
use streambert_core::error::{CoreError, Result};
use streambert_core::privacy::{
    check_and_record_url, check_and_record_urls, load_privacy_stats, reset_privacy_stats,
    FilterDecision, PrivacyBlockStats, PrivacyFilterSettings, StoredPrivacyStats,
    PRIVACY_SETTINGS_KEY, PRIVACY_STATS_KEY,
};
use streambert_core::secrets::{
    FallbackSecretStore, FileSecretStore, KeyringSecretStore, SecretStorageBackend, SecretStore,
    SecretString, TMDB_TOKEN_KEY,
};
use streambert_core::storage::{sha256_hex, verify_sha256_hex, Storage};
use streambert_core::url_guard::UrlPolicy;
use streambert_downloads::{
    normalize_for_prefix_cmp, DownloadError, DownloadJob, DownloadManager, DownloadQueueSnapshot,
    DownloadSettings, DownloadStore, EnqueueDownloadRequest,
};
use streambert_library::{
    build_airing_calendar, compute_library_stats, disconnect_provider,
    exchange_authorization_code_with_arc, get_sync_statuses as read_sync_statuses,
    import_into_store, start_loopback_oauth_with_policy, sync_provider_from_endpoints_with_arc,
    AiringCalendarItem, CustomCollection, ImportFormat, ImportSummary, LibraryBackupSnapshot,
    LibraryEntry, LibraryError, LibraryStats, LibraryStatus, LibraryStore, OAuthEndpoints,
    OAuthStartResult, PendingOAuthSession, SyncProvider, SyncProviderStatus, SyncRunResult,
    UpsertLibraryEntryRequest,
};
use streambert_media::error::MediaError;
use streambert_media::external::{
    detect_external_players as detect_host_players, launch_external_player_with_allowed_origin,
    ExternalPlayerInfo, ExternalPlayerKind,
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
    WatchProgress, WATCH_PROGRESS_KEY,
};
use streambert_media::server::{LocalMediaServer, RegisteredMedia};
use streambert_media::skip::{SkipClient, SkipSegment};
use streambert_media::stremio::{
    load_addons, normalize_addon_url, remove_addon, toggle_addon, upsert_addon, AddonHealthResult,
    ResolvedStream, StremioAddon, StremioClient, STREMIO_ADDONS_KEY,
};
use streambert_media::subtitles::{srt_to_vtt, OnlineSubtitleItem, SubtitleSearchClient};
use streambert_media::torrent::{MagnetStreamInfo, MagnetStreamStatus, MagnetStreamer};
use tokio::sync::OnceCell;

const TMDB_LANGUAGE_KEY: &str = "tmdb_language";
const DEFAULT_TMDB_LANGUAGE: &str = "en-US";
const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
const OAUTH_SESSION_TTL: Duration = Duration::from_secs(10 * 60);
const FULL_BACKUP_PREFIX: &str = "streambert-full-backup-";
const SAFETY_BACKUP_PREFIX: &str = "streambert-pre-restore-";
const BACKUP_EXT: &str = ".json";
const MAX_FULL_BACKUPS: usize = 10;
const MAX_APP_BACKUP_BYTES: usize = 16 * 1024 * 1024;
static BACKUP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

struct TrackedOAuthSession {
    session: PendingOAuthSession,
    abort_handle: tokio::task::AbortHandle,
    created_at: Instant,
}

/// Exported full application backup envelope and summary metadata (no tokens or secrets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupExport {
    pub backup_json: String,
    pub saved_path: String,
    pub file_name: String,
    pub settings_count: usize,
    pub library_entries_count: usize,
    pub collections_count: usize,
    pub sha256: String,
}

/// Validation preview returned before restoring an application backup JSON payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupPreview {
    pub version: u64,
    pub exported_at: String,
    pub sha256_verified: bool,
    pub settings_count: usize,
    pub library_entries_count: usize,
    pub collections_count: usize,
    pub has_download_settings: bool,
}

/// Summary returned after atomically restoring an application backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupRestoreResult {
    pub settings_restored: usize,
    pub library_entries_restored: usize,
    pub collections_restored: usize,
    pub safety_backup_path: String,
}

/// Metadata for a backup JSON file stored locally inside `data_dir/backups`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalBackupEntry {
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

/// Bootstrap configuration and capability flags returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapStatus {
    pub has_tmdb_token: bool,
    pub tmdb_language: String,
    pub doh: DohSettings,
    pub app_version: String,
    #[serde(default)]
    pub secret_storage_backend: SecretStorageBackend,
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

type NewEpisodesCache = Arc<RwLock<Option<(i64, Vec<NewEpisodeAlert>)>>>;

/// Callback used to push backend state transitions to the Tauri event bus.
pub type AppEventEmitter = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// Payload emitted on `oauth://completed` when loopback or manual PKCE completes or fails.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthCompletedEvent {
    pub provider: SyncProvider,
    pub ok: bool,
    pub error: Option<String>,
}
/// Filtered multi-search response returned by Smart Search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSearchResponse {
    pub page: u32,
    pub total_pages: u32,
    pub results: Vec<Value>,
}

/// Window-independent application state backing Tauri IPC commands.
#[derive(Clone)]
pub struct AppState {
    storage: Storage,
    secrets: Arc<dyn SecretStore>,
    doh_resolver: Arc<RwLock<Option<Arc<DohResolver>>>>,
    http: Arc<RwLock<reqwest::Client>>,
    tmdb: Arc<RwLock<Option<Arc<TmdbClient>>>>,
    anilist: Arc<RwLock<AniListClient>>,
    stremio: Arc<RwLock<StremioClient>>,
    skip: Arc<RwLock<SkipClient>>,
    subtitles: Arc<RwLock<SubtitleSearchClient>>,
    media_server: Arc<OnceCell<Arc<LocalMediaServer>>>,
    magnet_streamer: Arc<MagnetStreamer>,
    downloads: Arc<DownloadManager>,
    library: Arc<LibraryStore>,
    discord_rpc: Arc<DiscordRpcManager>,
    oauth_sessions: Arc<Mutex<HashMap<SyncProvider, TrackedOAuthSession>>>,
    magnet_watchers: Arc<Mutex<HashMap<String, tokio::task::AbortHandle>>>,
    event_emitter: Arc<RwLock<Option<AppEventEmitter>>>,
    new_episodes_cache: NewEpisodesCache,
    client_rebuild_lock: Arc<Mutex<()>>,
    backup_restore_lock: Arc<Mutex<()>>,
    url_policy: UrlPolicy,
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
            UrlPolicy::AllowLoopbackForTests,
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
        url_policy: UrlPolicy,
    ) -> Result<Self> {
        let tmdb_base_url = tmdb_base_url.into();
        let anilist_url = anilist_url.into();
        let probe_url = probe_url.into();

        crate::logging::init_logging(&data_dir.join("logs"));

        let language = match read_tmdb_language(&storage) {
            Ok(lang) => lang,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "invalid persisted tmdb_language on startup, falling back to default"
                );
                DEFAULT_TMDB_LANGUAGE.to_owned()
            }
        };
        let (doh_resolver, http) = match DohSettings::load(&storage) {
            Ok(loaded) => match build_doh_resolver_with_policy(&loaded, HTTP_TIMEOUT, url_policy)
                .and_then(|resolver| {
                    let client = build_http_client_with_resolver(
                        HTTP_TIMEOUT,
                        url_policy,
                        resolver.clone(),
                    )?;
                    Ok((resolver, client))
                }) {
                Ok(pair) => pair,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "invalid persisted DoH config on startup, falling back to default"
                    );
                    let fallback_doh = DohSettings::default();
                    let resolver =
                        build_doh_resolver_with_policy(&fallback_doh, HTTP_TIMEOUT, url_policy)?;
                    let client = build_http_client_with_resolver(
                        HTTP_TIMEOUT,
                        url_policy,
                        resolver.clone(),
                    )?;
                    (resolver, client)
                }
            },
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed reading persisted DoH config on startup, falling back to default"
                );
                let fallback_doh = DohSettings::default();
                let resolver =
                    build_doh_resolver_with_policy(&fallback_doh, HTTP_TIMEOUT, url_policy)?;
                let client =
                    build_http_client_with_resolver(HTTP_TIMEOUT, url_policy, resolver.clone())?;
                (resolver, client)
            }
        };
        let download_http = build_download_http_client_with_resolver(
            DOWNLOAD_CONNECT_TIMEOUT,
            DOWNLOAD_READ_TIMEOUT,
            url_policy,
            doh_resolver.clone(),
        )?;
        let tmdb_client = match secrets.get(TMDB_TOKEN_KEY) {
            Ok(Some(token)) if !token.expose().trim().is_empty() => Some(Arc::new(
                TmdbClient::new(http.clone(), tmdb_base_url.clone(), token, language)
                    .with_storage(storage.clone()),
            )),
            Ok(_) | Err(_) => None,
        };
        let anilist_client = AniListClient::new(http.clone(), anilist_url.clone());
        let stremio_client = StremioClient::with_url_policy(http.clone(), url_policy);
        let skip_client = SkipClient::new(http.clone());
        let subtitle_client = SubtitleSearchClient::with_url_policy(http.clone(), url_policy);
        let downloads = DownloadManager::new_with_policy(
            download_store,
            download_http,
            data_dir.clone(),
            url_policy,
        )
        .map_err(|e| CoreError::Storage(e.to_string()))?;
        let discord_settings = match DiscordRpcSettings::load(&storage) {
            Ok(loaded) => loaded,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "invalid persisted discord_rpc_settings on startup, falling back to default"
                );
                DiscordRpcSettings::default()
            }
        };
        let discord_rpc = Arc::new(DiscordRpcManager::new(discord_settings));
        let prune_now = Utc::now().timestamp();
        if tokio::runtime::Handle::try_current().is_ok() {
            let prune_storage = storage.clone();
            tokio::task::spawn_blocking(move || {
                let _ = prune_storage.prune_expired_cache(prune_now);
            });
        } else {
            let _ = storage.prune_expired_cache(prune_now);
        }

        Ok(Self {
            storage,
            secrets,
            doh_resolver: Arc::new(RwLock::new(doh_resolver)),
            http: Arc::new(RwLock::new(http)),
            tmdb: Arc::new(RwLock::new(tmdb_client)),
            anilist: Arc::new(RwLock::new(anilist_client)),
            stremio: Arc::new(RwLock::new(stremio_client)),
            skip: Arc::new(RwLock::new(skip_client)),
            subtitles: Arc::new(RwLock::new(subtitle_client)),
            media_server: Arc::new(OnceCell::new()),
            magnet_streamer: Arc::new(MagnetStreamer::new()),
            downloads,
            library: Arc::new(library_store),
            discord_rpc,
            oauth_sessions: Arc::new(Mutex::new(HashMap::new())),
            magnet_watchers: Arc::new(Mutex::new(HashMap::new())),
            event_emitter: Arc::new(RwLock::new(None)),
            new_episodes_cache: Arc::new(RwLock::new(None)),
            client_rebuild_lock: Arc::new(Mutex::new(())),
            backup_restore_lock: Arc::new(Mutex::new(())),
            url_policy,
            data_dir,
            tmdb_base_url,
            anilist_url,
            probe_url,
        })
    }

    /// Initializes [`AppState`] inside the OS app data directory using SQLite, keyring storage,
    /// and [`UrlPolicy::PublicOnly`].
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
            UrlPolicy::PublicOnly,
        )
    }

    /// Attaches a push event emitter (e.g. `AppHandle::emit`) and bridges download snapshots.
    pub fn set_event_emitter(&self, emitter: AppEventEmitter) {
        *self
            .event_emitter
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&emitter));
        self.downloads
            .set_snapshot_listener(Arc::new(move |snapshot| {
                if let Ok(payload) = serde_json::to_value(snapshot) {
                    emitter("downloads://snapshot", payload);
                }
            }));
    }

    fn emit_event(&self, event: &str, payload: Value) {
        let emitter = self
            .event_emitter
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = emitter {
            cb(event, payload);
        }
    }

    fn has_event_emitter(&self) -> bool {
        self.event_emitter
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Returns the active SSRF / loopback [`UrlPolicy`] for this state instance.
    pub fn url_policy(&self) -> UrlPolicy {
        self.url_policy
    }

    /// Returns the application data directory backing this state instance.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Returns the active shared [`DohResolver`] when DNS-over-HTTPS is enabled.
    pub fn doh_resolver(&self) -> Option<Arc<DohResolver>> {
        self.doh_resolver
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Gracefully shuts down Discord RPC, OAuth listeners, downloads, P2P streamer, and media server.
    pub async fn shutdown(&self) {
        let _ = self.discord_rpc.shutdown();
        if let Ok(mut guard) = self.oauth_sessions.lock() {
            for (_, tracked) in guard.drain() {
                tracked.abort_handle.abort();
            }
        }
        if let Ok(mut guard) = self.magnet_watchers.lock() {
            for (_, handle) in guard.drain() {
                handle.abort();
            }
        }
        self.downloads.shutdown().await;
        let server = self.media_server.get().map(|arc| arc.as_ref());
        self.magnet_streamer.stop_all(server).await;
        self.magnet_streamer.shutdown().await;
        if let Some(srv) = server {
            srv.shutdown().await;
        }
    }

    /// Returns bootstrap metadata without exposing any stored credentials.
    pub fn bootstrap(&self) -> Result<BootstrapStatus> {
        let has_tmdb_token = self
            .tmdb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some();
        let tmdb_language =
            read_tmdb_language(&self.storage).unwrap_or_else(|_| DEFAULT_TMDB_LANGUAGE.to_owned());
        let doh = DohSettings::load(&self.storage).unwrap_or_default();
        Ok(BootstrapStatus {
            has_tmdb_token,
            tmdb_language,
            doh,
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            secret_storage_backend: self.secrets.storage_backend(),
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

        let _rebuild_guard = self
            .client_rebuild_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.secrets.set(TMDB_TOKEN_KEY, trimmed)?;
        self.storage.delete_cache_prefix(TMDB_CACHE_KEY_PREFIX)?;
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let language =
            read_tmdb_language(&self.storage).unwrap_or_else(|_| DEFAULT_TMDB_LANGUAGE.to_owned());
        let client = Arc::new(
            TmdbClient::new(
                http,
                self.tmdb_base_url.clone(),
                SecretString::from(trimmed),
                language,
            )
            .with_storage(self.storage.clone()),
        );
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = Some(client);
        self.invalidate_new_episodes_cache();

        self.bootstrap()
    }

    /// Deletes the stored TMDB token and clears the cached [`TmdbClient`].
    pub fn clear_tmdb_token(&self) -> Result<BootstrapStatus> {
        let _rebuild_guard = self
            .client_rebuild_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.secrets.delete(TMDB_TOKEN_KEY)?;
        self.storage.delete_cache_prefix(TMDB_CACHE_KEY_PREFIX)?;
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.invalidate_new_episodes_cache();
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

        let _rebuild_guard = self
            .client_rebuild_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.storage
            .set_setting(TMDB_LANGUAGE_KEY, &trimmed.to_owned())?;
        if let Some(client) = self.tmdb.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            client.set_language(trimmed);
        }
        self.invalidate_new_episodes_cache();
        Ok(trimmed.to_owned())
    }

    /// Reads persisted DNS-over-HTTPS settings.
    pub fn get_doh_settings(&self) -> Result<DohSettings> {
        DohSettings::load(&self.storage)
    }

    /// Validates, persists, and immediately applies new DNS-over-HTTPS settings to HTTP clients.
    pub fn set_doh_settings(&self, settings: DohSettings) -> Result<DohApplyResult> {
        let _rebuild_guard = self
            .client_rebuild_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let endpoint = settings.resolve_endpoint()?;
        let new_resolver =
            build_doh_resolver_with_policy(&settings, HTTP_TIMEOUT, self.url_policy)?;
        let new_http =
            build_http_client_with_resolver(HTTP_TIMEOUT, self.url_policy, new_resolver.clone())?;
        let new_download_http = build_download_http_client_with_resolver(
            DOWNLOAD_CONNECT_TIMEOUT,
            DOWNLOAD_READ_TIMEOUT,
            self.url_policy,
            new_resolver.clone(),
        )?;
        let language =
            read_tmdb_language(&self.storage).unwrap_or_else(|_| DEFAULT_TMDB_LANGUAGE.to_owned());
        let rebuilt_tmdb = match self.secrets.get(TMDB_TOKEN_KEY)? {
            Some(token) if !token.expose().trim().is_empty() => Some(Arc::new(
                TmdbClient::new(
                    new_http.clone(),
                    self.tmdb_base_url.clone(),
                    token,
                    language,
                )
                .with_storage(self.storage.clone()),
            )),
            _ => None,
        };
        let new_anilist = AniListClient::new(new_http.clone(), self.anilist_url.clone());
        let new_stremio = StremioClient::with_url_policy(new_http.clone(), self.url_policy);
        let new_skip = SkipClient::new(new_http.clone());
        let new_subtitles =
            SubtitleSearchClient::with_url_policy(new_http.clone(), self.url_policy);

        settings.save(&self.storage)?;
        let normalized = DohSettings::load(&self.storage)?;

        *self.doh_resolver.write().unwrap_or_else(|e| e.into_inner()) = new_resolver;
        *self.http.write().unwrap_or_else(|e| e.into_inner()) = new_http;
        *self.anilist.write().unwrap_or_else(|e| e.into_inner()) = new_anilist;
        *self.stremio.write().unwrap_or_else(|e| e.into_inner()) = new_stremio;
        *self.skip.write().unwrap_or_else(|e| e.into_inner()) = new_skip;
        *self.subtitles.write().unwrap_or_else(|e| e.into_inner()) = new_subtitles;
        *self.tmdb.write().unwrap_or_else(|e| e.into_inner()) = rebuilt_tmdb;
        self.downloads.update_http_client(new_download_http);

        Ok(DohApplyResult {
            ok: true,
            active_server: endpoint.map(|u| u.to_string()),
            settings: normalized,
        })
    }

    /// Probes connectivity using a fresh HTTP client built from the active DoH configuration.
    pub async fn test_doh_connection(&self) -> DohProbeDto {
        let storage = self.storage.clone();
        let url_policy = self.url_policy;
        let setup =
            tokio::task::spawn_blocking(move || -> Result<(reqwest::Client, Option<String>)> {
                let settings = DohSettings::load(&storage)?;
                let active_server = settings.resolve_endpoint()?.map(|u| u.to_string());
                let client = build_http_client_with_policy(&settings, HTTP_TIMEOUT, url_policy)?;
                Ok((client, active_server))
            })
            .await;

        let (probe_http, active_server) = match setup {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => {
                return DohProbeDto {
                    ok: false,
                    latency_ms: 0,
                    active_server: None,
                    error: Some(err.to_string()),
                };
            }
            Err(err) => {
                return DohProbeDto {
                    ok: false,
                    latency_ms: 0,
                    active_server: None,
                    error: Some(format!("DoH probe setup failed: {err}")),
                };
            }
        };

        probe_doh_connection(&probe_http, &self.probe_url, active_server, HTTP_TIMEOUT)
            .await
            .into()
    }

    /// Fetches daily trending feeds for all, movies, and TV and selects a hero item.
    /// Preserves successful feeds if one non-auth upstream request fails.
    pub async fn fetch_home_trending(&self) -> Result<HomeTrendingResponse> {
        let tmdb = self.require_tmdb()?;
        let (all_res, movies_res, tv_res) = tokio::join!(
            tmdb.fetch_value("/trending/all/day"),
            tmdb.fetch_value("/trending/movie/day"),
            tmdb.fetch_value("/trending/tv/day"),
        );

        let mut any_ok = false;
        let mut first_err: Option<CoreError> = None;
        let mut unwrap_feed = |name: &str, res: Result<Value>| -> Result<Vec<Value>> {
            match res {
                Ok(val) => {
                    any_ok = true;
                    Ok(extract_results(&val))
                }
                Err(CoreError::Unauthorized(code)) => Err(CoreError::Unauthorized(code)),
                Err(err) => {
                    tracing::warn!(feed = name, error = %err, "TMDB trending feed failed");
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    Ok(Vec::new())
                }
            }
        };

        let trending_all = unwrap_feed("all", all_res)?;
        let trending_movies = unwrap_feed("movie", movies_res)?;
        let trending_tv = unwrap_feed("tv", tv_res)?;

        if !any_ok {
            if let Some(err) = first_err {
                return Err(err);
            }
        }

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
            let detail_titles = extract_detail_titles(&detail);
            if let Some((&primary_title, fallback_titles)) = detail_titles.split_first() {
                let anilist = self
                    .anilist
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let media_opt = match anilist
                    .fetch_media_for_kind(
                        primary_title,
                        fallback_titles,
                        "ANIME",
                        Some(media_kind),
                        Some(id),
                        &self.storage,
                        now_unix_secs,
                    )
                    .await
                {
                    Ok(opt) => opt,
                    Err(err) => {
                        tracing::warn!(
                            tmdb_id = id,
                            title = primary_title,
                            error = %err,
                            "AniList metadata enrichment failed"
                        );
                        None
                    }
                };

                media_opt.map(|media| {
                    build_anilist_seasons(&media)
                        .into_iter()
                        .map(|s| {
                            json!({
                                "season_num": s.season_num,
                                "id": s.id,
                                "mal_id": s.mal_id,
                                "status": s.status,
                                "next_airing_episode": s.next_airing_episode,
                                "next_airing_at": s.next_airing_at,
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
            let mut urls_to_check: Vec<&str> = Vec::with_capacity(streams.len() * 2);
            for stream in &streams {
                if let Some(ref url) = stream.url {
                    urls_to_check.push(url.as_str());
                }
                if let Some(ref ext_url) = stream.external_url {
                    urls_to_check.push(ext_url.as_str());
                }
            }
            let decisions = check_and_record_urls(&storage_privacy, &privacy, &urls_to_check, now)?;
            let mut idx = 0usize;
            let mut filtered = Vec::with_capacity(streams.len());
            for stream in streams {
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
                if !blocked {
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
        if server.ffmpeg_bin().is_none() {
            if let Some(ffmpeg_bin) = resolve_ffmpeg_path(&self.data_dir) {
                server.set_ffmpeg_bin(ffmpeg_bin);
            } else if !self.url_policy.allows_loopback() {
                let _ = self.ensure_ffmpeg().await;
            }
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
        } else if container_requires_remux(&reg.file_name)
            || filename_suggests_audio_remux(&reg.file_name)
        {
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
        let info = self
            .magnet_streamer
            .start_stream(magnet_uri, file_idx, server)
            .await?;
        if let Ok(status) = self.magnet_streamer.get_status(&info.token) {
            if let Ok(payload) = serde_json::to_value(&status) {
                self.emit_event("magnet://status", payload);
            }
        }
        self.spawn_magnet_watcher(info.token.clone());
        Ok(info)
    }

    fn spawn_magnet_watcher(&self, token: String) {
        if !self.has_event_emitter() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let magnet_streamer = Arc::clone(&self.magnet_streamer);
        let event_emitter = Arc::clone(&self.event_emitter);
        let watchers = Arc::clone(&self.magnet_watchers);
        let token_for_task = token.clone();

        let join = runtime.spawn(async move {
            let mut last_sent: Option<MagnetStreamStatus> = None;
            loop {
                tokio::time::sleep(Duration::from_millis(1000)).await;
                let Ok(status) = magnet_streamer.get_status(&token_for_task) else {
                    break;
                };
                let changed = last_sent.as_ref().is_none_or(|prev| prev != &status);
                if changed {
                    if let Ok(payload) = serde_json::to_value(&status) {
                        let emitter = event_emitter
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone();
                        if let Some(cb) = emitter {
                            cb("magnet://status", payload);
                        }
                    }
                    last_sent = Some(status);
                }
            }
            if let Ok(mut guard) = watchers.lock() {
                guard.remove(&token_for_task);
            }
        });

        if let Ok(mut guard) = self.magnet_watchers.lock() {
            if let Some(previous) = guard.insert(token, join.abort_handle()) {
                previous.abort();
            }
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
        if let Ok(mut guard) = self.magnet_watchers.lock() {
            if let Some(handle) = guard.remove(token) {
                handle.abort();
            }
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
                .is_some_and(|origin| trimmed_target.starts_with(origin));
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

    fn invalidate_new_episodes_cache(&self) {
        *self
            .new_episodes_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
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
        let Some(tmdb) = self.tmdb.read().unwrap_or_else(|e| e.into_inner()).clone() else {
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

        let library_bg = Arc::clone(&self.library);
        let storage_bg = self.storage.clone();
        let (library_entries, progress_list) = tokio::task::spawn_blocking(move || {
            let entries = library_bg.list_entries(None).ok();
            let progress = read_all_watch_progress(&storage_bg).ok();
            (entries, progress)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("new episodes query task failed: {err}")))?;

        let mut tracked: HashMap<u64, TrackedShow> = HashMap::new();

        if let Some(entries) = library_entries {
            for entry in entries {
                if entry.media_kind != MediaKind::Tv {
                    continue;
                }
                if !matches!(
                    entry.status,
                    LibraryStatus::Watching | LibraryStatus::OnHold
                ) {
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

        if let Some(progress_list) = progress_list {
            for prog in progress_list {
                if prog.media_kind != MediaKind::Tv {
                    continue;
                }
                let se = (
                    prog.season.unwrap_or(1).max(1),
                    prog.episode.unwrap_or(1).max(1),
                );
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
                let detail = client
                    .fetch_value(&format!("/tv/{}", show.tmdb_id))
                    .await
                    .ok()?;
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
                let recent_air = match (today_date, NaiveDate::parse_from_str(air_date, "%Y-%m-%d"))
                {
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
        let saved = write_watch_progress(&self.storage, entry)?;
        self.invalidate_new_episodes_cache();
        Ok(saved)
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
        self.enforce_privacy_url_download(&req.url)?;
        self.downloads.enqueue(req)
    }

    /// Queues multiple episode or movie downloads in one batch.
    pub fn enqueue_batch_downloads(
        &self,
        reqs: Vec<EnqueueDownloadRequest>,
    ) -> std::result::Result<Vec<DownloadJob>, DownloadError> {
        for req in &reqs {
            self.enforce_privacy_url_download(&req.url)?;
        }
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
        let entry = self.library.upsert_entry(req)?;
        self.invalidate_new_episodes_cache();
        Ok(entry)
    }

    /// Deletes a Library 2.0 entry and cascades out of custom collections.
    pub fn delete_library_entry(&self, id: &str) -> std::result::Result<(), LibraryError> {
        self.library.delete_entry(id)?;
        self.invalidate_new_episodes_cache();
        Ok(())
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
        let summary = import_into_store(&self.library, format, content)?;
        self.invalidate_new_episodes_cache();
        Ok(summary)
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
        self.start_oauth_pkce_with_endpoints(
            provider,
            client_id,
            OAuthEndpoints::production(provider),
        )
        .await
    }

    /// Starts a local loopback OAuth 2.0 PKCE session against explicit [`OAuthEndpoints`].
    pub async fn start_oauth_pkce_with_endpoints(
        &self,
        provider: SyncProvider,
        client_id: &str,
        endpoints: OAuthEndpoints,
    ) -> std::result::Result<OAuthStartResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let started = start_loopback_oauth_with_policy(
            provider,
            client_id,
            endpoints,
            http,
            Arc::clone(&self.secrets),
            self.url_policy,
        )
        .await?;

        let abort_handle = started.abort_handle();
        let session = started.session;
        let result = started.result;
        let completion = started.completion;
        let completed_state = session.state.clone();

        {
            let mut guard = match self.oauth_sessions.lock() {
                Ok(guard) => guard,
                Err(_) => {
                    abort_handle.abort();
                    return Err(LibraryError::InvalidInput(
                        "oauth session mutex poisoned".to_owned(),
                    ));
                }
            };
            prune_expired_oauth_sessions(&mut guard);
            if let Some(previous) = guard.insert(
                provider,
                TrackedOAuthSession {
                    session,
                    abort_handle,
                    created_at: Instant::now(),
                },
            ) {
                previous.abort_handle.abort();
            }
        }

        let oauth_sessions = Arc::clone(&self.oauth_sessions);
        let event_emitter = Arc::clone(&self.event_emitter);
        tokio::spawn(async move {
            let outcome = completion.await;
            let event = match outcome {
                Ok(Ok(())) => {
                    if let Ok(mut guard) = oauth_sessions.lock() {
                        if guard
                            .get(&provider)
                            .is_some_and(|t| t.session.state == completed_state)
                        {
                            guard.remove(&provider);
                        }
                    }
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: true,
                        error: None,
                    })
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        provider = ?provider,
                        error = %err,
                        "OAuth loopback completion failed"
                    );
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: false,
                        error: Some(err.to_string()),
                    })
                }
                Err(join_err) if !join_err.is_cancelled() => {
                    tracing::error!(
                        provider = ?provider,
                        error = %join_err,
                        "OAuth loopback listener panicked"
                    );
                    Some(OAuthCompletedEvent {
                        provider,
                        ok: false,
                        error: Some(join_err.to_string()),
                    })
                }
                Err(_) => None,
            };
            if let Some(ev) = event {
                if let Ok(payload) = serde_json::to_value(ev) {
                    let emitter = event_emitter
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if let Some(cb) = emitter {
                        cb("oauth://completed", payload);
                    }
                }
            }
        });

        Ok(result)
    }

    /// Returns whether an unexpired pending OAuth PKCE session is tracked for `provider`.
    #[doc(hidden)]
    pub fn has_pending_oauth_session(&self, provider: SyncProvider) -> bool {
        let Ok(mut guard) = self.oauth_sessions.lock() else {
            return false;
        };
        prune_expired_oauth_sessions(&mut guard);
        guard.contains_key(&provider)
    }

    /// Completes a pending OAuth PKCE session manually from an authorization code.
    pub async fn complete_oauth_code(
        &self,
        provider: SyncProvider,
        code: &str,
    ) -> std::result::Result<(), LibraryError> {
        let session = {
            let mut guard = self.oauth_sessions.lock().map_err(|_| {
                LibraryError::InvalidInput("oauth session mutex poisoned".to_owned())
            })?;
            prune_expired_oauth_sessions(&mut guard);
            guard
                .get(&provider)
                .map(|tracked| tracked.session.clone())
                .ok_or_else(|| LibraryError::OAuth("no active OAuth PKCE session".to_owned()))?
        };
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        exchange_authorization_code_with_arc(
            provider,
            &session.client_id,
            code.trim(),
            session.verifier.expose(),
            &session.redirect_uri,
            &session.token_url,
            &http,
            Arc::clone(&self.secrets),
            self.url_policy,
        )
        .await?;

        if let Ok(mut guard) = self.oauth_sessions.lock() {
            if guard
                .get(&provider)
                .is_some_and(|tracked| tracked.session.state == session.state)
            {
                if let Some(removed) = guard.remove(&provider) {
                    removed.abort_handle.abort();
                }
            }
        }
        if let Ok(payload) = serde_json::to_value(OAuthCompletedEvent {
            provider,
            ok: true,
            error: None,
        }) {
            self.emit_event("oauth://completed", payload);
        }
        Ok(())
    }

    /// Pulls list updates from AniList or Trakt using the stored OAuth token.
    pub async fn sync_cloud_provider(
        &self,
        provider: SyncProvider,
        client_id: &str,
    ) -> std::result::Result<SyncRunResult, LibraryError> {
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let endpoints = OAuthEndpoints::production(provider);
        let result = sync_provider_from_endpoints_with_arc(
            provider,
            client_id,
            &endpoints.api_url,
            &self.library,
            Arc::clone(&self.secrets),
            &http,
            self.url_policy,
        )
        .await?;
        self.invalidate_new_episodes_cache();
        Ok(result)
    }

    /// Removes stored OAuth credentials and sync metadata for a cloud provider.
    pub fn disconnect_cloud_provider(
        &self,
        provider: SyncProvider,
    ) -> std::result::Result<(), LibraryError> {
        {
            let mut guard = self.oauth_sessions.lock().map_err(|_| {
                LibraryError::InvalidInput("oauth session mutex poisoned".to_owned())
            })?;
            if let Some(removed) = guard.remove(&provider) {
                removed.abort_handle.abort();
            }
        }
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

    /// Exports all settings, Library 2.0 snapshot, and download settings (excluding secrets)
    /// into a checksummed v2 JSON envelope and saves a local copy under `data_dir/backups`.
    pub async fn export_app_backup(&self) -> Result<AppBackupExport> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.export_app_backup_blocking())
            .await
            .map_err(|err| CoreError::Storage(format!("backup export task failed: {err}")))?
    }

    /// Validates and summarizes a backup JSON payload without modifying any database.
    pub async fn preview_app_backup(&self, backup_json: &str) -> Result<AppBackupPreview> {
        let raw = backup_json.to_owned();
        tokio::task::spawn_blocking(move || {
            let parsed = parse_and_validate_app_backup(&raw)?;
            Ok(parsed.preview)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("backup preview task failed: {err}")))?
    }

    /// Validates a backup JSON payload, writes a pre-restore safety backup, atomically restores
    /// settings, library, and download settings, and reloads live runtime clients.
    pub async fn restore_app_backup(
        &self,
        backup_json: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let state = self.clone();
        let raw = backup_json.to_owned();
        tokio::task::spawn_blocking(move || {
            state.restore_app_backup_blocking(&raw, replace_existing)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("backup restore task failed: {err}")))?
    }

    /// Lists local backup `.json` files stored in `data_dir/backups`, ordered newest-first.
    pub async fn list_local_backups(&self) -> Result<Vec<LocalBackupEntry>> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.list_local_backups_blocking())
            .await
            .map_err(|err| CoreError::Storage(format!("backup list task failed: {err}")))?
    }

    /// Validates a single local backup filename under `data_dir/backups` and restores it.
    pub async fn restore_local_backup(
        &self,
        file_name: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let state = self.clone();
        let name = file_name.to_owned();
        tokio::task::spawn_blocking(move || {
            let content = state.read_local_backup_file(&name)?;
            state.restore_app_backup_blocking(&content, replace_existing)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("local backup restore task failed: {err}")))?
    }

    /// Exports redacted diagnostic logs from `data_dir/logs` and writes a snapshot file.
    pub async fn export_diagnostic_logs(&self) -> Result<crate::logging::DiagnosticLogExport> {
        let logs_dir = self.data_dir.join("logs");
        tokio::task::spawn_blocking(move || {
            crate::logging::export_diagnostic_logs(&logs_dir, env!("CARGO_PKG_VERSION")).map_err(
                |err| CoreError::Storage(format!("failed exporting diagnostic logs: {err}")),
            )
        })
        .await
        .map_err(|err| CoreError::Storage(format!("diagnostic log export task failed: {err}")))?
    }

    fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    fn build_full_backup_payload(
        &self,
        now: DateTime<Utc>,
    ) -> Result<(String, String, usize, usize, usize)> {
        let mut settings = self.storage.export_settings_snapshot()?;
        let watch_progress = self.storage.list_watch_progress_rows()?;
        if !watch_progress.is_empty() {
            if let Some(obj) = settings.as_object_mut() {
                obj.insert(
                    WATCH_PROGRESS_KEY.to_owned(),
                    serde_json::to_value(&watch_progress)?,
                );
            }
        }
        let settings_count = settings.as_object().map_or(0, |m| m.len());
        let library = self
            .library
            .export_snapshot()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let library_entries_count = library.entries.len();
        let collections_count = library.collections.len();
        let download_settings = self
            .downloads
            .snapshot()
            .map(|s| s.settings)
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let data = json!({
            "settings": settings,
            "library": library,
            "download_settings": download_settings,
        });
        let canonical_data_bytes = serde_json::to_vec(&data)?;
        let sha256 = sha256_hex(&canonical_data_bytes);

        let envelope = json!({
            "version": 2,
            "exportedAt": now.to_rfc3339(),
            "sha256": sha256,
            "data": data,
        });
        let backup_json = serde_json::to_string_pretty(&envelope)?;
        Ok((
            backup_json,
            sha256,
            settings_count,
            library_entries_count,
            collections_count,
        ))
    }

    fn export_app_backup_blocking(&self) -> Result<AppBackupExport> {
        let _export_guard = self
            .backup_restore_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let now = Utc::now();
        let (backup_json, sha256, settings_count, library_entries_count, collections_count) =
            self.build_full_backup_payload(now)?;
        let backups_dir = self.backups_dir();
        let saved_path =
            write_backup_file_atomic(&backups_dir, FULL_BACKUP_PREFIX, &backup_json, now)?;
        prune_prefixed_backups(&backups_dir, FULL_BACKUP_PREFIX, MAX_FULL_BACKUPS);

        let file_name = saved_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        Ok(AppBackupExport {
            backup_json,
            saved_path: saved_path.to_string_lossy().into_owned(),
            file_name,
            settings_count,
            library_entries_count,
            collections_count,
            sha256,
        })
    }

    fn restore_app_backup_blocking(
        &self,
        backup_json: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let parsed = parse_and_validate_app_backup(backup_json)?;
        let _restore_guard = self
            .backup_restore_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let pre_restore_settings = self.storage.export_settings_snapshot()?;
        let pre_restore_watch_progress = self.storage.list_watch_progress_rows()?;
        let pre_restore_library = self
            .library
            .export_snapshot()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let pre_restore_dl_settings = self
            .downloads
            .settings()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let pre_restore_doh = DohSettings::load(&self.storage).unwrap_or_default();

        let target_doh = match parsed.settings.get("doh_settings") {
            Some(v) if !v.is_null() => serde_json::from_value::<DohSettings>(v.clone())?,
            _ if replace_existing => DohSettings::default(),
            _ => pre_restore_doh.clone(),
        };
        target_doh.validate()?;
        build_http_client_with_policy(&target_doh, HTTP_TIMEOUT, self.url_policy)?;

        let backups_dir = self.backups_dir();
        let now = Utc::now();
        let (safety_json, _, _, _, _) = self.build_full_backup_payload(now)?;
        let safety_path =
            write_backup_file_atomic(&backups_dir, SAFETY_BACKUP_PREFIX, &safety_json, now)?;
        prune_prefixed_backups(&backups_dir, SAFETY_BACKUP_PREFIX, MAX_FULL_BACKUPS);
        self.storage
            .backup_sqlite_to(backups_dir.join("streambert-pre-restore.sqlite.bak"))?;

        let mut settings_to_restore = parsed.settings.clone();
        let watch_progress_rows: Option<Vec<WatchProgress>> = settings_to_restore
            .as_object_mut()
            .and_then(|obj| obj.remove(WATCH_PROGRESS_KEY))
            .map(serde_json::from_value)
            .transpose()?;

        let mut settings_restored = self
            .storage
            .restore_settings_snapshot_with_mode(&settings_to_restore, replace_existing)?;

        if let Some(ref rows) = watch_progress_rows {
            if replace_existing {
                self.storage.replace_watch_progress_rows(rows, 200)?;
            } else {
                self.storage.merge_watch_progress_rows(rows, 200)?;
            }
            settings_restored += 1;
        } else if replace_existing {
            self.storage.clear_watch_progress_rows()?;
        }

        let rollback_storage_and_library = || {
            let _ = self
                .storage
                .restore_settings_snapshot_with_mode(&pre_restore_settings, true);
            let _ = self
                .storage
                .replace_watch_progress_rows(&pre_restore_watch_progress, 200);
            let _ = self.library.restore_snapshot(&pre_restore_library, true);
        };

        let (library_entries_restored, collections_restored) =
            if let Some(ref library_snapshot) = parsed.library {
                match self
                    .library
                    .restore_snapshot(library_snapshot, replace_existing)
                {
                    Ok(stats) => (stats.entries_restored, stats.collections_restored),
                    Err(err) => {
                        let _ = self
                            .storage
                            .restore_settings_snapshot_with_mode(&pre_restore_settings, true);
                        let _ = self
                            .storage
                            .replace_watch_progress_rows(&pre_restore_watch_progress, 200);
                        return Err(CoreError::Storage(format!(
                            "library restore failed (settings rolled back): {err}"
                        )));
                    }
                }
            } else {
                (0, 0)
            };

        if let Some(dl_settings) = parsed.download_settings {
            if self.downloads.update_settings(dl_settings.clone()).is_err() {
                let fallback_settings = DownloadSettings {
                    download_dir: pre_restore_dl_settings.download_dir.clone(),
                    max_concurrent: dl_settings.max_concurrent,
                    disk_quota_mb: dl_settings.disk_quota_mb,
                };
                if let Err(err) = self.downloads.update_settings(fallback_settings) {
                    rollback_storage_and_library();
                    return Err(CoreError::Storage(format!(
                        "download settings restore failed (state rolled back): {err}"
                    )));
                }
            }
        }

        // Reload persisted runtime configurations into live clients, rolling back all DBs on error.
        if let Err(err) = self.set_doh_settings(target_doh) {
            rollback_storage_and_library();
            let _ = self
                .downloads
                .update_settings(pre_restore_dl_settings.clone());
            let _ = self.set_doh_settings(pre_restore_doh);
            return Err(CoreError::Storage(format!(
                "DoH settings restore failed (state rolled back): {err}"
            )));
        }
        let discord = match DiscordRpcSettings::load(&self.storage) {
            Ok(loaded) => loaded,
            Err(err) => {
                rollback_storage_and_library();
                let _ = self
                    .downloads
                    .update_settings(pre_restore_dl_settings.clone());
                let _ = self.set_doh_settings(pre_restore_doh);
                return Err(CoreError::Storage(format!(
                    "Discord RPC settings restore failed (state rolled back): {err}"
                )));
            }
        };
        let _ = self.discord_rpc.apply_settings(discord);
        self.invalidate_new_episodes_cache();

        Ok(AppBackupRestoreResult {
            settings_restored,
            library_entries_restored,
            collections_restored,
            safety_backup_path: safety_path.to_string_lossy().into_owned(),
        })
    }

    fn list_local_backups_blocking(&self) -> Result<Vec<LocalBackupEntry>> {
        let dir = self.backups_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<(std::time::SystemTime, LocalBackupEntry)> = Vec::new();
        for item in std::fs::read_dir(&dir)? {
            let item = item?;
            let file_type = item.file_type()?;
            if !file_type.is_file() {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(BACKUP_EXT) {
                continue;
            }
            let meta = item.metadata()?;
            let modified_sys = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            let modified_at = DateTime::<Utc>::from(modified_sys).to_rfc3339();
            entries.push((
                modified_sys,
                LocalBackupEntry {
                    file_name: name,
                    size_bytes: meta.len(),
                    modified_at,
                },
            ));
        }
        entries.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.file_name.cmp(&a.1.file_name))
        });
        Ok(entries.into_iter().map(|(_, entry)| entry).collect())
    }

    fn read_local_backup_file(&self, file_name: &str) -> Result<String> {
        let trimmed = file_name.trim();
        if trimmed.is_empty()
            || file_name.contains('\0')
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.starts_with('.')
            || !trimmed.to_ascii_lowercase().ends_with(BACKUP_EXT)
        {
            return Err(CoreError::InvalidConfig(
                "invalid local backup filename".to_owned(),
            ));
        }
        let mut components = Path::new(trimmed).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(CoreError::InvalidConfig(
                    "local backup filename must be a single basename".to_owned(),
                ));
            }
        }

        let backups_dir = self.backups_dir();
        let backups_canon = std::fs::canonicalize(&backups_dir)
            .map_err(|_| CoreError::InvalidConfig("backups directory does not exist".to_owned()))?;
        let candidate = backups_canon.join(trimmed);
        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|_| CoreError::InvalidConfig(format!("backup file not found: {trimmed}")))?;
        if !canonical.starts_with(&backups_canon) || !canonical.is_file() {
            return Err(CoreError::InvalidConfig(
                "invalid local backup file path".to_owned(),
            ));
        }
        let meta = std::fs::metadata(&canonical)?;
        if meta.len() > MAX_APP_BACKUP_BYTES as u64 {
            return Err(CoreError::Parse(format!(
                "backup file exceeds maximum size of {MAX_APP_BACKUP_BYTES} bytes"
            )));
        }
        let bytes = std::fs::read(&canonical)?;
        String::from_utf8(bytes)
            .map_err(|err| CoreError::Parse(format!("backup file is not valid UTF-8: {err}")))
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

    fn enforce_privacy_url_core(&self, url: &str) -> Result<()> {
        let settings = PrivacyFilterSettings::load(&self.storage)?;
        let decision = check_and_record_url(&self.storage, &settings, url, Utc::now().timestamp())?;
        match decision {
            FilterDecision::Allowed => Ok(()),
            FilterDecision::Blocked { domain, reason } => Err(CoreError::InvalidConfig(format!(
                "blocked by privacy filter ({reason}): {domain}"
            ))),
        }
    }

    fn enforce_privacy_url_media(&self, url: &str) -> std::result::Result<(), MediaError> {
        self.enforce_privacy_url_core(url).map_err(MediaError::from)
    }

    fn enforce_privacy_url_download(&self, url: &str) -> std::result::Result<(), DownloadError> {
        self.enforce_privacy_url_core(url)
            .map_err(DownloadError::from)
    }

    fn validate_local_media_path(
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

fn prune_expired_oauth_sessions(sessions: &mut HashMap<SyncProvider, TrackedOAuthSession>) {
    let expired: Vec<SyncProvider> = sessions
        .iter()
        .filter(|(_, tracked)| tracked.created_at.elapsed() > OAUTH_SESSION_TTL)
        .map(|(provider, _)| *provider)
        .collect();
    for provider in expired {
        if let Some(removed) = sessions.remove(&provider) {
            removed.abort_handle.abort();
        }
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

fn extract_detail_titles(detail: &Value) -> Vec<&str> {
    let mut titles: Vec<&str> = Vec::new();
    for key in ["title", "name", "original_title", "original_name"] {
        if let Some(candidate) = detail.get(key).and_then(Value::as_str).map(str::trim) {
            if !candidate.is_empty()
                && !titles
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(candidate))
            {
                titles.push(candidate);
            }
        }
    }
    titles
}

struct ParsedAppBackup {
    preview: AppBackupPreview,
    settings: Value,
    library: Option<LibraryBackupSnapshot>,
    download_settings: Option<DownloadSettings>,
}

fn parse_and_validate_app_backup(raw_json: &str) -> Result<ParsedAppBackup> {
    if raw_json.len() > MAX_APP_BACKUP_BYTES {
        return Err(CoreError::Parse(format!(
            "backup JSON exceeds maximum size of {MAX_APP_BACKUP_BYTES} bytes"
        )));
    }
    let envelope: Value = serde_json::from_str(raw_json)?;
    let version = envelope
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CoreError::Parse("backup envelope missing integer version".to_owned()))?;
    if !matches!(version, 1 | 2) {
        return Err(CoreError::Parse(format!(
            "unsupported backup version: {version}"
        )));
    }
    let exported_at = envelope
        .get("exportedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let data = envelope
        .get("data")
        .ok_or_else(|| CoreError::Parse("backup envelope missing data payload".to_owned()))?;
    if !data.is_object() {
        return Err(CoreError::Parse(
            "backup data payload must be a JSON object".to_owned(),
        ));
    }

    let sha256_verified = match envelope.get("sha256").and_then(Value::as_str) {
        Some(expected) => {
            let canonical_bytes = serde_json::to_vec(data)?;
            if !verify_sha256_hex(&canonical_bytes, expected) {
                return Err(CoreError::Parse(
                    "backup SHA-256 checksum mismatch".to_owned(),
                ));
            }
            true
        }
        None => {
            if version == 2 {
                return Err(CoreError::Parse(
                    "v2 backup envelope is missing required sha256 checksum".to_owned(),
                ));
            }
            false
        }
    };

    let has_structured_keys = data.get("settings").is_some()
        || data.get("library").is_some()
        || data.get("download_settings").is_some();

    let settings = if let Some(s) = data.get("settings") {
        s.clone()
    } else if version == 1 && !has_structured_keys {
        data.clone()
    } else {
        Value::Object(serde_json::Map::new())
    };
    let settings_obj = settings.as_object().ok_or_else(|| {
        CoreError::Parse("backup settings payload must be a JSON object".to_owned())
    })?;
    if settings_obj.keys().any(|k| k.trim().is_empty()) {
        return Err(CoreError::Parse(
            "backup settings contains an empty key".to_owned(),
        ));
    }
    if let Some(raw_doh) = settings_obj.get("doh_settings") {
        if raw_doh.is_null() {
            return Err(CoreError::Parse(
                "backup contains null doh_settings".to_owned(),
            ));
        }
        let doh: DohSettings = serde_json::from_value(raw_doh.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed doh_settings: {err}"))
        })?;
        doh.validate()?;
    }
    if let Some(raw_discord) = settings_obj.get("discord_rpc_settings") {
        if raw_discord.is_null() {
            return Err(CoreError::Parse(
                "backup contains null discord_rpc_settings".to_owned(),
            ));
        }
        let _: DiscordRpcSettings = serde_json::from_value(raw_discord.clone()).map_err(|err| {
            CoreError::Parse(format!(
                "backup contains malformed discord_rpc_settings: {err}"
            ))
        })?;
    }
    if let Some(raw_lang) = settings_obj.get(TMDB_LANGUAGE_KEY) {
        if raw_lang.is_null() {
            return Err(CoreError::Parse(
                "backup contains null tmdb_language".to_owned(),
            ));
        }
        let lang: String = serde_json::from_value(raw_lang.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed tmdb_language: {err}"))
        })?;
        if lang.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup contains empty tmdb_language".to_owned(),
            ));
        }
    }
    if let Some(raw_privacy) = settings_obj.get(PRIVACY_SETTINGS_KEY) {
        if raw_privacy.is_null() {
            return Err(CoreError::Parse(
                "backup contains null privacy_filter_settings".to_owned(),
            ));
        }
        let _: PrivacyFilterSettings =
            serde_json::from_value(raw_privacy.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed privacy_filter_settings: {err}"
                ))
            })?;
    }
    if let Some(raw_privacy_stats) = settings_obj.get(PRIVACY_STATS_KEY) {
        if raw_privacy_stats.is_null() {
            return Err(CoreError::Parse(
                "backup contains null privacy_block_stats".to_owned(),
            ));
        }
        let _: StoredPrivacyStats =
            serde_json::from_value(raw_privacy_stats.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed privacy_block_stats: {err}"
                ))
            })?;
    }
    if let Some(raw_addons) = settings_obj.get(STREMIO_ADDONS_KEY) {
        if raw_addons.is_null() {
            return Err(CoreError::Parse(
                "backup contains null stremio_addons".to_owned(),
            ));
        }
        let _: Vec<StremioAddon> = serde_json::from_value(raw_addons.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed stremio_addons: {err}"))
        })?;
    }
    if let Some(raw_progress) = settings_obj.get(WATCH_PROGRESS_KEY) {
        if raw_progress.is_null() {
            return Err(CoreError::Parse(
                "backup contains null watch_progress_v1".to_owned(),
            ));
        }
        let _: Vec<WatchProgress> =
            serde_json::from_value(raw_progress.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed watch_progress_v1: {err}"
                ))
            })?;
    }

    let library: Option<LibraryBackupSnapshot> = match data.get("library") {
        Some(v) if !v.is_null() => {
            let snap: LibraryBackupSnapshot = serde_json::from_value(v.clone())?;
            validate_library_snapshot_preview(&snap)?;
            Some(snap)
        }
        _ => None,
    };

    let download_settings: Option<DownloadSettings> = match data.get("download_settings") {
        Some(v) if !v.is_null() => {
            let ds: DownloadSettings = serde_json::from_value(v.clone())?;
            if ds.download_dir.contains('\0') {
                return Err(CoreError::Parse(
                    "backup download_dir contains invalid null byte".to_owned(),
                ));
            }
            Some(ds)
        }
        _ => None,
    };

    let preview = AppBackupPreview {
        version,
        exported_at,
        sha256_verified,
        settings_count: settings_obj.len(),
        library_entries_count: library.as_ref().map_or(0, |l| l.entries.len()),
        collections_count: library.as_ref().map_or(0, |l| l.collections.len()),
        has_download_settings: download_settings.is_some(),
    };

    Ok(ParsedAppBackup {
        preview,
        settings,
        library,
        download_settings,
    })
}

fn validate_library_snapshot_preview(snapshot: &LibraryBackupSnapshot) -> Result<()> {
    let mut entry_ids = HashSet::with_capacity(snapshot.entries.len());
    for entry in &snapshot.entries {
        let id = entry.id.trim();
        if id.is_empty() || entry.title.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup library entry has empty id or title".to_owned(),
            ));
        }
        if !entry_ids.insert(id) {
            return Err(CoreError::Parse(format!(
                "backup library contains duplicate entry id '{id}'"
            )));
        }
        if let Some(rating) = entry.rating {
            if !(1..=10).contains(&rating) {
                return Err(CoreError::Parse(format!(
                    "backup library entry '{id}' has out-of-range rating {rating}"
                )));
            }
        }
    }
    let mut col_ids = HashSet::with_capacity(snapshot.collections.len());
    for col in &snapshot.collections {
        let id = col.id.trim();
        if id.is_empty() || col.name.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup library collection has empty id or name".to_owned(),
            ));
        }
        if !col_ids.insert(id) {
            return Err(CoreError::Parse(format!(
                "backup library contains duplicate collection id '{id}'"
            )));
        }
        if col.entry_ids.iter().any(|eid| eid.trim().is_empty()) {
            return Err(CoreError::Parse(format!(
                "backup library collection '{id}' contains an empty entry_id"
            )));
        }
    }
    Ok(())
}

fn write_backup_file_atomic(
    dir: &Path,
    prefix: &str,
    contents: &str,
    now: DateTime<Utc>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let base = format!("{prefix}{}", now.format("%Y-%m-%dT%H-%M-%S"));
    let millis = now.timestamp_subsec_millis();
    let mut target = dir.join(format!("{base}_{millis:03}{BACKUP_EXT}"));
    if target.exists() {
        for attempt in 1_u32..1000 {
            let candidate = dir.join(format!("{base}_{millis:03}_{attempt:03}{BACKUP_EXT}"));
            if !candidate.exists() {
                target = candidate;
                break;
            }
        }
    }
    let seq = BACKUP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".backup-tmp-{}-{seq}.tmp", std::process::id()));
    let write_res = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, &target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }
    Ok(target)
}

fn prune_prefixed_backups(dir: &Path, prefix: &str, keep_count: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            if !e.file_type().ok()?.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(prefix) && name.ends_with(BACKUP_EXT) {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old_path) in files.into_iter().skip(keep_count.max(1)) {
        let _ = std::fs::remove_file(old_path);
    }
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

    #[tokio::test]
    async fn test_validate_local_media_path_blocks_custom_download_dir_p2p_and_allows_downloads() {
        let app_dir = TempDir::new().unwrap();
        let custom_dl_dir = TempDir::new().unwrap();

        let state = AppState::for_app_data_dir(app_dir.path()).unwrap();
        state
            .update_download_settings(DownloadSettings {
                download_dir: custom_dl_dir.path().to_string_lossy().into_owned(),
                max_concurrent: 2,
                disk_quota_mb: 0,
            })
            .unwrap();

        let custom_p2p_dir = custom_dl_dir.path().join(".p2p").join("job-1");
        std::fs::create_dir_all(&custom_p2p_dir).unwrap();
        let custom_p2p_file = custom_p2p_dir.join("staging.mkv");
        std::fs::write(&custom_p2p_file, b"matroska").unwrap();

        let custom_ok_file = custom_dl_dir.path().join("episode.mp4");
        std::fs::write(&custom_ok_file, b"mp4").unwrap();

        let custom_nested_p2p_dir = custom_dl_dir
            .path()
            .join("subfolder")
            .join(".p2p")
            .join("job-3");
        std::fs::create_dir_all(&custom_nested_p2p_dir).unwrap();
        let custom_nested_p2p_file = custom_nested_p2p_dir.join("staging.mkv");
        std::fs::write(&custom_nested_p2p_file, b"matroska").unwrap();

        let default_nested_sub = app_dir.path().join("downloads").join("subfolder");
        let default_nested_p2p_dir = default_nested_sub.join(".p2p").join("job-nested");
        std::fs::create_dir_all(&default_nested_p2p_dir).unwrap();
        let default_nested_p2p_file = default_nested_p2p_dir.join("staging.mkv");
        let default_dotted_ok_file = default_nested_sub.join("show.p2p.mp4");
        std::fs::write(&default_nested_p2p_file, b"matroska").unwrap();
        std::fs::write(&default_dotted_ok_file, b"mp4").unwrap();

        let custom_p2p_err = state
            .validate_local_media_path(custom_p2p_file.to_str().unwrap())
            .expect_err("custom download_dir/.p2p file must be rejected");
        assert!(custom_p2p_err.to_string().contains("not permitted"));
        assert!(state
            .validate_local_media_path(custom_nested_p2p_file.to_str().unwrap())
            .expect_err("nested custom download_dir/subfolder/.p2p must be rejected")
            .to_string()
            .contains("not permitted"));
        assert!(state
            .validate_local_media_path(default_nested_p2p_file.to_str().unwrap())
            .expect_err("nested data_dir/downloads/subfolder/.p2p must be rejected")
            .to_string()
            .contains("not permitted"));
        assert!(state
            .validate_local_media_path(custom_ok_file.to_str().unwrap())
            .is_ok());
        assert!(state
            .validate_local_media_path(default_dotted_ok_file.to_str().unwrap())
            .is_ok());

        let db_file = app_dir.path().join("streambert.db");
        assert!(db_file.exists());
        let db_err = state
            .validate_local_media_path(db_file.to_str().unwrap())
            .expect_err("internal streambert.db must be rejected");
        assert!(db_err.to_string().contains("not permitted"));

        #[cfg(windows)]
        {
            let mixed_dl_dir = app_dir.path().join("Downloads");
            let mixed_p2p_dir = mixed_dl_dir.join(".P2P").join("job-2");
            std::fs::create_dir_all(&mixed_p2p_dir).unwrap();
            let mixed_ok_file = mixed_dl_dir.join("movie.mp4");
            let mixed_p2p_file = mixed_p2p_dir.join("staging.mkv");
            std::fs::write(&mixed_ok_file, b"mp4").unwrap();
            std::fs::write(&mixed_p2p_file, b"matroska").unwrap();

            let upper_app_dir =
                PathBuf::from(app_dir.path().to_string_lossy().to_ascii_uppercase());
            let case_state = AppState::for_app_data_dir(&upper_app_dir).unwrap();
            assert!(case_state
                .validate_local_media_path(mixed_ok_file.to_str().unwrap())
                .is_ok());
            assert!(case_state
                .validate_local_media_path(mixed_p2p_file.to_str().unwrap())
                .expect_err("case-mismatched .P2P under Downloads must be rejected")
                .to_string()
                .contains("not permitted"));
            assert!(case_state
                .validate_local_media_path(db_file.to_str().unwrap())
                .expect_err("case-mismatched internal streambert.db must be rejected")
                .to_string()
                .contains("not permitted"));
            case_state.shutdown().await;
        }

        #[cfg(not(windows))]
        {
            let default_dl_dir = app_dir.path().join("downloads");
            let default_p2p_dir = default_dl_dir.join(".p2p").join("job-2");
            std::fs::create_dir_all(&default_p2p_dir).unwrap();
            let default_ok_file = default_dl_dir.join("movie.mp4");
            let default_p2p_file = default_p2p_dir.join("staging.mkv");
            std::fs::write(&default_ok_file, b"mp4").unwrap();
            std::fs::write(&default_p2p_file, b"matroska").unwrap();

            assert!(state
                .validate_local_media_path(default_ok_file.to_str().unwrap())
                .is_ok());
            assert!(state
                .validate_local_media_path(default_p2p_file.to_str().unwrap())
                .expect_err("default downloads/.p2p must be rejected")
                .to_string()
                .contains("not permitted"));
        }

        state.shutdown().await;
    }

    #[tokio::test]
    async fn register_local_media_registers_probed_audio_tracks_for_remux_copy() {
        let dir = TempDir::new().unwrap();
        let dl_dir = dir.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();
        let ts_path = dl_dir.join("sample.ts");
        let mut ts_bytes = vec![0u8; 376];
        ts_bytes[0] = 0x47;
        ts_bytes[188] = 0x47;
        std::fs::write(&ts_path, &ts_bytes).unwrap();

        let fake_ffmpeg = if cfg!(target_os = "windows") {
            let p = dir.path().join("ffmpeg_mock.cmd");
            std::fs::write(
                &p,
                "@echo off\r\necho %* | findstr /C:\"-analyzeduration\" >nul\r\nif %errorlevel%==0 (\r\n  1>&2 echo Duration: 00:10:00.00, start: 0.000000, bitrate: 1500 kb/s\r\n  1>&2 echo Stream #0:0: Video: h264, yuv420p, 1920x1080\r\n  1>&2 echo Stream #0:1^(eng^): Audio: aac, 48000 Hz, stereo, fltp\r\n  1>&2 echo Stream #0:2^(jpn^): Audio: eac3, 48000 Hz, 5.1, fltp\r\n  exit /b 1\r\n)\r\necho %*\r\n",
            )
            .unwrap();
            p
        } else {
            let p = dir.path().join("ffmpeg_mock.sh");
            std::fs::write(
                &p,
                "#!/bin/sh\ncase \"$*\" in\n  *-analyzeduration*)\n    printf 'Duration: 00:10:00.00, start: 0.000000, bitrate: 1500 kb/s\\nStream #0:0: Video: h264, yuv420p, 1920x1080\\nStream #0:1(eng): Audio: aac, 48000 Hz, stereo, fltp\\nStream #0:2(jpn): Audio: eac3, 48000 Hz, 5.1, fltp\\n' 1>&2\n    exit 1\n    ;;\nesac\nprintf '%s\\n' \"$*\"\n",
            )
            .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };

        let state = AppState::for_app_data_dir(dir.path()).unwrap();
        let server = state.ensure_media_server().await.unwrap();
        server.set_ffmpeg_bin(fake_ffmpeg);

        let reg = state
            .register_local_media(ts_path.to_str().unwrap())
            .await
            .unwrap();
        assert_eq!(reg.audio_tracks.len(), 2);
        assert_eq!(reg.audio_tracks[0].codec, "aac");
        assert_eq!(reg.audio_tracks[1].codec, "eac3");

        let remux_base = reg.remux_url.as_deref().unwrap();
        let client = reqwest::Client::new();

        let copy_resp = client
            .get(format!("{remux_base}?audio=0"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(copy_resp.contains("-c:a copy"), "got: {copy_resp}");
        assert!(
            copy_resp.contains("-bsf:a aac_adtstoasc"),
            "got: {copy_resp}"
        );

        let transcode_resp = client
            .get(format!("{remux_base}?audio=1"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(
            transcode_resp.contains("-c:a aac -ac 2 -b:a 192k"),
            "got: {transcode_resp}"
        );
        assert!(
            !transcode_resp.contains("-bsf:a aac_adtstoasc"),
            "got: {transcode_resp}"
        );

        state.shutdown().await;
    }
}
