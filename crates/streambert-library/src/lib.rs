pub mod error;
pub mod importers;
pub mod oauth;
pub mod stats;
pub mod store;
pub mod types;

pub use error::{LibraryError, Result};
pub use importers::import_into_store;
pub use oauth::{
    disconnect_provider, enrich_account_name, exchange_authorization_code,
    exchange_authorization_code_with_arc, exchange_authorization_code_with_arc_and_secret,
    exchange_authorization_code_with_policy, flush_scrobble_queue_for_provider_with_arc,
    flush_scrobble_queue_for_provider_with_policy, flush_scrobble_queue_from_endpoints,
    generate_pkce_pair, get_sync_statuses, refresh_access_token, start_loopback_oauth,
    start_loopback_oauth_on_port, start_loopback_oauth_with_policy, sync_provider,
    sync_provider_from_endpoints, sync_provider_from_endpoints_with_arc,
    sync_provider_from_endpoints_with_policy, sync_provider_with_arc, OAuthEndpoints,
    PendingOAuthSession, StartedLoopbackOAuth, PRODUCTION_LOOPBACK_PORT,
};
pub use stats::{build_airing_calendar, compute_library_stats};
pub use store::{BatchImportOutcome, ImportMergePolicy, LibraryStore};
pub use types::{
    AiringCalendarItem, CustomCollection, EnqueueScrobbleRequest, GenreStat, ImportFormat,
    ImportSummary, LibraryBackupSnapshot, LibraryEntry, LibraryRestoreStats, LibraryStats,
    LibraryStatus, OAuthStartResult, ScrobbleFlushResult, ScrobbleQueueItem, ScrobbleSettings,
    ScrobbleSyncKind, StatusCounts, SyncMetadataRecord, SyncProvider, SyncProviderStatus,
    SyncRunResult, UpsertLibraryEntryRequest, WatchCompletionInput, WatchCompletionOutcome,
    DEFAULT_COMPLETION_THRESHOLD_PCT, MAX_COMPLETION_THRESHOLD_PCT, MIN_COMPLETION_THRESHOLD_PCT,
};
