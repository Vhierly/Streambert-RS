export interface AppBackupExport {
  backup_json: string;
  saved_path: string;
  file_name: string;
  settings_count: number;
  library_entries_count: number;
  collections_count: number;
  sha256: string;
}

export interface AppBackupPreview {
  version: number;
  exported_at: string;
  sha256_verified: boolean;
  settings_count: number;
  library_entries_count: number;
  collections_count: number;
  watch_progress_count: number;
  has_download_settings: boolean;
  download_dir_available: boolean;
}

export interface AppBackupRestoreResult {
  settings_restored: number;
  library_entries_restored: number;
  collections_restored: number;
  safety_backup_path: string;
}

export interface LocalBackupEntry {
  file_name: string;
  size_bytes: number;
  modified_at: string;
}

export interface AutoBackupSettings {
  enabled: boolean;
  interval_hours: number;
  max_retained: number;
}
