use thiserror::Error;

/// Crate-wide error type for `streambert-media`.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("invalid media URL: {0}")]
    InvalidUrl(String),

    #[error("invalid Stremio addon: {0}")]
    InvalidAddon(String),

    #[error("media resource not found: {0}")]
    NotFound(String),

    #[error("unsupported media format: {0}")]
    UnsupportedFormat(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("HTTP {status}: {body}")]
    HttpStatus { status: u16, body: String },

    #[error("parse error: {0}")]
    Parse(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("external player error: {0}")]
    Process(String),

    #[error(transparent)]
    Core(#[from] streambert_core::error::CoreError),
}

impl From<serde_json::Error> for MediaError {
    fn from(err: serde_json::Error) -> Self {
        Self::Parse(err.to_string())
    }
}

/// Convenience result alias using [`MediaError`].
pub type Result<T> = std::result::Result<T, MediaError>;
