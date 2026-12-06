use std::time::Duration;

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default AniSkip API v2 base URL.
pub const DEFAULT_ANISKIP_BASE: &str = "https://api.aniskip.com/v2";

/// Default TheIntroDB API v1 base URL.
pub const DEFAULT_INTRODB_BASE: &str = "https://api.theintrodb.org/v1";

const SKIP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Classification of a skippable episode timestamp segment.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SkipKind {
    Intro,
    Outro,
    Recap,
}

/// Start/end interval in seconds for skipping an episode intro or outro.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkipSegment {
    pub kind: SkipKind,
    pub start_secs: f64,
    pub end_secs: f64,
}

/// Async client fetching non-blocking intro/outro timestamps from AniSkip and TheIntroDB.
#[derive(Clone)]
pub struct SkipClient {
    http: Client,
    aniskip_base: String,
    introdb_base: String,
}

impl SkipClient {
    /// Creates a [`SkipClient`] using the default public AniSkip and TheIntroDB endpoints.
    pub fn new(http: Client) -> Self {
        Self::with_bases(http, DEFAULT_ANISKIP_BASE, DEFAULT_INTRODB_BASE)
    }

    /// Creates a [`SkipClient`] with explicit base URLs (useful for offline `wiremock` tests).
    pub fn with_bases(
        http: Client,
        aniskip_base: impl Into<String>,
        introdb_base: impl Into<String>,
    ) -> Self {
        Self {
            http,
            aniskip_base: aniskip_base.into().trim_end_matches('/').to_owned(),
            introdb_base: introdb_base.into().trim_end_matches('/').to_owned(),
        }
    }

    /// Fetches TV intro/outro timestamps from TheIntroDB for a TMDB TV episode.
    pub async fn fetch_introdb(&self, tmdb_id: u64, season: u32, episode: u32) -> Vec<SkipSegment> {
        let url = format!(
            "{}/media?tmdb_id={tmdb_id}&season={season}&episode={episode}",
            self.introdb_base
        );
        let Ok(resp) = self
            .http
            .get(&url)
            .timeout(SKIP_REQUEST_TIMEOUT)
            .send()
            .await
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(json) = resp.json::<Value>().await else {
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
        let url = format!(
            "{}/skip-times/{mal_id}/{episode}?types=op&types=ed&types=recap&episodeLength={len}",
            self.aniskip_base
        );
        let Ok(resp) = self
            .http
            .get(&url)
            .timeout(SKIP_REQUEST_TIMEOUT)
            .send()
            .await
        else {
            return Vec::new();
        };
        if !resp.status().is_success() {
            return Vec::new();
        }
        let Ok(json) = resp.json::<Value>().await else {
            return Vec::new();
        };
        normalize_aniskip_response(&json)
    }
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
