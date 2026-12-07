use serde::{Deserialize, Serialize};
use streambert_core::discover::MediaKind;
use streambert_core::storage::Storage;

use crate::error::Result;

/// SQLite settings key storing per-title/episode watch progress entries.
pub const WATCH_PROGRESS_KEY: &str = "watch_progress_v1";

const MAX_WATCH_PROGRESS_ENTRIES: usize = 200;

/// Saved playback position and card metadata for resuming a movie or TV episode.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchProgress {
    pub key: String,
    pub media_kind: MediaKind,
    pub tmdb_id: u64,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub updated_at: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub backdrop_path: Option<String>,
    #[serde(default)]
    pub episode_name: Option<String>,
}

/// Builds a canonical progress key (`movie:<id>` or `tv:<id>:s<S>e<E>`).
pub fn progress_key(
    media_kind: MediaKind,
    tmdb_id: u64,
    season: Option<u32>,
    episode: Option<u32>,
) -> String {
    match media_kind {
        MediaKind::Movie => format!("movie:{tmdb_id}"),
        MediaKind::Tv => format!(
            "tv:{tmdb_id}:s{}e{}",
            season.unwrap_or(1),
            episode.unwrap_or(1)
        ),
    }
}

/// Lists all persisted watch progress entries ordered most-recent first.
pub fn list_watch_progress(storage: &Storage) -> Result<Vec<WatchProgress>> {
    let mut entries = storage
        .get_setting::<Vec<WatchProgress>>(WATCH_PROGRESS_KEY)?
        .unwrap_or_default();
    entries.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    Ok(entries)
}

/// Retrieves saved playback progress for a specific movie or TV episode.
pub fn get_watch_progress(storage: &Storage, key: &str) -> Result<Option<WatchProgress>> {
    let entries = storage
        .get_setting::<Vec<WatchProgress>>(WATCH_PROGRESS_KEY)?
        .unwrap_or_default();
    Ok(entries.into_iter().find(|e| e.key == key))
}

/// Saves or updates playback progress for a title and bounds history to 200 entries.
pub fn save_watch_progress(storage: &Storage, mut entry: WatchProgress) -> Result<WatchProgress> {
    if entry.key.trim().is_empty() {
        entry.key = progress_key(entry.media_kind, entry.tmdb_id, entry.season, entry.episode);
    }
    if !entry.position_secs.is_finite() || entry.position_secs < 0.0 {
        entry.position_secs = 0.0;
    }
    if !entry.duration_secs.is_finite() || entry.duration_secs < 0.0 {
        entry.duration_secs = 0.0;
    }

    let saved = entry.clone();
    storage.update_setting::<Vec<WatchProgress>, _>(WATCH_PROGRESS_KEY, |entries| {
        entries.retain(|existing| existing.key != entry.key);
        entries.push(entry);
        entries.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        entries.truncate(MAX_WATCH_PROGRESS_ENTRIES);
    })?;
    Ok(saved)
}

/// Deletes a saved watch progress entry by key and returns the updated list.
pub fn remove_watch_progress(storage: &Storage, key: &str) -> Result<Vec<WatchProgress>> {
    let mut entries =
        storage.update_setting::<Vec<WatchProgress>, _>(WATCH_PROGRESS_KEY, |entries| {
            entries.retain(|existing| existing.key != key);
        })?;
    entries.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
    Ok(entries)
}

/// Clears all persisted watch progress entries.
pub fn clear_watch_progress(storage: &Storage) -> Result<()> {
    let empty: Vec<WatchProgress> = Vec::new();
    storage.set_setting(WATCH_PROGRESS_KEY, &empty)?;
    Ok(())
}
