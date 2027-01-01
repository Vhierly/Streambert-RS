use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use tokio::sync::Semaphore;

use crate::catalog::parse_retry_after;
use crate::discover::MediaKind;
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
const MAX_SEQUEL_HOPS: usize = 6;
const MAX_SEQUEL_BATCH_IDS: usize = 25;
const MAX_TOTAL_SEQUELS: usize = 32;
const PARTIAL_EXPANSION_CACHE_TTL_SECS: i64 = 5 * 60;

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

const ANILIST_SEQUEL_BATCH_QUERY: &str = r#"
query ($ids: [Int], $type: MediaType) {
  Page(page: 1, perPage: 25) {
    media(id_in: $ids, type: $type) {
      id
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

#[derive(Debug, Deserialize)]
struct AniListSequelPageItem {
    id: u64,
    #[serde(default, deserialize_with = "deserialize_relations")]
    relations: Vec<AniListRelationEdge>,
}

fn is_tv_anime_sequel(edge: &AniListRelationEdge) -> bool {
    edge.relation_type == "SEQUEL"
        && edge.node.media_type == "ANIME"
        && matches!(edge.node.format.as_deref(), Some("TV") | Some("TV_SHORT"))
}

fn has_title_mismatch_any(media_title: &AniListTitle, queries: &[String]) -> bool {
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

    let normalized_queries: Vec<String> = queries
        .iter()
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty())
        .collect();

    if normalized_queries.is_empty() {
        return true;
    }

    !normalized_queries.iter().any(|q| {
        candidates
            .iter()
            .any(|t_lower| t_lower.contains(q.as_str()) || q.contains(t_lower.as_str()))
    })
}

/// Builds chronologically sorted 1-based [`AniListSeason`] items from `media` and its TV/TV_SHORT anime sequels.
pub fn build_anilist_seasons(media: &AniListMedia) -> Vec<AniListSeason> {
    let (main_year, main_month) = resolve_year_month(media.start_date.as_ref(), media.season_year);
    let mut seen_ids = HashSet::from([media.id]);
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
        if is_tv_anime_sequel(edge) && seen_ids.insert(edge.node.id) {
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
            is_tv_anime_sequel(edge)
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
                .filter(|edge| is_tv_anime_sequel(edge))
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

    async fn post_graphql(&self, payload: &serde_json::Value) -> Result<serde_json::Value> {
        let mut attempt = 0_usize;
        let response = loop {
            let permit = self.semaphore.acquire().await.map_err(|_| {
                CoreError::Network("AniList concurrency semaphore closed".to_owned())
            })?;

            let resp = match self
                .http
                .post(&self.endpoint)
                .header(reqwest::header::ACCEPT, "application/json")
                .json(payload)
                .send()
                .await
            {
                Ok(resp) => {
                    drop(permit);
                    resp
                }
                Err(err) => {
                    drop(permit);
                    if (err.is_connect() || err.is_timeout()) && attempt < MAX_RETRY_ATTEMPTS {
                        let delay = Duration::from_millis(250 * (attempt as u64 + 1));
                        attempt += 1;
                        tracing::warn!(
                            attempt = attempt,
                            delay_ms = delay.as_millis() as u64,
                            error = %err,
                            "AniList transport error; retrying"
                        );
                        tokio::time::sleep(delay).await;
                        continue;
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
            let raw = read_bounded_bytes(response, MAX_ERROR_BODY_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&raw).into_owned();
            return Err(CoreError::HttpStatus { status, body });
        }

        let bytes = read_bounded_bytes(response, MAX_ANILIST_RESPONSE_BYTES).await?;
        serde_json::from_slice(&bytes).map_err(|err| CoreError::Parse(err.to_string()))
    }

    async fn expand_sequel_chain(&self, media: &mut AniListMedia, media_type: &str) -> bool {
        let mut visited_ids: HashSet<u64> = HashSet::from([media.id]);
        let mut seen_sequel_ids: HashSet<u64> = HashSet::from([media.id]);
        let mut frontier: Vec<u64> = Vec::new();
        let mut complete = true;

        for edge in &media.relations {
            if !is_tv_anime_sequel(edge) || seen_sequel_ids.contains(&edge.node.id) {
                continue;
            }
            if seen_sequel_ids.len() < MAX_TOTAL_SEQUELS {
                seen_sequel_ids.insert(edge.node.id);
                frontier.push(edge.node.id);
            } else {
                complete = false;
            }
        }

        for _ in 0..MAX_SEQUEL_HOPS {
            if frontier.is_empty() || seen_sequel_ids.len() >= MAX_TOTAL_SEQUELS {
                break;
            }
            let mut batch = Vec::new();
            let mut carry_frontier = Vec::new();
            for id in frontier.drain(..) {
                if visited_ids.contains(&id) {
                    continue;
                }
                if batch.len() < MAX_SEQUEL_BATCH_IDS {
                    visited_ids.insert(id);
                    batch.push(id);
                } else {
                    carry_frontier.push(id);
                }
            }
            if batch.is_empty() {
                break;
            }

            let payload = json!({
                "query": ANILIST_SEQUEL_BATCH_QUERY,
                "variables": {
                    "ids": batch,
                    "type": media_type,
                }
            });
            let json = match self.post_graphql(&payload).await {
                Ok(val) => val,
                Err(err) => {
                    tracing::warn!(
                        media_id = media.id,
                        media_type = media_type,
                        error = %err,
                        "AniList sequel chain expansion failed; caching with partial TTL"
                    );
                    return false;
                }
            };

            let Some(items) = json
                .pointer("/data/Page/media")
                .and_then(serde_json::Value::as_array)
            else {
                tracing::warn!(
                    media_id = media.id,
                    media_type = media_type,
                    "AniList sequel batch response missing /data/Page/media; caching with partial TTL"
                );
                return false;
            };

            let batch_ids: HashSet<u64> = batch.iter().copied().collect();
            let mut matched_ids: HashSet<u64> = HashSet::new();
            let mut next_frontier = Vec::new();
            for raw_item in items {
                let Ok(item) = serde_json::from_value::<AniListSequelPageItem>(raw_item.clone())
                else {
                    complete = false;
                    continue;
                };
                if !batch_ids.contains(&item.id) {
                    continue;
                }
                matched_ids.insert(item.id);
                for edge in item.relations {
                    if !is_tv_anime_sequel(&edge) || seen_sequel_ids.contains(&edge.node.id) {
                        continue;
                    }
                    if seen_sequel_ids.len() < MAX_TOTAL_SEQUELS {
                        seen_sequel_ids.insert(edge.node.id);
                        let next_id = edge.node.id;
                        media.relations.push(edge);
                        if !visited_ids.contains(&next_id) {
                            next_frontier.push(next_id);
                        }
                    } else {
                        complete = false;
                    }
                }
            }
            if matched_ids.len() != batch_ids.len() {
                complete = false;
            }
            frontier = carry_frontier;
            frontier.extend(next_frontier);
        }

        if !frontier.is_empty() {
            complete = false;
        }
        complete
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
        self.fetch_media_for_kind(
            title,
            &[],
            media_type,
            None,
            tmdb_id,
            storage,
            now_unix_secs,
        )
        .await
    }

    /// Searches AniList for `title` (plus optional `fallback_titles` such as original Japanese titles)
    /// and caches results scoped by `tmdb_media_kind` (`movie` vs `tv`) when provided.
    #[allow(clippy::too_many_arguments)]
    pub async fn fetch_media_for_kind(
        &self,
        title: &str,
        fallback_titles: &[&str],
        media_type: &str,
        tmdb_media_kind: Option<MediaKind>,
        tmdb_id: Option<u64>,
        storage: &Storage,
        now_unix_secs: i64,
    ) -> Result<Option<AniListMedia>> {
        let mut search_attempts: Vec<String> = Vec::new();
        for candidate in std::iter::once(title).chain(fallback_titles.iter().copied()) {
            let trimmed = candidate.trim();
            if !trimmed.is_empty()
                && !search_attempts
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(trimmed))
            {
                search_attempts.push(trimmed.to_owned());
            }
        }
        if search_attempts.is_empty() {
            search_attempts.push(title.to_owned());
        }

        let kind_prefix = match tmdb_media_kind {
            Some(MediaKind::Movie) => "movie:",
            Some(MediaKind::Tv) => "tv:",
            None => "",
        };
        let cache_key = tmdb_id
            .map(|id| format!("anilist_v2:{media_type}:{kind_prefix}tmdb_{id}"))
            .unwrap_or_else(|| {
                format!(
                    "anilist_v2:{media_type}:{kind_prefix}{}",
                    search_attempts[0].trim().to_lowercase()
                )
            });

        enum CacheLookup {
            Fresh(AniListMedia),
            Stale(AniListMedia),
            Miss,
        }

        let storage_read = storage.clone();
        let key_read = cache_key.clone();
        let validation_titles = search_attempts.clone();
        let media_type_read = media_type.to_owned();
        let task = tokio::task::spawn_blocking(move || {
            let entry = match storage_read.get_cache_entry(&key_read) {
                Ok(entry) => entry,
                Err(err) => {
                    tracing::warn!(
                        media_type = %media_type_read,
                        cache_key = %key_read,
                        error = %err,
                        "AniList persistent cache read failed; fetching from upstream"
                    );
                    return CacheLookup::Miss;
                }
            };
            if let Some((raw, expires_at)) = entry {
                match serde_json::from_str::<AniListMedia>(&raw) {
                    Ok(cached) if !has_title_mismatch_any(&cached.title, &validation_titles) => {
                        if cached.status.is_some() && expires_at > now_unix_secs {
                            return CacheLookup::Fresh(cached);
                        }
                        return CacheLookup::Stale(cached);
                    }
                    _ => {
                        tracing::debug!(
                            cache_key = %key_read,
                            "Evicting mismatched or invalid AniList cache entry"
                        );
                        if let Err(err) = storage_read.delete_cache(&key_read) {
                            tracing::warn!(
                                media_type = %media_type_read,
                                cache_key = %key_read,
                                error = %err,
                                "Failed to evict mismatched or invalid AniList cache entry"
                            );
                        }
                    }
                }
            }
            CacheLookup::Miss
        })
        .await;
        let lookup = match task {
            Ok(lookup) => lookup,
            Err(err) => {
                tracing::warn!(
                    media_type = media_type,
                    cache_key = %cache_key,
                    error = %err,
                    "AniList persistent cache read task failed; fetching from upstream"
                );
                CacheLookup::Miss
            }
        };

        let stale_fallback = match lookup {
            CacheLookup::Fresh(cached) => return Ok(Some(cached)),
            CacheLookup::Stale(cached) => Some(cached),
            CacheLookup::Miss => None,
        };

        let mut matched_media: Option<AniListMedia> = None;
        let mut saw_mismatch = false;
        let mut parse_error: Option<CoreError> = None;

        for (attempt_idx, search_query) in search_attempts.iter().enumerate() {
            let payload = json!({
                "query": ANILIST_MEDIA_QUERY,
                "variables": {
                    "search": search_query,
                    "type": media_type,
                }
            });

            let json = match self.post_graphql(&payload).await {
                Ok(val) => val,
                Err(CoreError::Unauthorized(status)) => {
                    tracing::warn!(
                        media_type = media_type,
                        status = status,
                        "AniList GraphQL returned unauthorized status"
                    );
                    return Err(CoreError::Unauthorized(status));
                }
                Err(err) if is_anilist_http_not_found_miss(&err) => {
                    tracing::debug!(
                        media_type = media_type,
                        attempt = attempt_idx + 1,
                        "AniList lookup returned HTTP 404 miss; trying next candidate"
                    );
                    continue;
                }
                Err(err) => {
                    if let Some(stale) = stale_fallback {
                        tracing::warn!(
                            media_type = media_type,
                            error = %err,
                            "AniList GraphQL request failed; using stale cache fallback"
                        );
                        return Ok(Some(stale));
                    }
                    tracing::warn!(
                        media_type = media_type,
                        error = %err,
                        "AniList GraphQL request failed"
                    );
                    return Err(err);
                }
            };

            let media_val = match json.get("data").and_then(|d| d.get("Media")) {
                Some(val) if !val.is_null() => val,
                _ => {
                    if let Some(errors) = json.get("errors").and_then(|e| e.as_array()) {
                        if is_anilist_graphql_not_found(errors) {
                            tracing::debug!(
                                media_type = media_type,
                                attempt = attempt_idx + 1,
                                "AniList GraphQL returned Not Found; trying next candidate"
                            );
                            continue;
                        }
                        if !errors.is_empty() {
                            let msg = errors[0]
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("AniList GraphQL query failed");
                            if let Some(stale) = stale_fallback {
                                tracing::warn!(
                                    media_type = media_type,
                                    error = %msg,
                                    "AniList GraphQL returned error; using stale cache fallback"
                                );
                                return Ok(Some(stale));
                            }
                            tracing::warn!(
                                media_type = media_type,
                                error = %msg,
                                "AniList GraphQL returned error"
                            );
                            return Err(CoreError::Parse(format!("AniList GraphQL error: {msg}")));
                        }
                    }
                    continue;
                }
            };

            let media: AniListMedia = match serde_json::from_value(media_val.clone()) {
                Ok(media) => media,
                Err(err) => {
                    if let Some(stale) = stale_fallback {
                        tracing::warn!(
                            media_type = media_type,
                            attempt = attempt_idx + 1,
                            error = %err,
                            "AniList Media response failed to parse; using stale cache fallback"
                        );
                        return Ok(Some(stale));
                    }
                    let error = CoreError::Parse(err.to_string());
                    if attempt_idx + 1 < search_attempts.len() {
                        tracing::warn!(
                            media_type = media_type,
                            attempt = attempt_idx + 1,
                            error = %err,
                            "AniList Media response failed to parse; trying next candidate"
                        );
                        parse_error = Some(error);
                        continue;
                    }
                    tracing::warn!(
                        media_type = media_type,
                        attempt = attempt_idx + 1,
                        error = %err,
                        "AniList Media response failed to parse"
                    );
                    return Err(error);
                }
            };
            if has_title_mismatch_any(&media.title, &search_attempts) {
                saw_mismatch = true;
                continue;
            }
            matched_media = Some(media);
            break;
        }

        let Some(mut media) = matched_media else {
            if let Some(err) = parse_error {
                return Err(err);
            }
            return Ok(if saw_mismatch { stale_fallback } else { None });
        };

        let expanded_ok = self.expand_sequel_chain(&mut media, media_type).await;
        let serialized = serde_json::to_string(&media)?;
        let storage_write = storage.clone();
        let key_write = cache_key.clone();
        let mut expires_at = compute_anilist_cache_expires_at(&media, now_unix_secs);
        if !expanded_ok {
            expires_at =
                expires_at.min(now_unix_secs.saturating_add(PARTIAL_EXPANSION_CACHE_TTL_SECS));
        }
        let write_task = tokio::task::spawn_blocking(move || {
            storage_write.set_cache(&key_write, &serialized, expires_at)
        })
        .await;
        match write_task {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(
                    media_type = media_type,
                    cache_key = %cache_key,
                    error = %err,
                    "AniList persistent cache write failed; returning fetched response"
                );
            }
            Err(err) => {
                tracing::warn!(
                    media_type = media_type,
                    cache_key = %cache_key,
                    error = %err,
                    "AniList persistent cache write task failed; returning fetched response"
                );
            }
        }
        Ok(Some(media))
    }
}

fn is_anilist_graphql_not_found(errors: &[serde_json::Value]) -> bool {
    !errors.is_empty()
        && errors.iter().all(|err| {
            let status_is_404 = err.get("status").and_then(|s| s.as_u64()) == Some(404);
            let msg_is_not_found = err
                .get("message")
                .and_then(|m| m.as_str())
                .is_some_and(|m| {
                    m.trim()
                        .trim_end_matches('.')
                        .eq_ignore_ascii_case("not found")
                });
            status_is_404 || msg_is_not_found
        })
}

fn is_anilist_http_not_found_miss(err: &CoreError) -> bool {
    let CoreError::HttpStatus { status: 404, body } = err else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return false;
    };
    let media_is_absent_or_null = val
        .pointer("/data/Media")
        .is_none_or(serde_json::Value::is_null);
    let has_not_found_errors = val
        .get("errors")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|arr| is_anilist_graphql_not_found(arr));
    media_is_absent_or_null && (has_not_found_errors || val.get("data").is_some())
}
