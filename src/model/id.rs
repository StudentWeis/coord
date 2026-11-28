use crate::error::{CoordinationError, Result};
use crate::time_util::session_timestamp_prefix;
use chrono::{DateTime, Utc};

pub(crate) fn validate_session_id(session_id: &str) -> Result<&str> {
    let bytes = session_id.as_bytes();
    let valid = !bytes.is_empty()
        && bytes.len() <= 128
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if !valid {
        return Err(CoordinationError::new(
            "session id must contain only letters, digits, dot, underscore, or hyphen",
        ));
    }
    Ok(session_id)
}

pub(crate) fn generate_session_id(now: DateTime<Utc>) -> Result<String> {
    let mut random = [0u8; 4];
    getrandom::fill(&mut random)
        .map_err(|e| CoordinationError::new(format!("cannot generate random session ID: {e}")))?;
    let prefix = session_timestamp_prefix(now);
    Ok(format!(
        "{prefix}-{:02x}{:02x}{:02x}{:02x}",
        random[0], random[1], random[2], random[3]
    ))
}

pub(crate) fn validate_agent_name(agent: &str) -> Result<&str> {
    if agent.trim().is_empty() || agent.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CoordinationError::new(
            "agent must be a non-empty name without whitespace or control characters",
        ));
    }
    Ok(agent)
}

pub(crate) fn validate_agent_session_id(value: &str) -> Result<&str> {
    if value.trim().is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CoordinationError::new(
            "agent_session_id must be a non-empty ID without whitespace or control characters",
        ));
    }
    Ok(value)
}

pub(crate) fn is_valid_git_oid(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
