use crate::error::{CoordinationError, Result};
use crate::i18n::Lang;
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
    local_day_and_time_for(value, now, Lang::En)
}

pub fn local_day_and_time_for(value: &str, now: DateTime<Utc>, lang: Lang) -> (String, String) {
    let Ok(moment_utc) = parse_time(value) else {
        let unknown = match lang {
            Lang::En => "Unknown date",
            Lang::Zh => "未知日期",
        };
        return (unknown.to_string(), "--:--".to_string());
    };
    let offset = display_offset(now);
    let moment = moment_utc.with_timezone(&offset);
    let today = now.with_timezone(&offset).date_naive();
    let day = moment.date_naive();
    let day_label = if day == today {
        match lang {
            Lang::En => "Today",
            Lang::Zh => "今天",
        }
        .to_string()
    } else if Some(day) == today.pred_opt() {
        match lang {
            Lang::En => "Yesterday",
            Lang::Zh => "昨天",
        }
        .to_string()
    } else {
        format!("{:04}-{:02}-{:02}", day.year(), day.month(), day.day())
    };
    (day_label, moment.format("%H:%M").to_string())
}

pub fn format_duration(started_at: &str, finished_at: &str, compact: bool) -> String {
    format_duration_for(started_at, finished_at, compact, Lang::En)
}

pub fn format_duration_for(
    started_at: &str,
    finished_at: &str,
    compact: bool,
    lang: Lang,
) -> String {
    let (Ok(start), Ok(end)) = (parse_time(started_at), parse_time(finished_at)) else {
        return if compact {
            "-".to_string()
        } else {
            match lang {
                Lang::En => "unknown",
                Lang::Zh => "未知",
            }
            .to_string()
        };
    };
    let seconds = (end - start).num_seconds().max(0);
    if seconds < 60 {
        return match (lang, compact) {
            (Lang::En, true) => "<1m".to_string(),
            (Lang::En, false) => "under 1m".to_string(),
            (Lang::Zh, true) => "<1分".to_string(),
            (Lang::Zh, false) => "不足 1 分钟".to_string(),
        };
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return match (lang, compact) {
            (Lang::En, true) => format!("{minutes}m"),
            (Lang::En, false) => format!("{minutes} min"),
            (Lang::Zh, true) => format!("{minutes}分"),
            (Lang::Zh, false) => format!("{minutes} 分钟"),
        };
    }
    let hours = minutes / 60;
    let rem_minutes = minutes % 60;
    if hours < 24 {
        return match (lang, compact, rem_minutes > 0) {
            (Lang::En, true, true) => format!("{hours}h{rem_minutes}m"),
            (Lang::En, true, false) => format!("{hours}h"),
            (Lang::En, false, true) => format!("{hours}h {rem_minutes}m"),
            (Lang::En, false, false) => format!("{hours}h"),
            (Lang::Zh, true, true) => format!("{hours}时{rem_minutes}分"),
            (Lang::Zh, true, false) => format!("{hours}时"),
            (Lang::Zh, false, true) => format!("{hours} 小时 {rem_minutes} 分钟"),
            (Lang::Zh, false, false) => format!("{hours} 小时"),
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    match (lang, compact, rem_hours > 0) {
        (Lang::En, true, true) => format!("{days}d{rem_hours}h"),
        (Lang::En, true, false) => format!("{days}d"),
        (Lang::En, false, true) => format!("{days}d {rem_hours}h"),
        (Lang::En, false, false) => format!("{days}d"),
        (Lang::Zh, true, true) => format!("{days}天{rem_hours}时"),
        (Lang::Zh, true, false) => format!("{days}天"),
        (Lang::Zh, false, true) => format!("{days} 天 {rem_hours} 小时"),
        (Lang::Zh, false, false) => format!("{days} 天"),
    }
}

pub fn relative_time(value: &str, remaining: bool) -> String {
    relative_time_for(value, remaining, Lang::En)
}

pub fn relative_time_for(value: &str, remaining: bool, lang: Lang) -> String {
    let Ok(parsed) = parse_time(value) else {
        return if value.is_empty() {
            "-".to_string()
        } else {
            value.to_string()
        };
    };
    let seconds = (parsed - utc_now()).num_seconds();
    let amount = seconds.abs();
    let duration = match lang {
        Lang::En => {
            if amount < 60 {
                format!("{amount}s")
            } else if amount < 3600 {
                format!("{}m", amount / 60)
            } else {
                format!("{}h", amount / 3600)
            }
        }
        Lang::Zh => {
            if amount < 60 {
                format!("{amount}秒")
            } else if amount < 3600 {
                format!("{}分钟", amount / 60)
            } else {
                format!("{}小时", amount / 3600)
            }
        }
    };
    match lang {
        Lang::En => {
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
        Lang::Zh => {
            if remaining {
                if seconds > 0 {
                    format!("剩余 {duration}")
                } else {
                    "已过期".to_string()
                }
            } else if seconds > 0 {
                format!("{duration}后")
            } else {
                format!("{duration}前")
            }
        }
    }
}
