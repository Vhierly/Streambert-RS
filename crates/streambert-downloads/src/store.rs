use std::collections::HashSet;
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use streambert_core::discover::MediaKind;

use crate::error::{DownloadError, Result};
use crate::types::{DownloadJob, DownloadKind, DownloadSettings, DownloadStatus};

const DOWNLOAD_SETTINGS_KEY: &str = "download_settings_v1";

const JOB_SELECT_COLUMNS: &str = "id, title, url, referer, kind, status, media_kind, tmdb_id,
     season, episode, file_idx, poster_path, output_path, bytes_downloaded,
     total_bytes, segments_done, segments_total, peers, speed_bps, retries,
     error_message, etag, last_modified, created_at, updated_at";

/// SQLite-backed persistence for offline download jobs and queue settings.
#[derive(Clone)]
pub struct DownloadStore {
    conn: Arc<Mutex<Connection>>,
    #[cfg(test)]
    fail_next_job_writes: Arc<AtomicUsize>,
    #[cfg(test)]
    job_write_attempts: Arc<AtomicUsize>,
    #[cfg(test)]
    fail_next_job_reads: Arc<AtomicUsize>,
    #[cfg(test)]
    job_read_attempts: Arc<AtomicUsize>,
    #[cfg(test)]
    fail_next_checkpoint_writes: Arc<AtomicUsize>,
}

/// Which HLS `.part` stream a crash-recovery checkpoint belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HlsCheckpointSlot {
    Video,
    Audio,
}

/// Persisted boundary of one HLS `.part` stream (segment index, byte offset, playlist identity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HlsStreamCheckpoint {
    pub(crate) segments_done: u32,
    pub(crate) bytes: u64,
    pub(crate) playlist_identity: String,
}

/// Persisted HLS video/audio `.part` checkpoints for one job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HlsJobCheckpoint {
    pub(crate) video: Option<HlsStreamCheckpoint>,
    pub(crate) audio: Option<HlsStreamCheckpoint>,
}

type RawHlsCheckpointRow = (
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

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
                etag TEXT,
                last_modified TEXT,
                priority INTEGER NOT NULL DEFAULT 0,
                hls_video_segments_done INTEGER,
                hls_video_bytes INTEGER,
                hls_video_identity TEXT,
                hls_audio_segments_done INTEGER,
                hls_audio_bytes INTEGER,
                hls_audio_identity TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_download_jobs_status_created
                ON download_jobs(status, created_at);
            CREATE TABLE IF NOT EXISTS download_settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );",
        )?;

        let existing_cols: HashSet<String> = {
            let mut stmt = conn.prepare("PRAGMA table_info(download_jobs)")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut cols = HashSet::new();
            for col in rows {
                cols.insert(col?);
            }
            cols
        };

        for (col_name, alter_sql) in [
            (
                "file_idx",
                "ALTER TABLE download_jobs ADD COLUMN file_idx INTEGER",
            ),
            (
                "peers",
                "ALTER TABLE download_jobs ADD COLUMN peers INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "speed_bps",
                "ALTER TABLE download_jobs ADD COLUMN speed_bps INTEGER NOT NULL DEFAULT 0",
            ),
            ("etag", "ALTER TABLE download_jobs ADD COLUMN etag TEXT"),
            (
                "last_modified",
                "ALTER TABLE download_jobs ADD COLUMN last_modified TEXT",
            ),
            (
                "priority",
                "ALTER TABLE download_jobs ADD COLUMN priority INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "hls_video_segments_done",
                "ALTER TABLE download_jobs ADD COLUMN hls_video_segments_done INTEGER",
            ),
            (
                "hls_video_bytes",
                "ALTER TABLE download_jobs ADD COLUMN hls_video_bytes INTEGER",
            ),
            (
                "hls_audio_segments_done",
                "ALTER TABLE download_jobs ADD COLUMN hls_audio_segments_done INTEGER",
            ),
            (
                "hls_audio_bytes",
                "ALTER TABLE download_jobs ADD COLUMN hls_audio_bytes INTEGER",
            ),
            (
                "hls_video_identity",
                "ALTER TABLE download_jobs ADD COLUMN hls_video_identity TEXT",
            ),
            (
                "hls_audio_identity",
                "ALTER TABLE download_jobs ADD COLUMN hls_audio_identity TEXT",
            ),
        ] {
            if !existing_cols.contains(col_name) {
                conn.execute(alter_sql, [])?;
            }
        }

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            #[cfg(test)]
            fail_next_job_writes: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            job_write_attempts: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            fail_next_job_reads: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            job_read_attempts: Arc::new(AtomicUsize::new(0)),
            #[cfg(test)]
            fail_next_checkpoint_writes: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Arms the next `count` job persistence writes to fail, for retry/error-path tests.
    #[cfg(test)]
    pub(crate) fn inject_job_write_failures(&self, count: usize) {
        self.fail_next_job_writes.store(count, Ordering::SeqCst);
        self.job_write_attempts.store(0, Ordering::SeqCst);
    }

    /// Number of job persistence write attempts observed since the last injection.
    #[cfg(test)]
    pub(crate) fn job_write_attempts(&self) -> usize {
        self.job_write_attempts.load(Ordering::SeqCst)
    }

    fn note_job_write_attempt(&self) -> Result<()> {
        #[cfg(test)]
        {
            self.job_write_attempts.fetch_add(1, Ordering::SeqCst);
            if self.fail_next_job_writes.load(Ordering::SeqCst) > 0 {
                self.fail_next_job_writes.fetch_sub(1, Ordering::SeqCst);
                return Err(DownloadError::Io(std::io::Error::other(
                    "injected persistence failure",
                )));
            }
        }
        Ok(())
    }

    /// Arms the next `count` job reads to fail, for read-failure regression tests.
    #[cfg(test)]
    pub(crate) fn inject_job_read_failures(&self, count: usize) {
        self.fail_next_job_reads.store(count, Ordering::SeqCst);
        self.job_read_attempts.store(0, Ordering::SeqCst);
    }

    /// Number of job read attempts observed since the last injection.
    #[cfg(test)]
    pub(crate) fn job_read_attempts(&self) -> usize {
        self.job_read_attempts.load(Ordering::SeqCst)
    }

    fn note_job_read_attempt(&self) -> Result<()> {
        #[cfg(test)]
        {
            self.job_read_attempts.fetch_add(1, Ordering::SeqCst);
            if self.fail_next_job_reads.load(Ordering::SeqCst) > 0 {
                self.fail_next_job_reads.fetch_sub(1, Ordering::SeqCst);
                return Err(DownloadError::Io(std::io::Error::other(
                    "injected read failure",
                )));
            }
        }
        Ok(())
    }

    /// Arms the next `count` HLS checkpoint writes to fail, for checkpoint error tests.
    #[cfg(test)]
    pub(crate) fn inject_hls_checkpoint_write_failures(&self, count: usize) {
        self.fail_next_checkpoint_writes
            .store(count, Ordering::SeqCst);
    }

    fn note_hls_checkpoint_write_attempt(&self) -> Result<()> {
        #[cfg(test)]
        {
            if self.fail_next_checkpoint_writes.load(Ordering::SeqCst) > 0 {
                self.fail_next_checkpoint_writes
                    .fetch_sub(1, Ordering::SeqCst);
                return Err(DownloadError::Io(std::io::Error::other(
                    "injected checkpoint persistence failure",
                )));
            }
        }
        Ok(())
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
            "UPDATE download_jobs
             SET status = ?1, speed_bps = 0, peers = 0, updated_at = ?2
             WHERE status = ?3",
            params![
                DownloadStatus::Paused.as_str(),
                now,
                DownloadStatus::Downloading.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Resets interrupted `Downloading` jobs back to `Queued` when startup auto-resume is enabled.
    pub fn reset_in_flight_to_queued(&self) -> Result<usize> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE download_jobs
             SET status = ?1, error_message = NULL, speed_bps = 0, peers = 0, updated_at = ?2
             WHERE status = ?3",
            params![
                DownloadStatus::Queued.as_str(),
                now,
                DownloadStatus::Downloading.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Atomically pauses all `Queued` and `Downloading` jobs, returning the updated count.
    pub fn pause_all_active(&self) -> Result<usize> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE download_jobs
             SET status = ?1, speed_bps = 0, peers = 0, updated_at = ?2
             WHERE status IN (?3, ?4)",
            params![
                DownloadStatus::Paused.as_str(),
                now,
                DownloadStatus::Queued.as_str(),
                DownloadStatus::Downloading.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Atomically re-queues all `Paused` jobs, returning the updated count.
    pub fn resume_all_paused(&self) -> Result<usize> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE download_jobs
             SET status = ?1, error_message = NULL, speed_bps = 0, peers = 0, updated_at = ?2
             WHERE status = ?3",
            params![
                DownloadStatus::Queued.as_str(),
                now,
                DownloadStatus::Paused.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Atomically increments retries and re-queues all `Failed` jobs, returning the updated count.
    pub fn retry_all_failed(&self) -> Result<usize> {
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let updated = conn.execute(
            "UPDATE download_jobs
             SET status = ?1, retries = retries + 1, error_message = NULL, speed_bps = 0, peers = 0, updated_at = ?2
             WHERE status = ?3",
            params![
                DownloadStatus::Queued.as_str(),
                now,
                DownloadStatus::Failed.as_str()
            ],
        )?;
        Ok(updated)
    }

    /// Promotes a queued job to the highest priority so it is scheduled and listed first among queued jobs.
    pub fn move_job_to_top(&self, id: &str) -> Result<DownloadJob> {
        let now = Utc::now().timestamp();
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let select_sql = format!("SELECT {JOB_SELECT_COLUMNS} FROM download_jobs WHERE id = ?1");
        let job = tx
            .query_row(&select_sql, params![id], row_to_job)
            .optional()?
            .ok_or_else(|| DownloadError::JobNotFound(id.to_owned()))?;

        if job.status != DownloadStatus::Queued {
            return Err(DownloadError::InvalidInput(format!(
                "cannot prioritize job in '{}' state",
                job.status.as_str()
            )));
        }

        let max_priority: i64 = tx.query_row(
            "SELECT COALESCE(MAX(priority), 0) FROM download_jobs",
            [],
            |row| row.get(0),
        )?;
        let next_priority = max_priority.saturating_add(1);
        tx.execute(
            "UPDATE download_jobs SET priority = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, next_priority, now],
        )?;
        let updated = tx.query_row(&select_sql, params![id], row_to_job)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Inserts a new download job record.
    pub fn insert_job(&self, job: &DownloadJob) -> Result<()> {
        let conn = self.lock_conn()?;
        insert_job_with_conn(&conn, job)
    }

    /// Inserts a batch of download jobs atomically inside a single SQLite transaction.
    pub fn insert_jobs_batch(&self, jobs: &[DownloadJob]) -> Result<()> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for job in jobs {
            insert_job_with_conn(&tx, job)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Updates mutable state and progress fields of an existing job.
    pub fn update_job(&self, job: &DownloadJob) -> Result<()> {
        self.note_job_write_attempt()?;
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE download_jobs SET
                status = ?2,
                bytes_downloaded = ?3,
                total_bytes = ?4,
                segments_done = ?5,
                segments_total = ?6,
                retries = MAX(retries, ?7),
                error_message = ?8,
                updated_at = ?9,
                output_path = ?10,
                peers = ?11,
                speed_bps = ?12,
                etag = ?13,
                last_modified = ?14
             WHERE id = ?1",
            params![
                job.id,
                job.status.as_str(),
                u64_to_i64_saturating(job.bytes_downloaded),
                job.total_bytes.map(u64_to_i64_saturating),
                i64::from(job.segments_done),
                job.segments_total.map(i64::from),
                i64::from(job.retries),
                job.error_message,
                job.updated_at,
                job.output_path,
                i64::from(job.peers),
                u64_to_i64_saturating(job.speed_bps),
                job.etag,
                job.last_modified,
            ],
        )?;
        if affected == 0 {
            return Err(DownloadError::JobNotFound(job.id.clone()));
        }
        Ok(())
    }

    /// Restores every mutable column from a captured job snapshot, including a lower retry count.
    /// Used to roll back a pre-schedule mutation after scheduling fails.
    pub(crate) fn restore_job(&self, job: &DownloadJob) -> Result<()> {
        self.note_job_write_attempt()?;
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
                speed_bps = ?12,
                etag = ?13,
                last_modified = ?14
             WHERE id = ?1",
            params![
                job.id,
                job.status.as_str(),
                u64_to_i64_saturating(job.bytes_downloaded),
                job.total_bytes.map(u64_to_i64_saturating),
                i64::from(job.segments_done),
                job.segments_total.map(i64::from),
                i64::from(job.retries),
                job.error_message,
                job.updated_at,
                job.output_path,
                i64::from(job.peers),
                u64_to_i64_saturating(job.speed_bps),
                job.etag,
                job.last_modified,
            ],
        )?;
        if affected == 0 {
            return Err(DownloadError::JobNotFound(job.id.clone()));
        }
        Ok(())
    }

    /// Updates progress counters while keeping non-downloading status (`Paused`/`Cancelled`) intact.
    pub fn update_job_progress(&self, job: &DownloadJob) -> Result<bool> {
        self.note_job_write_attempt()?;
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE download_jobs SET
                bytes_downloaded = ?2,
                total_bytes = ?3,
                segments_done = ?4,
                segments_total = ?5,
                retries = MAX(retries, ?6),
                updated_at = ?7,
                output_path = ?8,
                peers = ?9,
                speed_bps = ?10,
                etag = ?11,
                last_modified = ?12
             WHERE id = ?1 AND status = 'downloading'",
            params![
                job.id,
                u64_to_i64_saturating(job.bytes_downloaded),
                job.total_bytes.map(u64_to_i64_saturating),
                i64::from(job.segments_done),
                job.segments_total.map(i64::from),
                i64::from(job.retries),
                job.updated_at,
                job.output_path,
                i64::from(job.peers),
                u64_to_i64_saturating(job.speed_bps),
                job.etag,
                job.last_modified,
            ],
        )?;
        Ok(affected > 0)
    }

    /// Persists segment index, `.part` byte offset, and playlist identity for one HLS stream.
    pub(crate) fn save_hls_checkpoint(
        &self,
        job_id: &str,
        slot: HlsCheckpointSlot,
        segments_done: u32,
        bytes: u64,
        playlist_identity: &str,
    ) -> Result<()> {
        self.note_hls_checkpoint_write_attempt()?;
        self.note_job_write_attempt()?;
        let conn = self.lock_conn()?;
        let sql = match slot {
            HlsCheckpointSlot::Video => {
                "UPDATE download_jobs
                 SET hls_video_segments_done = ?2, hls_video_bytes = ?3, hls_video_identity = ?4
                 WHERE id = ?1"
            }
            HlsCheckpointSlot::Audio => {
                "UPDATE download_jobs
                 SET hls_audio_segments_done = ?2, hls_audio_bytes = ?3, hls_audio_identity = ?4
                 WHERE id = ?1"
            }
        };
        conn.execute(
            sql,
            params![
                job_id,
                i64::from(segments_done),
                u64_to_i64_saturating(bytes),
                playlist_identity
            ],
        )?;
        Ok(())
    }

    /// Offloads [`Self::save_hls_checkpoint`] to `tokio::task::spawn_blocking`.
    pub(crate) async fn save_hls_checkpoint_async(
        &self,
        job_id: String,
        slot: HlsCheckpointSlot,
        segments_done: u32,
        bytes: u64,
        playlist_identity: String,
    ) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store.save_hls_checkpoint(&job_id, slot, segments_done, bytes, &playlist_identity)
        })
        .await
        .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Reads persisted HLS video/audio `.part` checkpoints for a job.
    pub(crate) fn get_hls_checkpoint(&self, job_id: &str) -> Result<HlsJobCheckpoint> {
        let conn = self.lock_conn()?;
        let row: Option<RawHlsCheckpointRow> = conn
            .query_row(
                "SELECT hls_video_segments_done, hls_video_bytes, hls_video_identity,
                        hls_audio_segments_done, hls_audio_bytes, hls_audio_identity
                 FROM download_jobs WHERE id = ?1",
                params![job_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            video_segments,
            video_bytes,
            video_identity,
            audio_segments,
            audio_bytes,
            audio_identity,
        )) = row
        else {
            return Ok(HlsJobCheckpoint::default());
        };
        let parse = |segments: Option<i64>,
                     bytes: Option<i64>,
                     identity: Option<String>|
         -> Option<HlsStreamCheckpoint> {
            let segments_done = u32::try_from(segments?).ok()?;
            let bytes = u64::try_from(bytes?).ok()?;
            let playlist_identity = identity?;
            Some(HlsStreamCheckpoint {
                segments_done,
                bytes,
                playlist_identity,
            })
        };
        Ok(HlsJobCheckpoint {
            video: parse(video_segments, video_bytes, video_identity),
            audio: parse(audio_segments, audio_bytes, audio_identity),
        })
    }

    /// Offloads [`Self::get_hls_checkpoint`] to `tokio::task::spawn_blocking`.
    pub(crate) async fn get_hls_checkpoint_async(
        &self,
        job_id: String,
    ) -> Result<HlsJobCheckpoint> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.get_hls_checkpoint(&job_id))
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Clears the HLS audio checkpoint so a restarted audio phase cannot reuse stale offsets.
    pub(crate) async fn clear_hls_audio_checkpoint_async(&self, job_id: String) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let conn = store.lock_conn()?;
            conn.execute(
                "UPDATE download_jobs
                 SET hls_audio_segments_done = NULL, hls_audio_bytes = NULL,
                     hls_audio_identity = NULL
                 WHERE id = ?1",
                params![job_id],
            )?;
            Ok(())
        })
        .await
        .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Updates only status, error_message, speed/peers, and timestamp without clobbering progress counters.
    pub fn update_job_status(
        &self,
        id: &str,
        status: DownloadStatus,
        error_message: Option<&str>,
    ) -> Result<()> {
        self.note_job_write_attempt()?;
        let now = Utc::now().timestamp();
        let conn = self.lock_conn()?;
        let affected = conn.execute(
            "UPDATE download_jobs
             SET status = ?2, error_message = ?3, speed_bps = 0, peers = 0, updated_at = ?4
             WHERE id = ?1",
            params![id, status.as_str(), error_message, now],
        )?;
        if affected == 0 {
            return Err(DownloadError::JobNotFound(id.to_owned()));
        }
        Ok(())
    }

    /// Retrieves a single job by ID.
    pub fn get_job(&self, id: &str) -> Result<Option<DownloadJob>> {
        self.note_job_read_attempt()?;
        let conn = self.lock_conn()?;
        let sql = format!("SELECT {JOB_SELECT_COLUMNS} FROM download_jobs WHERE id = ?1");
        conn.query_row(&sql, params![id], row_to_job)
            .optional()
            .map_err(DownloadError::from)
    }

    /// Returns the count of active (`queued` or `downloading`) download jobs.
    pub fn count_active_jobs(&self) -> Result<usize> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM download_jobs WHERE status IN (?1, ?2)",
            params![
                DownloadStatus::Queued.as_str(),
                DownloadStatus::Downloading.as_str()
            ],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Lists all download jobs ordered by queue activity, priority-ordered queued items, and recency.
    pub fn list_jobs(&self) -> Result<Vec<DownloadJob>> {
        let conn = self.lock_conn()?;
        let sql = format!(
            "SELECT {JOB_SELECT_COLUMNS} FROM download_jobs
             ORDER BY
               CASE status
                 WHEN 'downloading' THEN 0
                 WHEN 'queued' THEN 1
                 WHEN 'paused' THEN 2
                 WHEN 'failed' THEN 3
                 WHEN 'completed' THEN 4
                 ELSE 5
               END ASC,
               CASE WHEN status = 'queued' THEN priority ELSE 0 END DESC,
               CASE WHEN status = 'queued' THEN created_at ELSE 0 END ASC,
               CASE WHEN status = 'queued' THEN rowid ELSE 0 END ASC,
               created_at DESC,
               rowid DESC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_job)?;
        let mut jobs = Vec::new();
        for row in rows {
            jobs.push(row?);
        }
        Ok(jobs)
    }

    /// Offloads [`Self::reset_in_flight_to_paused`] to `tokio::task::spawn_blocking`.
    pub async fn reset_in_flight_to_paused_async(&self) -> Result<usize> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.reset_in_flight_to_paused())
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::reset_in_flight_to_queued`] to `tokio::task::spawn_blocking`.
    pub async fn reset_in_flight_to_queued_async(&self) -> Result<usize> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.reset_in_flight_to_queued())
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::update_job`] to `tokio::task::spawn_blocking`.
    pub async fn update_job_async(&self, job: DownloadJob) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.update_job(&job))
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::update_job_progress`] to `tokio::task::spawn_blocking`.
    pub async fn update_job_progress_async(&self, job: DownloadJob) -> Result<bool> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.update_job_progress(&job))
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::update_job_status`] to `tokio::task::spawn_blocking`.
    pub async fn update_job_status_async(
        &self,
        id: String,
        status: DownloadStatus,
        error_message: Option<String>,
    ) -> Result<()> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store.update_job_status(&id, status, error_message.as_deref())
        })
        .await
        .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::get_job`] to `tokio::task::spawn_blocking`.
    pub async fn get_job_async(&self, id: String) -> Result<Option<DownloadJob>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.get_job(&id))
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Offloads [`Self::list_jobs`] to `tokio::task::spawn_blocking`.
    pub async fn list_jobs_async(&self) -> Result<Vec<DownloadJob>> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.list_jobs())
            .await
            .map_err(|e| DownloadError::InvalidInput(format!("blocking DB task failed: {e}")))?
    }

    /// Returns the next queued job ordered by priority (highest first) then FIFO order whose ID is not in `skip_ids`.
    pub fn next_queued_job_excluding(
        &self,
        skip_ids: &HashSet<String>,
    ) -> Result<Option<DownloadJob>> {
        let conn = self.lock_conn()?;
        let sql = format!(
            "SELECT {JOB_SELECT_COLUMNS}
             FROM download_jobs
             WHERE status = ?1
             ORDER BY priority DESC, created_at ASC, rowid ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![DownloadStatus::Queued.as_str()], row_to_job)?;
        for row in rows {
            let job = row?;
            if !skip_ids.contains(&job.id) {
                return Ok(Some(job));
            }
        }
        Ok(None)
    }

    /// Returns the oldest queued job in FIFO order.
    pub fn next_queued_job(&self) -> Result<Option<DownloadJob>> {
        self.next_queued_job_excluding(&HashSet::new())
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

fn insert_job_with_conn(conn: &Connection, job: &DownloadJob) -> Result<()> {
    conn.execute(
        "INSERT INTO download_jobs (
            id, title, url, referer, kind, status, media_kind, tmdb_id,
            season, episode, file_idx, poster_path, output_path, bytes_downloaded,
            total_bytes, segments_done, segments_total, peers, speed_bps, retries,
            error_message, etag, last_modified, created_at, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            ?9, ?10, ?11, ?12, ?13, ?14,
            ?15, ?16, ?17, ?18, ?19, ?20,
            ?21, ?22, ?23, ?24, ?25
        )",
        params![
            job.id,
            job.title,
            job.url,
            job.referer,
            job.kind.as_str(),
            job.status.as_str(),
            job.media_kind.map(media_kind_to_str),
            job.tmdb_id.map(u64_to_i64_saturating),
            job.season.map(i64::from),
            job.episode.map(i64::from),
            job.file_idx.map(|v| u64_to_i64_saturating(v as u64)),
            job.poster_path,
            job.output_path,
            u64_to_i64_saturating(job.bytes_downloaded),
            job.total_bytes.map(u64_to_i64_saturating),
            i64::from(job.segments_done),
            job.segments_total.map(i64::from),
            i64::from(job.peers),
            u64_to_i64_saturating(job.speed_bps),
            i64::from(job.retries),
            job.error_message,
            job.etag,
            job.last_modified,
            job.created_at,
            job.updated_at,
        ],
    )?;
    Ok(())
}

fn u64_to_i64_saturating(val: u64) -> i64 {
    i64::try_from(val).unwrap_or(i64::MAX)
}

fn row_to_job(row: &Row<'_>) -> rusqlite::Result<DownloadJob> {
    let kind_raw: String = row.get(4)?;
    let status_raw: String = row.get(5)?;
    let kind = DownloadKind::from_str_strict(&kind_raw).map_err(|msg| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
        )
    })?;
    let status = DownloadStatus::from_str_strict(&status_raw).map_err(|msg| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
        )
    })?;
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
        kind,
        status,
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
        etag: row.get(21)?,
        last_modified: row.get(22)?,
        created_at: row.get(23)?,
        updated_at: row.get(24)?,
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
