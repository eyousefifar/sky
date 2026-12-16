//! Error type shared by the speech engines.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SpeechError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("audio error: {0}")]
    Audio(String),
    #[error("process error: {0}")]
    Process(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("http error: {0}")]
    Http(String),
    #[error("unavailable: {0}")]
    Unavailable(String),
    #[error("asr error: {0}")]
    Asr(String),
    #[error("tts error: {0}")]
    Tts(String),
    #[error("cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, SpeechError>;
