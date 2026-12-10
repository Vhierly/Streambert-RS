use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use streambert_core::url_guard::read_bounded_bytes;
use url::Url;

/// Default AniSkip API v2 base URL.
pub const DEFAULT_ANISKIP_BASE: &str = "https://api.aniskip.com/v2";

/// Default TheIntroDB API v1 base URL.
pub const DEFAULT_INTRODB_BASE: &str = "https://api.theintrodb.org/v1";

/// Default SkipDB API base URL.
pub const DEFAULT_SKIPDB_BASE: &str = "https://api.skipdb.tv/api";

const SKIP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_SKIP_RESPONSE_BYTES: usize = 1024 * 1024;

/// Classification of a skippable episode timestamp segment.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SkipKind {
    Intro,
    Outro,
    Recap,
    Preview,
}

/// Start/end interval in seconds for skipping an episode intro or outro.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkipSegment {
    pub kind: SkipKind,
    pub start_secs: f64,
    pub end_secs: f64,
}

/// Async client fetching non-blocking intro/outro timestamps from SkipDB, AniSkip, and TheIntroDB.
#[derive(Clone)]
pub struct SkipClient {
    http: Client,
    aniskip_base: String,
    introdb_base: String,
    skipdb_base: String,
}

impl SkipClient {
    /// Creates a [`SkipClient`] using default public AniSkip, TheIntroDB, and SkipDB endpoints.
    pub fn new(http: Client) -> Self {
        Self::with_all_bases(
            http,
            DEFAULT_ANISKIP_BASE,
            DEFAULT_INTRODB_BASE,
            DEFAULT_SKIPDB_BASE,
        )
    }

    /// Creates a [`SkipClient`] with explicit AniSkip and TheIntroDB base URLs.
    pub fn with_bases(
        http: Client,
        aniskip_base: impl Into<String>,
        introdb_base: impl Into<String>,
    ) -> Self {
        Self::with_all_bases(http, aniskip_base, introdb_base, DEFAULT_SKIPDB_BASE)
    }

    /// Creates a [`SkipClient`] with explicit base URLs for all providers (for offline `wiremock` tests).
    pub fn with_all_bases(
        http: Client,
        aniskip_base: impl Into<String>,
        introdb_base: impl Into<String>,
        skipdb_base: impl Into<String>,
    ) -> Self {
        Self {
            http,
            aniskip_base: aniskip_base.into().trim_end_matches('/').to_owned(),
            introdb_base: introdb_base.into().trim_end_matches('/').to_owned(),
            skipdb_base: skipdb_base.into().trim_end_matches('/').to_owned(),
        }
    }

    /// Fetches TV intro/recap/outro/preview timestamps from SkipDB for an IMDb TV episode.
    pub async fn fetch_skipdb(
        &self,
        imdb_id: &str,
        season: u32,
        episode: u32,
        duration_secs: Option<u32>,
    ) -> Vec<SkipSegment> {
        let Some(url) =
            build_skipdb_url(&self.skipdb_base, imdb_id, season, episode, duration_secs)
        else {
            return Vec::new();
        };
        let Some(json) = self.fetch_bounded_json(url).await else {
            return Vec::new();
        };
        normalize_skipdb_response(&json)
    }

    /// Fetches TV intro/outro timestamps from TheIntroDB for a TMDB TV episode.
    pub async fn fetch_introdb(&self, tmdb_id: u64, season: u32, episode: u32) -> Vec<SkipSegment> {
        let Ok(url) = Url::parse(&format!(
            "{}/media?tmdb_id={tmdb_id}&season={season}&episode={episode}",
            self.introdb_base
        )) else {
            return Vec::new();
        };
        let Some(json) = self.fetch_bounded_json(url).await else {
            return Vec::new();
        };
        normalize_introdb_response(&json)
    }

    /// Fetches anime OP/ED/recap timestamps from AniSkip for a MyAnimeList ID and episode.
    pub async fn fetch_aniskip(
        &self,
        mal_id: u64,
        episode: u32,
        episode_length_secs: Option<u32>,
    ) -> Vec<SkipSegment> {
        let len = episode_length_secs.unwrap_or(0);
        let Ok(url) = Url::parse(&format!(
            "{}/skip-times/{mal_id}/{episode}?types=op&types=ed&types=recap&episodeLength={len}",
            self.aniskip_base
        )) else {
            return Vec::new();
        };
        let Some(json) = self.fetch_bounded_json(url).await else {
            return Vec::new();
        };
        normalize_aniskip_response(&json)
    }

    async fn fetch_bounded_json(&self, url: Url) -> Option<Value> {
        let host = url.host_str().unwrap_or("unknown").to_owned();
        let resp = match self
            .http
            .get(url)
            .timeout(SKIP_REQUEST_TIMEOUT)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                tracing::debug!(host = %host, error = %err, "Skip segment request failed");
                return None;
            }
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            if status != 404 {
                tracing::debug!(
                    host = %host,
                    status = status,
                    "Skip segment provider returned non-success status"
                );
            }
            return None;
        }
        let bytes = match read_bounded_bytes(resp, MAX_SKIP_RESPONSE_BYTES).await {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::debug!(host = %host, error = %err, "Failed reading skip segment response");
                return None;
            }
        };
        match serde_json::from_slice(&bytes) {
            Ok(val) => Some(val),
            Err(err) => {
                tracing::debug!(host = %host, error = %err, "Failed parsing skip segment JSON");
                None
            }
        }
    }
}

fn is_valid_imdb_id(imdb_id: &str) -> bool {
    imdb_id
        .strip_prefix("tt")
        .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
}

fn build_skipdb_url(
    skipdb_base: &str,
    imdb_id: &str,
    season: u32,
    episode: u32,
    duration_secs: Option<u32>,
) -> Option<Url> {
    let trimmed = imdb_id.trim();
    if !is_valid_imdb_id(trimmed) {
        return None;
    }
    let mut url = Url::parse(&format!("{skipdb_base}/segments")).ok()?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("imdb_id", trimmed);
        pairs.append_pair("season", &season.to_string());
        pairs.append_pair("episode", &episode.to_string());
        if let Some(dur) = duration_secs.filter(|d| *d > 0) {
            pairs.append_pair("duration", &dur.to_string());
        }
    }
    Some(url)
}

fn normalize_introdb_response(json: &Value) -> Vec<SkipSegment> {
    let mut out = Vec::new();
    for (field, kind) in [
        ("intro", SkipKind::Intro),
        ("outro", SkipKind::Outro),
        ("recap", SkipKind::Recap),
    ] {
        let Some(entries) = json.get(field).and_then(Value::as_array) else {
            continue;
        };
        for item in entries {
            let start = item
                .get("start_ms")
                .and_then(Value::as_f64)
                .map(|ms| ms / 1000.0);
            let end = item
                .get("end_ms")
                .and_then(Value::as_f64)
                .map(|ms| ms / 1000.0);
            if let (Some(start_secs), Some(end_secs)) = (start, end) {
                if start_secs.is_finite()
                    && end_secs.is_finite()
                    && start_secs >= 0.0
                    && end_secs > start_secs
                {
                    out.push(SkipSegment {
                        kind,
                        start_secs,
                        end_secs,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    out
}

fn normalize_aniskip_response(json: &Value) -> Vec<SkipSegment> {
    if json.get("found").and_then(Value::as_bool) != Some(true) {
        return Vec::new();
    }
    let Some(results) = json.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in results {
        let skip_type = entry.get("skipType").and_then(Value::as_str).unwrap_or("");
        let kind = match skip_type {
            "op" | "mixed-op" => SkipKind::Intro,
            "ed" | "mixed-ed" => SkipKind::Outro,
            "recap" => SkipKind::Recap,
            _ => continue,
        };
        let start_secs = entry.pointer("/interval/startTime").and_then(Value::as_f64);
        let end_secs = entry.pointer("/interval/endTime").and_then(Value::as_f64);
        if let (Some(start_secs), Some(end_secs)) = (start_secs, end_secs) {
            if start_secs.is_finite()
                && end_secs.is_finite()
                && start_secs >= 0.0
                && end_secs > start_secs
            {
                out.push(SkipSegment {
                    kind,
                    start_secs,
                    end_secs,
                });
            }
        }
    }

    out.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    out
}

fn normalize_skipdb_response(json: &Value) -> Vec<SkipSegment> {
    let Some(segments) = json.get("segments").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (field, kind) in [
        ("intro", SkipKind::Intro),
        ("recap", SkipKind::Recap),
        ("outro", SkipKind::Outro),
        ("preview", SkipKind::Preview),
    ] {
        let Some(entry) = segments.get(field) else {
            continue;
        };
        if entry.is_null() {
            continue;
        }
        let start = entry
            .get("start_ms")
            .and_then(Value::as_f64)
            .map(|ms| ms / 1000.0);
        let end = entry
            .get("end_ms")
            .and_then(Value::as_f64)
            .map(|ms| ms / 1000.0);
        if let (Some(start_secs), Some(end_secs)) = (start, end) {
            if start_secs.is_finite()
                && end_secs.is_finite()
                && start_secs >= 0.0
                && end_secs > start_secs
            {
                out.push(SkipSegment {
                    kind,
                    start_secs,
                    end_secs,
                });
            }
        }
    }
    out.sort_by(|a, b| a.start_secs.total_cmp(&b.start_secs));
    out
}

#[cfg(test)]
mod tests {
    use super::{build_skipdb_url, SkipClient};

    #[test]
    fn test_build_skipdb_url_validates_imdb_id_and_blocks_query_injection() {
        let with_dur = build_skipdb_url("https://api.skipdb.tv/api", "tt0903747", 1, 2, Some(2880))
            .expect("valid IMDb ID builds URL");
        assert_eq!(
            with_dur.as_str(),
            "https://api.skipdb.tv/api/segments?imdb_id=tt0903747&season=1&episode=2&duration=2880"
        );

        let trimmed_zero_dur =
            build_skipdb_url("https://api.skipdb.tv/api", " tt12345 ", 3, 4, Some(0))
                .expect("trimmed valid IMDb ID builds URL");
        assert_eq!(
            trimmed_zero_dur.as_str(),
            "https://api.skipdb.tv/api/segments?imdb_id=tt12345&season=3&episode=4"
        );

        let no_dur = build_skipdb_url("https://api.skipdb.tv/api", "tt12345", 1, 1, None)
            .expect("valid IMDb ID without duration builds URL");
        assert_eq!(
            no_dur.as_str(),
            "https://api.skipdb.tv/api/segments?imdb_id=tt12345&season=1&episode=1"
        );

        for invalid in [
            "",
            "tt",
            "tt0903747&season=99",
            "tt0903747#frag",
            "tt0903747/admin",
            "tt12a34",
            "0903747",
            "TT0903747",
        ] {
            assert!(
                build_skipdb_url("https://api.skipdb.tv/api", invalid, 1, 2, Some(100)).is_none(),
                "expected invalid IMDb ID {invalid:?} to be rejected"
            );
        }
    }

    #[tokio::test]
    async fn test_fetch_skipdb_rejects_injected_imdb_id_without_network() {
        let client = SkipClient::with_all_bases(
            reqwest::Client::new(),
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
            "http://127.0.0.1:9",
        );
        assert!(client
            .fetch_skipdb("tt0903747&season=99", 1, 2, Some(1200))
            .await
            .is_empty());
        assert!(client.fetch_skipdb("tt", 1, 2, None).await.is_empty());
    }
}
