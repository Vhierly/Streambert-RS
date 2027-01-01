use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::{broadcast, Semaphore};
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

/// Key prefix used for persistent SQLite TMDB response cache entries.
pub const TMDB_CACHE_KEY_PREFIX: &str = "tmdb:resp:";

const MAX_CACHE_ENTRIES: usize = 80;
const MAX_TMDB_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 2048;
const MAX_RETRY_ATTEMPTS: usize = 2;
const MAX_SINGLEFLIGHT_RETRIES: usize = 2;

#[derive(Clone)]
enum SharedFetchError {
    Unauthorized(u16),
    HttpStatus { status: u16, body: String },
    Network(String),
    Storage(String),
    Parse(String),
    Dns(String),
    InvalidConfig(String),
    SecretStore(String),
    Io(std::io::ErrorKind, String),
}

impl SharedFetchError {
    fn from_core(err: &CoreError) -> Self {
        match err {
            CoreError::Unauthorized(code) => Self::Unauthorized(*code),
            CoreError::HttpStatus { status, body } => Self::HttpStatus {
                status: *status,
                body: body.clone(),
            },
            CoreError::Network(msg) => Self::Network(msg.clone()),
            CoreError::Storage(msg) => Self::Storage(msg.clone()),
            CoreError::Parse(msg) => Self::Parse(msg.clone()),
            CoreError::Dns(msg) => Self::Dns(msg.clone()),
            CoreError::InvalidConfig(msg) => Self::InvalidConfig(msg.clone()),
            CoreError::SecretStore(msg) => Self::SecretStore(msg.clone()),
            CoreError::Io(io_err) => Self::Io(io_err.kind(), io_err.to_string()),
        }
    }

    fn into_core(self) -> CoreError {
        match self {
            Self::Unauthorized(code) => CoreError::Unauthorized(code),
            Self::HttpStatus { status, body } => CoreError::HttpStatus { status, body },
            Self::Network(msg) => CoreError::Network(msg),
            Self::Storage(msg) => CoreError::Storage(msg),
            Self::Parse(msg) => CoreError::Parse(msg),
            Self::Dns(msg) => CoreError::Dns(msg),
            Self::InvalidConfig(msg) => CoreError::InvalidConfig(msg),
            Self::SecretStore(msg) => CoreError::SecretStore(msg),
            Self::Io(kind, msg) => CoreError::Io(std::io::Error::new(kind, msg)),
        }
    }
}

type InFlightMap =
    HashMap<String, broadcast::Sender<std::result::Result<serde_json::Value, SharedFetchError>>>;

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

/// Async TMDB API v3 client with concurrency limiting, singleflight dedup, and TTL caching.
pub struct TmdbClient {
    http: reqwest::Client,
    base_url: String,
    token: SecretString,
    language: RwLock<String>,
    cache: RwLock<HashMap<String, (serde_json::Value, Instant)>>,
    in_flight: Arc<Mutex<InFlightMap>>,
    storage: Option<Storage>,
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
            token: SecretString::from(token.expose().trim()),
            language: RwLock::new(language.into()),
            cache: RwLock::new(HashMap::new()),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            storage: None,
            semaphore: Arc::new(Semaphore::new(TMDB_MAX_INFLIGHT)),
        }
    }

    /// Attaches persistent SQLite [`Storage`] for TTL-backed TMDB response caching.
    pub fn with_storage(mut self, storage: Storage) -> Self {
        self.storage = Some(storage);
        self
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

    fn get_cached(&self, key: &str) -> Option<serde_json::Value> {
        let ttl = Duration::from_secs(TMDB_CACHE_TTL_SECS);
        let guard = self.cache.read().unwrap_or_else(|e| e.into_inner());
        let (cached, inserted_at) = guard.get(key)?;
        if inserted_at.elapsed() < ttl {
            Some(cached.clone())
        } else {
            None
        }
    }

    fn insert_cache(&self, key: String, value: serde_json::Value) {
        let ttl = Duration::from_secs(TMDB_CACHE_TTL_SECS);
        let mut guard = self.cache.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, (_, inserted_at)| inserted_at.elapsed() < ttl);
        while guard.len() >= MAX_CACHE_ENTRIES && !guard.contains_key(&key) {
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
        guard.insert(key, (value, Instant::now()));
    }

    /// Fetches a TMDB JSON endpoint, appending the active `language` parameter and caching for [`TMDB_CACHE_TTL_SECS`].
    pub async fn fetch_value(&self, path: &str) -> Result<serde_json::Value> {
        let localized_path = self.localized_path(path);

        enum Role {
            Leader(broadcast::Sender<std::result::Result<serde_json::Value, SharedFetchError>>),
            Follower(broadcast::Receiver<std::result::Result<serde_json::Value, SharedFetchError>>),
        }

        struct InFlightGuard {
            in_flight: Arc<Mutex<InFlightMap>>,
            key: String,
        }

        impl Drop for InFlightGuard {
            fn drop(&mut self) {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&self.key);
            }
        }

        for _ in 0..=MAX_SINGLEFLIGHT_RETRIES {
            if let Some(cached) = self.get_cached(&localized_path) {
                return Ok(cached);
            }

            let role = {
                let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cached) = self.get_cached(&localized_path) {
                    return Ok(cached);
                }
                if let Some(tx) = guard.get(&localized_path) {
                    Role::Follower(tx.subscribe())
                } else {
                    let (tx, _rx) = broadcast::channel(1);
                    guard.insert(localized_path.clone(), tx.clone());
                    Role::Leader(tx)
                }
            };

            let tx = match role {
                Role::Follower(mut rx) => match rx.recv().await {
                    Ok(Ok(value)) => return Ok(value),
                    Ok(Err(err)) => return Err(err.into_core()),
                    Err(
                        broadcast::error::RecvError::Closed
                        | broadcast::error::RecvError::Lagged(_),
                    ) => {
                        if let Some(cached) = self.get_cached(&localized_path) {
                            return Ok(cached);
                        }
                        tracing::warn!(
                            route = %localized_path.split('?').next().unwrap_or(&localized_path),
                            "TMDB singleflight leader ended before completing; retrying"
                        );
                        continue;
                    }
                },
                Role::Leader(tx) => tx,
            };

            // Declared after `tx` so on cancellation `in_flight_guard` removes the key
            // before `tx` drops and wakes waiting followers.
            let in_flight_guard = InFlightGuard {
                in_flight: Arc::clone(&self.in_flight),
                key: localized_path.clone(),
            };
            let res = self.fetch_value_uncached(&localized_path).await;
            drop(in_flight_guard);
            let _ = tx.send(res.as_ref().cloned().map_err(SharedFetchError::from_core));
            return res;
        }

        tracing::warn!(
            route = %localized_path.split('?').next().unwrap_or(&localized_path),
            "TMDB singleflight resolution exhausted retries after leader cancellations"
        );
        Err(CoreError::Network(format!(
            "TMDB request cancelled for {localized_path}"
        )))
    }

    async fn fetch_value_uncached(&self, localized_path: &str) -> Result<serde_json::Value> {
        let route = localized_path.split('?').next().unwrap_or(localized_path);
        let persistent_key = format!("{TMDB_CACHE_KEY_PREFIX}{localized_path}");
        if let Some(ref storage) = self.storage {
            if let Some(value) =
                read_persistent_cache(storage, &persistent_key, Utc::now().timestamp()).await
            {
                self.insert_cache(localized_path.to_owned(), value.clone());
                return Ok(value);
            }
        }

        let url = format!("{}{localized_path}", self.base_url);
        let mut attempt = 0_usize;
        let response = loop {
            let permit =
                self.semaphore.acquire().await.map_err(|_| {
                    CoreError::Network("TMDB concurrency semaphore closed".to_owned())
                })?;

            let send_res = self
                .http
                .get(&url)
                .bearer_auth(self.token.expose())
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await;

            // Release concurrency slot before reading, sleeping, or parsing.
            drop(permit);

            let resp = match send_res {
                Ok(resp) => resp,
                Err(err) => {
                    if (err.is_connect() || err.is_timeout()) && attempt < MAX_RETRY_ATTEMPTS {
                        let delay = Duration::from_millis(250 * (attempt as u64 + 1));
                        attempt += 1;
                        tracing::warn!(
                            route = %route,
                            attempt = attempt,
                            delay_ms = delay.as_millis() as u64,
                            error = %err,
                            "TMDB transport error; retrying"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    tracing::warn!(
                        route = %route,
                        attempt = attempt + 1,
                        error = %err,
                        "TMDB request failed"
                    );
                    return Err(CoreError::Network(err.to_string()));
                }
            };

            let status = resp.status().as_u16();
            let retryable = status == 429 || matches!(status, 502..=504);
            if retryable && attempt < MAX_RETRY_ATTEMPTS {
                let delay = parse_retry_after(resp.headers(), attempt);
                attempt += 1;
                tracing::warn!(
                    route = %route,
                    status = status,
                    attempt = attempt,
                    delay_ms = delay.as_millis() as u64,
                    "TMDB rate-limited or transient server error; retrying"
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            break resp;
        };

        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            tracing::warn!(route = %route, status = status, "TMDB rejected request as unauthorized");
            return Err(CoreError::Unauthorized(status));
        }
        if !response.status().is_success() {
            let raw = read_bounded_bytes(response, MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&raw).into_owned();
            tracing::warn!(route = %route, status = status, "TMDB returned HTTP error");
            return Err(CoreError::HttpStatus { status, body });
        }

        let bytes = read_bounded_bytes(response, MAX_TMDB_RESPONSE_BYTES).await?;
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;

        if let Some(ref storage) = self.storage {
            let expires_at = Utc::now()
                .timestamp()
                .saturating_add(TMDB_CACHE_TTL_SECS as i64);
            write_persistent_cache(storage, &persistent_key, &value, expires_at).await;
        }

        self.insert_cache(localized_path.to_owned(), value.clone());

        Ok(value)
    }

    /// Validates the configured TMDB token against `/authentication` without caching or persisting it.
    pub async fn validate_token(&self) -> Result<()> {
        let raw = self.token.expose().trim();
        if raw.is_empty() {
            return Err(CoreError::InvalidConfig(
                "TMDB token cannot be empty".to_owned(),
            ));
        }
        if is_tmdb_v3_api_key(raw) {
            return Err(CoreError::InvalidConfig(
                "TMDB v3 API keys are not supported; paste a v4 Read Access Token (JWT)".to_owned(),
            ));
        }
        if !is_tmdb_v4_jwt_like(raw) {
            return Err(CoreError::InvalidConfig(
                "TMDB token is malformed; paste a v4 Read Access Token (JWT)".to_owned(),
            ));
        }

        let url = format!("{}/authentication", self.base_url);
        let resp = self
            .http
            .get(&url)
            .bearer_auth(raw)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| CoreError::Network(e.to_string()))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(CoreError::Unauthorized(status));
        }
        if !resp.status().is_success() {
            let raw_body = read_bounded_bytes(resp, MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&raw_body).into_owned();
            return Err(CoreError::HttpStatus { status, body });
        }
        Ok(())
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
        // TMDB episode group ids are opaque slugs; restricting the charset keeps
        // path separators and query delimiters out of both the URL and cache key.
        let valid_group_id = !group_id.is_empty()
            && group_id.len() <= 64
            && group_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        if !valid_group_id {
            return Err(CoreError::InvalidConfig(
                "invalid TMDB episode group id".to_owned(),
            ));
        }

        let cache_key = format!(
            "tmdb:episode_group:{}",
            self.localized_path(&format!("/tv/episode_group/{group_id}"))
        );
        if let Some(cached) = read_persistent_cache(storage, &cache_key, now_unix_secs).await {
            return Ok(cached);
        }

        let value = self
            .fetch_value(&format!("/tv/episode_group/{group_id}"))
            .await?;
        let expires_at = now_unix_secs.saturating_add(EPISODE_GROUP_TTL_SECS);
        write_persistent_cache(storage, &cache_key, &value, expires_at).await;
        Ok(value)
    }
}

async fn read_persistent_cache(
    storage: &Storage,
    cache_key: &str,
    now_unix_secs: i64,
) -> Option<serde_json::Value> {
    let storage_read = storage.clone();
    let key_read = cache_key.to_owned();
    let task = tokio::task::spawn_blocking(move || -> Result<Option<serde_json::Value>> {
        let Some(raw) = storage_read.get_cache(&key_read, now_unix_secs)? else {
            return Ok(None);
        };
        match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(value) => Ok(Some(value)),
            Err(err) => {
                tracing::warn!(
                    cache_key = %key_read,
                    error = %err,
                    "Discarding corrupted TMDB SQLite cache entry"
                );
                if let Err(del_err) = storage_read.delete_cache(&key_read) {
                    tracing::warn!(
                        cache_key = %key_read,
                        error = %del_err,
                        "Failed to discard corrupted TMDB SQLite cache entry"
                    );
                }
                Ok(None)
            }
        }
    })
    .await;

    match task {
        Ok(Ok(value)) => value,
        Ok(Err(err)) => {
            tracing::warn!(
                cache_op = "read",
                cache_key = %cache_key,
                error = %err,
                "TMDB persistent cache read failed; fetching from upstream"
            );
            None
        }
        Err(err) => {
            tracing::warn!(
                cache_op = "read",
                cache_key = %cache_key,
                error = %err,
                "TMDB persistent cache read task failed; fetching from upstream"
            );
            None
        }
    }
}

async fn write_persistent_cache(
    storage: &Storage,
    cache_key: &str,
    value: &serde_json::Value,
    expires_at_unix_secs: i64,
) {
    let serialized = match serde_json::to_string(value) {
        Ok(serialized) => serialized,
        Err(err) => {
            tracing::warn!(
                cache_op = "write",
                cache_key = %cache_key,
                error = %err,
                "TMDB persistent cache serialization failed; returning fetched response"
            );
            return;
        }
    };
    let storage_write = storage.clone();
    let key_write = cache_key.to_owned();
    let task = tokio::task::spawn_blocking(move || {
        storage_write.set_cache(&key_write, &serialized, expires_at_unix_secs)
    })
    .await;

    match task {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!(
                cache_op = "write",
                cache_key = %cache_key,
                error = %err,
                "TMDB persistent cache write failed; returning fetched response"
            );
        }
        Err(err) => {
            tracing::warn!(
                cache_op = "write",
                cache_key = %cache_key,
                error = %err,
                "TMDB persistent cache write task failed; returning fetched response"
            );
        }
    }
}

fn is_tmdb_v3_api_key(raw: &str) -> bool {
    raw.len() == 32 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_tmdb_v4_jwt_like(raw: &str) -> bool {
    if !raw.starts_with("eyJ") {
        return false;
    }
    let mut segments = raw.split('.');
    let (Some(header), Some(payload), Some(signature), None) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) else {
        return false;
    };
    [header, payload, signature].iter().all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_tmdb_singleflight_bounded_retries_on_repeated_cancellations() {
        let client = Arc::new(TmdbClient::new(
            reqwest::Client::new(),
            "http://127.0.0.1:9",
            SecretString::from("tmdb-tok"),
            "en-US",
        ));
        let key = client.localized_path("/movie/bounded-cancel");

        let (mut tx, init_rx) = broadcast::channel(1);
        drop(init_rx);
        {
            let mut guard = client.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), tx.clone());
        }

        let follower = tokio::spawn({
            let c = Arc::clone(&client);
            async move { c.fetch_value("/movie/bounded-cancel").await }
        });

        for attempt in 0..=MAX_SINGLEFLIGHT_RETRIES {
            tokio::time::timeout(Duration::from_secs(2), async {
                while tx.receiver_count() == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("follower should subscribe to active leader channel");

            if attempt < MAX_SINGLEFLIGHT_RETRIES {
                let (next_tx, next_rx) = broadcast::channel(1);
                drop(next_rx);
                {
                    let mut guard = client.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.insert(key.clone(), next_tx.clone());
                }
                drop(tx);
                tx = next_tx;
            } else {
                {
                    let mut guard = client.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    guard.remove(&key);
                }
                drop(tx);
                break;
            }
        }

        let err = tokio::time::timeout(Duration::from_secs(2), follower)
            .await
            .expect("follower should stop after bounded retries")
            .expect("follower task should not panic")
            .expect_err("repeated leader cancellations should return an error");
        assert!(
            matches!(err, CoreError::Network(ref msg) if msg.contains("TMDB request cancelled")),
            "unexpected error: {err:?}"
        );
    }
}
