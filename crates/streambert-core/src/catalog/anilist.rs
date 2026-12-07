use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;

use crate::catalog::parse_retry_after;
use crate::error::{CoreError, Result};
use crate::storage::Storage;
use crate::url_guard::read_bounded_bytes;

/// Default AniList GraphQL endpoint URL.
pub const DEFAULT_ANILIST_URL: &str = "https://graphql.anilist.co";

/// Persistent SQLite TTL in seconds for finished AniList media entries (24 hours).
pub const ANILIST_CACHE_TTL_SECS: i64 = 24 * 60 * 60;

/// Persistent SQLite TTL in seconds for currently airing AniList entries (1 hour).
pub const ANILIST_RELEASING_CACHE_TTL_SECS: i64 = 60 * 60;

const ANILIST_MAX_INFLIGHT: usize = 4;
const MAX_ANILIST_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: usize = 2048;
const MAX_RETRY_ATTEMPTS: usize = 2;

const ANILIST_MEDIA_QUERY: &str = r#"
query ($search: String, $type: MediaType) {
  Media(search: $search, type: $type) {
    id
    idMal
    status
    nextAiringEpisode {
      episode
      airingAt
    }
    title {
      romaji
      english
      native
    }
    episodes
    startDate {
      year
      month
    }
    seasonYear
    relations {
      edges {
        relationType
        node {
          id
          idMal
          type
          format
          status
          nextAiringEpisode {
            episode
            airingAt
          }
          title {
            romaji
            english
            native
          }
          episodes
          startDate {
            year
            month
          }
          seasonYear
        }
      }
    }
  }
}
"#;

/// Next scheduled episode returned by AniList for currently airing anime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListNextAiringEpisode {
    pub episode: u32,
    #[serde(rename = "airingAt")]
    pub airing_at: i64,
}

/// Localized title variants returned by AniList.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListTitle {
    pub romaji: Option<String>,
    pub english: Option<String>,
    pub native: Option<String>,
}

/// Partial release date returned by AniList.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListDate {
    pub year: Option<i32>,
    pub month: Option<u32>,
}

/// Target node of an AniList media relation edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListRelationNode {
    pub id: u64,
    #[serde(default, rename = "idMal")]
    pub id_mal: Option<u64>,
    #[serde(rename = "type")]
    pub media_type: String,
    pub format: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "nextAiringEpisode")]
    pub next_airing_episode: Option<AniListNextAiringEpisode>,
    pub title: AniListTitle,
    pub episodes: Option<u32>,
    #[serde(rename = "startDate")]
    pub start_date: Option<AniListDate>,
    #[serde(rename = "seasonYear")]
    pub season_year: Option<i32>,
}

/// Relation edge linking an AniList media entry to a related entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListRelationEdge {
    #[serde(rename = "relationType")]
    pub relation_type: String,
    pub node: AniListRelationNode,
}

/// AniList media entry with optional sequel/prequel relations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AniListMedia {
    pub id: u64,
    #[serde(default, rename = "idMal")]
    pub id_mal: Option<u64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "nextAiringEpisode")]
    pub next_airing_episode: Option<AniListNextAiringEpisode>,
    pub title: AniListTitle,
    pub episodes: Option<u32>,
    #[serde(rename = "startDate")]
    pub start_date: Option<AniListDate>,
    #[serde(rename = "seasonYear")]
    pub season_year: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_relations")]
    pub relations: Vec<AniListRelationEdge>,
}

/// Normalized chronological season derived from an [`AniListMedia`] entry and its TV sequels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AniListSeason {
    pub season_num: usize,
    pub id: u64,
    pub mal_id: Option<u64>,
    pub status: Option<String>,
    pub next_airing_episode: Option<u32>,
    pub next_airing_at: Option<i64>,
    pub title: String,
    pub episodes: Option<u32>,
    pub year: i32,
    pub month: u32,
}

/// Deserializes AniList relations from either a cached JSON array, a GraphQL `{ "edges": [...] }` wrapper, or `null`.
fn deserialize_relations<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<AniListRelationEdge>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RelationsRepr {
        List(Vec<AniListRelationEdge>),
        Connection {
            #[serde(default)]
            edges: Option<Vec<AniListRelationEdge>>,
        },
    }

    let opt = Option::<RelationsRepr>::deserialize(deserializer)?;
    Ok(match opt {
        Some(RelationsRepr::List(edges)) => edges,
        Some(RelationsRepr::Connection { edges }) => edges.unwrap_or_default(),
        None => Vec::new(),
    })
}

fn preferred_title(title: &AniListTitle) -> String {
    title
        .english
        .clone()
        .or_else(|| title.romaji.clone())
        .or_else(|| title.native.clone())
        .unwrap_or_default()
}

fn resolve_year_month(start_date: Option<&AniListDate>, season_year: Option<i32>) -> (i32, u32) {
    let year = start_date
        .and_then(|d| d.year)
        .or(season_year)
        .unwrap_or(9999);
    let month = start_date.and_then(|d| d.month).unwrap_or(0);
    (year, month)
}

fn has_title_mismatch(media_title: &AniListTitle, query: &str) -> bool {
    let search_title = query.trim().to_lowercase();
    let candidates: Vec<String> = [
        media_title.romaji.as_deref(),
        media_title.english.as_deref(),
        media_title.native.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(|t| t.trim().to_lowercase())
    .filter(|t| !t.is_empty())
    .collect();

    if candidates.is_empty() {
        return false;
    }
    if search_title.is_empty() {
        return true;
    }
    !candidates
        .iter()
        .any(|t_lower| t_lower.contains(&search_title) || search_title.contains(t_lower.as_str()))
}

/// Builds chronologically sorted 1-based [`AniListSeason`] items from `media` and its TV/TV_SHORT anime sequels.
pub fn build_anilist_seasons(media: &AniListMedia) -> Vec<AniListSeason> {
    let (main_year, main_month) = resolve_year_month(media.start_date.as_ref(), media.season_year);
    let mut seasons = vec![AniListSeason {
        season_num: 0,
        id: media.id,
        mal_id: media.id_mal,
        status: media.status.clone(),
        next_airing_episode: media.next_airing_episode.as_ref().map(|n| n.episode),
        next_airing_at: media.next_airing_episode.as_ref().map(|n| n.airing_at),
        title: preferred_title(&media.title),
        episodes: media.episodes,
        year: main_year,
        month: main_month,
    }];

    for edge in &media.relations {
        if edge.relation_type == "SEQUEL"
            && edge.node.media_type == "ANIME"
            && matches!(edge.node.format.as_deref(), Some("TV") | Some("TV_SHORT"))
        {
            let (year, month) =
                resolve_year_month(edge.node.start_date.as_ref(), edge.node.season_year);
            seasons.push(AniListSeason {
                season_num: 0,
                id: edge.node.id,
                mal_id: edge.node.id_mal,
                status: edge.node.status.clone(),
                next_airing_episode: edge.node.next_airing_episode.as_ref().map(|n| n.episode),
                next_airing_at: edge.node.next_airing_episode.as_ref().map(|n| n.airing_at),
                title: preferred_title(&edge.node.title),
                episodes: edge.node.episodes,
                year,
                month,
            });
        }
    }

    seasons.sort_by_key(|s| (s.year, s.month));
    for (idx, season) in seasons.iter_mut().enumerate() {
        season.season_num = idx + 1;
    }
    seasons
}

fn compute_anilist_cache_expires_at(media: &AniListMedia, now_unix_secs: i64) -> i64 {
    let is_releasing_or_airing = media.status.as_deref() == Some("RELEASING")
        || media.next_airing_episode.is_some()
        || media.relations.iter().any(|edge| {
            edge.relation_type == "SEQUEL"
                && edge.node.media_type == "ANIME"
                && matches!(edge.node.format.as_deref(), Some("TV") | Some("TV_SHORT"))
                && (edge.node.status.as_deref() == Some("RELEASING")
                    || edge.node.next_airing_episode.is_some())
        });

    if !is_releasing_or_airing {
        return now_unix_secs.saturating_add(ANILIST_CACHE_TTL_SECS);
    }

    let mut ttl_cap = now_unix_secs.saturating_add(ANILIST_RELEASING_CACHE_TTL_SECS);
    let airing_timestamps = media
        .next_airing_episode
        .iter()
        .map(|ep| ep.airing_at)
        .chain(
            media
                .relations
                .iter()
                .filter(|edge| {
                    edge.relation_type == "SEQUEL"
                        && edge.node.media_type == "ANIME"
                        && matches!(edge.node.format.as_deref(), Some("TV") | Some("TV_SHORT"))
                })
                .filter_map(|edge| {
                    edge.node
                        .next_airing_episode
                        .as_ref()
                        .map(|ep| ep.airing_at)
                }),
        );

    for airing_at in airing_timestamps {
        ttl_cap = ttl_cap.min(airing_at.saturating_add(60));
    }

    ttl_cap.max(now_unix_secs.saturating_add(60))
}

/// Async AniList GraphQL client backed by persistent SQLite TTL caching.
#[derive(Debug, Clone)]
pub struct AniListClient {
    http: reqwest::Client,
    endpoint: String,
    semaphore: Arc<Semaphore>,
}

impl AniListClient {
    /// Creates a new [`AniListClient`] targeting `endpoint`.
    pub fn new(http: reqwest::Client, endpoint: impl Into<String>) -> Self {
        Self {
            http,
            endpoint: endpoint.into(),
            semaphore: Arc::new(Semaphore::new(ANILIST_MAX_INFLIGHT)),
        }
    }

    /// Searches AniList for `title` and `media_type`, using SQLite cache with title-mismatch eviction.
    pub async fn fetch_media(
        &self,
        title: &str,
        media_type: &str,
        tmdb_id: Option<u64>,
        storage: &Storage,
        now_unix_secs: i64,
    ) -> Result<Option<AniListMedia>> {
        let cache_key = tmdb_id
            .map(|id| format!("anilist_v2:{media_type}:tmdb_{id}"))
            .unwrap_or_else(|| format!("anilist_v2:{media_type}:{}", title.trim().to_lowercase()));

        enum CacheLookup {
            Fresh(AniListMedia),
            Stale(AniListMedia),
            Miss,
        }

        let storage_read = storage.clone();
        let key_read = cache_key.clone();
        let title_owned = title.to_owned();
        let lookup = tokio::task::spawn_blocking(move || -> Result<CacheLookup> {
            if let Some((raw, expires_at)) = storage_read.get_cache_entry(&key_read)? {
                match serde_json::from_str::<AniListMedia>(&raw) {
                    Ok(cached) if !has_title_mismatch(&cached.title, &title_owned) => {
                        if cached.status.is_some() && expires_at > now_unix_secs {
                            return Ok(CacheLookup::Fresh(cached));
                        }
                        return Ok(CacheLookup::Stale(cached));
                    }
                    _ => {
                        storage_read.delete_cache(&key_read)?;
                    }
                }
            }
            Ok(CacheLookup::Miss)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("storage cache read task failed: {err}")))??;

        let stale_fallback = match lookup {
            CacheLookup::Fresh(cached) => return Ok(Some(cached)),
            CacheLookup::Stale(cached) => Some(cached),
            CacheLookup::Miss => None,
        };

        let payload = json!({
            "query": ANILIST_MEDIA_QUERY,
            "variables": {
                "search": title,
                "type": media_type,
            }
        });

        let mut attempt = 0_usize;
        let response = loop {
            let permit = self.semaphore.acquire().await.map_err(|_| {
                CoreError::Network("AniList concurrency semaphore closed".to_owned())
            })?;

            let resp = match self
                .http
                .post(&self.endpoint)
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&payload)
                .send()
                .await
            {
                Ok(resp) => {
                    drop(permit);
                    resp
                }
                Err(err) => {
                    drop(permit);
                    if let Some(stale) = stale_fallback {
                        return Ok(Some(stale));
                    }
                    return Err(CoreError::Network(err.to_string()));
                }
            };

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
            if let Some(stale) = stale_fallback {
                return Ok(Some(stale));
            }
            let raw = read_bounded_bytes(response, MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&raw).into_owned();
            return Err(CoreError::HttpStatus { status, body });
        }

        let bytes = match read_bounded_bytes(response, MAX_ANILIST_RESPONSE_BYTES).await {
            Ok(b) => b,
            Err(err) => {
                if let Some(stale) = stale_fallback {
                    return Ok(Some(stale));
                }
                return Err(err);
            }
        };
        let json: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(val) => val,
            Err(err) => {
                if let Some(stale) = stale_fallback {
                    return Ok(Some(stale));
                }
                return Err(CoreError::Parse(err.to_string()));
            }
        };

        let media_val = match json.get("data").and_then(|d| d.get("Media")) {
            Some(val) if !val.is_null() => val,
            _ => {
                if let Some(errors) = json.get("errors").and_then(|e| e.as_array()) {
                    if !errors.is_empty() {
                        if let Some(stale) = stale_fallback {
                            return Ok(Some(stale));
                        }
                        let msg = errors[0]
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("AniList GraphQL query failed");
                        return Err(CoreError::Parse(format!("AniList GraphQL error: {msg}")));
                    }
                }
                return Ok(None);
            }
        };

        let media: AniListMedia = serde_json::from_value(media_val.clone())?;
        let serialized = serde_json::to_string(&media)?;
        let storage_write = storage.clone();
        let expires_at = compute_anilist_cache_expires_at(&media, now_unix_secs);
        tokio::task::spawn_blocking(move || {
            storage_write.set_cache(&cache_key, &serialized, expires_at)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("storage cache write task failed: {err}")))??;
        Ok(Some(media))
    }
}
