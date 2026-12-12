//! Device list rendering and id prefix resolution.

use chrono::{TimeZone, Utc};
use tm_proto::Device;

pub fn resolve_device_id<'a>(devices: &'a [Device], prefix: &str) -> Option<&'a str> {
    let matches: Vec<_> = devices
        .iter()
        .filter(|d| d.id.starts_with(prefix))
        .collect();
    match matches.len() {
        0 => None,
        1 => Some(matches[0].id.as_str()),
        _ => None,
    }
}

pub fn format_devices_table(devices: &[Device]) -> String {
    let mut out =
        String::from("NAME                 ID (short)    CREATED              LAST SEEN\n");
    for d in devices {
        let short = short_id(&d.id);
        let created = fmt_ms(d.created_ms);
        let seen = d
            .last_seen_ms
            .map(fmt_ms)
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "{:<20} {:<12} {:<20} {}\n",
            trunc(&d.name, 20),
            short,
            created,
            seen
        ));
    }
    out
}

fn short_id(id: &str) -> String {
    if id.len() <= 8 {
        id.to_string()
    } else {
        format!("{}…", &id[..8])
    }
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

fn fmt_ms(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_unique() {
        let devices = vec![
            Device {
                id: "abcdef12-0000".into(),
                name: "A".into(),
                created_ms: 0,
                last_seen_ms: None,
                current: false,
                scopes: None,
            },
            Device {
                id: "abcd9999-1111".into(),
                name: "B".into(),
                created_ms: 0,
                last_seen_ms: None,
                current: false,
                scopes: None,
            },
        ];
        assert_eq!(
            resolve_device_id(&devices, "abcdef12"),
            Some("abcdef12-0000")
        );
        assert_eq!(resolve_device_id(&devices, "abcd"), None);
    }
}
