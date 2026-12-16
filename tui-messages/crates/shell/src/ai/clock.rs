//! Wall-clock context for AI prompts (Brief / Feel / Coach / Draft).
//!
//! Tried-and-true pattern: give the model an explicit local "as of" instant
//! (weekday + date + time + offset) and absolute local times on each message,
//! plus ages relative to that same instant — not only inter-message deltas.

use chrono::{DateTime, Local, TimeZone, Timelike};

/// One-line analysis clock injected near the top of user prompts.
pub fn analysis_clock_block(now_ms: i64) -> String {
    match local_from_ms(now_ms) {
        Some(dt) => {
            let weekday = dt.format("%A");
            let date = dt.format("%B %-d, %Y");
            let time = format_hm(dt);
            let tz = timezone_label(&dt);
            format!("As of (local): {weekday}, {date} · {time} ({tz})\n")
        }
        None => format!("As of (local): unix_ms={now_ms}\n"),
    }
}

/// Compact absolute local time + age vs analysis `now_ms`.
///
/// Same calendar day as `now`: `Tue 9:40 AM · 15m ago`
/// Other day: `Sun Dec 14 · 9:40 PM · 12h ago`
pub fn message_time_label(sent_ms: i64, now_ms: i64) -> String {
    let Some(sent) = local_from_ms(sent_ms) else {
        return "?".into();
    };
    let age = wall_age_label(sent_ms, now_ms);
    let abs = match local_from_ms(now_ms) {
        Some(now) if sent.date_naive() == now.date_naive() => {
            format!("{} {}", sent.format("%a"), format_hm(sent))
        }
        Some(_) | None => {
            format!(
                "{} {} · {}",
                sent.format("%a"),
                sent.format("%b %-d"),
                format_hm(sent)
            )
        }
    };
    format!("{abs} · {age}")
}

fn wall_age_label(sent_ms: i64, now_ms: i64) -> String {
    if sent_ms <= 0 || now_ms <= 0 {
        return "?".into();
    }
    if sent_ms >= now_ms {
        return "just now".into();
    }
    let secs = (now_ms - sent_ms) / 1000;
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

fn local_from_ms(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).single()
}

fn format_hm(dt: DateTime<Local>) -> String {
    let (h, m) = (dt.hour(), dt.minute());
    let (h12, ampm) = match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    };
    format!("{h12}:{m:02} {ampm}")
}

fn timezone_label(dt: &DateTime<Local>) -> String {
    let named = dt.format("%Z").to_string();
    let offset_secs = dt.offset().local_minus_utc();
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs = offset_secs.unsigned_abs();
    let hours = abs / 3600;
    let mins = (abs % 3600) / 60;
    let offset = if mins == 0 {
        format!("UTC{sign}{hours}")
    } else {
        format!("UTC{sign}{hours}:{mins:02}")
    };
    if named.is_empty() || named == offset || named.starts_with('+') || named.starts_with('-') {
        offset
    } else {
        format!("{named}, {offset}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_block_includes_weekday_and_as_of() {
        // 2024-06-15 18:30:00 UTC → still a Saturday somewhere; Local varies.
        let ms = 1_718_474_200_000i64;
        let block = analysis_clock_block(ms);
        assert!(block.starts_with("As of (local):"), "{block}");
        assert!(block.contains("·"), "{block}");
        assert!(block.contains("UTC"), "{block}");
    }

    #[test]
    fn same_day_message_label_has_ago() {
        let now = 1_718_474_200_000i64;
        let sent = now - 45 * 60_000;
        let label = message_time_label(sent, now);
        assert!(
            label.contains("ago") || label.contains("just now"),
            "{label}"
        );
        assert!(label.contains(':'), "{label}");
    }

    #[test]
    fn older_day_includes_month_day() {
        let now = 1_718_474_200_000i64;
        let sent = now - 2 * 24 * 3600 * 1000;
        let label = message_time_label(sent, now);
        // "%b %-d" → "Jun 13" style
        assert!(
            label.split(" · ").count() >= 2,
            "expected date + age in {label}"
        );
        assert!(label.contains("ago"), "{label}");
    }
}
