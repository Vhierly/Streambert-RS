use std::collections::HashMap;
use std::sync::Arc;

use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use streambert_core::catalog::anilist::build_anilist_seasons;
use streambert_core::discover::{
    build_discover_path, filter_search_results, is_anime_content, ExploreFilters, MediaKind,
    SearchResultItem, SearchTab,
};
use streambert_core::error::{CoreError, Result};
use streambert_library::LibraryStatus;
use streambert_media::progress::list_watch_progress as read_all_watch_progress;

use super::{AppState, NEW_EPISODES_CACHE_TTL_SECS};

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

/// Newly aired TV/anime episode detected for a tracked show in Library or Continue Watching.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NewEpisodeAlert {
    pub tmdb_id: u64,
    pub title: String,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub season_number: u32,
    pub episode_number: u32,
    pub episode_name: String,
    pub air_date: String,
    pub next_air_date: Option<String>,
}

/// Filtered multi-search response returned by Smart Search.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartSearchResponse {
    pub page: u32,
    pub total_pages: u32,
    pub results: Vec<Value>,
}

impl AppState {
    /// Fetches daily trending feeds for all, movies, and TV and selects a hero item.
    /// Preserves successful feeds if one non-auth upstream request fails.
    pub async fn fetch_home_trending(&self) -> Result<HomeTrendingResponse> {
        let tmdb = self.require_tmdb()?;
        let (all_res, movies_res, tv_res) = tokio::join!(
            tmdb.fetch_value("/trending/all/day"),
            tmdb.fetch_value("/trending/movie/day"),
            tmdb.fetch_value("/trending/tv/day"),
        );

        let mut any_ok = false;
        let mut first_err: Option<CoreError> = None;
        let mut unwrap_feed = |name: &str, res: Result<Value>| -> Result<Vec<Value>> {
            match res {
                Ok(val) => {
                    any_ok = true;
                    Ok(extract_results(&val))
                }
                Err(CoreError::Unauthorized(code)) => Err(CoreError::Unauthorized(code)),
                Err(err) => {
                    tracing::warn!(feed = name, error = %err, "TMDB trending feed failed");
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    Ok(Vec::new())
                }
            }
        };

        let trending_all = unwrap_feed("all", all_res)?;
        let trending_movies = unwrap_feed("movie", movies_res)?;
        let trending_tv = unwrap_feed("tv", tv_res)?;

        if !any_ok {
            if let Some(err) = first_err {
                return Err(err);
            }
        }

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
                format!(
                    "/movie/{id}?append_to_response=credits,recommendations,videos,external_ids"
                )
            }
            MediaKind::Tv => {
                format!("/tv/{id}?append_to_response=credits,recommendations,videos,episode_groups,external_ids")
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
            let detail_titles = extract_detail_titles(&detail);
            if let Some((&primary_title, fallback_titles)) = detail_titles.split_first() {
                let anilist = self
                    .anilist
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let media_opt = match anilist
                    .fetch_media_for_kind(
                        primary_title,
                        fallback_titles,
                        "ANIME",
                        Some(media_kind),
                        Some(id),
                        &self.storage,
                        now_unix_secs,
                    )
                    .await
                {
                    Ok(opt) => opt,
                    Err(err) => {
                        tracing::warn!(
                            tmdb_id = id,
                            title = primary_title,
                            error = %err,
                            "AniList metadata enrichment failed"
                        );
                        None
                    }
                };

                media_opt.map(|media| {
                    build_anilist_seasons(&media)
                        .into_iter()
                        .map(|s| {
                            json!({
                                "season_num": s.season_num,
                                "id": s.id,
                                "mal_id": s.mal_id,
                                "status": s.status,
                                "next_airing_episode": s.next_airing_episode,
                                "next_airing_at": s.next_airing_at,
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

    /// Checks Library Watching/On-Hold series and Continue Watching shows for newly aired episodes.
    pub async fn check_new_episodes(&self, force: bool) -> Result<Vec<NewEpisodeAlert>> {
        let now = Utc::now();
        let today = now.format("%Y-%m-%d").to_string();
        self.check_new_episodes_on_date(force, &today, now.timestamp())
            .await
    }

    /// Date-parameterized implementation of [`AppState::check_new_episodes`] for deterministic tests.
    pub async fn check_new_episodes_on_date(
        &self,
        force: bool,
        today_ymd: &str,
        now_unix_secs: i64,
    ) -> Result<Vec<NewEpisodeAlert>> {
        let Some(tmdb) = self.tmdb.read().unwrap_or_else(|e| e.into_inner()).clone() else {
            return Ok(Vec::new());
        };

        if !force {
            if let Some((cached_at, cached)) = self
                .new_episodes_cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if now_unix_secs - *cached_at < NEW_EPISODES_CACHE_TTL_SECS {
                    return Ok(cached.clone());
                }
            }
        }

        #[derive(Clone)]
        struct TrackedShow {
            tmdb_id: u64,
            watched_se: Option<(u32, u32)>,
            lib_watched: Option<u32>,
            updated_at: i64,
            fallback_title: String,
            fallback_poster: Option<String>,
            fallback_backdrop: Option<String>,
        }

        let library_bg = Arc::clone(&self.library);
        let storage_bg = self.storage.clone();
        let (library_entries, progress_list) = tokio::task::spawn_blocking(move || {
            let entries = library_bg.list_entries(None).ok();
            let progress = read_all_watch_progress(&storage_bg).ok();
            (entries, progress)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("new episodes query task failed: {err}")))?;

        let mut tracked: HashMap<u64, TrackedShow> = HashMap::new();

        if let Some(entries) = library_entries {
            for entry in entries {
                if entry.media_kind != MediaKind::Tv {
                    continue;
                }
                if !matches!(
                    entry.status,
                    LibraryStatus::Watching | LibraryStatus::OnHold
                ) {
                    continue;
                }
                let Some(tmdb_id) = entry.tmdb_id else {
                    continue;
                };
                tracked.insert(
                    tmdb_id,
                    TrackedShow {
                        tmdb_id,
                        watched_se: None,
                        lib_watched: Some(entry.episodes_watched),
                        updated_at: entry.updated_at,
                        fallback_title: entry.title,
                        fallback_poster: entry.poster_path,
                        fallback_backdrop: entry.backdrop_path,
                    },
                );
            }
        }

        if let Some(progress_list) = progress_list {
            for prog in progress_list {
                if prog.media_kind != MediaKind::Tv {
                    continue;
                }
                let se = (
                    prog.season.unwrap_or(1).max(1),
                    prog.episode.unwrap_or(1).max(1),
                );
                tracked
                    .entry(prog.tmdb_id)
                    .and_modify(|existing| {
                        existing.watched_se = Some(match existing.watched_se {
                            Some(prev) if prev >= se => prev,
                            _ => se,
                        });
                        if prog.updated_at > existing.updated_at {
                            existing.updated_at = prog.updated_at;
                        }
                        if existing.fallback_title.is_empty() && !prog.title.is_empty() {
                            existing.fallback_title = prog.title.clone();
                        }
                        if existing.fallback_poster.is_none() {
                            existing.fallback_poster = prog.poster_path.clone();
                        }
                        if existing.fallback_backdrop.is_none() {
                            existing.fallback_backdrop = prog.backdrop_path.clone();
                        }
                    })
                    .or_insert_with(|| TrackedShow {
                        tmdb_id: prog.tmdb_id,
                        watched_se: Some(se),
                        lib_watched: None,
                        updated_at: prog.updated_at,
                        fallback_title: prog.title,
                        fallback_poster: prog.poster_path,
                        fallback_backdrop: prog.backdrop_path,
                    });
            }
        }

        if tracked.is_empty() {
            *self
                .new_episodes_cache
                .write()
                .unwrap_or_else(|e| e.into_inner()) = Some((now_unix_secs, Vec::new()));
            return Ok(Vec::new());
        }

        let mut candidates: Vec<TrackedShow> = tracked.into_values().collect();
        candidates.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        candidates.truncate(20);

        let semaphore = Arc::new(tokio::sync::Semaphore::new(4));
        let mut join_set = tokio::task::JoinSet::new();
        for show in candidates {
            let client = Arc::clone(&tmdb);
            let permit = Arc::clone(&semaphore);
            join_set.spawn(async move {
                let _acquired = permit.acquire().await.ok()?;
                let detail = client
                    .fetch_value(&format!("/tv/{}", show.tmdb_id))
                    .await
                    .ok()?;
                Some((show, detail))
            });
        }

        let today_date = NaiveDate::parse_from_str(today_ymd, "%Y-%m-%d").ok();
        let mut alerts = Vec::new();

        while let Some(res) = join_set.join_next().await {
            let Ok(Some((show, detail))) = res else {
                continue;
            };
            let Some(last_ep) = detail.get("last_episode_to_air").filter(|v| !v.is_null()) else {
                continue;
            };
            let Some(air_date) = last_ep
                .get("air_date")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if air_date > today_ymd {
                continue;
            }

            let last_s = extract_u32(last_ep, "season_number", 1);
            let last_e = extract_u32(last_ep, "episode_number", 1);
            let total_episodes = detail
                .get("number_of_episodes")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());

            let has_unwatched_new = if let Some(watched_se) = show.watched_se {
                (last_s, last_e) > watched_se
            } else if let Some(lib_watched) = show.lib_watched {
                let recent_air = match (today_date, NaiveDate::parse_from_str(air_date, "%Y-%m-%d"))
                {
                    (Some(today_d), Ok(air_d)) => (today_d - air_d).num_days() <= 45,
                    _ => false,
                };
                let behind_total = total_episodes.map(|tot| lib_watched < tot).unwrap_or(true);
                recent_air && behind_total
            } else {
                false
            };

            if !has_unwatched_new {
                continue;
            }

            let title = detail
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&show.fallback_title)
                .to_owned();
            let episode_name = last_ep
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("New Episode")
                .to_owned();
            let poster_path = detail
                .get("poster_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(show.fallback_poster);
            let backdrop_path = detail
                .get("backdrop_path")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or(show.fallback_backdrop);
            let next_air_date = detail
                .get("next_episode_to_air")
                .and_then(|v| v.get("air_date"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            alerts.push(NewEpisodeAlert {
                tmdb_id: show.tmdb_id,
                title,
                poster_path,
                backdrop_path,
                season_number: last_s,
                episode_number: last_e,
                episode_name,
                air_date: air_date.to_owned(),
                next_air_date,
            });
        }

        alerts.sort_by(|a, b| {
            b.air_date
                .cmp(&a.air_date)
                .then_with(|| a.tmdb_id.cmp(&b.tmdb_id))
        });

        *self
            .new_episodes_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some((now_unix_secs, alerts.clone()));
        Ok(alerts)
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

fn extract_detail_titles(detail: &Value) -> Vec<&str> {
    let mut titles: Vec<&str> = Vec::new();
    for key in ["title", "name", "original_title", "original_name"] {
        if let Some(candidate) = detail.get(key).and_then(Value::as_str).map(str::trim) {
            if !candidate.is_empty()
                && !titles
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(candidate))
            {
                titles.push(candidate);
            }
        }
    }
    titles
}
