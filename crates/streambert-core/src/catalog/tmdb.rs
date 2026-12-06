use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;
use url::form_urlencoded::Serializer;

use crate::catalog::parse_retry_after;
use crate::discover::{build_discover_path, ExploreFilters};
use crate::error::{CoreError, Result};
use crate::secrets::SecretString;
use crate::storage::Storage;
use crate::url_guard::read_bounded_bytes;

/// Default TMDB v3 API base URL.
pub const DEFAULT_TMDB_BASE: &str = "https://api.themoviedb.org/3";

/// Base URL for TMDB image assets.
pub const TMDB_IMG_BASE: &str = "https://image.tmdb.org/t/p";

/// Maximum concurrent in-flight HTTP requests allowed for TMDB.
pub const TMDB_MAX_INFLIGHT: usize = 4;

/// In-memory TTL in seconds for TMDB responses.
pub const TMDB_CACHE_TTL_SECS: u64 = 300;

/// Persistent SQLite TTL in seconds for TMDB TV episode groups (7 days).
pub const EPISODE_GROUP_TTL_SECS: i64 = 7 * 24 * 60 * 60;

const MAX_CACHE_ENTRIES: usize = 80;
const MAX_TMDB_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 2048;
const MAX_RETRY_ATTEMPTS: usize = 2;

/// Builds a full TMDB image URL for the given path and size segment.
pub fn img_url(path: Option<&str>, size: &str) -> Option<String> {
    let trimmed = path?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') {
        Some(format!("{TMDB_IMG_BASE}/{size}{trimmed}"))
    } else {
        Some(format!("{TMDB_IMG_BASE}/{size}/{trimmed}"))
    }
}

/// Async TMDB API v3 client with concurrency limiting and in-memory TTL caching.
pub struct TmdbClient {
    http: reqwest::Client,
    base_url: String,
    token: SecretString,
    language: RwLock<String>,
    cache: RwLock<HashMap<String, (serde_json::Value, Instant)>>,
    semaphore: Arc<Semaphore>,
}

impl fmt::Debug for TmdbClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TmdbClient")
            .field("base_url", &self.base_url)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl TmdbClient {
    /// Creates a new [`TmdbClient`], stripping any trailing slash from `base_url`.
    pub fn new(
        http: reqwest::Client,
        base_url: impl Into<String>,
        token: SecretString,
        language: impl Into<String>,
    ) -> Self {
        Self {
            http,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            token,
            language: RwLock::new(language.into()),
            cache: RwLock::new(HashMap::new()),
            semaphore: Arc::new(Semaphore::new(TMDB_MAX_INFLIGHT)),
        }
    }

    /// Updates the active TMDB language tag and clears the in-memory response cache.
    pub fn set_language(&self, language: impl Into<String>) {
        {
            let mut guard = self.language.write().unwrap_or_else(|e| e.into_inner());
            *guard = language.into();
        }
        self.clear_cache();
    }

    /// Clears all entries from the in-memory response cache.
    pub fn clear_cache(&self) {
        let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    fn localized_path(&self, path: &str) -> String {
        let lang = self
            .language
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let normalized_path: Cow<'_, str> = if path.starts_with('/') {
            Cow::Borrowed(path)
        } else {
            Cow::Owned(format!("/{path}"))
        };

        let mut lang_ser = Serializer::new(String::new());
        lang_ser.append_pair("language", &lang);
        let lang_param = lang_ser.finish();
        let sep = if normalized_path.contains('?') {
            '&'
        } else {
            '?'
        };
        format!("{normalized_path}{sep}{lang_param}")
    }

    /// Fetches a TMDB JSON endpoint, appending the active `language` parameter and caching for [`TMDB_CACHE_TTL_SECS`].
    pub async fn fetch_value(&self, path: &str) -> Result<serde_json::Value> {
        let localized_path = self.localized_path(path);

        let ttl = Duration::from_secs(TMDB_CACHE_TTL_SECS);
        {
            let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some((cached, inserted_at)) = guard.get(&localized_path) {
                if inserted_at.elapsed() < ttl {
                    return Ok(cached.clone());
                }
            }
        }

        let url = format!("{}{localized_path}", self.base_url);
        let mut attempt = 0_usize;
        let response = loop {
            let permit =
                self.semaphore.acquire().await.map_err(|_| {
                    CoreError::Network("TMDB concurrency semaphore closed".to_owned())
                })?;

            let resp = self
                .http
                .get(&url)
                .bearer_auth(self.token.expose())
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
                .map_err(|err| CoreError::Network(err.to_string()))?;

            // Release concurrency slot before reading, sleeping, or parsing.
            drop(permit);

            let status = resp.status().as_u16();
            let retryable = status == 429 || matches!(status, 502..=504);
            if retryable && attempt < MAX_RETRY_ATTEMPTS {
                let delay = parse_retry_after(resp.headers(), attempt);
                attempt += 1;
                tokio::time::sleep(delay).await;
                continue;
            }
            break resp;
        };

        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            return Err(CoreError::Unauthorized(status));
        }
        if !response.status().is_success() {
            let raw = read_bounded_bytes(response, MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&raw).into_owned();
            return Err(CoreError::HttpStatus { status, body });
        }

        let bytes = read_bounded_bytes(response, MAX_TMDB_RESPONSE_BYTES).await?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;

        {
            let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
            guard.retain(|_, (_, inserted_at)| inserted_at.elapsed() < ttl);
            while guard.len() >= MAX_CACHE_ENTRIES && !guard.contains_key(&localized_path) {
                if let Some(oldest_key) = guard
                    .iter()
                    .min_by_key(|(_, (_, inserted_at))| *inserted_at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest_key);
                } else {
                    break;
                }
            }
            guard.insert(localized_path, (value.clone(), Instant::now()));
        }

        Ok(value)
    }

    /// Queries TMDB `/discover/{movie|tv}` using [`build_discover_path`].
    pub async fn discover(
        &self,
        filters: &ExploreFilters,
        page: u32,
        watch_region: &str,
        today_ymd: &str,
    ) -> Result<serde_json::Value> {
        let query = build_discover_path(filters, page, watch_region, today_ymd);
        self.fetch_value(&query.path).await
    }

    /// Queries TMDB `/search/multi` for a search string and 1-based page.
    pub async fn search_multi(&self, query: &str, page: u32) -> Result<serde_json::Value> {
        let mut params = Serializer::new(String::new());
        params.append_pair("query", query);
        params.append_pair("page", &page.max(1).to_string());
        let path = format!("/search/multi?{}", params.finish());
        self.fetch_value(&path).await
    }

    /// Fetches a TMDB TV episode group, backed by persistent SQLite caching for [`EPISODE_GROUP_TTL_SECS`].
    pub async fn fetch_episode_group(
        &self,
        group_id: &str,
        storage: &Storage,
        now_unix_secs: i64,
    ) -> Result<serde_json::Value> {
        let cache_key = format!("tmdb:episode_group:{group_id}");
        let storage_read = storage.clone();
        let key_read = cache_key.clone();
        let cached_opt =
            tokio::task::spawn_blocking(move || storage_read.get_cache(&key_read, now_unix_secs))
                .await
                .map_err(|err| {
                    CoreError::Storage(format!("storage cache read task failed: {err}"))
                })??;
        if let Some(cached) = cached_opt {
            let value: serde_json::Value = serde_json::from_str(&cached)?;
            return Ok(value);
        }

        let value = self
            .fetch_value(&format!("/tv/episode_group/{group_id}"))
            .await?;
        let serialized = serde_json::to_string(&value)?;
        let storage_write = storage.clone();
        let expires_at = now_unix_secs.saturating_add(EPISODE_GROUP_TTL_SECS);
        tokio::task::spawn_blocking(move || {
            storage_write.set_cache(&cache_key, &serialized, expires_at)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("storage cache write task failed: {err}")))??;
        Ok(value)
    }
}
