use serde_json::Value;
use std::fmt;

pub type Result<T> = std::result::Result<T, CoordinationError>;

#[derive(Debug, Clone)]
pub struct CoordinationError {
    pub code: &'static str,
    pub message: String,
    pub details: Option<Value>,
}

impl CoordinationError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: "coordination-error",
            message: message.into(),
            details: None,
        }
    }

    pub fn with_code(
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
