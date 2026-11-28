use serde_json::Value;
use std::fmt;

/// Convenience result alias returning [`CoordinationError`].
pub type Result<T> = std::result::Result<T, CoordinationError>;

/// Structured coordination error with machine-readable code and optional JSON details.
#[derive(Debug, Clone)]
pub struct CoordinationError {
    /// Machine-readable error code (e.g. `coordination-error` or `git-error`).
    pub code: &'static str,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional structured JSON payload attached to the error.
    pub details: Option<Value>,
}

impl CoordinationError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            code: "coordination-error",
            message: message.into(),
            details: None,
        }
    }

    pub(crate) fn with_code(
        code: &'static str,
        message: impl Into<String>,
        details: Option<Value>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            details,
        }
    }
}

impl fmt::Display for CoordinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CoordinationError {}

impl From<std::io::Error> for CoordinationError {
    fn from(err: std::io::Error) -> Self {
        Self::new(err.to_string())
    }
}
