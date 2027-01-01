pub mod error;
pub mod hls;
pub mod http_dl;
pub mod magnet_dl;
pub mod manager;
pub(crate) mod persist;
pub mod quota;
pub mod store;
pub mod throttle;
pub mod tools;
pub mod types;

pub use error::{DownloadError, Result};
pub use manager::{normalize_for_prefix_cmp, DownloadManager};
pub use quota::{DirUsageTracker, TrackedDir};
pub use store::DownloadStore;
pub use streambert_core::url_guard::UrlPolicy;
pub use throttle::BandwidthLimiter;
pub use tools::detect_download_tools;
pub use types::{
    DownloadJob, DownloadKind, DownloadQueueSnapshot, DownloadSettings, DownloadStatus,
    DownloadToolsStatus, EnqueueDownloadRequest,
};
