use thiserror::Error;

/// Crate-wide error type for `streambert-library`.
#[derive(Debug, Error)]
pub enum LibraryError {
    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("library resource not found: {0}")]
    NotFound(String),

    #[error("import parse error: {0}")]
    Import(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("authentication required for {0}")]
    AuthRequired(String),

    #[error("OAuth error: {0}")]
    OAuth(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error(transparent)]
    Core(#[from] streambert_core::error::CoreError),
}

impl From<serde_json::Error> for LibraryError {
    fn from(err: serde_json::Error) -> Self {
        Self::InvalidInput(err.to_string())
    }
}

/// Convenience result alias using [`LibraryError`].
pub type Result<T> = std::result::Result<T, LibraryError>;
