use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;

use crate::error::{CoreError, Result};
use crate::storage::Storage;

/// Default AniList GraphQL endpoint URL.
pub const DEFAULT_ANILIST_URL: &str = "https://graphql.anilist.co";

/// Persistent SQLite TTL in seconds for AniList media entries (24 hours).
pub const ANILIST_CACHE_TTL_SECS: i64 = 24 * 60 * 60;

const ANILIST_MEDIA_QUERY: &str = r#"
query ($search: String, $type: MediaType) {
  Media(search: $search, type: $type) {
    id
    idMal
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

/// Async AniList GraphQL client backed by persistent SQLite TTL caching.
#[derive(Debug, Clone)]
pub struct AniListClient {
    http: reqwest::Client,
    endpoint: String,
}

impl AniListClient {
    /// Creates a new [`AniListClient`] targeting `endpoint`.
    pub fn new(http: reqwest::Client, endpoint: impl Into<String>) -> Self {
        Self {
            http,
            endpoint: endpoint.into(),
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

        let mut stale_fallback: Option<AniListMedia> = None;
        if let Some((raw, expires_at)) = storage.get_cache_entry(&cache_key)? {
            match serde_json::from_str::<AniListMedia>(&raw) {
                Ok(cached) if !has_title_mismatch(&cached.title, title) => {
                    if expires_at > now_unix_secs {
                        return Ok(Some(cached));
                    }
                    stale_fallback = Some(cached);
                }
                _ => {
                    storage.delete_cache(&cache_key)?;
                }
            }
        }

        let payload = json!({
            "query": ANILIST_MEDIA_QUERY,
            "variables": {
                "search": title,
                "type": media_type,
            }
        });

        let response = match self
            .http
            .post(&self.endpoint)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(&payload)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                if let Some(stale) = stale_fallback {
                    return Ok(Some(stale));
                }
                return Err(CoreError::Network(err.to_string()));
            }
        };

        let status = response.status().as_u16();
        if status == 401 || status == 403 {
            return Err(CoreError::Unauthorized(status));
        }
        if !response.status().is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(CoreError::HttpStatus { status, body });
        }

        let json: serde_json::Value = response
            .json()
            .await
            .map_err(|err| CoreError::Parse(err.to_string()))?;

        let Some(media_val) = json.get("data").and_then(|d| d.get("Media")) else {
            return Ok(None);
        };
        if media_val.is_null() {
            return Ok(None);
        }

        let media: AniListMedia = serde_json::from_value(media_val.clone())?;
        let serialized = serde_json::to_string(&media)?;
        storage.set_cache(
            &cache_key,
            &serialized,
            now_unix_secs.saturating_add(ANILIST_CACHE_TTL_SECS),
        )?;
        Ok(Some(media))
    }
}
