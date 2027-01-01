use std::collections::HashSet;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use streambert_core::discord_rpc::DiscordRpcSettings;
use streambert_core::doh::resolver::build_http_client_with_policy;
use streambert_core::doh::DohSettings;
use streambert_core::error::{CoreError, Result};
use streambert_core::privacy::{
    PrivacyFilterSettings, StoredPrivacyStats, PRIVACY_SETTINGS_KEY, PRIVACY_STATS_KEY,
};
use streambert_core::storage::{sha256_hex, verify_sha256_hex};
use streambert_downloads::{DownloadManager, DownloadSettings};
use streambert_library::LibraryBackupSnapshot;
use streambert_media::progress::{WatchProgress, WATCH_PROGRESS_KEY};
use streambert_media::stremio::{StremioAddon, STREMIO_ADDONS_KEY};

use super::{AppState, HTTP_TIMEOUT, TMDB_LANGUAGE_KEY};

const FULL_BACKUP_PREFIX: &str = "streambert-full-backup-";
const SAFETY_BACKUP_PREFIX: &str = "streambert-pre-restore-";
const AUTO_BACKUP_PREFIX: &str = "streambert-auto-backup-";
const BACKUP_EXT: &str = ".json";
const AUTO_BACKUP_SETTINGS_KEY: &str = "auto_backup_settings";
const MAX_FULL_BACKUPS: usize = 10;
const MAX_APP_BACKUP_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_AUTO_BACKUP_INTERVAL_HOURS: u32 = 24;
const MIN_AUTO_BACKUP_INTERVAL_HOURS: u32 = 1;
const MAX_AUTO_BACKUP_INTERVAL_HOURS: u32 = 24 * 30;
const DEFAULT_AUTO_BACKUP_MAX_RETAINED: usize = 5;
const MIN_AUTO_BACKUP_MAX_RETAINED: usize = 1;
const MAX_AUTO_BACKUP_MAX_RETAINED: usize = 50;
static BACKUP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

/// Exported full application backup envelope and summary metadata (no tokens or secrets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupExport {
    pub backup_json: String,
    pub saved_path: String,
    pub file_name: String,
    pub settings_count: usize,
    pub library_entries_count: usize,
    pub collections_count: usize,
    pub sha256: String,
}

/// Validation preview returned before restoring an application backup JSON payload.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupPreview {
    pub version: u64,
    pub exported_at: String,
    pub sha256_verified: bool,
    pub settings_count: usize,
    pub library_entries_count: usize,
    pub collections_count: usize,
    pub watch_progress_count: usize,
    pub has_download_settings: bool,
    pub download_dir_available: bool,
}

/// Summary returned after atomically restoring an application backup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppBackupRestoreResult {
    pub settings_restored: usize,
    pub library_entries_restored: usize,
    pub collections_restored: usize,
    pub safety_backup_path: String,
}

/// Metadata for a backup JSON file stored locally inside `data_dir/backups`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalBackupEntry {
    pub file_name: String,
    pub size_bytes: u64,
    pub modified_at: String,
}

/// Persisted configuration for scheduled automatic local backups.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AutoBackupSettings {
    pub enabled: bool,
    pub interval_hours: u32,
    pub max_retained: usize,
}

impl Default for AutoBackupSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_hours: DEFAULT_AUTO_BACKUP_INTERVAL_HOURS,
            max_retained: DEFAULT_AUTO_BACKUP_MAX_RETAINED,
        }
    }
}

impl AutoBackupSettings {
    /// Validates that the interval and retention cap stay inside safe bounds.
    pub fn validate(&self) -> Result<()> {
        if !(MIN_AUTO_BACKUP_INTERVAL_HOURS..=MAX_AUTO_BACKUP_INTERVAL_HOURS)
            .contains(&self.interval_hours)
        {
            return Err(CoreError::InvalidConfig(format!(
                "auto-backup interval_hours must be between {MIN_AUTO_BACKUP_INTERVAL_HOURS} and {MAX_AUTO_BACKUP_INTERVAL_HOURS}"
            )));
        }
        if !(MIN_AUTO_BACKUP_MAX_RETAINED..=MAX_AUTO_BACKUP_MAX_RETAINED)
            .contains(&self.max_retained)
        {
            return Err(CoreError::InvalidConfig(format!(
                "auto-backup max_retained must be between {MIN_AUTO_BACKUP_MAX_RETAINED} and {MAX_AUTO_BACKUP_MAX_RETAINED}"
            )));
        }
        Ok(())
    }
}

struct ParsedAppBackup {
    preview: AppBackupPreview,
    settings: Value,
    library: Option<LibraryBackupSnapshot>,
    download_settings: Option<DownloadSettings>,
}

impl ParsedAppBackup {
    fn preview_with_download_dir_availability(
        self,
        downloads: &DownloadManager,
    ) -> AppBackupPreview {
        let mut preview = self.preview;
        preview.download_dir_available = self
            .download_settings
            .as_ref()
            .is_none_or(|settings| downloads.is_download_dir_available(&settings.download_dir));
        preview
    }
}

impl AppState {
    /// Exports all settings, Library 2.0 snapshot, and download settings (excluding secrets)
    /// into a checksummed v2 JSON envelope and saves a local copy under `data_dir/backups`.
    pub async fn export_app_backup(&self) -> Result<AppBackupExport> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.export_app_backup_blocking())
            .await
            .map_err(|err| CoreError::Storage(format!("backup export task failed: {err}")))?
    }

    /// Validates and summarizes a backup JSON payload without modifying any database.
    pub async fn preview_app_backup(&self, backup_json: &str) -> Result<AppBackupPreview> {
        let state = self.clone();
        let raw = backup_json.to_owned();
        tokio::task::spawn_blocking(move || {
            let parsed = parse_and_validate_app_backup(&raw)?;
            Ok(parsed.preview_with_download_dir_availability(&state.downloads))
        })
        .await
        .map_err(|err| CoreError::Storage(format!("backup preview task failed: {err}")))?
    }

    /// Validates a backup JSON payload, writes a pre-restore safety backup, atomically restores
    /// settings, library, and download settings, and reloads live runtime clients.
    pub async fn restore_app_backup(
        &self,
        backup_json: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let state = self.clone();
        let raw = backup_json.to_owned();
        tokio::task::spawn_blocking(move || {
            state.restore_app_backup_blocking(&raw, replace_existing)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("backup restore task failed: {err}")))?
    }

    /// Lists local backup `.json` files stored in `data_dir/backups`, ordered newest-first.
    pub async fn list_local_backups(&self) -> Result<Vec<LocalBackupEntry>> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.list_local_backups_blocking())
            .await
            .map_err(|err| CoreError::Storage(format!("backup list task failed: {err}")))?
    }

    /// Validates a single local backup filename under `data_dir/backups` and restores it.
    pub async fn restore_local_backup(
        &self,
        file_name: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let state = self.clone();
        let name = file_name.to_owned();
        tokio::task::spawn_blocking(move || {
            let content = state.read_local_backup_file(&name)?;
            state.restore_app_backup_blocking(&content, replace_existing)
        })
        .await
        .map_err(|err| CoreError::Storage(format!("local backup restore task failed: {err}")))?
    }

    /// Validates a local backup filename, reads its checksummed payload, and returns a preview.
    pub async fn preview_local_backup(&self, file_name: &str) -> Result<AppBackupPreview> {
        let state = self.clone();
        let name = file_name.to_owned();
        tokio::task::spawn_blocking(move || {
            let content = state.read_local_backup_file(&name)?;
            let parsed = parse_and_validate_app_backup(&content)?;
            Ok(parsed.preview_with_download_dir_availability(&state.downloads))
        })
        .await
        .map_err(|err| CoreError::Storage(format!("local backup preview task failed: {err}")))?
    }

    /// Deletes a validated local backup file stored under `data_dir/backups`.
    pub async fn delete_local_backup(&self, file_name: &str) -> Result<()> {
        let state = self.clone();
        let name = file_name.to_owned();
        tokio::task::spawn_blocking(move || {
            let _guard = state
                .backup_restore_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let path = state.resolve_local_backup_path(&name)?;
            std::fs::remove_file(&path)?;
            Ok(())
        })
        .await
        .map_err(|err| CoreError::Storage(format!("local backup delete task failed: {err}")))?
    }

    /// Returns persisted automatic local backup schedule settings.
    pub async fn get_auto_backup_settings(&self) -> Result<AutoBackupSettings> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.auto_backup_settings())
            .await
            .map_err(|err| {
                CoreError::Storage(format!("auto-backup settings read task failed: {err}"))
            })
    }

    /// Validates and persists automatic local backup schedule settings.
    pub async fn set_auto_backup_settings(
        &self,
        settings: AutoBackupSettings,
    ) -> Result<AutoBackupSettings> {
        settings.validate()?;
        let state = self.clone();
        tokio::task::spawn_blocking(move || {
            state
                .storage
                .set_setting(AUTO_BACKUP_SETTINGS_KEY, &settings)?;
            Ok(settings)
        })
        .await
        .map_err(|err| {
            CoreError::Storage(format!("auto-backup settings update task failed: {err}"))
        })?
    }

    /// Creates an automatic local backup when enabled and the configured interval has elapsed.
    pub async fn run_due_auto_backup(&self) -> Result<Option<AppBackupExport>> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || state.run_auto_backup_if_due_blocking(Utc::now()))
            .await
            .map_err(|err| CoreError::Storage(format!("auto-backup task failed: {err}")))?
    }

    fn backups_dir(&self) -> PathBuf {
        self.data_dir.join("backups")
    }

    fn auto_backup_settings(&self) -> AutoBackupSettings {
        match self
            .storage
            .get_setting::<AutoBackupSettings>(AUTO_BACKUP_SETTINGS_KEY)
        {
            Ok(Some(settings)) if settings.validate().is_ok() => settings,
            Ok(Some(_)) => {
                tracing::warn!(
                    "invalid persisted auto_backup_settings on startup, falling back to default"
                );
                AutoBackupSettings::default()
            }
            Ok(None) => AutoBackupSettings::default(),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed reading persisted auto_backup_settings, falling back to default"
                );
                AutoBackupSettings::default()
            }
        }
    }

    fn latest_auto_backup_time(&self) -> Option<DateTime<Utc>> {
        let entries = std::fs::read_dir(self.backups_dir()).ok()?;
        entries
            .flatten()
            .filter(|entry| entry.file_type().map(|t| t.is_file()).unwrap_or(false))
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                parse_auto_backup_timestamp(&name)
            })
            .max()
    }

    fn run_auto_backup_if_due_blocking(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<AppBackupExport>> {
        let settings = self.auto_backup_settings();
        if !settings.enabled {
            return Ok(None);
        }
        let _auto_guard = self
            .backup_restore_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let last = self.latest_auto_backup_time();
        if !is_auto_backup_due(last, now, settings.interval_hours) {
            return Ok(None);
        }
        self.build_and_write_backup_locked(AUTO_BACKUP_PREFIX, settings.max_retained, now)
            .map(Some)
    }

    fn build_full_backup_payload(
        &self,
        now: DateTime<Utc>,
    ) -> Result<(String, String, usize, usize, usize)> {
        let mut settings = self.storage.export_settings_snapshot()?;
        let watch_progress = self.storage.list_watch_progress_rows()?;
        if !watch_progress.is_empty() {
            if let Some(obj) = settings.as_object_mut() {
                obj.insert(
                    WATCH_PROGRESS_KEY.to_owned(),
                    serde_json::to_value(&watch_progress)?,
                );
            }
        }
        let settings_count = settings.as_object().map_or(0, |m| m.len());
        let library = self
            .library
            .export_snapshot()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let library_entries_count = library.entries.len();
        let collections_count = library.collections.len();
        let download_settings = self
            .downloads
            .snapshot()
            .map(|s| s.settings)
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let data = json!({
            "settings": settings,
            "library": library,
            "download_settings": download_settings,
        });
        let canonical_data_bytes = serde_json::to_vec(&data)?;
        let sha256 = sha256_hex(&canonical_data_bytes);

        let envelope = json!({
            "version": 2,
            "exportedAt": now.to_rfc3339(),
            "sha256": sha256,
            "data": data,
        });
        let backup_json = serde_json::to_string_pretty(&envelope)?;
        Ok((
            backup_json,
            sha256,
            settings_count,
            library_entries_count,
            collections_count,
        ))
    }

    fn export_app_backup_blocking(&self) -> Result<AppBackupExport> {
        let _export_guard = self
            .backup_restore_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.build_and_write_backup_locked(FULL_BACKUP_PREFIX, MAX_FULL_BACKUPS, Utc::now())
    }

    fn build_and_write_backup_locked(
        &self,
        prefix: &str,
        keep_count: usize,
        now: DateTime<Utc>,
    ) -> Result<AppBackupExport> {
        let (backup_json, sha256, settings_count, library_entries_count, collections_count) =
            self.build_full_backup_payload(now)?;
        let backups_dir = self.backups_dir();
        let saved_path = write_backup_file_atomic(&backups_dir, prefix, &backup_json, now)?;
        prune_prefixed_backups(&backups_dir, prefix, keep_count);

        let file_name = saved_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();

        Ok(AppBackupExport {
            backup_json,
            saved_path: saved_path.to_string_lossy().into_owned(),
            file_name,
            settings_count,
            library_entries_count,
            collections_count,
            sha256,
        })
    }

    fn restore_app_backup_blocking(
        &self,
        backup_json: &str,
        replace_existing: bool,
    ) -> Result<AppBackupRestoreResult> {
        let parsed = parse_and_validate_app_backup(backup_json)?;
        let _restore_guard = self
            .backup_restore_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let pre_restore_settings = self.storage.export_settings_snapshot()?;
        let pre_restore_watch_progress = self.storage.list_watch_progress_rows()?;
        let pre_restore_library = self
            .library
            .export_snapshot()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let pre_restore_dl_settings = self
            .downloads
            .settings()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let pre_restore_doh = DohSettings::load(&self.storage).unwrap_or_default();

        let target_doh = match parsed.settings.get("doh_settings") {
            Some(v) if !v.is_null() => serde_json::from_value::<DohSettings>(v.clone())?,
            _ if replace_existing => DohSettings::default(),
            _ => pre_restore_doh.clone(),
        };
        target_doh.validate()?;
        build_http_client_with_policy(&target_doh, HTTP_TIMEOUT, self.url_policy)?;

        let backups_dir = self.backups_dir();
        let now = Utc::now();
        let (safety_json, _, _, _, _) = self.build_full_backup_payload(now)?;
        let safety_path =
            write_backup_file_atomic(&backups_dir, SAFETY_BACKUP_PREFIX, &safety_json, now)?;
        prune_prefixed_backups(&backups_dir, SAFETY_BACKUP_PREFIX, MAX_FULL_BACKUPS);
        self.storage
            .backup_sqlite_to(backups_dir.join("streambert-pre-restore.sqlite.bak"))?;

        let mut settings_to_restore = parsed.settings.clone();
        let watch_progress_rows: Option<Vec<WatchProgress>> = settings_to_restore
            .as_object_mut()
            .and_then(|obj| obj.remove(WATCH_PROGRESS_KEY))
            .map(serde_json::from_value)
            .transpose()?;

        let mut settings_restored = self
            .storage
            .restore_settings_snapshot_with_mode(&settings_to_restore, replace_existing)?;

        let rollback_storage_and_library = || -> Vec<String> {
            let mut errors = Vec::new();
            if let Err(err) = self
                .storage
                .restore_settings_snapshot_with_mode(&pre_restore_settings, true)
            {
                errors.push(format!("settings rollback failed: {err}"));
            }
            if let Err(err) = self
                .storage
                .replace_watch_progress_rows(&pre_restore_watch_progress, 200)
            {
                errors.push(format!("watch progress rollback failed: {err}"));
            }
            if let Err(err) = self.library.restore_snapshot(&pre_restore_library, true) {
                errors.push(format!("library rollback failed: {err}"));
            }
            errors
        };

        let watch_progress_result = if let Some(ref rows) = watch_progress_rows {
            if replace_existing {
                self.storage.replace_watch_progress_rows(rows, 200)
            } else {
                self.storage.merge_watch_progress_rows(rows, 200)
            }
        } else if replace_existing {
            self.storage.clear_watch_progress_rows()
        } else {
            Ok(())
        };
        if let Err(err) = watch_progress_result {
            let rollback_errors = rollback_storage_and_library();
            return Err(CoreError::Storage(format!(
                "watch progress restore failed{}: {err}",
                rollback_outcome_suffix(&rollback_errors)
            )));
        }
        if watch_progress_rows.is_some() {
            settings_restored += 1;
        }

        let (library_entries_restored, collections_restored) =
            if let Some(ref library_snapshot) = parsed.library {
                match self
                    .library
                    .restore_snapshot(library_snapshot, replace_existing)
                {
                    Ok(stats) => (stats.entries_restored, stats.collections_restored),
                    Err(err) => {
                        let rollback_errors = rollback_storage_and_library();
                        return Err(CoreError::Storage(format!(
                            "library restore failed{}: {err}",
                            rollback_outcome_suffix(&rollback_errors)
                        )));
                    }
                }
            } else {
                (0, 0)
            };

        if let Some(dl_settings) = parsed.download_settings {
            if let Err(err) = self.downloads.update_settings(dl_settings.clone()) {
                let mut rollback_errors = rollback_storage_and_library();
                if let Err(rb_err) = self
                    .downloads
                    .update_settings(pre_restore_dl_settings.clone())
                {
                    rollback_errors.push(format!("download settings rollback failed: {rb_err}"));
                }
                return Err(CoreError::Storage(format!(
                    "download settings restore failed for '{}'{}: {err}",
                    dl_settings.download_dir,
                    rollback_outcome_suffix(&rollback_errors)
                )));
            }
        }

        // Reload persisted runtime configurations into live clients, rolling back all DBs on error.
        if let Err(err) = self.set_doh_settings(target_doh) {
            let mut rollback_errors = rollback_storage_and_library();
            if let Err(rb_err) = self
                .downloads
                .update_settings(pre_restore_dl_settings.clone())
            {
                rollback_errors.push(format!("download settings rollback failed: {rb_err}"));
            }
            if let Err(rb_err) = self.set_doh_settings(pre_restore_doh.clone()) {
                rollback_errors.push(format!("DoH settings rollback failed: {rb_err}"));
            }
            return Err(CoreError::Storage(format!(
                "DoH settings restore failed{}: {err}",
                rollback_outcome_suffix(&rollback_errors)
            )));
        }
        let discord = match DiscordRpcSettings::load(&self.storage) {
            Ok(loaded) => loaded,
            Err(err) => {
                let mut rollback_errors = rollback_storage_and_library();
                if let Err(rb_err) = self
                    .downloads
                    .update_settings(pre_restore_dl_settings.clone())
                {
                    rollback_errors.push(format!("download settings rollback failed: {rb_err}"));
                }
                if let Err(rb_err) = self.set_doh_settings(pre_restore_doh.clone()) {
                    rollback_errors.push(format!("DoH settings rollback failed: {rb_err}"));
                }
                return Err(CoreError::Storage(format!(
                    "Discord RPC settings restore failed{}: {err}",
                    rollback_outcome_suffix(&rollback_errors)
                )));
            }
        };
        let _ = self.discord_rpc.apply_settings(discord);
        self.invalidate_new_episodes_cache();

        Ok(AppBackupRestoreResult {
            settings_restored,
            library_entries_restored,
            collections_restored,
            safety_backup_path: safety_path.to_string_lossy().into_owned(),
        })
    }

    fn list_local_backups_blocking(&self) -> Result<Vec<LocalBackupEntry>> {
        let dir = self.backups_dir();
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut entries: Vec<(std::time::SystemTime, LocalBackupEntry)> = Vec::new();
        for item in std::fs::read_dir(&dir)? {
            let item = item?;
            let file_type = item.file_type()?;
            if !file_type.is_file() {
                continue;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !name.to_ascii_lowercase().ends_with(BACKUP_EXT) {
                continue;
            }
            let meta = item.metadata()?;
            let modified_sys = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            let modified_at = DateTime::<Utc>::from(modified_sys).to_rfc3339();
            entries.push((
                modified_sys,
                LocalBackupEntry {
                    file_name: name,
                    size_bytes: meta.len(),
                    modified_at,
                },
            ));
        }
        entries.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.file_name.cmp(&a.1.file_name))
        });
        Ok(entries.into_iter().map(|(_, entry)| entry).collect())
    }

    fn resolve_local_backup_path(&self, file_name: &str) -> Result<PathBuf> {
        let trimmed = file_name.trim();
        if trimmed.is_empty()
            || file_name.contains('\0')
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.starts_with('.')
            || !trimmed.to_ascii_lowercase().ends_with(BACKUP_EXT)
        {
            return Err(CoreError::InvalidConfig(
                "invalid local backup filename".to_owned(),
            ));
        }
        let mut components = Path::new(trimmed).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => {
                return Err(CoreError::InvalidConfig(
                    "local backup filename must be a single basename".to_owned(),
                ));
            }
        }

        let backups_dir = self.backups_dir();
        let backups_canon = std::fs::canonicalize(&backups_dir)
            .map_err(|_| CoreError::InvalidConfig("backups directory does not exist".to_owned()))?;
        let candidate = backups_canon.join(trimmed);
        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|_| CoreError::InvalidConfig(format!("backup file not found: {trimmed}")))?;
        if !canonical.starts_with(&backups_canon) || !canonical.is_file() {
            return Err(CoreError::InvalidConfig(
                "invalid local backup file path".to_owned(),
            ));
        }
        Ok(canonical)
    }

    fn read_local_backup_file(&self, file_name: &str) -> Result<String> {
        let canonical = self.resolve_local_backup_path(file_name)?;
        let meta = std::fs::metadata(&canonical)?;
        if meta.len() > MAX_APP_BACKUP_BYTES as u64 {
            return Err(CoreError::Parse(format!(
                "backup file exceeds maximum size of {MAX_APP_BACKUP_BYTES} bytes"
            )));
        }
        let bytes = std::fs::read(&canonical)?;
        String::from_utf8(bytes)
            .map_err(|err| CoreError::Parse(format!("backup file is not valid UTF-8: {err}")))
    }
}

fn rollback_outcome_suffix(errors: &[String]) -> String {
    if errors.is_empty() {
        " (state rolled back)".to_owned()
    } else {
        format!(" (rollback incomplete: {})", errors.join("; "))
    }
}

fn parse_auto_backup_timestamp(file_name: &str) -> Option<DateTime<Utc>> {
    let stem = file_name
        .strip_prefix(AUTO_BACKUP_PREFIX)?
        .strip_suffix(BACKUP_EXT)?;
    let stamp = stem.split_once('_').map_or(stem, |(prefix, _)| prefix);
    NaiveDateTime::parse_from_str(stamp, "%Y-%m-%dT%H-%M-%S")
        .ok()
        .map(|dt| dt.and_utc())
}

fn is_auto_backup_due(
    last_backup_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    interval_hours: u32,
) -> bool {
    match last_backup_at {
        None => true,
        Some(last) => {
            let interval = ChronoDuration::hours(i64::from(interval_hours.max(1)));
            now.signed_duration_since(last) >= interval
        }
    }
}

fn parse_and_validate_app_backup(raw_json: &str) -> Result<ParsedAppBackup> {
    if raw_json.len() > MAX_APP_BACKUP_BYTES {
        return Err(CoreError::Parse(format!(
            "backup JSON exceeds maximum size of {MAX_APP_BACKUP_BYTES} bytes"
        )));
    }
    let envelope: Value = serde_json::from_str(raw_json)?;
    let version = envelope
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| CoreError::Parse("backup envelope missing integer version".to_owned()))?;
    if !matches!(version, 1 | 2) {
        return Err(CoreError::Parse(format!(
            "unsupported backup version: {version}"
        )));
    }
    let exported_at = envelope
        .get("exportedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let data = envelope
        .get("data")
        .ok_or_else(|| CoreError::Parse("backup envelope missing data payload".to_owned()))?;
    if !data.is_object() {
        return Err(CoreError::Parse(
            "backup data payload must be a JSON object".to_owned(),
        ));
    }

    let sha256_verified = match envelope.get("sha256").and_then(Value::as_str) {
        Some(expected) => {
            let canonical_bytes = serde_json::to_vec(data)?;
            if !verify_sha256_hex(&canonical_bytes, expected) {
                return Err(CoreError::Parse(
                    "backup SHA-256 checksum mismatch".to_owned(),
                ));
            }
            true
        }
        None => {
            if version == 2 {
                return Err(CoreError::Parse(
                    "v2 backup envelope is missing required sha256 checksum".to_owned(),
                ));
            }
            false
        }
    };

    let has_structured_keys = data.get("settings").is_some()
        || data.get("library").is_some()
        || data.get("download_settings").is_some();

    let settings = if let Some(s) = data.get("settings") {
        s.clone()
    } else if version == 1 && !has_structured_keys {
        data.clone()
    } else {
        Value::Object(serde_json::Map::new())
    };
    let settings_obj = settings.as_object().ok_or_else(|| {
        CoreError::Parse("backup settings payload must be a JSON object".to_owned())
    })?;
    if settings_obj.keys().any(|k| k.trim().is_empty()) {
        return Err(CoreError::Parse(
            "backup settings contains an empty key".to_owned(),
        ));
    }
    if let Some(raw_doh) = settings_obj.get("doh_settings") {
        if raw_doh.is_null() {
            return Err(CoreError::Parse(
                "backup contains null doh_settings".to_owned(),
            ));
        }
        let doh: DohSettings = serde_json::from_value(raw_doh.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed doh_settings: {err}"))
        })?;
        doh.validate()?;
    }
    if let Some(raw_discord) = settings_obj.get("discord_rpc_settings") {
        if raw_discord.is_null() {
            return Err(CoreError::Parse(
                "backup contains null discord_rpc_settings".to_owned(),
            ));
        }
        let _: DiscordRpcSettings = serde_json::from_value(raw_discord.clone()).map_err(|err| {
            CoreError::Parse(format!(
                "backup contains malformed discord_rpc_settings: {err}"
            ))
        })?;
    }
    if let Some(raw_lang) = settings_obj.get(TMDB_LANGUAGE_KEY) {
        if raw_lang.is_null() {
            return Err(CoreError::Parse(
                "backup contains null tmdb_language".to_owned(),
            ));
        }
        let lang: String = serde_json::from_value(raw_lang.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed tmdb_language: {err}"))
        })?;
        if lang.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup contains empty tmdb_language".to_owned(),
            ));
        }
    }
    if let Some(raw_privacy) = settings_obj.get(PRIVACY_SETTINGS_KEY) {
        if raw_privacy.is_null() {
            return Err(CoreError::Parse(
                "backup contains null privacy_filter_settings".to_owned(),
            ));
        }
        let _: PrivacyFilterSettings =
            serde_json::from_value(raw_privacy.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed privacy_filter_settings: {err}"
                ))
            })?;
    }
    if let Some(raw_privacy_stats) = settings_obj.get(PRIVACY_STATS_KEY) {
        if raw_privacy_stats.is_null() {
            return Err(CoreError::Parse(
                "backup contains null privacy_block_stats".to_owned(),
            ));
        }
        let _: StoredPrivacyStats =
            serde_json::from_value(raw_privacy_stats.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed privacy_block_stats: {err}"
                ))
            })?;
    }
    if let Some(raw_addons) = settings_obj.get(STREMIO_ADDONS_KEY) {
        if raw_addons.is_null() {
            return Err(CoreError::Parse(
                "backup contains null stremio_addons".to_owned(),
            ));
        }
        let _: Vec<StremioAddon> = serde_json::from_value(raw_addons.clone()).map_err(|err| {
            CoreError::Parse(format!("backup contains malformed stremio_addons: {err}"))
        })?;
    }
    if let Some(raw_auto_backup) = settings_obj.get(AUTO_BACKUP_SETTINGS_KEY) {
        if raw_auto_backup.is_null() {
            return Err(CoreError::Parse(
                "backup contains null auto_backup_settings".to_owned(),
            ));
        }
        let auto_backup: AutoBackupSettings = serde_json::from_value(raw_auto_backup.clone())
            .map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed auto_backup_settings: {err}"
                ))
            })?;
        auto_backup.validate().map_err(|err| {
            CoreError::Parse(format!(
                "backup contains invalid auto_backup_settings: {err}"
            ))
        })?;
    }
    if let Some(raw_progress) = settings_obj.get(WATCH_PROGRESS_KEY) {
        if raw_progress.is_null() {
            return Err(CoreError::Parse(
                "backup contains null watch_progress_v1".to_owned(),
            ));
        }
        let _: Vec<WatchProgress> =
            serde_json::from_value(raw_progress.clone()).map_err(|err| {
                CoreError::Parse(format!(
                    "backup contains malformed watch_progress_v1: {err}"
                ))
            })?;
    }

    let library: Option<LibraryBackupSnapshot> = match data.get("library") {
        Some(v) if !v.is_null() => {
            let snap: LibraryBackupSnapshot = serde_json::from_value(v.clone())?;
            validate_library_snapshot_preview(&snap)?;
            Some(snap)
        }
        _ => None,
    };

    let download_settings: Option<DownloadSettings> = match data.get("download_settings") {
        Some(v) if !v.is_null() => {
            let ds: DownloadSettings = serde_json::from_value(v.clone())?;
            if ds.download_dir.contains('\0') {
                return Err(CoreError::Parse(
                    "backup download_dir contains invalid null byte".to_owned(),
                ));
            }
            Some(ds)
        }
        _ => None,
    };

    let watch_progress_count = settings_obj
        .get(WATCH_PROGRESS_KEY)
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let preview = AppBackupPreview {
        version,
        exported_at,
        sha256_verified,
        settings_count: settings_obj.len(),
        library_entries_count: library.as_ref().map_or(0, |l| l.entries.len()),
        collections_count: library.as_ref().map_or(0, |l| l.collections.len()),
        watch_progress_count,
        has_download_settings: download_settings.is_some(),
        download_dir_available: true,
    };

    Ok(ParsedAppBackup {
        preview,
        settings,
        library,
        download_settings,
    })
}

fn validate_library_snapshot_preview(snapshot: &LibraryBackupSnapshot) -> Result<()> {
    let mut entry_ids = HashSet::with_capacity(snapshot.entries.len());
    for entry in &snapshot.entries {
        let id = entry.id.trim();
        if id.is_empty() || entry.title.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup library entry has empty id or title".to_owned(),
            ));
        }
        if !entry_ids.insert(id) {
            return Err(CoreError::Parse(format!(
                "backup library contains duplicate entry id '{id}'"
            )));
        }
        if let Some(rating) = entry.rating {
            if !(1..=10).contains(&rating) {
                return Err(CoreError::Parse(format!(
                    "backup library entry '{id}' has out-of-range rating {rating}"
                )));
            }
        }
    }
    let mut col_ids = HashSet::with_capacity(snapshot.collections.len());
    for col in &snapshot.collections {
        let id = col.id.trim();
        if id.is_empty() || col.name.trim().is_empty() {
            return Err(CoreError::Parse(
                "backup library collection has empty id or name".to_owned(),
            ));
        }
        if !col_ids.insert(id) {
            return Err(CoreError::Parse(format!(
                "backup library contains duplicate collection id '{id}'"
            )));
        }
        if col.entry_ids.iter().any(|eid| eid.trim().is_empty()) {
            return Err(CoreError::Parse(format!(
                "backup library collection '{id}' contains an empty entry_id"
            )));
        }
    }
    Ok(())
}

fn write_backup_file_atomic(
    dir: &Path,
    prefix: &str,
    contents: &str,
    now: DateTime<Utc>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let base = format!("{prefix}{}", now.format("%Y-%m-%dT%H-%M-%S"));
    let millis = now.timestamp_subsec_millis();
    let mut target = dir.join(format!("{base}_{millis:03}{BACKUP_EXT}"));
    if target.exists() {
        for attempt in 1_u32..1000 {
            let candidate = dir.join(format!("{base}_{millis:03}_{attempt:03}{BACKUP_EXT}"));
            if !candidate.exists() {
                target = candidate;
                break;
            }
        }
    }
    let seq = BACKUP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".backup-tmp-{}-{seq}.tmp", std::process::id()));
    let write_res = (|| -> Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&tmp_path, &target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(CoreError::from(err));
    }
    Ok(target)
}

fn prune_prefixed_backups(dir: &Path, prefix: &str, keep_count: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            if !e.file_type().ok()?.is_file() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(prefix) && name.ends_with(BACKUP_EXT) {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old_path) in files.into_iter().skip(keep_count.max(1)) {
        let _ = std::fs::remove_file(old_path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_auto_backup_timestamp_accepts_generated_names_and_rejects_others() {
        let stamp =
            parse_auto_backup_timestamp("streambert-auto-backup-2026-12-21T08-30-15_042.json")
                .unwrap();
        assert_eq!(stamp.to_rfc3339(), "2026-12-21T08:30:15+00:00");
        assert!(
            parse_auto_backup_timestamp("streambert-full-backup-2026-12-21T08-30-15_042.json")
                .is_none()
        );
        assert!(parse_auto_backup_timestamp("streambert-auto-backup-bad.json").is_none());
    }

    #[test]
    fn auto_backup_interval_gating_respects_elapsed_duration() {
        let now = DateTime::parse_from_rfc3339("2026-12-21T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert!(is_auto_backup_due(None, now, 24));
        assert!(is_auto_backup_due(
            Some(now - ChronoDuration::hours(24)),
            now,
            24
        ));
        assert!(!is_auto_backup_due(
            Some(now - ChronoDuration::hours(23)),
            now,
            24
        ));
        assert!(is_auto_backup_due(
            Some(now - ChronoDuration::hours(168)),
            now,
            168
        ));
    }

    #[test]
    fn auto_backup_settings_validate_bounds() {
        assert!(AutoBackupSettings::default().validate().is_ok());
        assert!(AutoBackupSettings {
            enabled: true,
            interval_hours: 0,
            max_retained: 5,
        }
        .validate()
        .is_err());
        assert!(AutoBackupSettings {
            enabled: true,
            interval_hours: 24,
            max_retained: 0,
        }
        .validate()
        .is_err());
        assert!(AutoBackupSettings {
            enabled: true,
            interval_hours: MAX_AUTO_BACKUP_INTERVAL_HOURS + 1,
            max_retained: 5,
        }
        .validate()
        .is_err());
        assert!(AutoBackupSettings {
            enabled: true,
            interval_hours: 24,
            max_retained: MAX_AUTO_BACKUP_MAX_RETAINED + 1,
        }
        .validate()
        .is_err());
        assert!(AutoBackupSettings {
            enabled: true,
            interval_hours: 168,
            max_retained: 3,
        }
        .validate()
        .is_ok());
    }
}
