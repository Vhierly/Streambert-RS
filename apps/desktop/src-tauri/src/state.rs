use std::fmt;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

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
use streambert_core::doh::resolver::{
    build_http_client, probe_doh_connection, DohProbeResult, DEFAULT_PROBE_URL,
};
use streambert_core::doh::DohSettings;
use streambert_core::error::{CoreError, Result};
use streambert_core::secrets::{KeyringSecretStore, SecretStore, SecretString, TMDB_TOKEN_KEY};
use streambert_core::storage::Storage;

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
        let tmdb_base_url = tmdb_base_url.into();
        let anilist_url = anilist_url.into();
        let probe_url = probe_url.into();

        let doh = DohSettings::load(&storage)?;
        let language = read_tmdb_language(&storage)?;
        let http = build_http_client(&doh, HTTP_TIMEOUT)?;
        let tmdb_client =
            match secrets.get(TMDB_TOKEN_KEY)? {
                Some(token) if !token.expose().trim().is_empty() => Some(Arc::new(
                    TmdbClient::new(http.clone(), tmdb_base_url.clone(), token, language),
                )),
                _ => None,
            };
        let anilist_client = AniListClient::new(http.clone(), anilist_url.clone());

        Ok(Self {
            storage,
            secrets,
            http: RwLock::new(http),
            tmdb: RwLock::new(tmdb_client),
            anilist: RwLock::new(anilist_client),
            tmdb_base_url,
            anilist_url,
            probe_url,
        })
    }

    /// Initializes [`AppState`] inside the OS app data directory using SQLite and keyring storage.
    pub fn for_app_data_dir(dir: &Path) -> Result<Self> {
        let storage = Storage::open(dir.join("streambert.db"))?;
        let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::default());
        Self::new(
            storage,
            secrets,
            DEFAULT_TMDB_BASE,
            DEFAULT_ANILIST_URL,
            DEFAULT_PROBE_URL,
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
                format!("/movie/{id}?append_to_response=credits,recommendations,videos")
            }
            MediaKind::Tv => {
                format!("/tv/{id}?append_to_response=credits,recommendations,videos,episode_groups")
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
