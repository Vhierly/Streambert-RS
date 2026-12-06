use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row};
use streambert_core::discover::MediaKind;

use crate::error::{DownloadError, Result};
use crate::types::{DownloadJob, DownloadKind, DownloadSettings, DownloadStatus};

const DOWNLOAD_SETTINGS_KEY: &str = "download_settings_v1";

/// SQLite-backed persistence for offline download jobs and queue settings.
pub struct DownloadStore {
    conn: Mutex<Connection>,
}

impl DownloadStore {
    /// Opens or creates a file-backed download queue database in WAL mode.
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

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS download_jobs (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                url TEXT NOT NULL,
                referer TEXT,
                kind TEXT NOT NULL,
                status TEXT NOT NULL,
                media_kind TEXT,
                tmdb_id INTEGER,
                season INTEGER,
                episode INTEGER,
                file_idx INTEGER,
                poster_path TEXT,
                output_path TEXT NOT NULL,
                bytes_downloaded INTEGER NOT NULL DEFAULT 0,
                total_bytes INTEGER,
                segments_done INTEGER NOT NULL DEFAULT 0,
                segments_total INTEGER,
                peers INTEGER NOT NULL DEFAULT 0,
                speed_bps INTEGER NOT NULL DEFAULT 0,
                retries INTEGER NOT NULL DEFAULT 0,
                error_message TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS download_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )?;
        for alter in [
            "ALTER TABLE download_jobs ADD COLUMN file_idx INTEGER",
            "ALTER TABLE download_jobs ADD COLUMN peers INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE download_jobs ADD COLUMN speed_bps INTEGER NOT NULL DEFAULT 0",
        ] {
            let _ = conn.execute(alter, []);
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| DownloadError::InvalidInput("download store mutex poisoned".to_owned()))
    }

    /// Resets interrupted `Downloading` jobs to `Paused` during startup crash recovery.
    pub fn reset_in_flight_to_paused(&self) -> Result<usize> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE download_jobs SET status = ?1, updated_at = ?2 WHERE status = ?3",
            params![
                DownloadStatus::Paused.as_str(),
                now,
                DownloadStatus::Downloading.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Inserts a new download job record.
    pub fn insert_job(&self, job: &DownloadJob) -> Result<()> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO download_jobs (
                id, title, url, referer, kind, status, media_kind, tmdb_id,
                season, episode, file_idx, poster_path, output_path, bytes_downloaded,
                total_bytes, segments_done, segments_total, peers, speed_bps, retries,
                error_message, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18, ?19, ?20,
                ?21, ?22, ?23
            )",
            params![
                job.id,
                job.title,
                job.url,
                job.referer,
                job.kind.as_str(),
                job.status.as_str(),
                job.media_kind.map(media_kind_to_str),
                job.tmdb_id.map(|v| v as i64),
                job.season.map(i64::from),
                job.episode.map(i64::from),
                job.file_idx.map(|v| v as i64),
                job.poster_path,
                job.output_path,
                job.bytes_downloaded as i64,
                job.total_bytes.map(|v| v as i64),
                i64::from(job.segments_done),
                job.segments_total.map(i64::from),
                i64::from(job.peers),
                job.speed_bps as i64,
                i64::from(job.retries),
                job.error_message,
                job.created_at,
                job.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Updates mutable state and progress fields of an existing job.
    pub fn update_job(&self, job: &DownloadJob) -> Result<()> {
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE download_jobs SET
                status = ?2,
                bytes_downloaded = ?3,
                total_bytes = ?4,
                segments_done = ?5,
                segments_total = ?6,
                retries = ?7,
                error_message = ?8,
                updated_at = ?9,
                output_path = ?10,
                peers = ?11,
                speed_bps = ?12
             WHERE id = ?1",
            params![
                job.id,
                job.status.as_str(),
                job.bytes_downloaded as i64,
                job.total_bytes.map(|v| v as i64),
                i64::from(job.segments_done),
                job.segments_total.map(i64::from),
                i64::from(job.retries),
                job.error_message,
                job.updated_at,
                job.output_path,
                i64::from(job.peers),
                job.speed_bps as i64,
            ],
        )?;
        if affected == 0 {
            return Err(DownloadError::JobNotFound(job.id.clone()));
        }
        Ok(())
    }

    /// Retrieves a single job by ID.
    pub fn get_job(&self, id: &str) -> Result<Option<DownloadJob>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, title, url, referer, kind, status, media_kind, tmdb_id,
                    season, episode, file_idx, poster_path, output_path, bytes_downloaded,
                    total_bytes, segments_done, segments_total, peers, speed_bps, retries,
                    error_message, created_at, updated_at
             FROM download_jobs WHERE id = ?1",
            params![id],
            row_to_job,
        )
        .optional()
        .map_err(DownloadError::from)
    }

    /// Lists all download jobs ordered newest first.
    pub fn list_jobs(&self) -> Result<Vec<DownloadJob>> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, title, url, referer, kind, status, media_kind, tmdb_id,
                    season, episode, file_idx, poster_path, output_path, bytes_downloaded,
                    total_bytes, segments_done, segments_total, peers, speed_bps, retries,
                    error_message, created_at, updated_at
             FROM download_jobs
             ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row?);
        }
        Ok(jobs)
    }

    /// Returns the oldest queued job in FIFO order.
    pub fn next_queued_job(&self) -> Result<Option<DownloadJob>> {
        let conn = self.lock_conn()?;
        conn.query_row(
            "SELECT id, title, url, referer, kind, status, media_kind, tmdb_id,
                    season, episode, file_idx, poster_path, output_path, bytes_downloaded,
                    total_bytes, segments_done, segments_total, peers, speed_bps, retries,
                    error_message, created_at, updated_at
             FROM download_jobs
             WHERE status = ?1
             ORDER BY created_at ASC, rowid ASC
             LIMIT 1",
            params![DownloadStatus::Queued.as_str()],
            row_to_job,
        )
        .optional()
        .map_err(DownloadError::from)
    }

    /// Deletes a job record by ID.
    pub fn delete_job(&self, id: &str) -> Result<()> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute("DELETE FROM download_jobs WHERE id = ?1", params![id])?;
        if deleted == 0 {
            return Err(DownloadError::JobNotFound(id.to_owned()));
        }
        Ok(())
    }

    /// Deletes all completed and cancelled jobs, returning the removed count.
    pub fn clear_completed(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let deleted = conn.execute(
            "DELETE FROM download_jobs WHERE status IN (?1, ?2)",
            params![
                DownloadStatus::Completed.as_str(),
                DownloadStatus::Cancelled.as_str()
            ],
        )?;
        Ok(deleted)
    }

    /// Loads persisted queue settings or returns normalized defaults.
    pub fn get_settings(&self, app_data_dir: &Path) -> Result<DownloadSettings> {
        let conn = self.lock_conn()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM download_settings WHERE key = ?1",
                params![DOWNLOAD_SETTINGS_KEY],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => {
                let parsed: DownloadSettings = serde_json::from_str(&json)?;
                Ok(parsed.normalized(app_data_dir))
            }
            None => Ok(DownloadSettings::default_for_dir(app_data_dir)),
        }
    }

    /// Saves queue settings after clamping concurrency bounds.
    pub fn save_settings(&self, settings: &DownloadSettings) -> Result<()> {
        let encoded = serde_json::to_string(settings)?;
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO download_settings (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            params![DOWNLOAD_SETTINGS_KEY, encoded, now],
        )?;
        Ok(())
    }
}

fn row_to_job(row: &Row<'_>) -> rusqlite::Result<DownloadJob> {
    let kind_raw: String = row.get(4)?;
    let status_raw: String = row.get(5)?;
    let media_kind_raw: Option<String> = row.get(6)?;
    let tmdb_id: Option<i64> = row.get(7)?;
    let season: Option<i64> = row.get(8)?;
    let episode: Option<i64> = row.get(9)?;
    let file_idx: Option<i64> = row.get(10)?;
    let bytes_downloaded: i64 = row.get(13)?;
    let total_bytes: Option<i64> = row.get(14)?;
    let segments_done: i64 = row.get(15)?;
    let segments_total: Option<i64> = row.get(16)?;
    let peers: i64 = row.get(17)?;
    let speed_bps: i64 = row.get(18)?;
    let retries: i64 = row.get(19)?;

    Ok(DownloadJob {
        id: row.get(0)?,
        title: row.get(1)?,
        url: row.get(2)?,
        referer: row.get(3)?,
        kind: DownloadKind::from_str_lossy(&kind_raw),
        status: DownloadStatus::from_str_lossy(&status_raw),
        media_kind: media_kind_raw.as_deref().and_then(str_to_media_kind),
        tmdb_id: tmdb_id.and_then(|v| u64::try_from(v).ok()),
        season: season.and_then(|v| u32::try_from(v).ok()),
        episode: episode.and_then(|v| u32::try_from(v).ok()),
        file_idx: file_idx.and_then(|v| usize::try_from(v).ok()),
        poster_path: row.get(11)?,
        output_path: row.get(12)?,
        bytes_downloaded: u64::try_from(bytes_downloaded).unwrap_or(0),
        total_bytes: total_bytes.and_then(|v| u64::try_from(v).ok()),
        segments_done: u32::try_from(segments_done).unwrap_or(0),
        segments_total: segments_total.and_then(|v| u32::try_from(v).ok()),
        peers: u32::try_from(peers).unwrap_or(0),
        speed_bps: u64::try_from(speed_bps).unwrap_or(0),
        retries: u32::try_from(retries).unwrap_or(0),
        error_message: row.get(20)?,
        created_at: row.get(21)?,
        updated_at: row.get(22)?,
    })
}

fn media_kind_to_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "movie",
        MediaKind::Tv => "tv",
    }
}

fn str_to_media_kind(raw: &str) -> Option<MediaKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "movie" => Some(MediaKind::Movie),
        "tv" => Some(MediaKind::Tv),
        _ => None,
    }
}
