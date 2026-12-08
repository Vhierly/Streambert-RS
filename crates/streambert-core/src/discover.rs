use serde::{Deserialize, Serialize};
use url::form_urlencoded::Serializer;

/// TMDB animation genre ID used to identify and filter anime titles.
const ANIMATION_GENRE_ID: u32 = 16;

/// Target catalog mode for TMDB Explore queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscoverMode {
    Movie,
    Tv,
    AnimeTv,
    AnimeMovie,
}

/// Canonical TMDB media endpoint kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaKind {
    Movie,
    Tv,
}

/// Sort order supported by TMDB Discover queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscoverSort {
    PopularityDesc,
    VoteAverageDesc,
    ReleaseDateDesc,
    VoteCountDesc,
}

/// Filter tabs for Smart Search results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchTab {
    All,
    Movie,
    Tv,
    Anime,
    Person,
}

/// TMDB watch provider option shown in Explore filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchProvider {
    pub id: u32,
    pub label: &'static str,
}

/// Curated list of popular TMDB watch provider IDs.
pub const POPULAR_PROVIDERS: &[WatchProvider] = &[
    WatchProvider {
        id: 8,
        label: "Netflix",
    },
    WatchProvider {
        id: 9,
        label: "Prime Video",
    },
    WatchProvider {
        id: 337,
        label: "Disney+",
    },
    WatchProvider {
        id: 1899,
        label: "Max",
    },
    WatchProvider {
        id: 350,
        label: "Apple TV+",
    },
    WatchProvider {
        id: 283,
        label: "Crunchyroll",
    },
    WatchProvider {
        id: 15,
        label: "Hulu",
    },
    WatchProvider {
        id: 531,
        label: "Paramount+",
    },
];

/// User-selected filters for the Explore view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExploreFilters {
    pub mode: DiscoverMode,
    pub genres: Vec<u32>,
    pub year_preset: String,
    pub min_rating: f32,
    pub provider_id: Option<u32>,
    pub orig_lang: String,
    pub sort_by: DiscoverSort,
}

impl Default for ExploreFilters {
    fn default() -> Self {
        Self {
            mode: DiscoverMode::Movie,
            genres: Vec::new(),
            year_preset: String::new(),
            min_rating: 0.0,
            provider_id: None,
            orig_lang: String::new(),
            sort_by: DiscoverSort::PopularityDesc,
        }
    }
}

/// Inclusive YYYY-MM-DD date bounds resolved from a year preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YearBounds {
    pub gte: Option<String>,
    pub lte: Option<String>,
}

/// Built TMDB discover request path and target media kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverQuery {
    pub path: String,
    pub media_kind: MediaKind,
}

/// Minimal TMDB multi-search entry used by Smart Search tab filtering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultItem {
    pub id: u64,
    pub media_type: String,
    pub genre_ids: Vec<u32>,
    pub original_language: Option<String>,
    pub origin_country: Vec<String>,
}

/// Returns `true` when any Explore filter differs from the default baseline.
pub fn has_custom_explore_filters(filters: &ExploreFilters) -> bool {
    filters.genres.iter().any(|&g| g > 0)
        || !filters.year_preset.trim().is_empty()
        || (filters.min_rating.is_finite() && filters.min_rating > 0.0)
        || filters.provider_id.is_some()
        || !filters.orig_lang.trim().is_empty()
        || filters.sort_by != DiscoverSort::PopularityDesc
}

/// Resolves a year preset (`"YYYY"`, `"YYYYs"`, or `"classic"`) into date bounds.
pub fn resolve_year_bounds(preset: &str) -> YearBounds {
    let trimmed = preset.trim();
    if trimmed.is_empty() {
        return YearBounds {
            gte: None,
            lte: None,
        };
    }

    if trimmed == "classic" {
        return YearBounds {
            gte: None,
            lte: Some("1989-12-31".to_owned()),
        };
    }

    if trimmed.len() == 4 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return YearBounds {
            gte: Some(format!("{trimmed}-01-01")),
            lte: Some(format!("{trimmed}-12-31")),
        };
    }

    if let Some(decade_prefix) = trimmed.strip_suffix('s') {
        if decade_prefix.len() == 4 && decade_prefix.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(start_year) = decade_prefix.parse::<u32>() {
                return YearBounds {
                    gte: Some(format!("{decade_prefix}-01-01")),
                    lte: Some(format!("{:04}-12-31", start_year + 9)),
                };
            }
        }
    }

    YearBounds {
        gte: None,
        lte: None,
    }
}

/// Builds a TMDB `/discover/{movie|tv}?...` path and resolves the target [`MediaKind`].
pub fn build_discover_path(
    filters: &ExploreFilters,
    page: u32,
    watch_region: &str,
    today_ymd: &str,
) -> DiscoverQuery {
    let media_kind = match filters.mode {
        DiscoverMode::Movie | DiscoverMode::AnimeMovie => MediaKind::Movie,
        DiscoverMode::Tv | DiscoverMode::AnimeTv => MediaKind::Tv,
    };
    let is_anime = matches!(
        filters.mode,
        DiscoverMode::AnimeTv | DiscoverMode::AnimeMovie
    );

    let (kind_str, date_field) = match media_kind {
        MediaKind::Movie => ("movie", "primary_release_date"),
        MediaKind::Tv => ("tv", "first_air_date"),
    };

    let sort_str = match filters.sort_by {
        DiscoverSort::PopularityDesc => "popularity.desc",
        DiscoverSort::VoteAverageDesc => "vote_average.desc",
        DiscoverSort::VoteCountDesc => "vote_count.desc",
        DiscoverSort::ReleaseDateDesc => match media_kind {
            MediaKind::Movie => "primary_release_date.desc",
            MediaKind::Tv => "first_air_date.desc",
        },
    };

    let mut params = Serializer::new(String::new());
    params.append_pair("include_adult", "false");
    params.append_pair("page", &page.max(1).to_string());
    params.append_pair("sort_by", sort_str);

    let mut genres: Vec<u32> = Vec::new();
    for &genre in &filters.genres {
        if genre > 0 && !genres.contains(&genre) {
            genres.push(genre);
        }
    }
    if is_anime && !genres.contains(&ANIMATION_GENRE_ID) {
        genres.push(ANIMATION_GENRE_ID);
    }
    if !genres.is_empty() {
        let joined = genres
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        params.append_pair("with_genres", &joined);
    }

    if is_anime {
        params.append_pair("with_origin_country", "JP");
    } else {
        let lang = filters.orig_lang.trim();
        if !lang.is_empty() {
            params.append_pair("with_original_language", lang);
        }
    }

    let has_min_rating = filters.min_rating.is_finite() && filters.min_rating > 0.0;
    if has_min_rating {
        params.append_pair("vote_average.gte", &format!("{}", filters.min_rating));
    }

    if filters.sort_by == DiscoverSort::VoteAverageDesc {
        let min_votes = if is_anime { "80" } else { "150" };
        params.append_pair("vote_count.gte", min_votes);
    } else if has_min_rating {
        params.append_pair("vote_count.gte", "30");
    }

    let bounds = resolve_year_bounds(&filters.year_preset);
    if let Some(gte) = bounds.gte {
        params.append_pair(&format!("{date_field}.gte"), &gte);
    }
    let today = today_ymd.trim();
    let effective_lte = match (bounds.lte, filters.sort_by == DiscoverSort::ReleaseDateDesc) {
        (Some(lte), true) if !today.is_empty() && lte.as_str() > today => Some(today.to_owned()),
        (Some(lte), _) => Some(lte),
        (None, true) if !today.is_empty() => Some(today.to_owned()),
        (None, _) => None,
    };
    if let Some(lte) = effective_lte {
        params.append_pair(&format!("{date_field}.lte"), &lte);
    }

    if let Some(provider_id) = filters.provider_id {
        params.append_pair("with_watch_providers", &provider_id.to_string());
        let region = watch_region.trim();
        params.append_pair(
            "watch_region",
            if region.is_empty() { "US" } else { region },
        );
    }

    DiscoverQuery {
        path: format!("/discover/{kind_str}?{}", params.finish()),
        media_kind,
    }
}

/// Returns `true` when TMDB metadata matches Japanese animation criteria.
pub fn is_anime_content(
    genre_ids: &[u32],
    original_language: Option<&str>,
    origin_country: &[String],
) -> bool {
    genre_ids.contains(&ANIMATION_GENRE_ID)
        && (original_language == Some("ja") || origin_country.iter().any(|c| c == "JP"))
}

/// Filters TMDB multi-search items according to the selected [`SearchTab`].
pub fn filter_search_results(items: &[SearchResultItem], tab: SearchTab) -> Vec<SearchResultItem> {
    items
        .iter()
        .filter(|item| {
            let media_type = item.media_type.as_str();
            if !matches!(media_type, "movie" | "tv" | "person") {
                return false;
            }
            match tab {
                SearchTab::All => true,
                SearchTab::Movie => media_type == "movie",
                SearchTab::Tv => media_type == "tv",
                SearchTab::Person => media_type == "person",
                SearchTab::Anime => {
                    matches!(media_type, "movie" | "tv")
                        && is_anime_content(
                            &item.genre_ids,
                            item.original_language.as_deref(),
                            &item.origin_country,
                        )
                }
            }
        })
        .cloned()
        .collect()
}

/// Selects a deterministic item from `items` given a unit random float in `[0.0, 1.0]`.
pub fn pick_random_item<T>(items: &[T], unit_random: f64) -> Option<&T> {
    if items.is_empty() {
        return None;
    }
    let clamped = if unit_random.is_nan() {
        0.0
    } else {
        unit_random.clamp(0.0, 1.0)
    };
    let idx = ((clamped * items.len() as f64).floor() as usize).min(items.len() - 1);
    items.get(idx)
}
