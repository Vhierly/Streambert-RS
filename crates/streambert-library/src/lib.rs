pub mod error;
pub mod importers;
pub mod oauth;
pub mod stats;
pub mod store;
pub mod types;

pub use error::{LibraryError, Result};
pub use importers::import_into_store;
pub use oauth::{
    disconnect_provider, exchange_authorization_code, generate_pkce_pair, get_sync_statuses,
    start_loopback_oauth, sync_provider, sync_provider_from_endpoints, OAuthEndpoints,
    PendingOAuthSession, StartedLoopbackOAuth,
};
pub use stats::{build_airing_calendar, compute_library_stats};
pub use store::LibraryStore;
pub use types::{
    AiringCalendarItem, CustomCollection, GenreStat, ImportFormat, ImportSummary, LibraryEntry,
    LibraryStats, LibraryStatus, OAuthStartResult, StatusCounts, SyncProvider, SyncProviderStatus,
    SyncRunResult, UpsertLibraryEntryRequest,
};
