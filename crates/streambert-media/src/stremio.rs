use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use streambert_core::discover::MediaKind;
use streambert_core::storage::Storage;
use streambert_core::url_guard::{
    read_bounded_bytes, read_bounded_text, validate_http_url, validate_tracker_url, UrlPolicy,
};
use tokio::task::JoinSet;
use url::{form_urlencoded, Url};

use crate::error::{MediaError, Result};

/// SQLite setting key storing user-configured Stremio addon manifests.
pub const STREMIO_ADDONS_KEY: &str = "stremio_addons";

const ADDON_REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_ADDON_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
const MAX_HTTP_ERROR_BYTES: usize = 16 * 1024;

/// Installed Stremio Addon Protocol v1 manifest metadata.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StremioAddon {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub logo: Option<String>,
    pub manifest_url: String,
    pub base_url: String,
    pub types: Vec<String>,
    pub enabled: bool,
}

/// Normalized stream candidate resolved from a configured Stremio addon.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedStream {
    pub id: String,
    pub addon_id: String,
    pub addon_name: String,
    pub title: String,
    pub description: String,
    pub quality: String,
    pub url: Option<String>,
    pub external_url: Option<String>,
    pub info_hash: Option<String>,
    pub magnet_uri: Option<String>,
    pub file_idx: Option<usize>,
    pub headers: HashMap<String, String>,
    pub is_hls: bool,
    pub seeds: u32,
    pub score: i32,
}

/// Result of pinging a configured Stremio addon manifest endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AddonHealthResult {
    pub addon_id: String,
    pub ok: bool,
    pub latency_ms: u64,
    pub error: Option<String>,
}

/// Normalizes a user-entered `stremio://` or `https://` addon URL into `(manifest_url, base_url)`.
pub fn normalize_addon_url(input: &str) -> Result<(String, String)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(MediaError::InvalidUrl(
            "addon URL cannot be empty".to_owned(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(MediaError::InvalidUrl(
            "addon URL cannot contain control characters".to_owned(),
        ));
    }

    let lower = trimmed.to_ascii_lowercase();
    let replaced = if lower.starts_with("stremio://") {
        format!("https://{}", &trimmed["stremio://".len()..])
    } else if lower.starts_with("https://") || lower.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };

    let mut parsed =
        Url::parse(&replaced).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(MediaError::InvalidUrl(
            "addon URL must use https://, http://, or stremio://".to_owned(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(MediaError::InvalidUrl(
            "addon URL must not contain embedded credentials".to_owned(),
        ));
    }

    let clean_path = parsed.path().trim_end_matches('/').to_owned();
    let manifest_path = if clean_path.ends_with("/manifest.json") {
        clean_path
    } else if clean_path.is_empty() {
        "/manifest.json".to_owned()
    } else {
        format!("{clean_path}/manifest.json")
    };
    parsed.set_path(&manifest_path);

    let manifest_url = parsed.to_string();
    let base_path = manifest_path
        .strip_suffix("/manifest.json")
        .unwrap_or(&manifest_path)
        .to_owned();
    parsed.set_path(&base_path);
    parsed.set_fragment(None);
    let base_url = parsed.to_string().trim_end_matches('/').to_owned();

    Ok((manifest_url, base_url))
}

/// Validates a Stremio addon manifest JSON document and extracts its metadata.
pub fn validate_manifest(
    manifest: &Value,
    manifest_url: &str,
    base_url: &str,
) -> Result<StremioAddon> {
    let obj = manifest.as_object().ok_or_else(|| {
        MediaError::InvalidAddon("manifest root must be a JSON object".to_owned())
    })?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| MediaError::InvalidAddon("manifest is missing id".to_owned()))?
        .to_owned();

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| MediaError::InvalidAddon("manifest is missing name".to_owned()))?
        .to_owned();

    let resources = obj
        .get("resources")
        .and_then(Value::as_array)
        .ok_or_else(|| MediaError::InvalidAddon("manifest is missing resources".to_owned()))?;

    let supports_stream = resources.iter().any(|entry| {
        entry.as_str() == Some("stream")
            || entry.get("name").and_then(Value::as_str) == Some("stream")
    });
    if !supports_stream {
        return Err(MediaError::InvalidAddon(
            "addon manifest does not expose a stream resource".to_owned(),
        ));
    }

    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("1.0.0")
        .to_owned();
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let logo = obj
        .get("logo")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| {
            Url::parse(s).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        })
        .map(ToOwned::to_owned);
    let types = obj
        .get("types")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["movie".to_owned(), "series".to_owned()]);

    Ok(StremioAddon {
        id,
        name,
        version,
        description,
        logo,
        manifest_url: manifest_url.to_owned(),
        base_url: base_url.to_owned(),
        types,
        enabled: true,
    })
}

/// Validates an IMDb ID (`tt` followed by digits) and builds a Stremio v1 stream query URL.
pub fn build_stream_url(
    base_url: &str,
    media_kind: MediaKind,
    imdb_id: &str,
    season: Option<u32>,
    episode: Option<u32>,
) -> Result<String> {
    let trimmed_imdb = imdb_id.trim();
    let valid_imdb = trimmed_imdb
        .strip_prefix("tt")
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()));
    if !valid_imdb {
        return Err(MediaError::InvalidUrl(format!(
            "invalid IMDb identifier: {trimmed_imdb}"
        )));
    }

    let mut parsed =
        Url::parse(base_url.trim()).map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(MediaError::InvalidUrl(
            "addon base URL must use http:// or https://".to_owned(),
        ));
    }

    let (stremio_type, video_id) = match media_kind {
        MediaKind::Movie => ("movie", trimmed_imdb.to_owned()),
        MediaKind::Tv => (
            "series",
            format!(
                "{trimmed_imdb}:{}:{}",
                season.unwrap_or(1),
                episode.unwrap_or(1)
            ),
        ),
    };
    let encoded_id: String = form_urlencoded::byte_serialize(video_id.as_bytes()).collect();
    let base_path = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(&format!(
        "{base_path}/stream/{stremio_type}/{encoded_id}.json"
    ));
    parsed.set_fragment(None);
    Ok(parsed.to_string())
}

/// Detects quality badge (`4K`, `1080p`, `720p`, `480p`, `CAM`, `Auto`) from stream labels.
pub fn detect_stream_quality(haystack: &str) -> &'static str {
    let lower = haystack.to_ascii_lowercase();
    if lower.contains("2160p") || lower.contains("4k") || lower.contains("uhd") {
        "4K"
    } else if lower.contains("1080p") {
        "1080p"
    } else if lower.contains("720p") {
        "720p"
    } else if lower.contains("480p") {
        "480p"
    } else if lower.contains("hdcam") || lower.contains("camrip") {
        "CAM"
    } else {
        "Auto"
    }
}

/// Extracts a seeder count from explicit JSON fields or formatted stream descriptions.
pub fn extract_stream_seeds(seeds_field: Option<u64>, text: &str) -> u32 {
    if let Some(n) = seeds_field {
        return u32::try_from(n).unwrap_or(u32::MAX);
    }

    for marker in ["Seeds:", "👤", "🌱"] {
        if let Some(idx) = text.find(marker) {
            let after = &text[idx + marker.len()..];
            let digits: String = after
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(parsed) = digits.parse::<u32>() {
                return parsed;
            }
        }
    }

    0
}

/// Returns true when `raw` is a 40-char hex or 32-char Base32 BitTorrent v1 info hash.
pub(crate) fn is_valid_info_hash(raw: &str) -> bool {
    let hash = raw.trim();
    let valid_hex = hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit());
    let valid_base32 = hash.len() == 32
        && hash
            .chars()
            .all(|c| matches!(c.to_ascii_uppercase(), 'A'..='Z' | '2'..='7'));
    valid_hex || valid_base32
}

/// Formats a safe magnet URI from a hex (40) or Base32 (32) `infoHash` and optional tracker list.
pub fn build_magnet_uri(
    info_hash: &str,
    fallback_title: &str,
    sources: &[String],
) -> Option<String> {
    let hash = info_hash.trim();
    if !is_valid_info_hash(hash) {
        return None;
    }

    let mut magnet = format!("magnet:?xt=urn:btih:{hash}");
    let title = fallback_title
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .chars()
        .take(140)
        .collect::<String>();
    if !title.is_empty() {
        let encoded: String = form_urlencoded::byte_serialize(title.as_bytes()).collect();
        magnet.push_str("&dn=");
        magnet.push_str(&encoded);
    }

    let mut seen_trackers = HashSet::new();
    for tr in sources
        .iter()
        .filter_map(|s| s.strip_prefix("tracker:"))
        .map(str::trim)
        .filter(|tr| is_valid_tracker_url(tr) && seen_trackers.insert((*tr).to_owned()))
        .take(12)
    {
        let encoded: String = form_urlencoded::byte_serialize(tr.as_bytes()).collect();
        magnet.push_str("&tr=");
        magnet.push_str(&encoded);
    }

    Some(magnet)
}

fn is_valid_tracker_url(raw: &str) -> bool {
    validate_tracker_url(raw, UrlPolicy::PublicOnly).is_ok()
}

/// Strips control characters and caps HTTP header length before storage or process launch.
pub fn sanitize_header_value(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(2048).collect()
}

/// Reads persisted Stremio addons from SQLite settings.
pub fn load_addons(storage: &Storage) -> Result<Vec<StremioAddon>> {
    Ok(storage
        .get_setting::<Vec<StremioAddon>>(STREMIO_ADDONS_KEY)?
        .unwrap_or_default())
}

/// Persists the Stremio addon list to SQLite settings.
pub fn save_addons(storage: &Storage, addons: &[StremioAddon]) -> Result<()> {
    storage.set_setting(STREMIO_ADDONS_KEY, &addons)?;
    Ok(())
}

/// Inserts or updates a Stremio addon by ID, preserving list order.
pub fn upsert_addon(storage: &Storage, addon: StremioAddon) -> Result<Vec<StremioAddon>> {
    let mut addons = load_addons(storage)?;
    if let Some(existing) = addons.iter_mut().find(|a| a.id == addon.id) {
        *existing = addon;
    } else {
        addons.push(addon);
    }
    save_addons(storage, &addons)?;
    Ok(addons)
}

/// Removes an installed Stremio addon by ID.
pub fn remove_addon(storage: &Storage, addon_id: &str) -> Result<Vec<StremioAddon>> {
    let mut addons = load_addons(storage)?;
    addons.retain(|a| a.id != addon_id);
    save_addons(storage, &addons)?;
    Ok(addons)
}

/// Toggles whether an installed Stremio addon is enabled for stream queries.
pub fn toggle_addon(storage: &Storage, addon_id: &str, enabled: bool) -> Result<Vec<StremioAddon>> {
    let mut addons = load_addons(storage)?;
    let Some(target) = addons.iter_mut().find(|a| a.id == addon_id) else {
        return Err(MediaError::NotFound(format!("addon not found: {addon_id}")));
    };
    target.enabled = enabled;
    save_addons(storage, &addons)?;
    Ok(addons)
}

/// Async client for querying Stremio Addon Protocol v1 manifests and streams.
#[derive(Clone)]
pub struct StremioClient {
    http: Client,
    url_policy: UrlPolicy,
}

impl StremioClient {
    /// Creates a new [`StremioClient`] backed by the shared DoH-aware `reqwest::Client`.
    pub fn new(http: Client) -> Self {
        Self::with_url_policy(http, UrlPolicy::PublicOnly)
    }

    /// Creates a [`StremioClient`] with an explicit SSRF [`UrlPolicy`].
    pub fn with_url_policy(http: Client, url_policy: UrlPolicy) -> Self {
        Self { http, url_policy }
    }

    /// Fetches and validates a Stremio addon manifest from a user-supplied URL.
    pub async fn fetch_manifest(&self, input_url: &str) -> Result<StremioAddon> {
        let (manifest_url, base_url) = normalize_addon_url(input_url)?;
        let validated = validate_http_url(&manifest_url, false, self.url_policy)
            .map_err(|err| MediaError::InvalidUrl(err.to_string()))?;
        let response = self
            .http
            .get(validated)
            .timeout(ADDON_REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|err| MediaError::Network(err.to_string()))?;

        let status = response.status().as_u16();
        if !response.status().is_success() {
            let body = read_bounded_text(response, MAX_HTTP_ERROR_BYTES)
                .await
                .unwrap_or_default();
            return Err(MediaError::HttpStatus { status, body });
        }

        let json = read_bounded_json(response, MAX_ADDON_RESPONSE_BYTES).await?;
        validate_manifest(&json, &manifest_url, &base_url)
    }

    /// Checks whether a Stremio addon manifest endpoint responds cleanly and measures latency.
    pub async fn ping_addon(&self, addon: &StremioAddon) -> AddonHealthResult {
        let started = Instant::now();
        let validated = match validate_http_url(&addon.manifest_url, false, self.url_policy) {
            Ok(url) => url,
            Err(err) => {
                return AddonHealthResult {
                    addon_id: addon.id.clone(),
                    ok: false,
                    latency_ms: 0,
                    error: Some(err.to_string()),
                };
            }
        };
        let res = self
            .http
            .get(validated)
            .timeout(ADDON_REQUEST_TIMEOUT)
            .send()
            .await;

        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match res {
            Ok(resp) if resp.status().is_success() => AddonHealthResult {
                addon_id: addon.id.clone(),
                ok: true,
                latency_ms,
                error: None,
            },
            Ok(resp) => AddonHealthResult {
                addon_id: addon.id.clone(),
                ok: false,
                latency_ms,
                error: Some(format!("HTTP {}", resp.status().as_u16())),
            },
            Err(err) => AddonHealthResult {
                addon_id: addon.id.clone(),
                ok: false,
                latency_ms,
                error: Some(err.to_string()),
            },
        }
    }

    /// Concurrently queries all enabled addons for streams and returns ranked candidates.
    pub async fn fetch_streams(
        &self,
        addons: &[StremioAddon],
        media_kind: MediaKind,
        imdb_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> Result<Vec<ResolvedStream>> {
        let mut join_set = JoinSet::new();

        for addon in addons
            .iter()
            .filter(|a| a.enabled && addon_supports_kind(a, media_kind))
        {
            let Ok(stream_url) =
                build_stream_url(&addon.base_url, media_kind, imdb_id, season, episode)
            else {
                continue;
            };
            let Ok(validated_url) = validate_http_url(&stream_url, false, self.url_policy) else {
                continue;
            };
            let client = self.http.clone();
            let addon_clone = addon.clone();
            let policy = self.url_policy;

            join_set.spawn(async move {
                fetch_streams_for_addon(&client, &addon_clone, validated_url, policy).await
            });
        }

        let mut streams = Vec::new();
        while let Some(joined) = join_set.join_next().await {
            match joined {
                Ok(Ok(mut items)) => streams.append(&mut items),
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "Stremio addon stream query failed");
                }
                Err(join_err) => {
                    tracing::warn!(error = %join_err, "Stremio addon stream task panicked");
                }
            }
        }

        streams.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        Ok(streams)
    }
}

async fn fetch_streams_for_addon(
    http: &Client,
    addon: &StremioAddon,
    stream_url: reqwest::Url,
    url_policy: UrlPolicy,
) -> Result<Vec<ResolvedStream>> {
    let response = http
        .get(stream_url)
        .timeout(ADDON_REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|err| MediaError::Network(err.to_string()))?;

    if !response.status().is_success() {
        tracing::warn!(
            addon_id = %addon.id,
            addon_name = %addon.name,
            status = response.status().as_u16(),
            "Stremio addon returned non-success HTTP status"
        );
        return Ok(Vec::new());
    }

    let payload = read_bounded_json(response, MAX_ADDON_RESPONSE_BYTES).await?;

    let raw_streams = payload
        .get("streams")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut results = Vec::new();
    for (idx, item) in raw_streams.into_iter().enumerate() {
        if let Some(resolved) = parse_stremio_stream(addon, idx, &item, url_policy) {
            results.push(resolved);
        }
    }
    Ok(results)
}

fn parse_stremio_stream(
    addon: &StremioAddon,
    idx: usize,
    item: &Value,
    url_policy: UrlPolicy,
) -> Option<ResolvedStream> {
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .and_then(|raw| parse_safe_http_url(raw, url_policy));
    let external_url = item
        .get("externalUrl")
        .and_then(Value::as_str)
        .and_then(|raw| parse_safe_http_url(raw, url_policy));
    let info_hash = item
        .get("infoHash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|hash| is_valid_info_hash(hash))
        .map(ToOwned::to_owned);

    if url.is_none() && external_url.is_none() && info_hash.is_none() {
        return None;
    }

    let name_text = item.get("name").and_then(Value::as_str).unwrap_or("");
    let title_text = item.get("title").and_then(Value::as_str).unwrap_or("");
    let desc_text = item
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");

    let combined = format!("{name_text} {title_text} {desc_text}");
    let quality = detect_stream_quality(&combined).to_owned();
    let seeds = extract_stream_seeds(item.get("seeds").and_then(Value::as_u64), &combined);

    let sources: Vec<String> = item
        .get("sources")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let display_title = title_text
        .lines()
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            name_text
                .lines()
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(&addon.name)
        .to_owned();

    let magnet_uri = info_hash
        .as_deref()
        .and_then(|hash| build_magnet_uri(hash, &display_title, &sources));

    let mut headers = HashMap::new();
    if let Some(req_headers) = item
        .pointer("/behaviorHints/proxyHeaders/request")
        .and_then(Value::as_object)
    {
        for (k, v) in req_headers {
            let clean_key = k.trim();
            if is_valid_header_name(clean_key) {
                if let Some(val_str) = v.as_str() {
                    headers.insert(clean_key.to_owned(), sanitize_header_value(val_str));
                }
            }
        }
    }

    let is_hls = url.as_deref().is_some_and(is_hls_url);

    let file_idx = item
        .get("fileIdx")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok());

    let quality_bonus = match quality.as_str() {
        "4K" => 40,
        "1080p" => 30,
        "720p" => 20,
        "480p" => 10,
        _ => 0,
    };
    let playable_bonus = if url.is_some() { 1_000 } else { 0 };
    let hls_bonus = if is_hls { 25 } else { 0 };
    let seed_bonus = i32::try_from(seeds.min(250)).unwrap_or(250);

    Some(ResolvedStream {
        id: format!("{}:{idx}", addon.id),
        addon_id: addon.id.clone(),
        addon_name: addon.name.clone(),
        title: display_title,
        description: if desc_text.is_empty() {
            title_text.to_owned()
        } else {
            desc_text.to_owned()
        },
        quality,
        url,
        external_url,
        info_hash,
        magnet_uri,
        file_idx,
        headers,
        is_hls,
        seeds,
        score: playable_bonus + quality_bonus + hls_bonus + seed_bonus,
    })
}

fn addon_supports_kind(addon: &StremioAddon, media_kind: MediaKind) -> bool {
    if addon.types.is_empty() {
        return true;
    }
    match media_kind {
        MediaKind::Movie => addon
            .types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("movie") || t.eq_ignore_ascii_case("anime")),
        MediaKind::Tv => addon
            .types
            .iter()
            .any(|t| t.eq_ignore_ascii_case("series") || t.eq_ignore_ascii_case("anime")),
    }
}

fn parse_safe_http_url(raw: &str, policy: UrlPolicy) -> Option<String> {
    validate_http_url(raw, false, policy)
        .ok()
        .map(|u| u.to_string())
}

fn is_hls_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|parsed| parsed.path().to_ascii_lowercase().ends_with(".m3u8"))
}

fn is_valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

async fn read_bounded_json(response: reqwest::Response, max_bytes: usize) -> Result<Value> {
    let buf = read_bounded_bytes(response, max_bytes).await?;
    serde_json::from_slice(&buf).map_err(|err| MediaError::Parse(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_hls_url_matches_path_extension_only() {
        assert!(is_hls_url("https://cdn.example/master.m3u8"));
        assert!(is_hls_url("https://cdn.example/live/PLAYLIST.M3U8?token=1"));
        assert!(!is_hls_url(
            "https://cdn.example/video.mp4?ref=clip.m3u8"
        ));
        assert!(!is_hls_url(
            "https://cdn.example/video.mp4?next=/stream/master.m3u8"
        ));
        assert!(!is_hls_url("https://cdn.example/wrong.m3u8/video.mp4"));
        assert!(!is_hls_url("https://cdn.example/#fragment.m3u8"));
    }

    #[test]
    fn validate_manifest_logo_accepts_case_insensitive_http_scheme_only() {
        let manifest_with_logo = |logo: &str| {
            let mut manifest = serde_json::json!({
                "id": "org.example.logo",
                "name": "Logo Test",
                "resources": ["stream"]
            });
            manifest["logo"] = Value::String(logo.to_owned());
            validate_manifest(
                &manifest,
                "https://addon.example/manifest.json",
                "https://addon.example",
            )
            .unwrap()
            .logo
        };

        assert_eq!(
            manifest_with_logo("HTTPS://cdn.example/logo.png"),
            Some("HTTPS://cdn.example/logo.png".to_owned())
        );
        assert_eq!(
            manifest_with_logo("Http://cdn.example/logo.png"),
            Some("Http://cdn.example/logo.png".to_owned())
        );
        assert_eq!(
            manifest_with_logo("https://cdn.example/logo.png"),
            Some("https://cdn.example/logo.png".to_owned())
        );
        assert_eq!(manifest_with_logo("javascript:alert(1)"), None);
        assert_eq!(manifest_with_logo("ftp://cdn.example/logo.png"), None);
        assert_eq!(manifest_with_logo("data:image/png;base64,AAAA"), None);
    }
}
