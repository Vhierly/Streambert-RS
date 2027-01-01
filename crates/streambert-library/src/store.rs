use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use streambert_core::discover::MediaKind;
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::types::{
    legacy_manual_canonical_id, manual_canonical_id, CustomCollection, EnqueueScrobbleRequest,
    LibraryBackupSnapshot, LibraryEntry, LibraryRestoreStats, LibraryStatus, ScrobbleQueueItem,
    ScrobbleSettings, ScrobbleSyncKind, SyncMetadataRecord, SyncProvider,
    UpsertLibraryEntryRequest, WatchCompletionInput, WatchCompletionOutcome,
    MAX_COMPLETION_THRESHOLD_PCT, MIN_COMPLETION_THRESHOLD_PCT,
};

const SCHEMA_VERSION_V1: i64 = 1;
const SCHEMA_VERSION_V2: i64 = 2;
const SCHEMA_VERSION_V3: i64 = 3;
const SCHEMA_VERSION_V4: i64 = 4;
const SCHEMA_VERSION_V5: i64 = 5;
const MAX_SNAPSHOT_ENTRIES: usize = 50_000;
const MAX_SNAPSHOT_COLLECTIONS: usize = 10_000;

/// Conflict resolution strategy when batch-importing or syncing entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMergePolicy {
    /// Preserve existing user watch status, episode progress (never decreasing), notes,
    /// ratings, and genres. Incoming values fill only missing local fields.
    PreserveExistingProgress,
    /// Accept tracker status/progress updates while preserving local notes, air dates, and metadata.
    SyncFromTracker,
}

/// Counts and row-level errors produced by [`LibraryStore::import_entries_batch`].
#[derive(Debug, Clone, Default)]
pub struct BatchImportOutcome {
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// SQLite-backed persistence for Library 2.0 entries, collections, and sync metadata.
#[derive(Clone)]
pub struct LibraryStore {
    conn: Arc<Mutex<Connection>>,
}

impl LibraryStore {
    /// Opens or creates a file-backed Library SQLite database with WAL mode, busy timeout, and foreign keys.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        Self::init(conn)
    }

    /// Opens an isolated in-memory Library SQLite database for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "PRAGMA busy_timeout = 5000;
             PRAGMA foreign_keys = ON;",
        )?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| LibraryError::InvalidInput("library store mutex poisoned".to_owned()))
    }

    /// Returns the highest applied schema migration version.
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.lock_conn()?;
        let version: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?;
        Ok(version)
    }

    /// Returns the active SQLite `journal_mode` pragma value.
    pub fn journal_mode(&self) -> Result<String> {
        let conn = self.lock_conn()?;
        let mode: String = conn.query_row("PRAGMA journal_mode;", [], |row| row.get(0))?;
        Ok(mode)
    }

    /// Checkpoints and truncates the SQLite WAL file.
    pub fn checkpoint_wal(&self) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Runs SQLite `PRAGMA quick_check(1)` and returns `true` if the database reports `"ok"`.
    pub fn integrity_check(&self) -> Result<bool> {
        let conn = self.lock_conn()?;
        let status: String = conn.query_row("PRAGMA quick_check(1);", [], |row| row.get(0))?;
        Ok(status.eq_ignore_ascii_case("ok"))
    }

    /// Inserts or updates a library entry keyed by its canonical ID.
    ///
    /// On update, `title`, `status`, `episodes_watched`, `rating`, `genres`,
    /// `next_air_date`, `notes`, and `source` are replaced from the request, so
    /// `None`/empty clears nullable fields. Optional metadata (`tmdb_id`,
    /// `external_id`, `poster_path`, `backdrop_path`, `total_episodes`,
    /// `runtime_mins`) use `COALESCE`: passing `None` preserves the existing
    /// value instead of clearing it. Changing `media_kind` on an existing row is
    /// rejected.
    pub fn upsert_entry(&self, req: UpsertLibraryEntryRequest) -> Result<LibraryEntry> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let saved = upsert_entry_in_tx(&tx, req, None)?;
        tx.commit()?;
        Ok(saved)
    }

    /// Atomically imports or syncs a batch of entries in a single SQLite transaction.
    pub fn import_entries_batch(
        &self,
        requests: Vec<UpsertLibraryEntryRequest>,
        policy: ImportMergePolicy,
    ) -> Result<BatchImportOutcome> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut outcome = BatchImportOutcome::default();

        for req in requests {
            let clean_title = req.title.trim();
            if clean_title.is_empty() {
                outcome.skipped += 1;
                outcome
                    .errors
                    .push("skipped entry with empty title".to_owned());
                continue;
            }

            let target_id = resolve_target_id_in_tx(&tx, &req)?;
            let existed = entry_exists_in_tx(&tx, &target_id)?;
            upsert_entry_in_tx(&tx, req, Some(policy))?;
            if existed {
                outcome.updated += 1;
            } else {
                outcome.imported += 1;
            }
        }

        tx.commit()?;
        Ok(outcome)
    }

    /// Retrieves a single library entry by ID.
    pub fn get_entry(&self, id: &str) -> Result<Option<LibraryEntry>> {
        let conn = self.lock_conn()?;
        get_entry_with_conn(&conn, id)
    }

    /// Lists library entries optionally filtered by watch status.
    pub fn list_entries(&self, status: Option<LibraryStatus>) -> Result<Vec<LibraryEntry>> {
        let conn = self.lock_conn()?;
        let mut entries = Vec::new();
        if let Some(st) = status {
            let mut stmt = conn.prepare(
                "SELECT id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                        status, rating, episodes_watched, total_episodes, runtime_mins,
                        genres_json, next_air_date, notes, source, created_at, updated_at
                 FROM library_entries
                 WHERE status = ?1
                 ORDER BY updated_at DESC, title ASC",
            )?;
            for row in stmt.query_map(params![st.as_str()], row_to_entry)? {
                entries.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                        status, rating, episodes_watched, total_episodes, runtime_mins,
                        genres_json, next_air_date, notes, source, created_at, updated_at
                 FROM library_entries
                 ORDER BY updated_at DESC, title ASC",
            )?;
            for row in stmt.query_map([], row_to_entry)? {
                entries.push(row?);
            }
        }
        Ok(entries)
    }

    /// Deletes a library entry by ID (cascading out of `collection_items` and clearing completion dedup markers).
    pub fn delete_entry(&self, id: &str) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let meta: Option<(String, Option<i64>)> = tx
            .query_row(
                "SELECT media_kind, tmdb_id FROM library_entries WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((media_kind_str, tmdb_id)) = meta else {
            return Err(LibraryError::NotFound(id.to_owned()));
        };
        tx.execute("DELETE FROM library_entries WHERE id = ?1", params![id])?;
        if let Some(tmdb) = tmdb_id {
            if media_kind_str == "movie" {
                tx.execute(
                    "DELETE FROM scrobble_completions WHERE completion_key = ?1",
                    params![format!("movie:tmdb:{tmdb}")],
                )?;
            } else if media_kind_str == "tv" {
                tx.execute(
                    "DELETE FROM scrobble_completions WHERE completion_key LIKE ?1",
                    params![format!("tv:tmdb:{tmdb}:%")],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Creates a new empty custom collection.
    pub fn create_collection(
        &self,
        name: &str,
        description: Option<&str>,
    ) -> Result<CustomCollection> {
        let clean_name = name.trim();
        if clean_name.is_empty() {
            return Err(LibraryError::InvalidInput(
                "collection name cannot be empty".to_owned(),
            ));
        }
        let id = Uuid::new_v4().to_string();
        let now = Utc::now().timestamp();
        let clean_desc = description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO custom_collections (id, name, description, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![&id, clean_name, &clean_desc, now, now],
        )?;

        Ok(CustomCollection {
            id,
            name: clean_name.to_owned(),
            description: clean_desc,
            entry_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        })
    }

    /// Lists all custom collections with their ordered member entry IDs.
    pub fn list_collections(&self) -> Result<Vec<CustomCollection>> {
        let conn = self.lock_conn()?;
        list_collections_with_conn(&conn)
    }

    /// Deletes a custom collection without deleting the underlying library entries.
    pub fn delete_collection(&self, collection_id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute(
            "DELETE FROM custom_collections WHERE id = ?1",
            params![collection_id],
        )?;
        if deleted == 0 {
            return Err(LibraryError::NotFound(collection_id.to_owned()));
        }
        Ok(())
    }

    /// Links an existing library entry into a custom collection atomically.
    pub fn add_to_collection(&self, collection_id: &str, entry_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let col_exists: Option<String> = tx
            .query_row(
                "SELECT id FROM custom_collections WHERE id = ?1",
                params![collection_id],
                |r| r.get(0),
            )
            .optional()?;
        if col_exists.is_none() {
            return Err(LibraryError::NotFound(collection_id.to_owned()));
        }
        let entry_exists: Option<String> = tx
            .query_row(
                "SELECT id FROM library_entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if entry_exists.is_none() {
            return Err(LibraryError::NotFound(entry_id.to_owned()));
        }

        tx.execute(
            "INSERT OR IGNORE INTO collection_items (collection_id, entry_id, added_at)
             VALUES (?1, ?2, ?3)",
            params![collection_id, entry_id, now],
        )?;
        tx.execute(
            "UPDATE custom_collections SET updated_at = ?2 WHERE id = ?1",
            params![collection_id, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Unlinks a library entry from a custom collection atomically.
    pub fn remove_from_collection(&self, collection_id: &str, entry_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let col_exists: Option<String> = tx
            .query_row(
                "SELECT id FROM custom_collections WHERE id = ?1",
                params![collection_id],
                |r| r.get(0),
            )
            .optional()?;
        if col_exists.is_none() {
            return Err(LibraryError::NotFound(collection_id.to_owned()));
        }
        tx.execute(
            "DELETE FROM collection_items WHERE collection_id = ?1 AND entry_id = ?2",
            params![collection_id, entry_id],
        )?;
        tx.execute(
            "UPDATE custom_collections SET updated_at = ?2 WHERE id = ?1",
            params![collection_id, now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Reads last sync timestamp and summary for a cloud provider.
    pub fn get_sync_metadata(&self, provider: SyncProvider) -> Result<Option<(i64, String)>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT last_synced_at, last_summary FROM sync_metadata WHERE provider = ?1",
            params![provider.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(LibraryError::from)
    }

    /// Saves last sync timestamp and summary for a cloud provider.
    pub fn set_sync_metadata(
        &self,
        provider: SyncProvider,
        synced_at: i64,
        summary: &str,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO sync_metadata (provider, last_synced_at, last_summary)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider) DO UPDATE SET
               last_synced_at = excluded.last_synced_at,
               last_summary = excluded.last_summary",
            params![provider.as_str(), synced_at, summary],
        )?;
        Ok(())
    }

    /// Clears stored sync timestamp metadata when disconnecting a cloud provider.
    pub fn delete_sync_metadata(&self, provider: SyncProvider) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM sync_metadata WHERE provider = ?1",
            params![provider.as_str()],
        )?;
        Ok(())
    }

    /// Loads persisted watch-completion and auto-scrobble settings.
    pub fn get_scrobble_settings(&self) -> Result<ScrobbleSettings> {
        let conn = self.lock_conn()?;
        read_scrobble_settings_with_conn(&conn)
    }

    /// Validates, normalizes, and persists watch-completion and auto-scrobble settings.
    pub fn set_scrobble_settings(&self, settings: ScrobbleSettings) -> Result<ScrobbleSettings> {
        let normalized = settings.normalized();
        let conn = self.lock_conn()?;
        write_scrobble_settings_with_conn(&conn, normalized)?;
        Ok(normalized)
    }

    /// Enqueues or deduplicates an outbound scrobble item in SQLite.
    pub fn enqueue_scrobble(&self, req: EnqueueScrobbleRequest) -> Result<ScrobbleQueueItem> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let saved = upsert_scrobble_in_tx(&tx, req)?;
        tx.commit()?;
        Ok(saved)
    }

    /// Lists queued outbound scrobbles ordered oldest-first, optionally filtered by provider.
    pub fn list_pending_scrobbles(
        &self,
        provider: Option<SyncProvider>,
    ) -> Result<Vec<ScrobbleQueueItem>> {
        let conn = self.lock_conn()?;
        let mut out = Vec::new();
        if let Some(prov) = provider {
            let mut stmt = conn.prepare(
                "SELECT id, provider, dedup_key, sync_kind, media_kind, tmdb_id, imdb_id,
                        anilist_id, title, season, episode, episodes_watched, status, rating,
                        watched_at, attempts, last_error, created_at, updated_at
                 FROM scrobble_queue
                 WHERE provider = ?1
                 ORDER BY created_at ASC, id ASC",
            )?;
            for row in stmt.query_map(params![prov.as_str()], row_to_scrobble_item)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, provider, dedup_key, sync_kind, media_kind, tmdb_id, imdb_id,
                        anilist_id, title, season, episode, episodes_watched, status, rating,
                        watched_at, attempts, last_error, created_at, updated_at
                 FROM scrobble_queue
                 ORDER BY created_at ASC, id ASC",
            )?;
            for row in stmt.query_map([], row_to_scrobble_item)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Counts queued outbound scrobbles for a single provider.
    pub fn count_pending_scrobbles(&self, provider: SyncProvider) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM scrobble_queue WHERE provider = ?1",
            params![provider.as_str()],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count.max(0)).unwrap_or(0))
    }

    /// Returns whether any provider currently has queued outbound scrobbles.
    pub fn has_pending_scrobbles(&self) -> Result<bool> {
        let conn = self.lock_conn()?;
        let exists: bool =
            conn.query_row("SELECT EXISTS(SELECT 1 FROM scrobble_queue)", [], |r| {
                r.get(0)
            })?;
        Ok(exists)
    }

    /// Removes a successfully pushed or permanently dropped scrobble item from the queue.
    pub fn delete_scrobble(&self, id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM scrobble_queue WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Records a failed outbound scrobble attempt while retaining the item in the offline queue.
    pub fn record_scrobble_attempt_failure(&self, id: &str, error: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        let now = Utc::now().timestamp();
        let clean_err: String = error
            .chars()
            .filter(|c| !c.is_control())
            .take(512)
            .collect();
        conn.execute(
            "UPDATE scrobble_queue
             SET attempts = attempts + 1,
                 last_error = ?2,
                 updated_at = ?3
             WHERE id = ?1",
            params![id, clean_err, now],
        )?;
        Ok(())
    }

    /// Reads the latest outbound scrobble timestamp and error message for `provider`.
    pub fn get_scrobble_provider_state(
        &self,
        provider: SyncProvider,
    ) -> Result<(Option<i64>, Option<String>)> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT last_scrobble_at, last_scrobble_error
                 FROM scrobble_provider_state
                 WHERE provider = ?1",
                params![provider.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.unwrap_or((None, None)))
    }

    /// Updates the latest outbound scrobble timestamp and error message for `provider`.
    pub fn set_scrobble_provider_state(
        &self,
        provider: SyncProvider,
        last_scrobble_at: Option<i64>,
        last_scrobble_error: Option<&str>,
    ) -> Result<()> {
        let conn = self.lock_conn()?;
        let clean_err = last_scrobble_error.map(|raw| {
            raw.chars()
                .filter(|c| !c.is_control())
                .take(512)
                .collect::<String>()
        });
        conn.execute(
            "INSERT INTO scrobble_provider_state (provider, last_scrobble_at, last_scrobble_error)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(provider) DO UPDATE SET
               last_scrobble_at = excluded.last_scrobble_at,
               last_scrobble_error = excluded.last_scrobble_error",
            params![provider.as_str(), last_scrobble_at, clean_err],
        )?;
        Ok(())
    }

    /// Clears queued outbound scrobbles, scrobble state, and auto-scrobble flag when disconnecting `provider`.
    pub fn clear_provider_scrobbles(&self, provider: SyncProvider) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM scrobble_queue WHERE provider = ?1",
            params![provider.as_str()],
        )?;
        tx.execute(
            "DELETE FROM scrobble_provider_state WHERE provider = ?1",
            params![provider.as_str()],
        )?;
        let mut settings = read_scrobble_settings_with_conn(&tx)?;
        match provider {
            SyncProvider::AniList => settings.auto_scrobble_anilist = false,
            SyncProvider::Trakt => settings.auto_scrobble_trakt = false,
        }
        write_scrobble_settings_with_conn(&tx, settings)?;
        tx.commit()?;
        Ok(())
    }

    /// Atomically records a completed movie or episode watch, updates Library 2.0 when enabled,
    /// and enqueues deduplicated outbound scrobbles for enabled providers.
    pub fn record_watch_completion(
        &self,
        input: WatchCompletionInput,
    ) -> Result<WatchCompletionOutcome> {
        if input.tmdb_id == 0 {
            return Err(LibraryError::InvalidInput(
                "watch completion requires a positive tmdb_id".to_owned(),
            ));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let tv_season = input.season.filter(|&s| s > 0);
        let tv_episode = input.episode.filter(|&e| e > 0);
        let has_tv_coordinates =
            input.media_kind == MediaKind::Tv && tv_season.is_some() && tv_episode.is_some();

        // TV events without season/episode have no real SxE identity. Keep them in a separate
        // completion namespace so they can never mark a real episode (or S1E1) completed.
        let completion_key = match input.media_kind {
            MediaKind::Movie => format!("movie:tmdb:{}", input.tmdb_id),
            MediaKind::Tv => match (tv_season, tv_episode) {
                (Some(season), Some(episode)) => {
                    format!("tv:tmdb:{}:s{}e{}", input.tmdb_id, season, episode)
                }
                _ => format!("tv:tmdb:{}:unknown:{}", input.tmdb_id, input.watched_at),
            },
        };

        let already_completed: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM scrobble_completions WHERE completion_key = ?1)",
            params![&completion_key],
            |r| r.get(0),
        )?;
        if already_completed {
            return Ok(WatchCompletionOutcome {
                already_completed: true,
                library_entry: None,
                queued_providers: Vec::new(),
            });
        }

        tx.execute(
            "INSERT INTO scrobble_completions (completion_key, completed_at) VALUES (?1, ?2)",
            params![&completion_key, input.watched_at],
        )?;

        let settings = read_scrobble_settings_with_conn(&tx)?;
        let clean_imdb = input
            .imdb_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let input_anilist_ext = input.anilist_id.map(|id| format!("anilist:{id}"));
        let existing = find_matching_entry_in_tx(
            &tx,
            input.media_kind,
            input.tmdb_id,
            clean_imdb.as_deref(),
            input_anilist_ext.as_deref(),
        )?;

        let clean_input_title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let effective_title = clean_input_title
            .clone()
            .or_else(|| existing.as_ref().map(|e| e.title.clone()))
            .unwrap_or_default();
        let effective_external_id = existing
            .as_ref()
            .and_then(|e| e.external_id.clone())
            .or_else(|| clean_imdb.clone())
            .or_else(|| input_anilist_ext.clone());

        let (library_entry, effective_episodes_watched, effective_status, effective_rating) =
            if settings.auto_update_library {
                let (next_episodes, next_total, next_status) = match input.media_kind {
                    MediaKind::Movie => {
                        let tot = existing.as_ref().and_then(|e| e.total_episodes).or(Some(1));
                        (1u32, tot, LibraryStatus::Completed)
                    }
                    MediaKind::Tv => {
                        let prev_watched = existing.as_ref().map_or(0, |e| e.episodes_watched);
                        let effective_total = input
                            .total_episodes
                            .filter(|&v| v > 0)
                            .or_else(|| existing.as_ref().and_then(|e| e.total_episodes));
                        if !has_tv_coordinates {
                            // No season/episode means no real episode was identified; preserve
                            // existing progress rather than fabricating S1E1.
                            let next_status = match existing.as_ref().map(|e| e.status) {
                                None
                                | Some(
                                    LibraryStatus::PlanToWatch
                                    | LibraryStatus::OnHold
                                    | LibraryStatus::Dropped,
                                ) => LibraryStatus::Watching,
                                Some(prev_status) => prev_status,
                            };
                            (prev_watched, effective_total, next_status)
                        } else {
                            let ep = tv_episode.unwrap_or(1).max(1);
                            let season = tv_season.unwrap_or(1);
                            let raw_next = if existing.is_some() && season > 1 {
                                prev_watched.saturating_add(1).max(ep)
                            } else {
                                prev_watched.max(ep)
                            };
                            let next_watched = match effective_total {
                                Some(tot) if tot > 0 => raw_next.min(tot),
                                _ => raw_next,
                            };
                            let next_status = if effective_total
                                .is_some_and(|tot| tot > 0 && next_watched >= tot)
                            {
                                LibraryStatus::Completed
                            } else {
                                match existing.as_ref().map(|e| e.status) {
                                    None
                                    | Some(
                                        LibraryStatus::PlanToWatch
                                        | LibraryStatus::OnHold
                                        | LibraryStatus::Dropped,
                                    ) => LibraryStatus::Watching,
                                    Some(prev_status) => prev_status,
                                }
                            };
                            (next_watched, effective_total, next_status)
                        }
                    }
                };

                if existing.is_none() && effective_title.is_empty() {
                    (None, next_episodes, next_status, None)
                } else {
                    let req = UpsertLibraryEntryRequest {
                        id: existing.as_ref().map(|e| e.id.clone()),
                        media_kind: input.media_kind,
                        tmdb_id: Some(input.tmdb_id),
                        external_id: effective_external_id.clone(),
                        title: effective_title.clone(),
                        poster_path: existing
                            .as_ref()
                            .and_then(|e| e.poster_path.clone())
                            .or(input.poster_path.clone()),
                        backdrop_path: existing
                            .as_ref()
                            .and_then(|e| e.backdrop_path.clone())
                            .or(input.backdrop_path.clone()),
                        status: next_status,
                        rating: existing.as_ref().and_then(|e| e.rating),
                        episodes_watched: next_episodes,
                        total_episodes: next_total,
                        runtime_mins: existing
                            .as_ref()
                            .and_then(|e| e.runtime_mins)
                            .or(input.runtime_mins.filter(|&v| v > 0)),
                        genres: existing
                            .as_ref()
                            .map(|e| e.genres.clone())
                            .unwrap_or_default(),
                        next_air_date: existing.as_ref().and_then(|e| e.next_air_date.clone()),
                        notes: existing.as_ref().and_then(|e| e.notes.clone()),
                        source: Some(
                            existing
                                .as_ref()
                                .map(|e| e.source.clone())
                                .unwrap_or_else(|| "playback".to_owned()),
                        ),
                    };
                    let saved = upsert_entry_in_tx(&tx, req, None)?;
                    let rating = saved.rating;
                    let episodes_watched = saved.episodes_watched;
                    let status = saved.status;
                    (Some(saved), episodes_watched, status, rating)
                }
            } else {
                let prev_watched = existing.as_ref().map_or(0, |e| e.episodes_watched);
                let fallback_ep = match input.media_kind {
                    MediaKind::Movie => 1,
                    MediaKind::Tv if has_tv_coordinates => {
                        prev_watched.max(tv_episode.unwrap_or(1).max(1))
                    }
                    MediaKind::Tv => prev_watched,
                };
                let fallback_status = existing.as_ref().map_or(
                    match input.media_kind {
                        MediaKind::Movie => LibraryStatus::Completed,
                        MediaKind::Tv => LibraryStatus::Watching,
                    },
                    |e| e.status,
                );
                let fallback_rating = existing.as_ref().and_then(|e| e.rating);
                (
                    existing.clone(),
                    fallback_ep,
                    fallback_status,
                    fallback_rating,
                )
            };

        let has_explicit_anilist_id = input.anilist_id.is_some();
        let resolved_anilist_id = input.anilist_id.or_else(|| {
            effective_external_id
                .as_deref()
                .and_then(parse_anilist_external_id)
        });
        let resolved_imdb_id = clean_imdb.or_else(|| {
            effective_external_id
                .as_deref()
                .filter(|s| s.to_ascii_lowercase().starts_with("tt"))
                .map(str::to_owned)
        });
        let entry_is_anime = library_entry
            .as_ref()
            .or(existing.as_ref())
            .is_some_and(entry_looks_like_anime);
        let is_anime = input.is_anime || resolved_anilist_id.is_some() || entry_is_anime;

        let mut queued_providers = Vec::new();
        if settings.auto_scrobble_anilist && is_anime && !effective_title.is_empty() {
            let dedup_key = if let Some(al_id) = resolved_anilist_id {
                format!("anime:al:{al_id}")
            } else {
                match (input.media_kind, tv_season) {
                    (MediaKind::Movie, _) => format!("anime:tmdb:{}:s1", input.tmdb_id),
                    (MediaKind::Tv, Some(season)) => {
                        format!("anime:tmdb:{}:s{}", input.tmdb_id, season)
                    }
                    (MediaKind::Tv, None) => {
                        format!("anime:tmdb:{}:unknown", input.tmdb_id)
                    }
                }
            };
            upsert_scrobble_in_tx(
                &tx,
                EnqueueScrobbleRequest {
                    provider: SyncProvider::AniList,
                    dedup_key,
                    sync_kind: ScrobbleSyncKind::Watch,
                    media_kind: input.media_kind,
                    tmdb_id: Some(input.tmdb_id),
                    imdb_id: resolved_imdb_id.clone(),
                    anilist_id: resolved_anilist_id,
                    title: effective_title.clone(),
                    // Only an explicit season-specific AniList ID uses per-season episode progress.
                    // Stored series-root IDs carry cumulative episodes_watched.
                    season: if has_explicit_anilist_id {
                        input.season
                    } else {
                        None
                    },
                    episode: input.episode,
                    episodes_watched: effective_episodes_watched,
                    status: effective_status,
                    rating: effective_rating,
                    watched_at: input.watched_at,
                },
            )?;
            queued_providers.push(SyncProvider::AniList);
        }

        if settings.auto_scrobble_trakt && (input.tmdb_id > 0 || resolved_imdb_id.is_some()) {
            // Trakt cannot record TV watch history without real season/episode coordinates;
            // avoid enqueueing an item that would only be permanently dropped on flush.
            let trakt_dedup_key = match input.media_kind {
                MediaKind::Movie => Some(format!("movie:tmdb:{}", input.tmdb_id)),
                MediaKind::Tv => match (tv_season, tv_episode) {
                    (Some(season), Some(episode)) => {
                        Some(format!("tv:tmdb:{}:s{}e{}", input.tmdb_id, season, episode))
                    }
                    _ => None,
                },
            };
            if let Some(dedup_key) = trakt_dedup_key {
                upsert_scrobble_in_tx(
                    &tx,
                    EnqueueScrobbleRequest {
                        provider: SyncProvider::Trakt,
                        dedup_key,
                        sync_kind: ScrobbleSyncKind::Watch,
                        media_kind: input.media_kind,
                        tmdb_id: Some(input.tmdb_id),
                        imdb_id: resolved_imdb_id,
                        anilist_id: resolved_anilist_id,
                        title: if effective_title.is_empty() {
                            format!("TMDB {}", input.tmdb_id)
                        } else {
                            effective_title
                        },
                        season: input.season,
                        episode: input.episode,
                        episodes_watched: effective_episodes_watched,
                        status: effective_status,
                        rating: effective_rating,
                        watched_at: input.watched_at,
                    },
                )?;
                queued_providers.push(SyncProvider::Trakt);
            }
        }

        tx.commit()?;
        Ok(WatchCompletionOutcome {
            already_completed: false,
            library_entry,
            queued_providers,
        })
    }

    /// Enqueues outbound scrobbles when a user manually updates a Library 2.0 entry's status,
    /// episode progress, or rating.
    pub fn enqueue_library_entry_scrobbles(
        &self,
        prev: Option<&LibraryEntry>,
        updated: &LibraryEntry,
    ) -> Result<Vec<SyncProvider>> {
        let settings = self.get_scrobble_settings()?;
        if !settings.auto_scrobble_anilist && !settings.auto_scrobble_trakt {
            return Ok(Vec::new());
        }

        let status_changed = prev.is_none_or(|p| p.status != updated.status);
        let progress_changed = prev.is_none_or(|p| p.episodes_watched != updated.episodes_watched);
        let rating_changed = prev.is_none_or(|p| p.rating != updated.rating);
        if !status_changed && !progress_changed && !rating_changed {
            return Ok(Vec::new());
        }

        let anilist_id = updated
            .external_id
            .as_deref()
            .and_then(parse_anilist_external_id);
        let imdb_id = updated
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| s.to_ascii_lowercase().starts_with("tt"))
            .map(str::to_owned);
        let now = Utc::now().timestamp();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut queued = Vec::new();

        if settings.auto_scrobble_anilist && entry_looks_like_anime(updated) {
            let rating_cleared = prev.and_then(|p| p.rating).is_some() && updated.rating.is_none();
            let sync_kind =
                if rating_cleared || (!status_changed && !progress_changed && rating_changed) {
                    ScrobbleSyncKind::Rating
                } else {
                    ScrobbleSyncKind::LibraryUpdate
                };
            let dedup_key = if let Some(al_id) = anilist_id {
                format!("anime:al:{al_id}")
            } else if let Some(tmdb) = updated.tmdb_id {
                format!("anime:tmdb:{tmdb}:s1")
            } else {
                format!("anime:entry:{}", updated.id)
            };
            upsert_scrobble_in_tx(
                &tx,
                EnqueueScrobbleRequest {
                    provider: SyncProvider::AniList,
                    dedup_key,
                    sync_kind,
                    media_kind: updated.media_kind,
                    tmdb_id: updated.tmdb_id,
                    imdb_id: imdb_id.clone(),
                    anilist_id,
                    title: updated.title.clone(),
                    season: (updated.media_kind == MediaKind::Tv).then_some(1),
                    episode: (updated.media_kind == MediaKind::Tv && updated.episodes_watched > 0)
                        .then_some(updated.episodes_watched),
                    episodes_watched: updated.episodes_watched,
                    status: updated.status,
                    rating: updated.rating,
                    watched_at: now,
                },
            )?;
            queued.push(SyncProvider::AniList);
        }

        if settings.auto_scrobble_trakt && (updated.tmdb_id.is_some() || imdb_id.is_some()) {
            let movie_newly_completed = updated.media_kind == MediaKind::Movie
                && updated.status == LibraryStatus::Completed
                && prev.is_none_or(|p| p.status != LibraryStatus::Completed);
            let has_rating_update = rating_changed
                && (updated.rating.is_some() || prev.and_then(|p| p.rating).is_some());

            // LibraryEntry only stores cumulative TV progress, with no real season/episode
            // coordinates. Never turn a manual episodes_watched or TV status change into a
            // fabricated or no-op Trakt push; keep movie completion and rating changes flowing.
            if movie_newly_completed || has_rating_update {
                let sync_kind = if movie_newly_completed && has_rating_update {
                    ScrobbleSyncKind::LibraryUpdate
                } else if movie_newly_completed {
                    ScrobbleSyncKind::Watch
                } else {
                    ScrobbleSyncKind::Rating
                };
                let dedup_key = match (updated.media_kind, updated.tmdb_id, imdb_id.as_deref()) {
                    (MediaKind::Movie, Some(tmdb), _) => format!("movie:tmdb:{tmdb}"),
                    (MediaKind::Movie, None, Some(imdb)) => {
                        format!("movie:imdb:{}", imdb.to_ascii_lowercase())
                    }
                    (MediaKind::Tv, Some(tmdb), _) => format!("tv:tmdb:{tmdb}:rating"),
                    (MediaKind::Tv, None, Some(imdb)) => {
                        format!("tv:imdb:{}:rating", imdb.to_ascii_lowercase())
                    }
                    _ => format!("trakt:entry:{}", updated.id),
                };
                upsert_scrobble_in_tx(
                    &tx,
                    EnqueueScrobbleRequest {
                        provider: SyncProvider::Trakt,
                        dedup_key,
                        sync_kind,
                        media_kind: updated.media_kind,
                        tmdb_id: updated.tmdb_id,
                        imdb_id,
                        anilist_id,
                        title: updated.title.clone(),
                        season: None,
                        episode: None,
                        episodes_watched: updated.episodes_watched,
                        status: updated.status,
                        rating: updated.rating,
                        watched_at: now,
                    },
                )?;
                queued.push(SyncProvider::Trakt);
            }
        }

        tx.commit()?;
        Ok(queued)
    }

    /// Exports a consistent snapshot of all entries, collections, and non-secret sync metadata.
    pub fn export_snapshot(&self) -> Result<LibraryBackupSnapshot> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Deferred)?;

        let mut entries = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                        status, rating, episodes_watched, total_episodes, runtime_mins,
                        genres_json, next_air_date, notes, source, created_at, updated_at
                 FROM library_entries
                 ORDER BY updated_at DESC, title ASC",
            )?;
            for row in stmt.query_map([], row_to_entry)? {
                entries.push(row?);
            }
        }

        let collections = list_collections_with_conn(&tx)?;

        let mut sync_states = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT provider, last_synced_at, last_summary
                 FROM sync_metadata
                 ORDER BY provider ASC",
            )?;
            for row in stmt.query_map([], |r| {
                let provider_raw: String = r.get(0)?;
                let provider = parse_sync_provider_strict(&provider_raw).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        format!("invalid sync provider '{provider_raw}'").into(),
                    )
                })?;
                Ok(SyncMetadataRecord {
                    provider,
                    last_synced_at: r.get(1)?,
                    last_summary: r.get(2)?,
                })
            })? {
                sync_states.push(row?);
            }
        }

        let scrobble_settings = read_scrobble_settings_with_conn(&tx)?;

        tx.commit()?;
        Ok(LibraryBackupSnapshot {
            entries,
            collections,
            sync_states,
            scrobble_settings: Some(scrobble_settings),
        })
    }

    /// Atomically validates and restores a [`LibraryBackupSnapshot`] in merge or replace mode.
    pub fn restore_snapshot(
        &self,
        snapshot: &LibraryBackupSnapshot,
        replace_existing: bool,
    ) -> Result<LibraryRestoreStats> {
        let normalized = canonicalize_restore_snapshot(snapshot)?;
        validate_snapshot_structure(&normalized)?;

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Pre-validate every collection's entry references before modifying any table.
        let snapshot_entry_ids: HashSet<&str> =
            normalized.entries.iter().map(|e| e.id.trim()).collect();
        for col in &normalized.collections {
            for eid in &col.entry_ids {
                let clean_eid = eid.trim();
                if clean_eid.is_empty() {
                    return Err(LibraryError::InvalidInput(format!(
                        "collection '{}' contains an empty entry_id",
                        col.id
                    )));
                }
                if !snapshot_entry_ids.contains(clean_eid)
                    && (replace_existing || !entry_exists_in_tx(&tx, clean_eid)?)
                {
                    return Err(LibraryError::InvalidInput(format!(
                        "collection '{}' references unknown library entry '{}'",
                        col.id, clean_eid
                    )));
                }
            }
        }

        // In merge mode a canonicalized backup entry may collide with an existing canonical row.
        // Same-kind collisions are a normal merge update; cross-kind collisions must not silently
        // flip the existing row's media_kind.
        if !replace_existing {
            for entry in &normalized.entries {
                let id = entry.id.trim();
                let existing_kind: Option<String> = tx
                    .query_row(
                        "SELECT media_kind FROM library_entries WHERE id = ?1",
                        params![id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if existing_kind
                    .as_deref()
                    .is_some_and(|kind| kind != media_kind_to_str(entry.media_kind))
                {
                    return Err(LibraryError::InvalidInput(format!(
                        "snapshot entry '{id}' collides with an existing entry of a different media kind"
                    )));
                }
            }
        }

        if replace_existing {
            tx.execute_batch(
                "DELETE FROM collection_items;
                 DELETE FROM custom_collections;
                 DELETE FROM library_entries;
                 DELETE FROM sync_metadata;
                 DELETE FROM scrobble_completions;
                 DELETE FROM scrobble_queue;
                 DELETE FROM scrobble_provider_state;",
            )?;
        }

        let mut entries_restored = 0usize;
        for entry in &normalized.entries {
            let id = entry.id.trim();
            let title = entry.title.trim();
            let tmdb_i64 = entry
                .tmdb_id
                .map(|v| {
                    i64::try_from(v).map_err(|_| {
                        LibraryError::InvalidInput("tmdb_id exceeds i64 range".to_owned())
                    })
                })
                .transpose()?;
            let genres: Vec<String> = entry
                .genres
                .iter()
                .map(|g| g.trim().to_owned())
                .filter(|g| !g.is_empty())
                .collect();
            let genres_json = serde_json::to_string(&genres)?;
            let external_id = entry
                .external_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let next_air_date = entry
                .next_air_date
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let notes = entry
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let source = {
                let s = entry.source.trim();
                if s.is_empty() {
                    "manual"
                } else {
                    s
                }
            };

            tx.execute(
                "INSERT INTO library_entries (
                    id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                    status, rating, episodes_watched, total_episodes, runtime_mins,
                    genres_json, next_air_date, notes, source, created_at, updated_at
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                    ?8, ?9, ?10, ?11, ?12,
                    ?13, ?14, ?15, ?16, ?17, ?18
                )
                ON CONFLICT(id) DO UPDATE SET
                    media_kind = excluded.media_kind,
                    tmdb_id = excluded.tmdb_id,
                    external_id = excluded.external_id,
                    title = excluded.title,
                    poster_path = excluded.poster_path,
                    backdrop_path = excluded.backdrop_path,
                    status = excluded.status,
                    rating = excluded.rating,
                    episodes_watched = excluded.episodes_watched,
                    total_episodes = excluded.total_episodes,
                    runtime_mins = excluded.runtime_mins,
                    genres_json = excluded.genres_json,
                    next_air_date = excluded.next_air_date,
                    notes = excluded.notes,
                    source = excluded.source,
                    updated_at = excluded.updated_at",
                params![
                    id,
                    media_kind_to_str(entry.media_kind),
                    tmdb_i64,
                    external_id,
                    title,
                    entry.poster_path,
                    entry.backdrop_path,
                    entry.status.as_str(),
                    entry.rating.map(i64::from),
                    i64::from(entry.episodes_watched),
                    entry.total_episodes.map(i64::from),
                    entry.runtime_mins.map(i64::from),
                    genres_json,
                    next_air_date,
                    notes,
                    source,
                    entry.created_at,
                    entry.updated_at,
                ],
            )?;
            entries_restored += 1;
        }

        let mut collections_restored = 0usize;
        for col in &normalized.collections {
            let col_id = col.id.trim();
            let col_name = col.name.trim();
            let clean_desc = col
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            tx.execute(
                "INSERT INTO custom_collections (id, name, description, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   description = excluded.description,
                   updated_at = excluded.updated_at",
                params![col_id, col_name, clean_desc, col.created_at, col.updated_at],
            )?;
            for (idx, eid) in col.entry_ids.iter().enumerate() {
                let clean_eid = eid.trim();
                let added_at = col.created_at.saturating_add(idx as i64);
                tx.execute(
                    "INSERT OR IGNORE INTO collection_items (collection_id, entry_id, added_at)
                     VALUES (?1, ?2, ?3)",
                    params![col_id, clean_eid, added_at],
                )?;
            }
            collections_restored += 1;
        }

        for sync_meta in &snapshot.sync_states {
            tx.execute(
                "INSERT INTO sync_metadata (provider, last_synced_at, last_summary)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(provider) DO UPDATE SET
                   last_synced_at = excluded.last_synced_at,
                   last_summary = excluded.last_summary",
                params![
                    sync_meta.provider.as_str(),
                    sync_meta.last_synced_at,
                    sync_meta.last_summary
                ],
            )?;
        }

        if let Some(scrobble_settings) = snapshot.scrobble_settings {
            write_scrobble_settings_with_conn(&tx, scrobble_settings.normalized())?;
        } else if replace_existing {
            write_scrobble_settings_with_conn(&tx, ScrobbleSettings::default())?;
        }

        tx.commit()?;
        Ok(LibraryRestoreStats {
            entries_restored,
            collections_restored,
        })
    }
}

fn list_collections_with_conn(conn: &Connection) -> Result<Vec<CustomCollection>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.name, c.description, c.created_at, c.updated_at, ci.entry_id
         FROM custom_collections c
         LEFT JOIN collection_items ci ON ci.collection_id = c.id
         ORDER BY c.updated_at DESC, c.name ASC, ci.added_at ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;

    let mut collections: Vec<CustomCollection> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let (id, name, description, created_at, updated_at, entry_id) = row?;
        let idx = if let Some(&existing_idx) = index_by_id.get(&id) {
            existing_idx
        } else {
            let new_idx = collections.len();
            index_by_id.insert(id.clone(), new_idx);
            collections.push(CustomCollection {
                id,
                name,
                description,
                entry_ids: Vec::new(),
                created_at,
                updated_at,
            });
            new_idx
        };
        if let Some(eid) = entry_id {
            collections[idx].entry_ids.push(eid);
        }
    }
    Ok(collections)
}

/// Maps legacy v4/v5 entry IDs in a backup snapshot to their canonical forms before validation
/// and insert, mirroring the schema migrations applied to an existing library database.
fn canonicalize_restore_snapshot(
    snapshot: &LibraryBackupSnapshot,
) -> Result<LibraryBackupSnapshot> {
    let mut id_map: HashMap<String, String> = HashMap::with_capacity(snapshot.entries.len());
    let mut entries = Vec::with_capacity(snapshot.entries.len());
    for entry in &snapshot.entries {
        let legacy_id = entry.id.trim();
        let kind = media_kind_to_str(entry.media_kind);
        let canonical_id = canonicalize_restore_entry_id(
            legacy_id,
            kind,
            entry.external_id.as_deref(),
            &entry.title,
        );
        if canonical_id != legacy_id {
            id_map.insert(legacy_id.to_owned(), canonical_id.clone());
        }
        let mut canonical_entry = entry.clone();
        canonical_entry.id = canonical_id;
        entries.push(canonical_entry);
    }

    let mut collections = Vec::with_capacity(snapshot.collections.len());
    for col in &snapshot.collections {
        let mut canonical_col = col.clone();
        let mut seen: HashSet<String> = HashSet::with_capacity(col.entry_ids.len());
        canonical_col.entry_ids = col
            .entry_ids
            .iter()
            .filter_map(|eid| {
                let clean = eid.trim();
                let mapped = id_map
                    .get(clean)
                    .cloned()
                    .unwrap_or_else(|| clean.to_owned());
                if seen.insert(mapped.clone()) {
                    Some(mapped)
                } else {
                    None
                }
            })
            .collect();
        collections.push(canonical_col);
    }

    Ok(LibraryBackupSnapshot {
        entries,
        collections,
        sync_states: snapshot.sync_states.clone(),
        scrobble_settings: snapshot.scrobble_settings,
    })
}

fn canonicalize_restore_entry_id(
    id: &str,
    kind: &str,
    external_id: Option<&str>,
    title: &str,
) -> String {
    // Schema v4 migration: add the media kind to legacy kindless ext:/custom: IDs.
    let after_v4 = if let Some(suffix) = id.strip_prefix("custom:") {
        if suffix.starts_with("movie:") || suffix.starts_with("tv:") {
            id.to_owned()
        } else {
            format!("custom:{kind}:{suffix}")
        }
    } else if let Some(suffix) = id.strip_prefix("ext:") {
        let ext = external_id.map(str::trim).unwrap_or("");
        if !ext.is_empty() && suffix.eq_ignore_ascii_case(ext) {
            format!("ext:{kind}:{}", suffix.to_ascii_lowercase())
        } else {
            id.to_owned()
        }
    } else {
        id.to_owned()
    };

    // Schema v5 migration: replace legacy manual slug IDs with the hashed canonical form.
    if after_v4 == legacy_manual_canonical_id(kind, title) {
        let hashed = manual_canonical_id(kind, title);
        if hashed != after_v4 {
            return hashed;
        }
    }
    after_v4
}

fn validate_snapshot_structure(snapshot: &LibraryBackupSnapshot) -> Result<()> {
    if snapshot.entries.len() > MAX_SNAPSHOT_ENTRIES {
        return Err(LibraryError::InvalidInput(format!(
            "snapshot exceeds maximum allowed entries ({MAX_SNAPSHOT_ENTRIES})"
        )));
    }
    if snapshot.collections.len() > MAX_SNAPSHOT_COLLECTIONS {
        return Err(LibraryError::InvalidInput(format!(
            "snapshot exceeds maximum allowed collections ({MAX_SNAPSHOT_COLLECTIONS})"
        )));
    }

    let mut seen_entry_ids = HashSet::with_capacity(snapshot.entries.len());
    for entry in &snapshot.entries {
        let id = entry.id.trim();
        if id.is_empty() {
            return Err(LibraryError::InvalidInput(
                "snapshot contains a library entry with empty id".to_owned(),
            ));
        }
        if !seen_entry_ids.insert(id) {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot contains duplicate library entry id '{id}'"
            )));
        }
        if entry.title.trim().is_empty() {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot entry '{id}' has empty title"
            )));
        }
        if let Some(tmdb) = entry.tmdb_id {
            i64::try_from(tmdb).map_err(|_| {
                LibraryError::InvalidInput(format!("snapshot entry '{id}' tmdb_id exceeds i64"))
            })?;
        }
        if let Some(r) = entry.rating {
            if !(1..=10).contains(&r) {
                return Err(LibraryError::InvalidInput(format!(
                    "snapshot entry '{id}' has invalid rating {r} (expected 1..=10)"
                )));
            }
        }
    }

    let mut seen_col_ids = HashSet::with_capacity(snapshot.collections.len());
    for col in &snapshot.collections {
        let id = col.id.trim();
        if id.is_empty() {
            return Err(LibraryError::InvalidInput(
                "snapshot contains a collection with empty id".to_owned(),
            ));
        }
        if !seen_col_ids.insert(id) {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot contains duplicate collection id '{id}'"
            )));
        }
        if col.name.trim().is_empty() {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot collection '{id}' has empty name"
            )));
        }
    }

    let mut seen_providers = HashSet::with_capacity(snapshot.sync_states.len());
    for sync_meta in &snapshot.sync_states {
        if !seen_providers.insert(sync_meta.provider) {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot contains duplicate sync state for '{}'",
                sync_meta.provider.as_str()
            )));
        }
    }

    if let Some(scrobble) = snapshot.scrobble_settings {
        if !(MIN_COMPLETION_THRESHOLD_PCT..=MAX_COMPLETION_THRESHOLD_PCT)
            .contains(&scrobble.completion_threshold_pct)
        {
            return Err(LibraryError::InvalidInput(format!(
                "snapshot scrobble completion_threshold_pct {} out of range {}..={}",
                scrobble.completion_threshold_pct,
                MIN_COMPLETION_THRESHOLD_PCT,
                MAX_COMPLETION_THRESHOLD_PCT
            )));
        }
    }

    Ok(())
}

fn parse_sync_provider_strict(raw: &str) -> Option<SyncProvider> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "anilist" => Some(SyncProvider::AniList),
        "trakt" => Some(SyncProvider::Trakt),
        _ => None,
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;

    let v1_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V1],
        |row| row.get(0),
    )?;
    if !v1_applied {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS library_entries (
                id TEXT PRIMARY KEY,
                media_kind TEXT NOT NULL CHECK (media_kind IN ('movie', 'tv')),
                tmdb_id INTEGER,
                external_id TEXT,
                title TEXT NOT NULL,
                poster_path TEXT,
                backdrop_path TEXT,
                status TEXT NOT NULL CHECK (status IN ('watching', 'plan_to_watch', 'completed', 'on_hold', 'dropped')),
                rating INTEGER CHECK (rating IS NULL OR (rating BETWEEN 1 AND 10)),
                episodes_watched INTEGER NOT NULL DEFAULT 0 CHECK (episodes_watched >= 0),
                total_episodes INTEGER,
                runtime_mins INTEGER,
                genres_json TEXT NOT NULL DEFAULT '[]',
                next_air_date TEXT,
                notes TEXT,
                source TEXT NOT NULL DEFAULT 'manual',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS custom_collections (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS collection_items (
                collection_id TEXT NOT NULL,
                entry_id TEXT NOT NULL,
                added_at INTEGER NOT NULL,
                PRIMARY KEY (collection_id, entry_id),
                FOREIGN KEY (collection_id) REFERENCES custom_collections(id) ON DELETE CASCADE,
                FOREIGN KEY (entry_id) REFERENCES library_entries(id) ON DELETE CASCADE
            );
            CREATE TABLE IF NOT EXISTS sync_metadata (
                provider TEXT PRIMARY KEY,
                last_synced_at INTEGER NOT NULL,
                last_summary TEXT NOT NULL
            );",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V1, Utc::now().timestamp()],
        )?;
    }

    let v2_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V2],
        |row| row.get(0),
    )?;
    if !v2_applied {
        tx.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_library_entries_status_updated
                ON library_entries (status, updated_at DESC, title ASC);
             CREATE INDEX IF NOT EXISTS idx_library_entries_tmdb
                ON library_entries (media_kind, tmdb_id)
                WHERE tmdb_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_library_entries_external
                ON library_entries (media_kind, LOWER(external_id))
                WHERE external_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_collection_items_entry_id
                ON collection_items (entry_id);
             PRAGMA user_version = 2;",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V2, Utc::now().timestamp()],
        )?;
    }

    let v3_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V3],
        |row| row.get(0),
    )?;
    if !v3_applied {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS scrobble_settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                completion_threshold_pct INTEGER NOT NULL DEFAULT 85
                    CHECK (completion_threshold_pct BETWEEN 50 AND 99),
                auto_update_library INTEGER NOT NULL DEFAULT 1 CHECK (auto_update_library IN (0, 1)),
                auto_scrobble_anilist INTEGER NOT NULL DEFAULT 0 CHECK (auto_scrobble_anilist IN (0, 1)),
                auto_scrobble_trakt INTEGER NOT NULL DEFAULT 0 CHECK (auto_scrobble_trakt IN (0, 1))
            );
            INSERT OR IGNORE INTO scrobble_settings (
                id, completion_threshold_pct, auto_update_library, auto_scrobble_anilist, auto_scrobble_trakt
            ) VALUES (1, 85, 1, 0, 0);

            CREATE TABLE IF NOT EXISTS scrobble_queue (
                id TEXT PRIMARY KEY,
                provider TEXT NOT NULL CHECK (provider IN ('anilist', 'trakt')),
                dedup_key TEXT NOT NULL,
                sync_kind TEXT NOT NULL DEFAULT 'watch'
                    CHECK (sync_kind IN ('watch', 'rating', 'library_update')),
                media_kind TEXT NOT NULL CHECK (media_kind IN ('movie', 'tv')),
                tmdb_id INTEGER,
                imdb_id TEXT,
                anilist_id INTEGER,
                title TEXT NOT NULL,
                season INTEGER,
                episode INTEGER,
                episodes_watched INTEGER NOT NULL DEFAULT 0 CHECK (episodes_watched >= 0),
                status TEXT NOT NULL
                    CHECK (status IN ('watching', 'plan_to_watch', 'completed', 'on_hold', 'dropped')),
                rating INTEGER CHECK (rating IS NULL OR (rating BETWEEN 1 AND 10)),
                watched_at INTEGER NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
                last_error TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                UNIQUE (provider, dedup_key)
            );
            CREATE INDEX IF NOT EXISTS idx_scrobble_queue_provider_created
                ON scrobble_queue (provider, created_at ASC);

            CREATE TABLE IF NOT EXISTS scrobble_completions (
                completion_key TEXT PRIMARY KEY,
                completed_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS scrobble_provider_state (
                provider TEXT PRIMARY KEY CHECK (provider IN ('anilist', 'trakt')),
                last_scrobble_at INTEGER,
                last_scrobble_error TEXT
            );
            PRAGMA user_version = 3;",
        )?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V3, Utc::now().timestamp()],
        )?;
    }

    let v4_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V4],
        |row| row.get(0),
    )?;
    if !v4_applied {
        migrate_canonical_ids(&tx)?;
        tx.execute_batch("PRAGMA user_version = 4;")?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V4, Utc::now().timestamp()],
        )?;
    }

    let v5_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V5],
        |row| row.get(0),
    )?;
    if !v5_applied {
        migrate_manual_canonical_hashes(&tx)?;
        tx.execute_batch("PRAGMA user_version = 5;")?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V5, Utc::now().timestamp()],
        )?;
    }

    tx.commit()?;
    Ok(())
}

fn migrate_manual_canonical_hashes(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    let rows: Vec<(String, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, media_kind, title FROM library_entries WHERE id LIKE 'custom:%'",
        )?;
        let mapped = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (old_id, media_kind, title) in rows {
        let new_id = manual_canonical_id(&media_kind, &title);
        if old_id != legacy_manual_canonical_id(&media_kind, &title)
            || new_id == old_id
            || entry_exists_in_tx(tx, &new_id)?
        {
            continue;
        }
        tx.execute(
            "UPDATE library_entries SET id = ?1 WHERE id = ?2",
            params![&new_id, &old_id],
        )?;
        tx.execute(
            "UPDATE collection_items SET entry_id = ?1 WHERE entry_id = ?2",
            params![&new_id, &old_id],
        )?;
    }
    Ok(())
}

fn migrate_canonical_ids(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch("PRAGMA defer_foreign_keys = ON;")?;
    let rows: Vec<(String, String, Option<String>)> = {
        let mut stmt = tx.prepare("SELECT id, media_kind, external_id FROM library_entries")?;
        let mapped = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (old_id, media_kind, external_id) in rows {
        let kind = media_kind.as_str();
        let new_id = if let Some(suffix) = old_id.strip_prefix("custom:") {
            if suffix.starts_with("movie:") || suffix.starts_with("tv:") {
                None
            } else {
                Some(format!("custom:{kind}:{suffix}"))
            }
        } else if let Some(suffix) = old_id.strip_prefix("ext:") {
            let ext = external_id.as_deref().map(str::trim).unwrap_or("");
            if !ext.is_empty() && suffix.eq_ignore_ascii_case(ext) {
                Some(format!("ext:{kind}:{}", suffix.to_ascii_lowercase()))
            } else {
                None
            }
        } else {
            None
        };
        let Some(new_id) = new_id else {
            continue;
        };
        if new_id == old_id || entry_exists_in_tx(tx, &new_id)? {
            continue;
        }
        tx.execute(
            "UPDATE library_entries SET id = ?1 WHERE id = ?2",
            params![&new_id, &old_id],
        )?;
        tx.execute(
            "UPDATE collection_items SET entry_id = ?1 WHERE entry_id = ?2",
            params![&new_id, &old_id],
        )?;
    }
    Ok(())
}

fn entry_exists_in_tx(tx: &Transaction<'_>, id: &str) -> Result<bool> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM library_entries WHERE id = ?1)",
        params![id],
        |r| r.get(0),
    )?;
    Ok(exists)
}

fn resolve_target_id_in_tx(
    tx: &Transaction<'_>,
    req: &UpsertLibraryEntryRequest,
) -> Result<String> {
    let canonical = req.canonical_id();
    if entry_exists_in_tx(tx, &canonical)?
        || req
            .id
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
    {
        return Ok(canonical);
    }

    let kind_str = media_kind_to_str(req.media_kind);
    if let Some(tmdb) = req.tmdb_id {
        let tmdb_i64 = i64::try_from(tmdb)
            .map_err(|_| LibraryError::InvalidInput("tmdb_id exceeds i64 range".to_owned()))?;
        if let Some(existing_id) = tx
            .query_row(
                "SELECT id FROM library_entries WHERE media_kind = ?1 AND tmdb_id = ?2 LIMIT 1",
                params![kind_str, tmdb_i64],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(existing_id);
        }
    }

    if let Some(ext) = req
        .external_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(existing_id) = tx
            .query_row(
                "SELECT id FROM library_entries
                 WHERE media_kind = ?1 AND LOWER(external_id) = LOWER(?2)
                 LIMIT 1",
                params![kind_str, ext],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return Ok(existing_id);
        }
    }

    Ok(canonical)
}

fn promote_entry_id_if_needed(tx: &Transaction<'_>, old_id: &str, new_id: &str) -> Result<String> {
    if old_id == new_id || entry_exists_in_tx(tx, new_id)? {
        return Ok(old_id.to_owned());
    }
    tx.execute(
        "INSERT INTO library_entries (
            id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
            status, rating, episodes_watched, total_episodes, runtime_mins,
            genres_json, next_air_date, notes, source, created_at, updated_at
        )
        SELECT
            ?1, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
            status, rating, episodes_watched, total_episodes, runtime_mins,
            genres_json, next_air_date, notes, source, created_at, updated_at
        FROM library_entries WHERE id = ?2",
        params![new_id, old_id],
    )?;
    tx.execute(
        "UPDATE OR IGNORE collection_items SET entry_id = ?1 WHERE entry_id = ?2",
        params![new_id, old_id],
    )?;
    tx.execute("DELETE FROM library_entries WHERE id = ?1", params![old_id])?;
    Ok(new_id.to_owned())
}

fn upsert_entry_in_tx(
    tx: &Transaction<'_>,
    req: UpsertLibraryEntryRequest,
    merge_policy: Option<ImportMergePolicy>,
) -> Result<LibraryEntry> {
    let title = req.title.trim().to_owned();
    if title.is_empty() {
        return Err(LibraryError::InvalidInput(
            "library entry title cannot be empty".to_owned(),
        ));
    }

    let tmdb_i64 = req
        .tmdb_id
        .map(|v| {
            i64::try_from(v)
                .map_err(|_| LibraryError::InvalidInput("tmdb_id exceeds i64 range".to_owned()))
        })
        .transpose()?;

    let mut id = resolve_target_id_in_tx(tx, &req)?;
    let canonical = req.canonical_id();
    if req.id.is_none() && req.tmdb_id.is_some() && id != canonical {
        id = promote_entry_id_if_needed(tx, &id, &canonical)?;
    }

    let existing = get_entry_with_conn(tx, &id)?;
    if let Some(prev) = existing.as_ref() {
        if prev.media_kind != req.media_kind {
            return Err(LibraryError::InvalidInput(
                "cannot change media_kind of an existing library entry".to_owned(),
            ));
        }
    }
    let now = Utc::now().timestamp();
    let created_at = existing.as_ref().map(|e| e.created_at).unwrap_or(now);

    let mut status = req.status;
    let mut rating = req.rating.map(|r| r.clamp(1, 10));
    let mut episodes_watched = req.episodes_watched;
    let mut genres: Vec<String> = req
        .genres
        .into_iter()
        .map(|g| g.trim().to_owned())
        .filter(|g| !g.is_empty())
        .collect();
    let mut next_air_date = req
        .next_air_date
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty());
    let mut notes = req
        .notes
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty());
    let mut source = req
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("manual")
        .to_owned();

    if let (Some(policy), Some(prev)) = (merge_policy, existing.as_ref()) {
        match policy {
            ImportMergePolicy::PreserveExistingProgress => {
                status = prev.status;
                episodes_watched = prev.episodes_watched.max(episodes_watched);
                if prev.rating.is_some() {
                    rating = prev.rating;
                }
                if !prev.genres.is_empty() {
                    genres = prev.genres.clone();
                }
                if next_air_date.is_none() {
                    next_air_date = prev.next_air_date.clone();
                }
                if notes.is_none() {
                    notes = prev.notes.clone();
                }
                if prev.source == "manual" {
                    source = prev.source.clone();
                }
            }
            ImportMergePolicy::SyncFromTracker => {
                if episodes_watched == 0 && prev.episodes_watched > 0 {
                    episodes_watched = prev.episodes_watched;
                    if prev.status == LibraryStatus::Completed && status != LibraryStatus::Completed
                    {
                        status = prev.status;
                    }
                }
                if rating.is_none() {
                    rating = prev.rating;
                }
                if genres.is_empty() {
                    genres = prev.genres.clone();
                }
                if next_air_date.is_none() {
                    next_air_date = prev.next_air_date.clone();
                }
                if notes.is_none() {
                    notes = prev.notes.clone();
                }
            }
        }
    }

    let genres_json = serde_json::to_string(&genres)?;
    let external_id = req
        .external_id
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty());

    tx.execute(
        "INSERT INTO library_entries (
            id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
            status, rating, episodes_watched, total_episodes, runtime_mins,
            genres_json, next_air_date, notes, source, created_at, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18
        )
        ON CONFLICT(id) DO UPDATE SET
            media_kind = excluded.media_kind,
            tmdb_id = COALESCE(excluded.tmdb_id, library_entries.tmdb_id),
            external_id = COALESCE(excluded.external_id, library_entries.external_id),
            title = excluded.title,
            poster_path = COALESCE(excluded.poster_path, library_entries.poster_path),
            backdrop_path = COALESCE(excluded.backdrop_path, library_entries.backdrop_path),
            status = excluded.status,
            rating = excluded.rating,
            episodes_watched = excluded.episodes_watched,
            total_episodes = COALESCE(excluded.total_episodes, library_entries.total_episodes),
            runtime_mins = COALESCE(excluded.runtime_mins, library_entries.runtime_mins),
            genres_json = excluded.genres_json,
            next_air_date = excluded.next_air_date,
            notes = excluded.notes,
            source = excluded.source,
            updated_at = excluded.updated_at",
        params![
            &id,
            media_kind_to_str(req.media_kind),
            tmdb_i64,
            external_id,
            title,
            req.poster_path,
            req.backdrop_path,
            status.as_str(),
            rating.map(i64::from),
            i64::from(episodes_watched),
            req.total_episodes.map(i64::from),
            req.runtime_mins.map(i64::from),
            genres_json,
            next_air_date,
            notes,
            source,
            created_at,
            now,
        ],
    )?;

    get_entry_with_conn(tx, &id)?.ok_or_else(|| LibraryError::NotFound(id))
}

fn get_entry_with_conn(conn: &Connection, id: &str) -> Result<Option<LibraryEntry>> {
    conn.query_row(
        "SELECT id, media_kind, tmdb_id, external_id, title, poster_path, backdrop_path,
                status, rating, episodes_watched, total_episodes, runtime_mins,
                genres_json, next_air_date, notes, source, created_at, updated_at
         FROM library_entries WHERE id = ?1",
        params![id],
        row_to_entry,
    )
    .optional()
    .map_err(LibraryError::from)
}

fn row_to_entry(row: &Row<'_>) -> rusqlite::Result<LibraryEntry> {
    let media_kind_raw: String = row.get(1)?;
    let media_kind = str_to_media_kind_strict(&media_kind_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("invalid media_kind '{media_kind_raw}'").into(),
        )
    })?;

    let tmdb_id_raw: Option<i64> = row.get(2)?;
    let tmdb_id = match tmdb_id_raw {
        Some(v) => Some(u64::try_from(v).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?),
        None => None,
    };

    let status_raw: String = row.get(7)?;
    let status = LibraryStatus::from_str_strict(&status_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            7,
            rusqlite::types::Type::Text,
            format!("invalid library status '{status_raw}'").into(),
        )
    })?;

    let rating_raw: Option<i64> = row.get(8)?;
    let rating = match rating_raw {
        Some(v) => {
            let parsed = u8::try_from(v).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Integer,
                    Box::new(e),
                )
            })?;
            if !(1..=10).contains(&parsed) {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Integer,
                    format!("rating {parsed} out of range 1..=10").into(),
                ));
            }
            Some(parsed)
        }
        None => None,
    };

    let episodes_watched_raw: i64 = row.get(9)?;
    let episodes_watched = u32::try_from(episodes_watched_raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(9, rusqlite::types::Type::Integer, Box::new(e))
    })?;

    let total_episodes_raw: Option<i64> = row.get(10)?;
    let total_episodes = match total_episodes_raw {
        Some(v) => Some(u32::try_from(v).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?),
        None => None,
    };

    let runtime_mins_raw: Option<i64> = row.get(11)?;
    let runtime_mins = match runtime_mins_raw {
        Some(v) => Some(u32::try_from(v).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                11,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?),
        None => None,
    };

    let genres_json: String = row.get(12)?;
    let genres: Vec<String> = serde_json::from_str(&genres_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(12, rusqlite::types::Type::Text, Box::new(e))
    })?;

    Ok(LibraryEntry {
        id: row.get(0)?,
        media_kind,
        tmdb_id,
        external_id: row.get(3)?,
        title: row.get(4)?,
        poster_path: row.get(5)?,
        backdrop_path: row.get(6)?,
        status,
        rating,
        episodes_watched,
        total_episodes,
        runtime_mins,
        genres,
        next_air_date: row.get(13)?,
        notes: row.get(14)?,
        source: row.get(15)?,
        created_at: row.get(16)?,
        updated_at: row.get(17)?,
    })
}

fn media_kind_to_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "movie",
        MediaKind::Tv => "tv",
    }
}

fn str_to_media_kind_strict(raw: &str) -> Option<MediaKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(MediaKind::Movie),
        "tv" => Some(MediaKind::Tv),
        _ => None,
    }
}

fn read_scrobble_settings_with_conn(conn: &Connection) -> Result<ScrobbleSettings> {
    let row = conn
        .query_row(
            "SELECT completion_threshold_pct, auto_update_library, auto_scrobble_anilist, auto_scrobble_trakt
             FROM scrobble_settings
             WHERE id = 1",
            [],
            |r| {
                let threshold_raw: i64 = r.get(0)?;
                let auto_update: i64 = r.get(1)?;
                let auto_anilist: i64 = r.get(2)?;
                let auto_trakt: i64 = r.get(3)?;
                let threshold = u8::try_from(threshold_raw).unwrap_or(85);
                Ok(ScrobbleSettings {
                    completion_threshold_pct: threshold,
                    auto_update_library: auto_update != 0,
                    auto_scrobble_anilist: auto_anilist != 0,
                    auto_scrobble_trakt: auto_trakt != 0,
                }
                .normalized())
            },
        )
        .optional()?;
    Ok(row.unwrap_or_default())
}

fn write_scrobble_settings_with_conn(conn: &Connection, settings: ScrobbleSettings) -> Result<()> {
    let norm = settings.normalized();
    conn.execute(
        "INSERT INTO scrobble_settings (
            id, completion_threshold_pct, auto_update_library, auto_scrobble_anilist, auto_scrobble_trakt
         ) VALUES (1, ?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET
            completion_threshold_pct = excluded.completion_threshold_pct,
            auto_update_library = excluded.auto_update_library,
            auto_scrobble_anilist = excluded.auto_scrobble_anilist,
            auto_scrobble_trakt = excluded.auto_scrobble_trakt",
        params![
            i64::from(norm.completion_threshold_pct),
            i64::from(norm.auto_update_library),
            i64::from(norm.auto_scrobble_anilist),
            i64::from(norm.auto_scrobble_trakt),
        ],
    )?;
    Ok(())
}

fn find_matching_entry_in_tx(
    tx: &Transaction<'_>,
    media_kind: MediaKind,
    tmdb_id: u64,
    imdb_id: Option<&str>,
    anilist_ext_id: Option<&str>,
) -> Result<Option<LibraryEntry>> {
    let kind_str = media_kind_to_str(media_kind);
    let canonical = format!("tmdb:{kind_str}:{tmdb_id}");
    if let Some(found) = get_entry_with_conn(tx, &canonical)? {
        return Ok(Some(found));
    }

    let tmdb_i64 = i64::try_from(tmdb_id)
        .map_err(|_| LibraryError::InvalidInput("tmdb_id exceeds i64 range".to_owned()))?;
    if let Some(existing_id) = tx
        .query_row(
            "SELECT id FROM library_entries WHERE media_kind = ?1 AND tmdb_id = ?2 LIMIT 1",
            params![kind_str, tmdb_i64],
            |r| r.get::<_, String>(0),
        )
        .optional()?
    {
        return get_entry_with_conn(tx, &existing_id);
    }

    for ext in [imdb_id, anilist_ext_id].into_iter().flatten() {
        let clean = ext.trim();
        if clean.is_empty() {
            continue;
        }
        if let Some(existing_id) = tx
            .query_row(
                "SELECT id FROM library_entries
                 WHERE media_kind = ?1 AND LOWER(external_id) = LOWER(?2)
                 LIMIT 1",
                params![kind_str, clean],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return get_entry_with_conn(tx, &existing_id);
        }
    }

    Ok(None)
}

fn parse_anilist_external_id(raw: &str) -> Option<u64> {
    raw.trim()
        .strip_prefix("anilist:")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&id| id > 0)
}

fn entry_looks_like_anime(entry: &LibraryEntry) -> bool {
    if entry.source.eq_ignore_ascii_case("anilist")
        || entry.source.eq_ignore_ascii_case("mal")
        || entry
            .external_id
            .as_deref()
            .is_some_and(|e| parse_anilist_external_id(e).is_some())
    {
        return true;
    }
    entry
        .genres
        .iter()
        .any(|g| g.eq_ignore_ascii_case("animation") || g.eq_ignore_ascii_case("anime"))
}

fn upsert_scrobble_in_tx(
    tx: &Transaction<'_>,
    req: EnqueueScrobbleRequest,
) -> Result<ScrobbleQueueItem> {
    let dedup_key = req.dedup_key.trim();
    if dedup_key.is_empty() {
        return Err(LibraryError::InvalidInput(
            "scrobble dedup_key cannot be empty".to_owned(),
        ));
    }
    let clean_title = req.title.trim();
    if clean_title.is_empty() {
        return Err(LibraryError::InvalidInput(
            "scrobble title cannot be empty".to_owned(),
        ));
    }
    let tmdb_i64 = req
        .tmdb_id
        .map(|v| {
            i64::try_from(v)
                .map_err(|_| LibraryError::InvalidInput("tmdb_id exceeds i64 range".to_owned()))
        })
        .transpose()?;
    let anilist_i64 = req
        .anilist_id
        .map(|v| {
            i64::try_from(v)
                .map_err(|_| LibraryError::InvalidInput("anilist_id exceeds i64 range".to_owned()))
        })
        .transpose()?;
    let imdb_id = req
        .imdb_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let rating = req.rating.map(|r| r.clamp(1, 10));
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().timestamp();

    tx.execute(
        "INSERT INTO scrobble_queue (
            id, provider, dedup_key, sync_kind, media_kind, tmdb_id, imdb_id, anilist_id,
            title, season, episode, episodes_watched, status, rating, watched_at,
            attempts, last_error, created_at, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            0, NULL, ?16, ?16
        )
        ON CONFLICT(provider, dedup_key) DO UPDATE SET
            sync_kind = CASE
                WHEN scrobble_queue.sync_kind = excluded.sync_kind THEN excluded.sync_kind
                WHEN ?2 = 'anilist' AND (
                    (scrobble_queue.sync_kind = 'rating' AND scrobble_queue.rating IS NULL)
                    OR (excluded.sync_kind = 'rating' AND excluded.rating IS NULL)
                ) THEN 'rating'
                WHEN (scrobble_queue.sync_kind = 'watch' AND excluded.sync_kind = 'rating')
                  OR (scrobble_queue.sync_kind = 'rating' AND excluded.sync_kind = 'watch')
                  OR scrobble_queue.sync_kind = 'library_update'
                  OR excluded.sync_kind = 'library_update'
                THEN 'library_update'
                ELSE excluded.sync_kind
            END,
            tmdb_id = COALESCE(excluded.tmdb_id, scrobble_queue.tmdb_id),
            imdb_id = COALESCE(excluded.imdb_id, scrobble_queue.imdb_id),
            anilist_id = COALESCE(excluded.anilist_id, scrobble_queue.anilist_id),
            title = excluded.title,
            season = COALESCE(excluded.season, scrobble_queue.season),
            episode = CASE
                WHEN excluded.episode IS NULL THEN scrobble_queue.episode
                WHEN scrobble_queue.episode IS NULL THEN excluded.episode
                ELSE MAX(scrobble_queue.episode, excluded.episode)
            END,
            episodes_watched = MAX(scrobble_queue.episodes_watched, excluded.episodes_watched),
            status = CASE
                WHEN excluded.status = 'completed' THEN 'completed'
                WHEN scrobble_queue.status = 'completed' AND excluded.sync_kind = 'watch' THEN 'completed'
                ELSE excluded.status
            END,
            rating = CASE
                WHEN excluded.sync_kind = 'rating' AND excluded.rating IS NULL THEN NULL
                ELSE COALESCE(excluded.rating, scrobble_queue.rating)
            END,
            watched_at = MAX(scrobble_queue.watched_at, excluded.watched_at),
            updated_at = excluded.updated_at",
        params![
            &id,
            req.provider.as_str(),
            dedup_key,
            req.sync_kind.as_str(),
            media_kind_to_str(req.media_kind),
            tmdb_i64,
            imdb_id,
            anilist_i64,
            clean_title,
            req.season.map(i64::from),
            req.episode.map(i64::from),
            i64::from(req.episodes_watched),
            req.status.as_str(),
            rating.map(i64::from),
            req.watched_at,
            now,
        ],
    )?;

    tx.query_row(
        "SELECT id, provider, dedup_key, sync_kind, media_kind, tmdb_id, imdb_id,
                anilist_id, title, season, episode, episodes_watched, status, rating,
                watched_at, attempts, last_error, created_at, updated_at
         FROM scrobble_queue
         WHERE provider = ?1 AND dedup_key = ?2",
        params![req.provider.as_str(), dedup_key],
        row_to_scrobble_item,
    )
    .map_err(LibraryError::from)
}

fn row_to_scrobble_item(row: &Row<'_>) -> rusqlite::Result<ScrobbleQueueItem> {
    let provider_raw: String = row.get(1)?;
    let provider = parse_sync_provider_strict(&provider_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("invalid sync provider '{provider_raw}'").into(),
        )
    })?;

    let kind_raw: String = row.get(3)?;
    let sync_kind = ScrobbleSyncKind::from_str_strict(&kind_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            format!("invalid scrobble sync_kind '{kind_raw}'").into(),
        )
    })?;

    let media_kind_raw: String = row.get(4)?;
    let media_kind = str_to_media_kind_strict(&media_kind_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            format!("invalid media_kind '{media_kind_raw}'").into(),
        )
    })?;

    let tmdb_id = row
        .get::<_, Option<i64>>(5)?
        .map(u64::try_from)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                5,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
    let anilist_id = row
        .get::<_, Option<i64>>(7)?
        .map(u64::try_from)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                7,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
    let season = row
        .get::<_, Option<i64>>(9)?
        .map(u32::try_from)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                9,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
    let episode = row
        .get::<_, Option<i64>>(10)?
        .map(u32::try_from)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                10,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
    let episodes_watched = u32::try_from(row.get::<_, i64>(11)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Integer, Box::new(e))
    })?;

    let status_raw: String = row.get(12)?;
    let status = LibraryStatus::from_str_strict(&status_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            12,
            rusqlite::types::Type::Text,
            format!("invalid library status '{status_raw}'").into(),
        )
    })?;

    let rating = row
        .get::<_, Option<i64>>(13)?
        .map(u8::try_from)
        .transpose()
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                13,
                rusqlite::types::Type::Integer,
                Box::new(e),
            )
        })?;
    let attempts = u32::try_from(row.get::<_, i64>(15)?).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(15, rusqlite::types::Type::Integer, Box::new(e))
    })?;

    Ok(ScrobbleQueueItem {
        id: row.get(0)?,
        provider,
        dedup_key: row.get(2)?,
        sync_kind,
        media_kind,
        tmdb_id,
        imdb_id: row.get(6)?,
        anilist_id,
        title: row.get(8)?,
        season,
        episode,
        episodes_watched,
        status,
        rating,
        watched_at: row.get(14)?,
        attempts,
        last_error: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}
