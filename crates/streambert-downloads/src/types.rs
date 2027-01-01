use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use streambert_core::discover::MediaKind;
use streambert_core::url_guard::{validate_http_url, UrlPolicy};
use url::Url;

use crate::error::{DownloadError, Result};

pub(crate) const KNOWN_MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "webm", "mov", "m4v", "avi", "ts", "m2ts", "mpg", "mpeg", "flv", "wmv", "ogg",
    "ogv", "mp3", "aac", "flac", "wav", "m4a", "opus", "srt", "vtt", "ass", "ssa",
];

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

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

    pub fn from_str_strict(raw: &str) -> std::result::Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "http" => Ok(Self::Http),
            "hls" => Ok(Self::Hls),
            "magnet" => Ok(Self::Magnet),
            other => Err(format!("unknown download kind: {other}")),
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        Self::from_str_strict(raw).unwrap_or(Self::Http)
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

    pub fn from_str_strict(raw: &str) -> std::result::Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "downloading" => Ok(Self::Downloading),
            "paused" => Ok(Self::Paused),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown download status: {other}")),
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        Self::from_str_strict(raw).unwrap_or(Self::Queued)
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
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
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
    #[serde(default)]
    pub speed_limit_kbps: u64,
    #[serde(default)]
    pub auto_resume_on_startup: bool,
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
            speed_limit_kbps: 0,
            auto_resume_on_startup: false,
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

    /// Returns the configured download speed limit in bytes per second, or `None` when unlimited (`0`).
    pub fn speed_limit_bps(&self) -> Option<u64> {
        if self.speed_limit_kbps == 0 {
            None
        } else {
            Some(self.speed_limit_kbps.saturating_mul(1024))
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
    validate_download_source_with_policy(raw, UrlPolicy::AllowLoopbackForTests)
}

/// Validates HTTP, HTTPS, or BitTorrent `magnet:?` download sources under the given [`UrlPolicy`].
pub fn validate_download_source_with_policy(
    raw: &str,
    policy: UrlPolicy,
) -> Result<(String, DownloadKind)> {
    validate_download_source_with_policy_and_filter(raw, policy, |_| true)
}

/// Validates HTTP, HTTPS, or BitTorrent `magnet:?` download sources under [`UrlPolicy`] and a magnet URL filter.
pub fn validate_download_source_with_policy_and_filter<F>(
    raw: &str,
    policy: UrlPolicy,
    allow_magnet_url: F,
) -> Result<(String, DownloadKind)>
where
    F: FnMut(&str) -> bool,
{
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DownloadError::InvalidUrl("URL cannot be empty".to_owned()));
    }
    if trimmed.to_ascii_lowercase().starts_with("magnet:?") {
        let enriched =
            streambert_media::torrent::enrich_magnet_uri_with_filter(trimmed, allow_magnet_url)
                .map_err(|e| DownloadError::InvalidUrl(e.to_string()))?;
        return Ok((enriched, DownloadKind::Magnet));
    }
    let parsed = validate_download_url(trimmed)?;
    validate_http_url(parsed.as_str(), false, policy)?;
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

/// Sanitizes an untrusted filename or media title into a safe single-segment filename.
pub fn sanitize_filename(raw: &str, fallback_stem: &str, default_ext: &str) -> String {
    let without_traversal = raw.trim().replace("..", "_");
    let cleaned = strip_unsafe_chars(&without_traversal);
    let cleaned = cleaned.trim_matches(['.', ' ', '_']);

    let ext_clean = strip_unsafe_chars(default_ext.trim_start_matches('.')).to_ascii_lowercase();
    let ext = if ext_clean.is_empty() {
        "mp4".to_owned()
    } else {
        ext_clean
    };

    let (stem, chosen_ext) = split_safe_extension(cleaned, &ext);
    let mut final_stem = if stem.is_empty() {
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

    if is_windows_reserved_name(&final_stem) {
        final_stem.push_str("_file");
    }

    format!("{final_stem}.{chosen_ext}")
}

fn split_safe_extension<'a>(name: &'a str, default_ext: &str) -> (&'a str, String) {
    if let Some((stem, ext)) = name.rsplit_once('.') {
        let clean_ext = ext.trim().to_ascii_lowercase();
        let is_known_ext = !clean_ext.is_empty()
            && (clean_ext == default_ext || KNOWN_MEDIA_EXTENSIONS.contains(&clean_ext.as_str()));
        if is_known_ext && !stem.trim_matches(['.', ' ', '_']).is_empty() {
            return (stem.trim_matches(['.', ' ', '_']), clean_ext);
        }
    }
    (name, default_ext.to_ascii_lowercase())
}

fn is_windows_reserved_name(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem);
    WINDOWS_RESERVED_NAMES
        .iter()
        .any(|reserved| base.eq_ignore_ascii_case(reserved))
}

fn strip_unsafe_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        if c.is_control()
            || matches!(
                c,
                '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'
            )
        {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    let joined = out.split_whitespace().collect::<Vec<_>>().join("_");
    let mut collapsed = String::with_capacity(joined.len());
    let mut prev_underscore = false;
    for c in joined.chars() {
        if c == '_' {
            if !prev_underscore {
                collapsed.push('_');
                prev_underscore = true;
            }
        } else {
            collapsed.push(c);
            prev_underscore = false;
        }
    }
    collapsed
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}
