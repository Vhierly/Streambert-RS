use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use streambert_core::discover::MediaKind;

/// Five-state Library 2.0 watch status.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum LibraryStatus {
    Watching,
    PlanToWatch,
    Completed,
    OnHold,
    Dropped,
}

impl LibraryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Watching => "watching",
            Self::PlanToWatch => "plan_to_watch",
            Self::Completed => "completed",
            Self::OnHold => "on_hold",
            Self::Dropped => "dropped",
        }
    }

    pub fn from_str_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "watching" | "current" | "repeating" | "rewatching" => Some(Self::Watching),
            "plan_to_watch" | "planning" | "plan to watch" => Some(Self::PlanToWatch),
            "completed" => Some(Self::Completed),
            "on_hold" | "on-hold" | "paused" => Some(Self::OnHold),
            "dropped" => Some(Self::Dropped),
            _ => None,
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        Self::from_str_strict(raw).unwrap_or(Self::PlanToWatch)
    }
}

/// Persistent movie, series, or anime entry in Library 2.0.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryEntry {
    pub id: String,
    pub media_kind: MediaKind,
    pub tmdb_id: Option<u64>,
    pub external_id: Option<String>,
    pub title: String,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub status: LibraryStatus,
    pub rating: Option<u8>,
    pub episodes_watched: u32,
    pub total_episodes: Option<u32>,
    pub runtime_mins: Option<u32>,
    pub genres: Vec<String>,
    pub next_air_date: Option<String>,
    pub notes: Option<String>,
    pub source: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request payload to create or update a [`LibraryEntry`].
///
/// On update, optional metadata fields (`tmdb_id`, `external_id`, `poster_path`,
/// `backdrop_path`, `total_episodes`, `runtime_mins`) preserve existing values
/// when passed as `None`; nullable fields such as `rating`, `notes`, and
/// `next_air_date` are replaced and cleared by `None`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpsertLibraryEntryRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub media_kind: MediaKind,
    #[serde(default)]
    pub tmdb_id: Option<u64>,
    #[serde(default)]
    pub external_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub poster_path: Option<String>,
    #[serde(default)]
    pub backdrop_path: Option<String>,
    pub status: LibraryStatus,
    #[serde(default)]
    pub rating: Option<u8>,
    #[serde(default)]
    pub episodes_watched: u32,
    #[serde(default)]
    pub total_episodes: Option<u32>,
    #[serde(default)]
    pub runtime_mins: Option<u32>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub next_air_date: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

impl UpsertLibraryEntryRequest {
    /// Converts an existing [`LibraryEntry`] into an update request.
    pub fn from_entry(entry: &LibraryEntry) -> Self {
        Self {
            id: Some(entry.id.clone()),
            media_kind: entry.media_kind,
            tmdb_id: entry.tmdb_id,
            external_id: entry.external_id.clone(),
            title: entry.title.clone(),
            poster_path: entry.poster_path.clone(),
            backdrop_path: entry.backdrop_path.clone(),
            status: entry.status,
            rating: entry.rating,
            episodes_watched: entry.episodes_watched,
            total_episodes: entry.total_episodes,
            runtime_mins: entry.runtime_mins,
            genres: entry.genres.clone(),
            next_air_date: entry.next_air_date.clone(),
            notes: entry.notes.clone(),
            source: Some(entry.source.clone()),
        }
    }

    /// Derives a canonical deduplicating ID for TMDB, external IDs, or manual titles.
    pub fn canonical_id(&self) -> String {
        if let Some(id) = self.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return id.to_owned();
        }
        let kind = match self.media_kind {
            MediaKind::Movie => "movie",
            MediaKind::Tv => "tv",
        };
        if let Some(tmdb) = self.tmdb_id {
            return format!("tmdb:{kind}:{tmdb}");
        }
        if let Some(ext) = self
            .external_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("ext:{kind}:{}", ext.to_ascii_lowercase());
        }
        manual_canonical_id(kind, self.title.trim())
    }
}

/// Derives the collision-resistant manual title ID. Every title (ASCII or not) carries an
/// 8-hex digest of its kind and lowercased full title so punctuation cannot collapse entries.
pub(crate) fn manual_canonical_id(kind: &str, title: &str) -> String {
    let lower = title.trim().to_lowercase();
    let slug = manual_slug(&lower);
    let digest = Sha256::digest(format!("{kind}:{lower}").as_bytes());
    let hash_hex = hex_prefix(&digest, 8);
    if slug.is_empty() {
        format!("custom:{kind}:h-{hash_hex}")
    } else {
        format!("custom:{kind}:{slug}-{hash_hex}")
    }
}

/// Pre-v5 manual ID shape without the digest suffix; used only to locate legacy rows.
pub(crate) fn legacy_manual_canonical_id(kind: &str, title: &str) -> String {
    let slug = manual_slug(&title.trim().to_lowercase());
    format!("custom:{kind}:{slug}")
}

fn manual_slug(lower: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for c in lower.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    slug.trim_matches('-').to_owned()
}

fn hex_prefix(bytes: &[u8], count: usize) -> String {
    let mut out = String::with_capacity(count * 2);
    for b in bytes.iter().take(count) {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// User-defined collection grouping library entry IDs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomCollection {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub entry_ids: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Upcoming episode or release entry displayed in the airing calendar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiringCalendarItem {
    pub entry_id: String,
    pub title: String,
    pub media_kind: MediaKind,
    pub status: LibraryStatus,
    pub air_date: String,
    pub poster_path: Option<String>,
    pub episodes_watched: u32,
    pub total_episodes: Option<u32>,
}

/// Aggregated genre count for library stats.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenreStat {
    pub genre: String,
    pub count: usize,
}

/// Per-status count summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct StatusCounts {
    pub watching: usize,
    pub plan_to_watch: usize,
    pub completed: usize,
    pub on_hold: usize,
    pub dropped: usize,
}

/// Computed watch history and library statistics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryStats {
    pub total_entries: usize,
    pub movies_count: usize,
    pub tv_count: usize,
    pub status_counts: StatusCounts,
    pub total_episodes_watched: u64,
    pub estimated_watch_hours: f64,
    pub average_rating: Option<f64>,
    pub top_genres: Vec<GenreStat>,
}

/// Supported external library export formats.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    ImdbCsv,
    LetterboxdCsv,
    MalXml,
}

/// Result counts produced by an import pass.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportSummary {
    pub format: ImportFormat,
    pub imported: usize,
    pub updated: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// Cloud sync providers supported via OAuth 2.0 PKCE.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SyncProvider {
    AniList,
    Trakt,
}

impl SyncProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AniList => "anilist",
            Self::Trakt => "trakt",
        }
    }
}

/// Default completion percentage threshold for automatic Library 2.0 updates and scrobbling.
pub const DEFAULT_COMPLETION_THRESHOLD_PCT: u8 = 85;
/// Minimum allowed completion percentage threshold.
pub const MIN_COMPLETION_THRESHOLD_PCT: u8 = 50;
/// Maximum allowed completion percentage threshold.
pub const MAX_COMPLETION_THRESHOLD_PCT: u8 = 99;

fn default_completion_threshold_pct() -> u8 {
    DEFAULT_COMPLETION_THRESHOLD_PCT
}

fn default_true() -> bool {
    true
}

/// Persisted watch-completion and cloud auto-scrobble preferences.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScrobbleSettings {
    #[serde(default = "default_completion_threshold_pct")]
    pub completion_threshold_pct: u8,
    #[serde(default = "default_true")]
    pub auto_update_library: bool,
    #[serde(default)]
    pub auto_scrobble_anilist: bool,
    #[serde(default)]
    pub auto_scrobble_trakt: bool,
}

impl Default for ScrobbleSettings {
    fn default() -> Self {
        Self {
            completion_threshold_pct: DEFAULT_COMPLETION_THRESHOLD_PCT,
            auto_update_library: true,
            auto_scrobble_anilist: false,
            auto_scrobble_trakt: false,
        }
    }
}

impl ScrobbleSettings {
    /// Clamps `completion_threshold_pct` to the supported `[50, 99]` range.
    pub fn normalized(self) -> Self {
        Self {
            completion_threshold_pct: self
                .completion_threshold_pct
                .clamp(MIN_COMPLETION_THRESHOLD_PCT, MAX_COMPLETION_THRESHOLD_PCT),
            ..self
        }
    }

    /// Returns whether automatic outbound scrobbling is enabled for `provider`.
    pub fn auto_scrobble_enabled(&self, provider: SyncProvider) -> bool {
        match provider {
            SyncProvider::AniList => self.auto_scrobble_anilist,
            SyncProvider::Trakt => self.auto_scrobble_trakt,
        }
    }
}

/// Outbound scrobble payload kind stored in the SQLite retry queue.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ScrobbleSyncKind {
    Watch,
    Rating,
    LibraryUpdate,
}

impl ScrobbleSyncKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Watch => "watch",
            Self::Rating => "rating",
            Self::LibraryUpdate => "library_update",
        }
    }

    pub fn from_str_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "watch" => Some(Self::Watch),
            "rating" => Some(Self::Rating),
            "library_update" => Some(Self::LibraryUpdate),
            _ => None,
        }
    }
}

/// Persisted outbound scrobble item waiting to be pushed to AniList or Trakt.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScrobbleQueueItem {
    pub id: String,
    pub provider: SyncProvider,
    pub dedup_key: String,
    pub sync_kind: ScrobbleSyncKind,
    pub media_kind: MediaKind,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub anilist_id: Option<u64>,
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episodes_watched: u32,
    pub status: LibraryStatus,
    pub rating: Option<u8>,
    pub watched_at: i64,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Request payload to enqueue or deduplicate an outbound scrobble item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnqueueScrobbleRequest {
    pub provider: SyncProvider,
    pub dedup_key: String,
    pub sync_kind: ScrobbleSyncKind,
    pub media_kind: MediaKind,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub anilist_id: Option<u64>,
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episodes_watched: u32,
    pub status: LibraryStatus,
    pub rating: Option<u8>,
    pub watched_at: i64,
}

/// Input metadata passed when playback crosses the completion threshold.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchCompletionInput {
    pub media_kind: MediaKind,
    pub tmdb_id: u64,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub title: Option<String>,
    pub poster_path: Option<String>,
    pub backdrop_path: Option<String>,
    pub imdb_id: Option<String>,
    pub anilist_id: Option<u64>,
    pub is_anime: bool,
    pub total_episodes: Option<u32>,
    pub runtime_mins: Option<u32>,
    pub watched_at: i64,
}

/// Result returned by [`crate::LibraryStore::record_watch_completion`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WatchCompletionOutcome {
    pub already_completed: bool,
    pub library_entry: Option<LibraryEntry>,
    pub queued_providers: Vec<SyncProvider>,
}

/// Counts returned after flushing queued outbound scrobbles.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScrobbleFlushResult {
    pub pushed: usize,
    pub failed: usize,
    pub remaining: usize,
}

/// Connection and sync metadata for one cloud provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncProviderStatus {
    pub provider: SyncProvider,
    pub connected: bool,
    pub last_synced_at: Option<i64>,
    pub last_summary: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub auto_scrobble: bool,
    #[serde(default)]
    pub pending_scrobbles: usize,
    #[serde(default)]
    pub last_scrobble_at: Option<i64>,
    #[serde(default)]
    pub last_scrobble_error: Option<String>,
    #[serde(default)]
    pub account_name: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub has_refresh_token: bool,
    #[serde(default)]
    pub needs_reauth: bool,
}

/// Authorize URL & loopback callback info returned to start OAuth 2.0 PKCE.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthStartResult {
    pub provider: SyncProvider,
    pub authorize_url: String,
    pub redirect_uri: String,
    pub state: String,
}

/// Summary returned after syncing lists from a cloud provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncRunResult {
    pub provider: SyncProvider,
    pub imported: usize,
    pub updated: usize,
    pub synced_at: i64,
    #[serde(default)]
    pub pushed: usize,
    #[serde(default)]
    pub push_failed: usize,
}

/// Persisted non-secret sync metadata record for a cloud provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMetadataRecord {
    pub provider: SyncProvider,
    pub last_synced_at: i64,
    pub last_summary: String,
}

/// Serializable Library 2.0 backup snapshot containing entries, collections, and sync metadata (no secrets/tokens).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryBackupSnapshot {
    pub entries: Vec<LibraryEntry>,
    pub collections: Vec<CustomCollection>,
    #[serde(default)]
    pub sync_states: Vec<SyncMetadataRecord>,
    #[serde(default)]
    pub scrobble_settings: Option<ScrobbleSettings>,
}

/// Counts returned after restoring a [`LibraryBackupSnapshot`].
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryRestoreStats {
    pub entries_restored: usize,
    pub collections_restored: usize,
}
