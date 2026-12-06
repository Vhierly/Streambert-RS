use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use streambert_core::discover::MediaKind;
use url::Url;

use crate::error::{DownloadError, Result};

/// Underlying transport kind for a queued download.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadKind {
    Http,
    Hls,
    Magnet,
}

impl DownloadKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Hls => "hls",
            Self::Magnet => "magnet",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "hls" => Self::Hls,
            "magnet" => Self::Magnet,
            _ => Self::Http,
        }
    }
}

/// Persistent lifecycle state of a download job.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl DownloadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "downloading" => Self::Downloading,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }
}

/// Persisted offline download job record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadJob {
    pub id: String,
    pub title: String,
    pub url: String,
    pub referer: Option<String>,
    pub kind: DownloadKind,
    pub status: DownloadStatus,
    pub media_kind: Option<MediaKind>,
    pub tmdb_id: Option<u64>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    #[serde(default)]
    pub file_idx: Option<usize>,
    pub poster_path: Option<String>,
    pub output_path: String,
    pub bytes_downloaded: u64,
    pub total_bytes: Option<u64>,
    pub segments_done: u32,
    pub segments_total: Option<u32>,
    #[serde(default)]
    pub peers: u32,
    #[serde(default)]
    pub speed_bps: u64,
    pub retries: u32,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Payload for queuing a single movie or episode download.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnqueueDownloadRequest {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub media_kind: Option<MediaKind>,
    #[serde(default)]
    pub tmdb_id: Option<u64>,
    #[serde(default)]
    pub season: Option<u32>,
    #[serde(default)]
    pub episode: Option<u32>,
    #[serde(default)]
    pub file_idx: Option<usize>,
    #[serde(default)]
    pub poster_path: Option<String>,
}

/// Persistent download queue configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadSettings {
    pub download_dir: String,
    pub max_concurrent: u8,
    pub disk_quota_mb: u64,
}

impl DownloadSettings {
    /// Builds default settings rooted under the given application data directory.
    pub fn default_for_dir(app_data_dir: &Path) -> Self {
        Self {
            download_dir: default_download_dir(app_data_dir)
                .to_string_lossy()
                .into_owned(),
            max_concurrent: 2,
            disk_quota_mb: 0,
        }
    }

    /// Clamps concurrency to `1..=4` and trims download directory whitespace.
    pub fn normalized(mut self, fallback_dir: &Path) -> Self {
        self.max_concurrent = self.max_concurrent.clamp(1, 4);
        let trimmed = self.download_dir.trim();
        if trimmed.is_empty() {
            self.download_dir = default_download_dir(fallback_dir)
                .to_string_lossy()
                .into_owned();
        } else {
            self.download_dir = trimmed.to_owned();
        }
        self
    }

    /// Returns the configured disk quota in bytes, or `None` when unlimited (`0`).
    pub fn quota_bytes(&self) -> Option<u64> {
        if self.disk_quota_mb == 0 {
            None
        } else {
            Some(self.disk_quota_mb.saturating_mul(1024 * 1024))
        }
    }
}

/// Availability of optional external download and remux utilities.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadToolsStatus {
    pub ffmpeg_available: bool,
    pub ffmpeg_path: Option<String>,
    pub yt_dlp_available: bool,
    pub yt_dlp_path: Option<String>,
}

/// Complete download queue state returned to the UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadQueueSnapshot {
    pub jobs: Vec<DownloadJob>,
    pub settings: DownloadSettings,
    pub disk_used_bytes: u64,
    pub disk_quota_bytes: Option<u64>,
    pub tools: DownloadToolsStatus,
}

/// Default directory where downloaded media files are saved.
pub fn default_download_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("downloads")
}

/// Validates that a download target uses `http://` or `https://` with a host.
pub fn validate_download_url(raw: &str) -> Result<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DownloadError::InvalidUrl("URL cannot be empty".to_owned()));
    }
    let parsed = Url::parse(trimmed).map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(DownloadError::UnsupportedProtocol(scheme));
    }
    if parsed.host_str().unwrap_or_default().is_empty() {
        return Err(DownloadError::InvalidUrl("URL missing host".to_owned()));
    }
    Ok(parsed)
}

/// Validates HTTP, HTTPS, or BitTorrent `magnet:?` download sources.
pub fn validate_download_source(raw: &str) -> Result<(String, DownloadKind)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DownloadError::InvalidUrl("URL cannot be empty".to_owned()));
    }
    if trimmed.to_ascii_lowercase().starts_with("magnet:?") {
        let enriched = streambert_media::torrent::enrich_magnet_uri(trimmed)
            .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
        return Ok((enriched, DownloadKind::Magnet));
    }
    let parsed = validate_download_url(trimmed)?;
    let kind = infer_download_kind(&parsed);
    Ok((parsed.to_string(), kind))
}

/// Detects whether the validated URL targets an HLS playlist.
pub fn infer_download_kind(url: &Url) -> DownloadKind {
    let path_lower = url.path().to_ascii_lowercase();
    let full_lower = url.as_str().to_ascii_lowercase();
    if path_lower.ends_with(".m3u8") || full_lower.contains(".m3u8?") {
        DownloadKind::Hls
    } else {
        DownloadKind::Http
    }
}

/// Sanitizes an untrusted filename into a safe single-segment filename.
pub fn sanitize_filename(raw: &str, fallback_stem: &str, default_ext: &str) -> String {
    let last_segment = raw
        .trim()
        .split(['/', '\\'])
        .rfind(|part| !part.trim().is_empty())
        .unwrap_or("")
        .replace("..", "_");

    let cleaned = strip_unsafe_chars(&last_segment);
    let cleaned = cleaned.trim_matches(['.', ' ', '_']);

    let ext_clean = strip_unsafe_chars(default_ext.trim_start_matches('.'));
    let ext = if ext_clean.is_empty() {
        "mp4".to_owned()
    } else {
        ext_clean
    };

    let (stem, chosen_ext) = split_safe_extension(cleaned, &ext);
    let final_stem = if stem.is_empty() {
        let fb = strip_unsafe_chars(fallback_stem);
        let fb = fb.trim_matches(['.', ' ', '_']);
        if fb.is_empty() {
            "download".to_owned()
        } else {
            truncate_chars(fb, 100)
        }
    } else {
        truncate_chars(stem, 100)
    };

    format!("{final_stem}.{chosen_ext}")
}

fn split_safe_extension<'a>(name: &'a str, default_ext: &str) -> (&'a str, String) {
    if let Some((stem, ext)) = name.rsplit_once('.') {
        let clean_ext = ext.trim();
        let valid_ext = !clean_ext.is_empty()
            && clean_ext.len() <= 6
            && clean_ext.chars().all(|c| c.is_ascii_alphanumeric());
        if valid_ext && !stem.trim().is_empty() {
            return (stem.trim_matches(['.', ' ', '_']), clean_ext.to_ascii_lowercase());
        }
    }
    (name, default_ext.to_ascii_lowercase())
}

fn strip_unsafe_chars(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}
