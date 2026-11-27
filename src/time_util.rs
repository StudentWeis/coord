use crate::error::{CoordinationError, Result};
use chrono::{DateTime, Datelike, FixedOffset, Local, Offset, SecondsFormat, TimeZone, Utc};
use std::str::FromStr;

pub fn utc_now() -> DateTime<Utc> {
    Utc::now()
}

pub fn display_offset(at: DateTime<Utc>) -> FixedOffset {
    if let Ok(raw) = std::env::var("COORD_TZ") {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("UTC") || trimmed.eq_ignore_ascii_case("Z") {
            if let Some(utc) = FixedOffset::east_opt(0) {
                return utc;
            }
        } else if let Ok(offset) = FixedOffset::from_str(trimmed) {
            return offset;
        }
    }
    Local.from_utc_datetime(&at.naive_utc()).offset().fix()
}

pub fn format_time(value: DateTime<Utc>) -> String {
    let offset = display_offset(value);
    value
        .with_timezone(&offset)
        .to_rfc3339_opts(SecondsFormat::Secs, false)
}

pub fn parse_time(value: &str) -> Result<DateTime<Utc>> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(value) {
        return Ok(parsed.with_timezone(&Utc));
    }
    // Python's datetime.fromisoformat also accepts space separator or +/-HHMM without colon.
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%:z",
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%d %H:%M:%S%:z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
    ] {
        if let Ok(parsed) = DateTime::parse_from_str(value, fmt) {
            return Ok(parsed.with_timezone(&Utc));
        }
    }
    if chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").is_ok()
        || chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
    {
        return Err(CoordinationError::new(format!(
            "timestamp lacks a timezone: {value}"
        )));
    }
    Err(CoordinationError::new(format!(
        "invalid timestamp: {value}"
    )))
}

pub fn local_date_dir(now: DateTime<Utc>) -> String {
    let offset = display_offset(now);
    now.with_timezone(&offset).format("%Y-%m-%d").to_string()
}

pub fn session_timestamp_prefix(now: DateTime<Utc>) -> String {
    let offset = display_offset(now);
    now.with_timezone(&offset)
        .format("%Y%m%dT%H%M%S")
        .to_string()
}

pub fn local_day_and_time(value: &str, now: DateTime<Utc>) -> (String, String) {
    let Ok(moment_utc) = parse_time(value) else {
        return ("Unknown date".to_string(), "--:--".to_string());
    };
    let offset = display_offset(now);
    let moment = moment_utc.with_timezone(&offset);
    let today = now.with_timezone(&offset).date_naive();
    let day = moment.date_naive();
    let day_label = if day == today {
        "Today".to_string()
    } else if Some(day) == today.pred_opt() {
        "Yesterday".to_string()
    } else {
        format!("{:04}-{:02}-{:02}", day.year(), day.month(), day.day())
    };
    (day_label, moment.format("%H:%M").to_string())
}

pub fn format_duration(started_at: &str, finished_at: &str, compact: bool) -> String {
    let (Ok(start), Ok(end)) = (parse_time(started_at), parse_time(finished_at)) else {
        return if compact {
            "-".to_string()
        } else {
            "unknown".to_string()
        };
    };
    let seconds = (end - start).num_seconds().max(0);
    if seconds < 60 {
        return if compact {
            "<1m".to_string()
        } else {
            "under 1m".to_string()
        };
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return if compact {
            format!("{minutes}m")
        } else {
            format!("{minutes} min")
        };
    }
    let hours = minutes / 60;
    let rem_minutes = minutes % 60;
    if hours < 24 {
        return if compact {
            if rem_minutes > 0 {
                format!("{hours}h{rem_minutes}m")
            } else {
                format!("{hours}h")
            }
        } else if rem_minutes > 0 {
            format!("{hours}h {rem_minutes}m")
        } else {
            format!("{hours}h")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if compact {
        if rem_hours > 0 {
            format!("{days}d{rem_hours}h")
        } else {
            format!("{days}d")
        }
    } else if rem_hours > 0 {
        format!("{days}d {rem_hours}h")
    } else {
        format!("{days}d")
    }
}

pub fn relative_time(value: &str, remaining: bool) -> String {
    let Ok(parsed) = parse_time(value) else {
        return if value.is_empty() {
            "-".to_string()
        } else {
            value.to_string()
        };
    };
    let seconds = (parsed - utc_now()).num_seconds();
    let amount = seconds.abs();
    let duration = if amount < 60 {
        format!("{amount}s")
    } else if amount < 3600 {
        format!("{}m", amount / 60)
    } else {
        format!("{}h", amount / 3600)
    };
    if remaining {
        if seconds > 0 {
            format!("{duration} left")
        } else {
            "expired".to_string()
        }
    } else if seconds > 0 {
        format!("in {duration}")
    } else {
        format!("{duration} ago")
    }
}
