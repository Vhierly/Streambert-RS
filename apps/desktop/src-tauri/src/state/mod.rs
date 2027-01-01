use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use streambert_core::catalog::anilist::{AniListClient, DEFAULT_ANILIST_URL};
use streambert_core::catalog::tmdb::{TmdbClient, DEFAULT_TMDB_BASE, TMDB_CACHE_KEY_PREFIX};
use streambert_core::discord_rpc::{
    DiscordActivity, DiscordRpcManager, DiscordRpcSettings, DiscordRpcStatus,
    DEFAULT_DISCORD_APP_ICON_URL,
};
use streambert_core::doh::resolver::{
    build_doh_resolver_with_policy, build_download_http_client_with_resolver,
    build_http_client_with_policy, build_http_client_with_resolver, probe_doh_connection,
    DohProbeResult, DohResolver, DEFAULT_PROBE_URL,
};
use streambert_core::doh::DohSettings;
use streambert_core::error::{CoreError, Result};
use streambert_core::privacy::{
    check_and_record_url, load_privacy_stats, reset_privacy_stats, FilterDecision,
    PrivacyBlockStats, PrivacyFilterSettings,
};
use streambert_core::secrets::{
    FallbackSecretStore, FileSecretStore, KeyringSecretStore, SecretStorageBackend, SecretStore,
    SecretString, TMDB_TOKEN_KEY,
};
use streambert_core::storage::Storage;
use streambert_core::url_guard::UrlPolicy;
use streambert_downloads::{DownloadError, DownloadManager, DownloadStore};
use streambert_library::{LibraryStore, SyncProvider};
use streambert_media::error::MediaError;
use streambert_media::server::LocalMediaServer;
use streambert_media::skip::SkipClient;
use streambert_media::stremio::StremioClient;
use streambert_media::subtitles::SubtitleSearchClient;
use streambert_media::torrent::MagnetStreamer;
use tokio::sync::OnceCell;

mod backup;
mod catalog;
mod downloads;
mod library;
mod media;
mod oauth;
#[cfg(test)]
mod tests;

pub use backup::{
    AppBackupExport, AppBackupPreview, AppBackupRestoreResult, AutoBackupSettings, LocalBackupEntry,
};
pub use catalog::{DiscoverResponse, HomeTrendingResponse, NewEpisodeAlert, SmartSearchResponse};
pub use media::WatchProgressSyncMeta;
pub use oauth::OAuthCompletedEvent;

use oauth::TrackedOAuthSession;

pub(super) const TMDB_LANGUAGE_KEY: &str = "tmdb_language";
pub(super) const DEFAULT_TMDB_LANGUAGE: &str = "en-US";
pub(super) const HTTP_TIMEOUT: Duration = Duration::from_secs(12);
const DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const NEW_EPISODES_CACHE_TTL_SECS: i64 = 900;

type NewEpisodesCache = Arc<RwLock<Option<(i64, Vec<NewEpisodeAlert>)>>>;

/// Callback used to push backend state transitions to the Tauri event bus.
pub type AppEventEmitter = Arc<dyn Fn(&str, Value) + Send + Sync>;

#[derive(Clone)]
enum FfmpegLookup {
    Default,
    Fixed(Option<PathBuf>),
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
    magnet_watchers: Arc<Mutex<HashMap<String, tokio::task::JoinHandle<()>>>>,
    background_shutdown: Arc<tokio::sync::watch::Sender<bool>>,
    background_tasks: Arc<Mutex<Vec<tauri::async_runtime::JoinHandle<()>>>>,
    event_emitter: Arc<RwLock<Option<AppEventEmitter>>>,
    new_episodes_cache: NewEpisodesCache,
    client_rebuild_lock: Arc<Mutex<()>>,
    backup_restore_lock: Arc<Mutex<()>>,
    url_policy: UrlPolicy,
    data_dir: PathBuf,
    ffmpeg_lookup: Arc<RwLock<FfmpegLookup>>,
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
        downloads.set_privacy_storage(storage.clone());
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
            background_shutdown: Arc::new(tokio::sync::watch::channel(false).0),
            background_tasks: Arc::new(Mutex::new(Vec::new())),
            event_emitter: Arc::new(RwLock::new(None)),
            new_episodes_cache: Arc::new(RwLock::new(None)),
            client_rebuild_lock: Arc::new(Mutex::new(())),
            backup_restore_lock: Arc::new(Mutex::new(())),
            url_policy,
            data_dir,
            ffmpeg_lookup: Arc::new(RwLock::new(FfmpegLookup::Default)),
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
        let state = self.clone();
        self.downloads
            .set_snapshot_listener(Arc::new(move |snapshot| {
                if let Ok(payload) = serde_json::to_value(snapshot) {
                    state.emit_event("downloads://snapshot", payload);
                }
            }));
    }

    pub(super) fn is_shutting_down(&self) -> bool {
        *self.background_shutdown.borrow()
    }

    pub(super) fn emit_event(&self, event: &str, payload: Value) {
        // Hold the watch read guard across the callback so `shutdown()` cannot
        // flip the flag and start teardown while an event is being emitted.
        let shutdown = self.background_shutdown.borrow();
        if *shutdown {
            return;
        }
        let emitter = self
            .event_emitter
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cb) = emitter {
            cb(event, payload);
        }
    }

    pub(super) fn has_event_emitter(&self) -> bool {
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

    /// Registers a background task so `shutdown()` cancels it via the shared
    /// shutdown signal and joins its handle. Returns `false` once shutdown has begun.
    pub(super) fn spawn_background_task<F>(&self, future: F) -> bool
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let mut tasks = self
            .background_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.is_shutting_down() {
            return false;
        }
        tasks.retain(|handle| !handle.inner().is_finished());
        tasks.push(tauri::async_runtime::spawn(future));
        true
    }

    /// Spawns the periodic automatic-backup ticker as a tracked background task.
    pub fn spawn_auto_backup_ticker(&self, interval: Duration) {
        let state = self.clone();
        let mut shutdown_rx = self.background_shutdown.subscribe();
        self.spawn_background_task(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    _ = ticker.tick() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                        if let Err(err) = state.run_due_auto_backup().await {
                            tracing::warn!(error = %err, "automatic local backup check failed");
                        }
                    }
                }
            }
        });
    }

    /// Gracefully shuts down tracked background tasks, Discord RPC, OAuth listeners,
    /// downloads, P2P streamer, and media server.
    pub async fn shutdown(&self) {
        let _ = self.background_shutdown.send_replace(true);
        // Stop producers (OAuth loopback listeners and magnet watchers) before
        // joining tasks that may await them, then tear down shared resources.
        if let Ok(mut guard) = self.oauth_sessions.lock() {
            for (_, tracked) in guard.drain() {
                tracked.abort_handle.abort();
            }
        }
        let magnet_handles: Vec<_> = self
            .magnet_watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, handle)| handle)
            .collect();
        for handle in &magnet_handles {
            handle.abort();
        }
        let background_handles: Vec<_> = self
            .background_tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for handle in background_handles {
            let _ = handle.await;
        }
        for handle in magnet_handles {
            let _ = handle.await;
        }
        let _ = self.discord_rpc.shutdown();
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
        // Clear cached TMDB responses before persisting the secret so a cache
        // failure cannot leave a new token paired with stale cached data.
        self.storage.delete_cache_prefix(TMDB_CACHE_KEY_PREFIX)?;
        self.secrets.set(TMDB_TOKEN_KEY, trimmed)?;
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

    /// Validates an explicit TMDB token, or the stored token when omitted, without persisting it.
    pub async fn test_tmdb_token(&self, token: Option<&str>) -> Result<()> {
        let explicit = token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let effective = match explicit {
            Some(t) => t,
            None => self
                .secrets
                .get(TMDB_TOKEN_KEY)?
                .map(|s| s.expose().trim().to_owned())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CoreError::InvalidConfig("TMDB token is not configured".to_owned())
                })?,
        };
        let http = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let language =
            read_tmdb_language(&self.storage).unwrap_or_else(|_| DEFAULT_TMDB_LANGUAGE.to_owned());
        let client = TmdbClient::new(
            http,
            self.tmdb_base_url.clone(),
            SecretString::from(effective),
            language,
        );
        client.validate_token().await
    }

    /// Deletes the stored TMDB token and clears the cached [`TmdbClient`].
    pub fn clear_tmdb_token(&self) -> Result<BootstrapStatus> {
        let _rebuild_guard = self
            .client_rebuild_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Clear cached TMDB responses first so a failed cache deletion leaves
        // both the stored secret and the active client untouched.
        self.storage.delete_cache_prefix(TMDB_CACHE_KEY_PREFIX)?;
        self.secrets.delete(TMDB_TOKEN_KEY)?;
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

    pub(super) fn invalidate_new_episodes_cache(&self) {
        *self
            .new_episodes_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn require_tmdb(&self) -> Result<Arc<TmdbClient>> {
        self.tmdb
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(CoreError::Unauthorized(401))
    }

    pub(super) fn enforce_privacy_url_core(&self, url: &str) -> Result<()> {
        let settings = PrivacyFilterSettings::load(&self.storage)?;
        let decision = check_and_record_url(&self.storage, &settings, url, Utc::now().timestamp())?;
        match decision {
            FilterDecision::Allowed => Ok(()),
            FilterDecision::Blocked { domain, reason } => Err(CoreError::InvalidConfig(format!(
                "blocked by privacy filter ({reason}): {domain}"
            ))),
        }
    }

    pub(super) fn enforce_privacy_url_media(
        &self,
        url: &str,
    ) -> std::result::Result<(), MediaError> {
        self.enforce_privacy_url_core(url).map_err(MediaError::from)
    }

    pub(super) fn enforce_privacy_url_download(
        &self,
        url: &str,
    ) -> std::result::Result<(), DownloadError> {
        self.enforce_privacy_url_core(url)
            .map_err(DownloadError::from)
    }
}

fn read_tmdb_language(storage: &Storage) -> Result<String> {
    Ok(storage
        .get_setting::<String>(TMDB_LANGUAGE_KEY)?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TMDB_LANGUAGE.to_owned()))
}
