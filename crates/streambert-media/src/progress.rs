use streambert_core::discover::MediaKind;
use streambert_core::storage::{Storage, WatchProgressRow};

use crate::error::Result;

/// Legacy SQLite settings key and backup payload key for watch progress entries.
pub const WATCH_PROGRESS_KEY: &str = "watch_progress_v1";

const MAX_WATCH_PROGRESS_ENTRIES: usize = 200;

/// Saved playback position and card metadata for resuming a movie or TV episode.
pub type WatchProgress = WatchProgressRow;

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
    Ok(storage.list_watch_progress_rows()?)
}

/// Retrieves saved playback progress for a specific movie or TV episode.
pub fn get_watch_progress(storage: &Storage, key: &str) -> Result<Option<WatchProgress>> {
    Ok(storage.get_watch_progress_row(key)?)
}

/// Saves or updates playback progress for a title and bounds history to 200 entries.
pub fn save_watch_progress(storage: &Storage, mut entry: WatchProgress) -> Result<WatchProgress> {
    if entry.key.trim().is_empty() {
        entry.key = progress_key(entry.media_kind, entry.tmdb_id, entry.season, entry.episode);
    }
    Ok(storage.upsert_watch_progress_row(&entry, MAX_WATCH_PROGRESS_ENTRIES)?)
}

/// Deletes a saved watch progress entry by key and returns the updated list.
pub fn remove_watch_progress(storage: &Storage, key: &str) -> Result<Vec<WatchProgress>> {
    Ok(storage.delete_watch_progress_row(key)?)
}

/// Clears all persisted watch progress entries.
pub fn clear_watch_progress(storage: &Storage) -> Result<()> {
    Ok(storage.clear_watch_progress_rows()?)
}
