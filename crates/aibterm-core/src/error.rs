use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AibError {
    #[error("{0}")]
    Message(String),
    #[error("session not found: {0}")]
    SessionNotFound(String),
    #[error("checkpoint not found: {0}")]
    CheckpointNotFound(String),
    #[error("layout not found: {0}")]
    LayoutNotFound(String),
    #[error("harness not available: {0}")]
    HarnessUnavailable(String),
    #[error("auth failed")]
    AuthFailed,
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl AibError {
    pub fn msg(s: impl Into<String>) -> Self {
        Self::Message(s.into())
    }
}

pub type AibResult<T> = Result<T, AibError>;
