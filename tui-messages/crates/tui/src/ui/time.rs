//! Deterministic time formatting (explicit UTC offset).

use chrono::{DateTime, Datelike, LocalResult, TimeZone, Timelike, Utc, Weekday};

/// 12h vs 24h clock display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClockFormat {
    #[default]
    H24,
    H12,
}

/// Relative label for chat list (`now`, `5m`, `Yesterday`, …).
pub fn format_relative(ms: i64, now_ms: i64, offset_secs: i32) -> String {
    let now = match utc_from_ms(now_ms) {
        Some(d) => d,
        None => return String::new(),
    };
    let then = match utc_from_ms(ms) {
        Some(d) => d,
        None => return String::new(),
    };
    let then_local = then.with_timezone(&offset_tz(offset_secs));
    let now_local = now.with_timezone(&offset_tz(offset_secs));

    let diff_secs = (now_ms - ms) / 1000;
    if diff_secs < 60 {
        return "now".into();
    }
    if diff_secs < 3600 {
        return format!("{}m", diff_secs / 60);
    }
    if diff_secs < 86_400 {
        return format!("{}h", diff_secs / 3600);
    }

    let days = local_day_number(now_local) - local_day_number(then_local);
    if days == 1 {
        return "Yesterday".into();
    }
    if days < 7 {
        return short_weekday(then_local.weekday());
    }

    let show_year = then_local.year() != now_local.year();
    if show_year {
        format!(
            "{} {}, {}",
            short_month(then_local.month0()),
            then_local.day(),
            then_local.year()
        )
    } else {
        format!("{} {}", short_month(then_local.month0()), then_local.day())
    }
}

/// Clock time for bubble footer (`15:07` or `3:07 PM`).
pub fn format_clock(ms: i64, offset_secs: i32, fmt: ClockFormat) -> String {
    let Some(dt) = utc_from_ms(ms) else {
        return String::new();
    };
    let local = dt.with_timezone(&offset_tz(offset_secs));
    match fmt {
        ClockFormat::H24 => format!("{:02}:{:02}", local.hour(), local.minute()),
        ClockFormat::H12 => {
            let h = local.hour();
            let (h12, ampm) = if h == 0 {
                (12, "AM")
            } else if h < 12 {
                (h, "AM")
            } else if h == 12 {
                (12, "PM")
            } else {
                (h - 12, "PM")
            };
            format!("{}:{:02} {}", h12, local.minute(), ampm)
        }
    }
}

/// Centered day separator in thread (`Today`, `Yesterday`, `Mon Nov 9`, …).
pub fn format_day_separator(ms: i64, now_ms: i64, offset_secs: i32) -> String {
    let now = match utc_from_ms(now_ms) {
        Some(d) => d,
        None => return String::new(),
    };
    let then = match utc_from_ms(ms) {
        Some(d) => d,
        None => return String::new(),
    };
    let then_local = then.with_timezone(&offset_tz(offset_secs));
    let now_local = now.with_timezone(&offset_tz(offset_secs));

    let days = local_day_number(now_local) - local_day_number(then_local);
    if days == 0 {
        return "Today".into();
    }
    if days == 1 {
        return "Yesterday".into();
    }

    let show_year = then_local.year() != now_local.year() || (now_ms - ms) > 365 * 86_400_000;
    let weekday = short_weekday(then_local.weekday());
    let month = short_month(then_local.month0());
    let day = then_local.day();
    if show_year {
        format!("{} {} {}, {}", weekday, month, day, then_local.year())
    } else {
        format!("{} {} {}", weekday, month, day)
    }
}

fn utc_from_ms(ms: i64) -> Option<DateTime<Utc>> {
    match Utc.timestamp_millis_opt(ms) {
        LocalResult::Single(dt) => Some(dt),
        _ => None,
    }
}

fn offset_tz(offset_secs: i32) -> chrono::FixedOffset {
    if let Some(z) = chrono::FixedOffset::east_opt(offset_secs) {
        return z;
    }
    if let Some(z) = chrono::FixedOffset::east_opt(0) {
        return z;
    }
    *chrono::Local::now().offset()
}

fn local_day_number<T: Datelike>(dt: T) -> i32 {
    dt.year() * 1000 + dt.ordinal() as i32
}

fn short_weekday(w: Weekday) -> String {
    match w {
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
        Weekday::Sun => "Sun",
    }
    .into()
}

fn short_month(m: u32) -> &'static str {
    match m {
        0 => "Jan",
        1 => "Feb",
        2 => "Mar",
        3 => "Apr",
        4 => "May",
        5 => "Jun",
        6 => "Jul",
        7 => "Aug",
        8 => "Sep",
        9 => "Oct",
        10 => "Nov",
        _ => "Dec",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_now_and_minutes() {
        let offset = 0;
        assert_eq!(format_relative(1000, 1000, offset), "now");
        assert_eq!(format_relative(1000, 70_000, offset), "1m");
    }

    #[test]
    fn clock_24h() {
        let Some(dt) = Utc.with_ymd_and_hms(2024, 1, 1, 15, 7, 0).single() else {
            return;
        };
        assert_eq!(
            format_clock(dt.timestamp_millis(), 0, ClockFormat::H24),
            "15:07"
        );
    }
}
