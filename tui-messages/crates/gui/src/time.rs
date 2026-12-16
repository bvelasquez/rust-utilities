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

pub fn in_minutes_ms(minutes: i64) -> i64 {
    now_ms() + minutes.saturating_mul(60_000)
}

pub fn in_one_hour_ms() -> i64 {
    in_minutes_ms(60)
}

/// Today (or tomorrow if already past) at the given local hour:minute.
pub fn next_local_hm_ms(hour: u32, minute: u32) -> i64 {
    use chrono::{Days, Local, NaiveTime};
    let now = Local::now();
    let today = now.date_naive();
    let time = NaiveTime::from_hms_opt(hour, minute, 0)
        .unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default());
    let today_at = today.and_time(time);
    let candidate = if now.naive_local() < today_at {
        today_at
    } else {
        today
            .checked_add_days(Days::new(1))
            .unwrap_or(today)
            .and_time(time)
    };
    Local
        .from_local_datetime(&candidate)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(in_one_hour_ms)
}

/// Next calendar day at 09:00 in the local timezone.
pub fn tomorrow_nine_am_local_ms() -> i64 {
    use chrono::{Days, Local, NaiveTime};
    let today = Local::now().date_naive();
    let tomorrow = today.checked_add_days(Days::new(1)).unwrap_or(today);
    let at = tomorrow.and_time(NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default());
    Local
        .from_local_datetime(&at)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(in_one_hour_ms)
}

/// Tomorrow at local noon.
pub fn tomorrow_noon_local_ms() -> i64 {
    use chrono::{Days, Local, NaiveTime};
    let today = Local::now().date_naive();
    let tomorrow = today.checked_add_days(Days::new(1)).unwrap_or(today);
    let at = tomorrow.and_time(NaiveTime::from_hms_opt(12, 0, 0).unwrap_or_default());
    Local
        .from_local_datetime(&at)
        .single()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(in_one_hour_ms)
}

/// Next Monday at 09:00 local (skips today if already Monday morning past 9).
pub fn next_monday_nine_am_local_ms() -> i64 {
    use chrono::{Datelike, Days, Local, NaiveTime, Weekday};
    let now = Local::now();
    let mut day = now.date_naive();
    let nine = NaiveTime::from_hms_opt(9, 0, 0).unwrap_or_default();
    for _ in 0..8 {
        if day.weekday() == Weekday::Mon {
            let at = day.and_time(nine);
            if now.naive_local() < at {
                return Local
                    .from_local_datetime(&at)
                    .single()
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or_else(in_one_hour_ms);
            }
        }
        day = day.checked_add_days(Days::new(1)).unwrap_or(day);
    }
    in_one_hour_ms()
}

/// Presets for the Later ▾ composer menu: (label, epoch ms).
pub fn later_presets() -> Vec<(&'static str, i64)> {
    vec![
        ("In 15 minutes", in_minutes_ms(15)),
        ("In 30 minutes", in_minutes_ms(30)),
        ("In 1 hour", in_minutes_ms(60)),
        ("In 2 hours", in_minutes_ms(120)),
        ("In 4 hours", in_minutes_ms(240)),
        ("Tonight 8pm", next_local_hm_ms(20, 0)),
        ("Tomorrow 9am", tomorrow_nine_am_local_ms()),
        ("Tomorrow noon", tomorrow_noon_local_ms()),
        ("Next Monday 9am", next_monday_nine_am_local_ms()),
    ]
}

pub fn format_scheduled_toast(send_at_ms: i64) -> String {
    let when = Utc
        .timestamp_millis_opt(send_at_ms)
        .single()
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%a %b %d, %I:%M %p")
                .to_string()
        })
        .unwrap_or_else(|| send_at_ms.to_string());
    format!("Scheduled on server for {when}")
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
