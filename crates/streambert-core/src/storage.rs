use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::{CoreError, Result};

const SCHEMA_VERSION_V1: i64 = 1;
const BACKUP_PREFIX: &str = "streambert-backup-";
const BACKUP_SUFFIX: &str = ".json";

/// SQLite-backed persistence for settings and TTL cache entries.
pub struct Storage {
    conn: Mutex<Connection>,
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
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        Self::init(conn)
    }

    /// Opens an isolated in-memory SQLite database for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        Self::init(conn)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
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

    /// Deletes all expired cache entries (`expires_at <= now_unix_secs`) and returns the count removed.
    pub fn prune_expired_cache(&self, now_unix_secs: i64) -> Result<usize> {
        let conn = self.lock_conn()?;
        let removed = conn.execute(
            "DELETE FROM cache_entries WHERE expires_at <= ?1",
            params![now_unix_secs],
        )?;
        Ok(removed)
    }
}

fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;

    let already_applied: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = ?1)",
        params![SCHEMA_VERSION_V1],
        |row| row.get(0),
    )?;

    if !already_applied {
        let tx = conn.transaction()?;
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
        tx.commit()?;
    }

    Ok(())
}

/// Result returned by [`perform_backup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupResult {
    pub path: PathBuf,
    pub pruned_count: usize,
}

/// Writes a scheduled backup JSON envelope to `dir` and prunes older backup files beyond `keep_count.max(1)`.
pub fn perform_backup(
    dir: impl AsRef<Path>,
    payload: &serde_json::Value,
    keep_count: usize,
    now: DateTime<Utc>,
) -> Result<BackupResult> {
    let dir = dir.as_ref();
    std::fs::create_dir_all(dir)?;

    let filename = format!(
        "{BACKUP_PREFIX}{}{BACKUP_SUFFIX}",
        now.format("%Y-%m-%dT%H-%M-%S")
    );
    let path = dir.join(filename);
    let envelope = serde_json::json!({
        "version": 1,
        "exportedAt": now.to_rfc3339(),
        "scheduledBackup": true,
        "data": payload,
    });
    let serialized = serde_json::to_vec_pretty(&envelope)?;
    std::fs::write(&path, serialized)?;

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
        std::fs::remove_file(old_path)?;
        pruned_count += 1;
    }

    Ok(BackupResult { path, pruned_count })
}
