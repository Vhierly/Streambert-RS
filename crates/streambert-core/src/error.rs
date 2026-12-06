use thiserror::Error;

/// Crate-wide error type for `streambert-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("storage error: {0}")]
    Storage(String),

    #[error("secret store error: {0}")]
    SecretStore(String),

    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("dns error: {0}")]
    Dns(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("unauthorized (HTTP {0})")]
    Unauthorized(u16),

    #[error("HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("parse error: {0}")]
    Parse(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<rusqlite::Error> for CoreError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Storage(err.to_string())
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(err: serde_json::Error) -> Self {
        Self::Parse(err.to_string())
    }
}

/// Convenience result alias using [`CoreError`].
pub type Result<T> = std::result::Result<T, CoreError>;
