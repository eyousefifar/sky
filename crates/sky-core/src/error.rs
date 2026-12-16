use thiserror::Error;

#[derive(Debug, Error)]
pub enum SkyError {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("invalid action: {0}")]
    Action(#[from] crate::action::ActionError),
    #[error("cancelled")]
    Cancelled,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("backend error: {0}")]
    Backend(String),
    #[error("permission denied: {0}")]
    Permission(String),
    #[error("not available: {0}")]
    Unavailable(String),
}

pub type Result<T> = std::result::Result<T, SkyError>;
