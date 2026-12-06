use thiserror::Error;

/// Crate-wide error type for `streambert-downloads`.
#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("invalid download URL: {0}")]
    InvalidUrl(String),

    #[error("unsupported URL protocol: {0}")]
    UnsupportedProtocol(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error(
        "disk quota exceeded: needs {required_bytes} bytes, only {available_bytes} bytes available"
    )]
    QuotaExceeded {
        required_bytes: u64,
        available_bytes: u64,
    },

    #[error("download job not found: {0}")]
    JobNotFound(String),

    #[error("HTTP error: {0}")]
    Http(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error(transparent)]
    Core(#[from] streambert_core::error::CoreError),

    #[error("required external tool not found: {0}")]
    ToolMissing(String),

    #[error("download cancelled")]
    Cancelled,
}

impl DownloadError {
    /// Formats a `reqwest::Error` including its source chain so redirect/SSRF causes remain visible.
    pub fn from_reqwest(err: &reqwest::Error) -> Self {
        use std::error::Error as _;
        let mut msg = err.to_string();
        let mut cur = err.source();
        while let Some(src) = cur {
            let s = src.to_string();
            if !msg.contains(&s) {
                msg.push_str(": ");
                msg.push_str(&s);
            }
            cur = src.source();
        }
        Self::Http(msg)
    }
}

impl From<serde_json::Error> for DownloadError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidInput(err.to_string())
    }
}

/// Convenience result alias using [`DownloadError`].
pub type Result<T> = std::result::Result<T, DownloadError>;
