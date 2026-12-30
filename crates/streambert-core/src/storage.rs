use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::discover::MediaKind;
use crate::error::{CoreError, Result};

const SCHEMA_VERSION_V1: i64 = 1;
const SCHEMA_VERSION_V2: i64 = 2;
pub const LEGACY_WATCH_PROGRESS_SETTING_KEY: &str = "watch_progress_v1";
const MAX_MIGRATED_WATCH_PROGRESS_ENTRIES: usize = 200;
const BACKUP_PREFIX: &str = "streambert-backup-";
const BACKUP_SUFFIX: &str = ".json";
const MAX_RESTORE_BACKUP_BYTES: u64 = 16 * 1024 * 1024;
static BACKUP_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Persisted playback position and card metadata row stored in the indexed `watch_progress` table.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchProgressRow {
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

fn sanitize_watch_progress_row(mut row: WatchProgressRow) -> WatchProgressRow {
    if row.key.trim().is_empty() {
        row.key = match row.media_kind {
            MediaKind::Movie => format!("movie:{}", row.tmdb_id),
            MediaKind::Tv => format!(
                "tv:{}:s{}e{}",
                row.tmdb_id,
                row.season.unwrap_or(1),
                row.episode.unwrap_or(1)
            ),
        };
    }
    if !row.position_secs.is_finite() || row.position_secs < 0.0 {
        row.position_secs = 0.0;
    }
    if !row.duration_secs.is_finite() || row.duration_secs < 0.0 {
        row.duration_secs = 0.0;
    }
    row
}

fn media_kind_to_db(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "Movie",
        MediaKind::Tv => "Tv",
    }
}

fn media_kind_from_db(raw: &str) -> rusqlite::Result<MediaKind> {
    match raw {
        "Movie" | "movie" => Ok(MediaKind::Movie),
        "Tv" | "tv" => Ok(MediaKind::Tv),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("unknown watch_progress media_kind: {other}").into(),
        )),
    }
}

fn map_watch_progress_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WatchProgressRow> {
    let kind_raw: String = row.get(1)?;
    let media_kind = media_kind_from_db(&kind_raw)?;
    let tmdb_id_raw: i64 = row.get(2)?;
    let season_raw: Option<i64> = row.get(3)?;
    let episode_raw: Option<i64> = row.get(4)?;
    Ok(WatchProgressRow {
        key: row.get(0)?,
        media_kind,
        tmdb_id: u64::try_from(tmdb_id_raw.max(0)).unwrap_or(0),
        season: season_raw.and_then(|v| u32::try_from(v).ok()),
        episode: episode_raw.and_then(|v| u32::try_from(v).ok()),
        position_secs: row.get(5)?,
        duration_secs: row.get(6)?,
        updated_at: row.get(7)?,
        title: row.get(8)?,
        poster_path: row.get(9)?,
        backdrop_path: row.get(10)?,
        episode_name: row.get(11)?,
    })
}

fn insert_watch_progress_stmt(
    tx: &rusqlite::Transaction<'_>,
    row: &WatchProgressRow,
    only_if_newer: bool,
) -> Result<()> {
    let clean = sanitize_watch_progress_row(row.clone());
    let tmdb_id = i64::try_from(clean.tmdb_id).unwrap_or(i64::MAX);
    let season = clean.season.map(i64::from);
    let episode = clean.episode.map(i64::from);
    let sql = if only_if_newer {
        "INSERT INTO watch_progress (
            key, media_kind, tmdb_id, season, episode, position_secs, duration_secs,
            updated_at, title, poster_path, backdrop_path, episode_name
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(key) DO UPDATE SET
            media_kind = excluded.media_kind,
            tmdb_id = excluded.tmdb_id,
            season = excluded.season,
            episode = excluded.episode,
            position_secs = excluded.position_secs,
            duration_secs = excluded.duration_secs,
            updated_at = excluded.updated_at,
            title = excluded.title,
            poster_path = excluded.poster_path,
            backdrop_path = excluded.backdrop_path,
            episode_name = excluded.episode_name
         WHERE excluded.updated_at >= watch_progress.updated_at"
    } else {
        "INSERT INTO watch_progress (
            key, media_kind, tmdb_id, season, episode, position_secs, duration_secs,
            updated_at, title, poster_path, backdrop_path, episode_name
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(key) DO UPDATE SET
            media_kind = excluded.media_kind,
            tmdb_id = excluded.tmdb_id,
            season = excluded.season,
            episode = excluded.episode,
            position_secs = excluded.position_secs,
            duration_secs = excluded.duration_secs,
            updated_at = excluded.updated_at,
            title = excluded.title,
            poster_path = excluded.poster_path,
            backdrop_path = excluded.backdrop_path,
            episode_name = excluded.episode_name"
    };
    tx.execute(
        sql,
        params![
            clean.key,
            media_kind_to_db(clean.media_kind),
            tmdb_id,
            season,
            episode,
            clean.position_secs,
            clean.duration_secs,
            clean.updated_at,
            clean.title,
            clean.poster_path,
            clean.backdrop_path,
            clean.episode_name,
        ],
    )?;
    Ok(())
}

fn prune_watch_progress_tx(tx: &rusqlite::Transaction<'_>, max_entries: usize) -> Result<()> {
    if max_entries == 0 {
        tx.execute("DELETE FROM watch_progress", [])?;
        return Ok(());
    }
    let limit = i64::try_from(max_entries).unwrap_or(i64::MAX);
    tx.execute(
        "DELETE FROM watch_progress
         WHERE key NOT IN (
             SELECT key FROM watch_progress
             ORDER BY updated_at DESC, key ASC
             LIMIT ?1
         )",
        params![limit],
    )?;
    Ok(())
}

/// SQLite-backed persistence for settings and TTL cache entries.
#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
}

impl Storage {
    /// Opens or creates a file-backed SQLite database with WAL mode and schema migrations.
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

    /// Opens an isolated in-memory SQLite database for tests.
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
            .map_err(|_| CoreError::Storage("storage connection mutex poisoned".to_owned()))
    }

    /// Returns the highest applied schema migration version.
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.lock_conn()?;
        let version = conn.query_row(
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

    /// Reads and deserializes a JSON-encoded setting value by key.
    pub fn get_setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let conn = self.lock_conn()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str::<T>(&s).map_err(CoreError::from))
            .transpose()
    }

    /// Serializes and upserts a JSON setting value by key.
    pub fn set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let encoded = serde_json::to_string(value)?;
        let updated_at = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            params![key, encoded, updated_at],
        )?;
        Ok(())
    }

    /// Atomically reads, mutates, and persists a JSON setting inside an immediate SQLite transaction.
    pub fn update_setting<T, F>(&self, key: &str, updater: F) -> Result<T>
    where
        T: Serialize + DeserializeOwned + Default,
        F: FnOnce(&mut T),
    {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?;
        let mut value = match raw {
            Some(s) => serde_json::from_str::<T>(&s)?,
            None => T::default(),
        };
        updater(&mut value);
        let encoded = serde_json::to_string(&value)?;
        let updated_at = Utc::now().timestamp();
        tx.execute(
            "INSERT INTO settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            params![key, encoded, updated_at],
        )?;
        tx.commit()?;
        Ok(value)
    }

    /// Writes a consistent SQLite snapshot of this database using `VACUUM INTO` and atomic rename.
    pub fn backup_sqlite_to(&self, dest_path: impl AsRef<Path>) -> Result<()> {
        let dest = dest_path.as_ref();
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let seq = BACKUP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp-{}-{}",
            dest.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("streambert.db"),
            std::process::id(),
            seq
        );
        let tmp_path = dest.with_file_name(tmp_name);
        if tmp_path.exists() {
            let _ = std::fs::remove_file(&tmp_path);
        }

        let vacuum_res = {
            let conn = self.lock_conn()?;
            let tmp_str = tmp_path.to_str().ok_or_else(|| {
                CoreError::InvalidConfig("backup destination path must be valid UTF-8".to_owned())
            })?;
            conn.execute("VACUUM INTO ?1", params![tmp_str])
        };
        if let Err(err) = vacuum_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(CoreError::from(err));
        }

        if let Err(err) = std::fs::rename(&tmp_path, dest) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(CoreError::from(err));
        }
        Ok(())
    }

    /// Exports all persisted settings rows as a JSON object for backup payloads.
    pub fn export_settings_snapshot(&self) -> Result<serde_json::Value> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key ASC")?;
        let rows = stmt.query_map([], |row| {
            let k: String = row.get(0)?;
            let v: String = row.get(1)?;
            Ok((k, v))
        })?;
        let mut map = serde_json::Map::new();
        for row in rows {
            let (k, raw_val) = row?;
            let parsed: serde_json::Value = serde_json::from_str(&raw_val)?;
            map.insert(k, parsed);
        }
        Ok(serde_json::Value::Object(map))
    }

    /// Restores settings from a JSON object snapshot atomically (merging into existing keys).
    pub fn restore_settings_snapshot(&self, snapshot: &serde_json::Value) -> Result<usize> {
        self.restore_settings_snapshot_with_mode(snapshot, false)
    }

    /// Restores settings from a JSON object snapshot inside a single `IMMEDIATE` transaction.
    /// When `replace_existing` is `true`, clears all existing settings in the same transaction first.
    pub fn restore_settings_snapshot_with_mode(
        &self,
        snapshot: &serde_json::Value,
        replace_existing: bool,
    ) -> Result<usize> {
        let obj = snapshot.as_object().ok_or_else(|| {
            CoreError::Parse("settings snapshot must be a JSON object".to_owned())
        })?;
        let mut prepared = Vec::with_capacity(obj.len());
        for (key, value) in obj {
            if key.trim().is_empty() {
                return Err(CoreError::Parse(
                    "settings snapshot contains an empty setting key".to_owned(),
                ));
            }
            prepared.push((key.as_str(), serde_json::to_string(value)?));
        }

        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if replace_existing {
            tx.execute("DELETE FROM settings", [])?;
        }
        let updated_at = Utc::now().timestamp();
        for (key, encoded) in &prepared {
            tx.execute(
                "INSERT INTO settings (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value,
                   updated_at = excluded.updated_at",
                params![key, encoded, updated_at],
            )?;
        }
        tx.commit()?;
        Ok(prepared.len())
    }

    /// Deletes a setting entry by key.
    pub fn delete_setting(&self, key: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Reads a raw cached `(value, expires_at)` entry without deleting expired rows.
    pub fn get_cache_entry(&self, key: &str) -> Result<Option<(String, i64)>> {
        let conn = self.lock_conn()?;
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT value, expires_at FROM cache_entries WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    /// Reads a cached value if present and not expired (`expires_at > now_unix_secs`).
    /// Expired entries are deleted before returning `Ok(None)`.
    pub fn get_cache(&self, key: &str, now_unix_secs: i64) -> Result<Option<String>> {
        let conn = self.lock_conn()?;
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT value, expires_at FROM cache_entries WHERE key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        match row {
            Some((value, expires_at)) if expires_at > now_unix_secs => Ok(Some(value)),
            Some(_) => {
                conn.execute("DELETE FROM cache_entries WHERE key = ?1", params![key])?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Upserts a cache entry with an expiration Unix timestamp in seconds.
    pub fn set_cache(&self, key: &str, value: &str, expires_at_unix_secs: i64) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO cache_entries (key, value, expires_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               expires_at = excluded.expires_at",
            params![key, value, expires_at_unix_secs],
        )?;
        Ok(())
    }

    /// Deletes a cache entry by key.
    pub fn delete_cache(&self, key: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM cache_entries WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Deletes all cache entries whose keys start with `prefix` and returns the count removed.
    pub fn delete_cache_prefix(&self, prefix: &str) -> Result<usize> {
        let conn = self.lock_conn()?;
        let removed = conn.execute(
            "DELETE FROM cache_entries WHERE substr(key, 1, length(?1)) = ?1",
            params![prefix],
        )?;
        Ok(removed)
    }

    /// Deletes all expired cache entries (`expires_at <= now_unix_secs`) and returns the count removed.
    pub fn prune_expired_cache(&self, now_unix_secs: i64) -> Result<usize> {
        let conn = self.lock_conn()?;
        let removed = conn.execute(
            "DELETE FROM cache_entries WHERE expires_at <= ?1",
            params![now_unix_secs],
        )?;
        Ok(removed)
    }

    /// Lists all persisted watch progress rows ordered most-recent first.
    pub fn list_watch_progress_rows(&self) -> Result<Vec<WatchProgressRow>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT key, media_kind, tmdb_id, season, episode, position_secs, duration_secs,
                    updated_at, title, poster_path, backdrop_path, episode_name
             FROM watch_progress
             ORDER BY updated_at DESC, key ASC",
        )?;
        let rows = stmt.query_map([], map_watch_progress_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Retrieves a single watch progress row by key.
    pub fn get_watch_progress_row(&self, key: &str) -> Result<Option<WatchProgressRow>> {
        let conn = self.lock_conn()?;
        let row = conn
            .query_row(
                "SELECT key, media_kind, tmdb_id, season, episode, position_secs, duration_secs,
                        updated_at, title, poster_path, backdrop_path, episode_name
                 FROM watch_progress
                 WHERE key = ?1",
                params![key],
                map_watch_progress_row,
            )
            .optional()?;
        Ok(row)
    }

    /// Inserts or updates a watch progress row and prunes history beyond `max_entries`.
    pub fn upsert_watch_progress_row(
        &self,
        row: &WatchProgressRow,
        max_entries: usize,
    ) -> Result<WatchProgressRow> {
        let clean = sanitize_watch_progress_row(row.clone());
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert_watch_progress_stmt(&tx, &clean, false)?;
        prune_watch_progress_tx(&tx, max_entries)?;
        tx.commit()?;
        Ok(clean)
    }

    /// Deletes a watch progress row by key and returns remaining rows ordered most-recent first.
    pub fn delete_watch_progress_row(&self, key: &str) -> Result<Vec<WatchProgressRow>> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM watch_progress WHERE key = ?1", params![key])?;
        let mut stmt = tx.prepare(
            "SELECT key, media_kind, tmdb_id, season, episode, position_secs, duration_secs,
                    updated_at, title, poster_path, backdrop_path, episode_name
             FROM watch_progress
             ORDER BY updated_at DESC, key ASC",
        )?;
        let rows = stmt.query_map([], map_watch_progress_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        drop(stmt);
        tx.commit()?;
        Ok(out)
    }

    /// Clears all persisted watch progress rows.
    pub fn clear_watch_progress_rows(&self) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM watch_progress", [])?;
        Ok(())
    }

    /// Replaces all watch progress rows inside one transaction (used by Full Replace backup restore).
    pub fn replace_watch_progress_rows(
        &self,
        rows: &[WatchProgressRow],
        max_entries: usize,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM watch_progress", [])?;
        for row in rows {
            insert_watch_progress_stmt(&tx, row, false)?;
        }
        prune_watch_progress_tx(&tx, max_entries)?;
        tx.commit()?;
        Ok(())
    }

    /// Merges watch progress rows inside one transaction, keeping newer `updated_at` timestamps.
    pub fn merge_watch_progress_rows(
        &self,
        rows: &[WatchProgressRow],
        max_entries: usize,
    ) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for row in rows {
            insert_watch_progress_stmt(&tx, row, true)?;
        }
        prune_watch_progress_tx(&tx, max_entries)?;
        tx.commit()?;
        Ok(())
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

    let already_applied: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V1],
        |row| row.get(0),
    )?;

    if !already_applied {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS cache_entries (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                expires_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_cache_entries_expires_at
                ON cache_entries (expires_at);",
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
            "CREATE TABLE IF NOT EXISTS watch_progress (
                key TEXT PRIMARY KEY,
                media_kind TEXT NOT NULL,
                tmdb_id INTEGER NOT NULL,
                season INTEGER,
                episode INTEGER,
                position_secs REAL NOT NULL,
                duration_secs REAL NOT NULL,
                updated_at INTEGER NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                poster_path TEXT,
                backdrop_path TEXT,
                episode_name TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_watch_progress_updated_at
                ON watch_progress (updated_at DESC);",
        )?;

        let legacy_raw: Option<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![LEGACY_WATCH_PROGRESS_SETTING_KEY],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(raw_json) = legacy_raw {
            if let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(&raw_json) {
                let mut parsed_rows: Vec<WatchProgressRow> = items
                    .into_iter()
                    .filter_map(|val| serde_json::from_value::<WatchProgressRow>(val).ok())
                    .map(sanitize_watch_progress_row)
                    .collect();
                parsed_rows.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
                for row in parsed_rows
                    .into_iter()
                    .take(MAX_MIGRATED_WATCH_PROGRESS_ENTRIES)
                {
                    insert_watch_progress_stmt(&tx, &row, true)?;
                }
                prune_watch_progress_tx(&tx, MAX_MIGRATED_WATCH_PROGRESS_ENTRIES)?;
            }
            tx.execute(
                "DELETE FROM settings WHERE key = ?1",
                params![LEGACY_WATCH_PROGRESS_SETTING_KEY],
            )?;
        }

        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
            params![SCHEMA_VERSION_V2, Utc::now().timestamp()],
        )?;
    }

    tx.commit()?;
    Ok(())
}

/// Result returned by [`perform_backup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupResult {
    pub path: PathBuf,
    pub pruned_count: usize,
}

fn allocate_backup_path(dir: &Path, now: DateTime<Utc>) -> PathBuf {
    let base = format!("{BACKUP_PREFIX}{}", now.format("%Y-%m-%dT%H-%M-%S"));
    let millis = now.timestamp_subsec_millis();
    if millis == 0 {
        let exact = dir.join(format!("{base}{BACKUP_SUFFIX}"));
        if !exact.exists() {
            return exact;
        }
    }
    for attempt in 0_u32..1000 {
        let candidate_name = if attempt == 0 && millis > 0 {
            format!("{base}_{millis:03}{BACKUP_SUFFIX}")
        } else {
            format!("{base}_{millis:03}_{attempt:03}{BACKUP_SUFFIX}")
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    let seq = BACKUP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{base}_{millis:03}_{seq}{BACKUP_SUFFIX}"))
}

/// Writes a scheduled backup JSON envelope atomically to `dir` and prunes older backup files beyond `keep_count.max(1)`.
pub fn perform_backup(
    dir: impl AsRef<Path>,
    payload: &serde_json::Value,
    keep_count: usize,
    now: DateTime<Utc>,
) -> Result<BackupResult> {
    let dir = dir.as_ref();
    std::fs::create_dir_all(dir)?;

    let path = allocate_backup_path(dir, now);
    let data_bytes = serde_json::to_vec(payload)?;
    let checksum = sha256_hex(&data_bytes);
    let envelope = serde_json::json!({
        "version": 1,
        "exportedAt": now.to_rfc3339(),
        "scheduledBackup": true,
        "sha256": checksum,
        "data": payload,
    });
    let serialized = serde_json::to_vec_pretty(&envelope)?;

    let seq = BACKUP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(
        ".streambert-backup-tmp-{}-{seq}.tmp",
        std::process::id()
    ));
    let write_res = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&serialized)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, &path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }

    let mut backups: Vec<(String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(BACKUP_PREFIX) && name.ends_with(BACKUP_SUFFIX) {
            backups.push((name, entry.path()));
        }
    }

    // Sort newest-first by ISO-8601 timestamped filename.
    backups.sort_by(|a, b| b.0.cmp(&a.0));

    let keep = keep_count.max(1);
    let mut pruned_count = 0;
    for (_, old_path) in backups.into_iter().skip(keep) {
        if std::fs::remove_file(old_path).is_ok() {
            pruned_count += 1;
        }
    }

    Ok(BackupResult { path, pruned_count })
}

/// Reads and validates a backup envelope written by [`perform_backup`], returning its `data` payload.
pub fn restore_backup(path: impl AsRef<Path>) -> Result<serde_json::Value> {
    let path = path.as_ref();
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_RESTORE_BACKUP_BYTES {
        return Err(CoreError::Parse(format!(
            "backup file exceeds maximum size of {MAX_RESTORE_BACKUP_BYTES} bytes"
        )));
    }
    let bytes = std::fs::read(path)?;
    let envelope: serde_json::Value = serde_json::from_slice(&bytes)?;
    let version = envelope
        .get("version")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| CoreError::Parse("backup envelope missing integer version".to_owned()))?;
    if version != 1 {
        return Err(CoreError::Parse(format!(
            "unsupported backup version: {version}"
        )));
    }
    let data = envelope
        .get("data")
        .cloned()
        .ok_or_else(|| CoreError::Parse("backup envelope missing data payload".to_owned()))?;
    let expected = envelope
        .get("sha256")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            CoreError::Parse("backup envelope missing string SHA-256 checksum".to_owned())
        })?;
    let data_bytes = serde_json::to_vec(&data)?;
    if !verify_sha256_hex(&data_bytes, expected) {
        return Err(CoreError::Parse(
            "backup envelope SHA-256 checksum mismatch".to_owned(),
        ));
    }
    Ok(data)
}

/// Computes the lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Verifies `bytes` against a 64-character hex SHA-256 digest using constant-time byte comparison.
pub fn verify_sha256_hex(bytes: &[u8], expected_hex: &str) -> bool {
    let trimmed = expected_hex.trim();
    if trimmed.len() != 64 {
        return false;
    }
    let actual = sha256_hex(bytes);
    let actual_bytes = actual.as_bytes();
    let expected_bytes = trimmed.to_ascii_lowercase();
    let expected_bytes = expected_bytes.as_bytes();
    if actual_bytes.len() != expected_bytes.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in actual_bytes.iter().zip(expected_bytes.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}
