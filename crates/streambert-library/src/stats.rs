use std::collections::HashMap;

use streambert_core::discover::MediaKind;

use crate::types::{
    AiringCalendarItem, GenreStat, LibraryEntry, LibraryStats, LibraryStatus, StatusCounts,
};

const DEFAULT_MOVIE_RUNTIME_MINS: u32 = 110;
const DEFAULT_EPISODE_RUNTIME_MINS: u32 = 24;

/// Computes aggregated watch statistics across all library entries.
pub fn compute_library_stats(entries: &[LibraryEntry]) -> LibraryStats {
    let mut status_counts = StatusCounts::default();
    let mut movies_count = 0usize;
    let mut tv_count = 0usize;
    let mut total_episodes_watched = 0u64;
    let mut total_watch_mins = 0u64;
    let mut rating_sum = 0u64;
    let mut rating_count = 0usize;
    let mut genre_counts: HashMap<String, usize> = HashMap::new();

    for entry in entries {
        match entry.media_kind {
            MediaKind::Movie => {
                movies_count += 1;
                let watched = if entry.status == LibraryStatus::Completed || entry.episodes_watched > 0 {
                    1u64
                } else {
                    0u64
                };
                total_episodes_watched += u64::from(entry.episodes_watched);
                let mins = u64::from(entry.runtime_mins.unwrap_or(DEFAULT_MOVIE_RUNTIME_MINS));
                total_watch_mins += watched * mins;
            }
            MediaKind::Tv => {
                tv_count += 1;
                let ep_count = u64::from(entry.episodes_watched);
                total_episodes_watched += ep_count;
                let mins = u64::from(entry.runtime_mins.unwrap_or(DEFAULT_EPISODE_RUNTIME_MINS));
                total_watch_mins += ep_count * mins;
            }
        }

        match entry.status {
            LibraryStatus::Watching => status_counts.watching += 1,
            LibraryStatus::PlanToWatch => status_counts.plan_to_watch += 1,
            LibraryStatus::Completed => status_counts.completed += 1,
            LibraryStatus::OnHold => status_counts.on_hold += 1,
            LibraryStatus::Dropped => status_counts.dropped += 1,
        }

        if let Some(r) = entry.rating {
            rating_sum += u64::from(r);
            rating_count += 1;
        }

        for genre in &entry.genres {
            let trimmed = genre.trim();
            if !trimmed.is_empty() {
                *genre_counts.entry(trimmed.to_owned()).or_insert(0) += 1;
            }
        }
    }

    let mut top_genres: Vec<GenreStat> = genre_counts
        .into_iter()
        .map(|(genre, count)| GenreStat { genre, count })
        .collect();
    top_genres.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.genre.cmp(&b.genre)));
    top_genres.truncate(12);

    let average_rating = if rating_count > 0 {
        Some(((rating_sum as f64 / rating_count as f64) * 10.0).round() / 10.0)
    } else {
        None
    };

    let estimated_watch_hours = ((total_watch_mins as f64 / 60.0) * 10.0).round() / 10.0;

    LibraryStats {
        total_entries: entries.len(),
        movies_count,
        tv_count,
        status_counts,
        total_episodes_watched,
        estimated_watch_hours,
        average_rating,
        top_genres,
    }
}

/// Builds a chronologically sorted airing calendar optionally bounded by YYYY-MM-DD dates.
pub fn build_airing_calendar(
    entries: &[LibraryEntry],
    from_ymd: Option<&str>,
    to_ymd: Option<&str>,
) -> Vec<AiringCalendarItem> {
    let from = from_ymd.map(str::trim).filter(|s| !s.is_empty());
    let to = to_ymd.map(str::trim).filter(|s| !s.is_empty());

    let mut items: Vec<AiringCalendarItem> = entries
        .iter()
        .filter_map(|entry| {
            let air_date = entry.next_air_date.as_deref()?.trim();
            if air_date.is_empty() {
                return None;
            }
            if let Some(min_date) = from {
                if air_date < min_date {
                    return None;
                }
            }
            if let Some(max_date) = to {
                if air_date > max_date {
                    return None;
                }
            }
            Some(AiringCalendarItem {
                entry_id: entry.id.clone(),
                title: entry.title.clone(),
                media_kind: entry.media_kind,
                status: entry.status,
                air_date: air_date.to_owned(),
                poster_path: entry.poster_path.clone(),
                episodes_watched: entry.episodes_watched,
                total_episodes: entry.total_episodes,
            })
        })
        .collect();

    items.sort_by(|a, b| a.air_date.cmp(&b.air_date).then_with(|| a.title.cmp(&b.title)));
    items
}
