use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use streambert_core::discover::MediaKind;
use uuid::Uuid;

use crate::error::{LibraryError, Result};
use crate::types::{
    CustomCollection, LibraryEntry, LibraryStatus, SyncProvider, UpsertLibraryEntryRequest,
};

/// SQLite-backed persistence for Library 2.0 entries, collections, and sync metadata.
pub struct LibraryStore {
    conn: Mutex<Connection>,
}

impl LibraryStore {
    /// Opens or creates a file-backed Library SQLite database with WAL mode and foreign keys.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        Self::init(conn)
    }

    /// Opens an isolated in-memory Library SQLite database for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS library_entries (
                id TEXT PRIMARY KEY,
                media_kind TEXT NOT NULL,
                tmdb_id INTEGER,
                external_id TEXT,
                title TEXT NOT NULL,
                poster_path TEXT,
                backdrop_path TEXT,
                status TEXT NOT NULL,
                rating INTEGER,
                episodes_watched INTEGER NOT NULL DEFAULT 0,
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
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| LibraryError::InvalidInput("library store mutex poisoned".to_owned()))
    }

    /// Inserts or updates a library entry keyed by its canonical ID.
    pub fn upsert_entry(&self, req: UpsertLibraryEntryRequest) -> Result<LibraryEntry> {
        let title = req.title.trim();
        if title.is_empty() {
            return Err(LibraryError::InvalidInput(
                "library entry title cannot be empty".to_owned(),
            ));
        }

        let id = req.canonical_id();
        let now = Utc::now().timestamp();
        let rating = req.rating.map(|r| r.clamp(1, 10));
        let genres: Vec<String> = req
            .genres
            .into_iter()
            .map(|g| g.trim().to_owned())
            .filter(|g| !g.is_empty())
            .collect();
        let genres_json = serde_json::to_string(&genres)?;
        let source = req
            .source
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("manual")
            .to_owned();
        let next_air_date = req
            .next_air_date
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty());
        let notes = req
            .notes
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty());

        let conn = self.lock_conn()?;
        let existing_created: Option<i64> = conn
            .query_row(
                "SELECT created_at FROM library_entries WHERE id = ?1",
                params![&id],
                |r| r.get(0),
            )
            .optional()?;
        let created_at = existing_created.unwrap_or(now);

        conn.execute(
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
                rating = COALESCE(excluded.rating, library_entries.rating),
                episodes_watched = excluded.episodes_watched,
                total_episodes = COALESCE(excluded.total_episodes, library_entries.total_episodes),
                runtime_mins = COALESCE(excluded.runtime_mins, library_entries.runtime_mins),
                genres_json = CASE
                    WHEN excluded.genres_json = '[]' THEN library_entries.genres_json
                    ELSE excluded.genres_json
                END,
                next_air_date = COALESCE(excluded.next_air_date, library_entries.next_air_date),
                notes = COALESCE(excluded.notes, library_entries.notes),
                source = excluded.source,
                updated_at = excluded.updated_at",
            params![
                &id,
                media_kind_to_str(req.media_kind),
                req.tmdb_id.map(|v| v as i64),
                req.external_id,
                title,
                req.poster_path,
                req.backdrop_path,
                req.status.as_str(),
                rating.map(i64::from),
                i64::from(req.episodes_watched),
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
        drop(conn);

        self.get_entry(&id)?
            .ok_or_else(|| LibraryError::NotFound(id))
    }

    /// Retrieves a single library entry by ID.
    pub fn get_entry(&self, id: &str) -> Result<Option<LibraryEntry>> {
        let conn = self.lock_conn()?;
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
        let mut stmt = conn.prepare(
            "SELECT id, name, description, created_at, updated_at
             FROM custom_collections
             ORDER BY updated_at DESC, name ASC",
        )?;
        let base_rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;

        let mut collections = Vec::new();
        for row in base_rows {
            let (id, name, description, created_at, updated_at) = row?;
            let mut item_stmt = conn.prepare(
                "SELECT entry_id FROM collection_items
                 WHERE collection_id = ?1
                 ORDER BY added_at ASC",
            )?;
            let item_rows = item_stmt.query_map(params![&id], |r| r.get::<_, String>(0))?;
            let mut entry_ids = Vec::new();
            for eid in item_rows {
                entry_ids.push(eid?);
            }
            collections.push(CustomCollection {
                id,
                name,
                description,
                entry_ids,
                created_at,
                updated_at,
            });
        }
        Ok(collections)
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

    /// Links an existing library entry into a custom collection.
    pub fn add_to_collection(&self, collection_id: &str, entry_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let col_exists: Option<String> = conn
            .query_row(
                "SELECT id FROM custom_collections WHERE id = ?1",
                params![collection_id],
                |r| r.get(0),
            )
            .optional()?;
        if col_exists.is_none() {
            return Err(LibraryError::NotFound(collection_id.to_owned()));
        }
        let entry_exists: Option<String> = conn
            .query_row(
                "SELECT id FROM library_entries WHERE id = ?1",
                params![entry_id],
                |r| r.get(0),
            )
            .optional()?;
        if entry_exists.is_none() {
            return Err(LibraryError::NotFound(entry_id.to_owned()));
        }

        conn.execute(
            "INSERT OR IGNORE INTO collection_items (collection_id, entry_id, added_at)
             VALUES (?1, ?2, ?3)",
            params![collection_id, entry_id, now],
        )?;
        conn.execute(
            "UPDATE custom_collections SET updated_at = ?2 WHERE id = ?1",
            params![collection_id, now],
        )?;
        Ok(())
    }

    /// Unlinks a library entry from a custom collection.
    pub fn remove_from_collection(&self, collection_id: &str, entry_id: &str) -> Result<()> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        conn.execute(
            "DELETE FROM collection_items WHERE collection_id = ?1 AND entry_id = ?2",
            params![collection_id, entry_id],
        )?;
        conn.execute(
            "UPDATE custom_collections SET updated_at = ?2 WHERE id = ?1",
            params![collection_id, now],
        )?;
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
}

fn row_to_entry(row: &Row<'_>) -> rusqlite::Result<LibraryEntry> {
    let media_kind_raw: String = row.get(1)?;
    let tmdb_id: Option<i64> = row.get(2)?;
    let status_raw: String = row.get(7)?;
    let rating: Option<i64> = row.get(8)?;
    let episodes_watched: i64 = row.get(9)?;
    let total_episodes: Option<i64> = row.get(10)?;
    let runtime_mins: Option<i64> = row.get(11)?;
    let genres_json: String = row.get(12)?;
    let genres: Vec<String> = serde_json::from_str(&genres_json).unwrap_or_default();

    Ok(LibraryEntry {
        id: row.get(0)?,
        media_kind: str_to_media_kind(&media_kind_raw),
        tmdb_id: tmdb_id.and_then(|v| u64::try_from(v).ok()),
        external_id: row.get(3)?,
        title: row.get(4)?,
        poster_path: row.get(5)?,
        backdrop_path: row.get(6)?,
        status: LibraryStatus::from_str_lossy(&status_raw),
        rating: rating.and_then(|v| u8::try_from(v).ok()),
        episodes_watched: u32::try_from(episodes_watched).unwrap_or(0),
        total_episodes: total_episodes.and_then(|v| u32::try_from(v).ok()),
        runtime_mins: runtime_mins.and_then(|v| u32::try_from(v).ok()),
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

fn str_to_media_kind(raw: &str) -> MediaKind {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tv" => MediaKind::Tv,
        _ => MediaKind::Movie,
    }
}
