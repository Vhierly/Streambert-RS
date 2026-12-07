use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use streambert_core::discover::MediaKind;
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::types::{
    CustomCollection, LibraryBackupSnapshot, LibraryEntry, LibraryRestoreStats, LibraryStatus,
    SyncMetadataRecord, SyncProvider, UpsertLibraryEntryRequest,
};

const SCHEMA_VERSION_V1: i64 = 1;
const SCHEMA_VERSION_V2: i64 = 2;
const MAX_SNAPSHOT_ENTRIES: usize = 50_000;
const MAX_SNAPSHOT_COLLECTIONS: usize = 10_000;

/// Conflict resolution strategy when batch-importing or syncing entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMergePolicy {
    /// Preserve existing user watch status, episode progress, notes, ratings, and genres.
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

    /// Inserts or updates a library entry keyed by its canonical ID (allowing optional fields to be cleared).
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

    /// Deletes a library entry by ID (cascading out of `collection_items`).
    pub fn delete_entry(&self, id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute("DELETE FROM library_entries WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(LibraryError::NotFound(id.to_owned()));
        }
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

        tx.commit()?;
        Ok(LibraryBackupSnapshot {
            entries,
            collections,
            sync_states,
        })
    }

    /// Atomically validates and restores a [`LibraryBackupSnapshot`] in merge or replace mode.
    pub fn restore_snapshot(
        &self,
        snapshot: &LibraryBackupSnapshot,
        replace_existing: bool,
    ) -> Result<LibraryRestoreStats> {
        validate_snapshot_structure(snapshot)?;

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Pre-validate every collection's entry references before modifying any table.
        let snapshot_entry_ids: HashSet<&str> =
            snapshot.entries.iter().map(|e| e.id.trim()).collect();
        for col in &snapshot.collections {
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

        if replace_existing {
            tx.execute_batch(
                "DELETE FROM collection_items;
                 DELETE FROM custom_collections;
                 DELETE FROM library_entries;
                 DELETE FROM sync_metadata;",
            )?;
        }

        let mut entries_restored = 0usize;
        for entry in &snapshot.entries {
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
        for col in &snapshot.collections {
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

    tx.commit()?;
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
                if prev.source == "manual" {
                    source = prev.source.clone();
                }
            }
            ImportMergePolicy::SyncFromTracker => {
                if episodes_watched == 0 && prev.episodes_watched > 0 {
                    episodes_watched = prev.episodes_watched;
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
