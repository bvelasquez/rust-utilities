//! Simple relative labels from unix milliseconds.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Datelike, TimeZone, Timelike, Utc};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn local_offset_secs() -> i32 {
    chrono::Local::now().offset().local_minus_utc()
}

/// Chat-list relative time: `now`, `5m`, `2h`, `Yesterday`, `3d`.
pub fn format_relative(ms: i64, now_ms: i64) -> String {
    if ms <= 0 || now_ms <= 0 {
        return String::new();
    }
    if ms >= now_ms {
        return "now".into();
    }
    let diff = (now_ms - ms) / 1000;
    match diff {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", diff / 60),
        3_600..=86_399 => format!("{}h", diff / 3_600),
        86_400..=172_799 => "Yesterday".into(),
        secs => {
            let days = secs / 86_400;
            if days < 7 {
                format!("{days}d")
            } else {
                format!("{}w", days / 7)
            }
        }
    }
}

pub fn format_day(ms: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(dt) = Utc.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let local = dt.with_timezone(&chrono::Local);
    let month = MONTHS.get(local.month0() as usize).copied().unwrap_or("?");
    format!("{month} {}", local.day())
}

pub fn format_clock(ms: i64) -> String {
    let Some(dt) = Utc.timestamp_millis_opt(ms).single() else {
        return String::new();
    };
    let local = dt.with_timezone(&chrono::Local);
    format!("{:02}:{:02}", local.hour(), local.minute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_buckets() {
        let now = 1_700_000_000_000;
        assert_eq!(format_relative(now, now), "now");
        assert_eq!(format_relative(now - 30_000, now), "now");
        assert_eq!(format_relative(now - 5 * 60_000, now), "5m");
        assert_eq!(format_relative(now - 2 * 3_600_000, now), "2h");
        assert_eq!(format_relative(now - 86_400_000, now), "Yesterday");
        assert_eq!(format_relative(now - 3 * 86_400_000, now), "3d");
        assert_eq!(format_relative(now - 14 * 86_400_000, now), "2w");
        assert_eq!(format_relative(0, now), "");
        assert_eq!(format_relative(now + 5_000, now), "now");
    }
}
