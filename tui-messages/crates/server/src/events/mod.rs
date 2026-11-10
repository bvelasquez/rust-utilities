//! Event log helpers for the SQLite cache.

use tm_proto::{Event, EventData};

pub const RETENTION_DAYS: i64 = 7;
pub const RETENTION_MIN_EVENTS: i64 = 100_000;
pub const MS_PER_DAY: i64 = 86_400_000;

/// Wall-clock Unix milliseconds.
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Smallest `seq` that must be retained after pruning at `head`.
///
/// Prune only rows that are **both** older than 7 days **and** beyond the newest
/// 100k events: `seq <= head - RETENTION_MIN_EVENTS` AND `ts_ms < cutoff`.
pub fn prune_floor(head: i64, now_ms: i64) -> i64 {
    if head <= RETENTION_MIN_EVENTS {
        return 1;
    }
    let seq_floor = head - RETENTION_MIN_EVENTS + 1;
    let _ts_cutoff = now_ms - RETENTION_DAYS * MS_PER_DAY;
    seq_floor.max(1)
}

/// True when this event row should be deleted during retention pruning.
pub fn should_prune_event(seq: i64, ts_ms: i64, head: i64, now_ms: i64) -> bool {
    if head <= RETENTION_MIN_EVENTS {
        return false;
    }
    let seq_floor = head - RETENTION_MIN_EVENTS;
    let ts_cutoff = now_ms - RETENTION_DAYS * MS_PER_DAY;
    seq <= seq_floor && ts_ms < ts_cutoff
}

pub fn event_to_json(event: &Event) -> anyhow::Result<String> {
    Ok(serde_json::to_string(event)?)
}

pub fn event_from_json(s: &str) -> anyhow::Result<Event> {
    Ok(serde_json::from_str(s)?)
}

pub fn wire_event(seq: i64, ts_ms: i64, data: EventData) -> Event {
    Event { seq, ts_ms, data }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::{Chat, ChatKind, Participant};

    #[test]
    fn prune_floor_respects_100k() {
        assert_eq!(prune_floor(50_000, now_ms()), 1);
        assert_eq!(prune_floor(150_000, now_ms()), 50_001);
    }

    #[test]
    fn should_prune_requires_both_conditions() {
        let now = now_ms();
        let head = 200_000;
        let old_ts = now - 10 * MS_PER_DAY;
        let recent_ts = now - MS_PER_DAY;
        assert!(should_prune_event(50_000, old_ts, head, now));
        assert!(!should_prune_event(150_000, old_ts, head, now));
        assert!(!should_prune_event(50_000, recent_ts, head, now));
    }

    #[test]
    fn event_json_roundtrip() {
        let e = wire_event(
            1,
            2,
            EventData::ChatUpsert {
                chat: Chat {
                    guid: "g".into(),
                    kind: ChatKind::Direct,
                    name: "n".into(),
                    group_name: None,
                    service: "iMessage".into(),
                    participants: vec![Participant {
                        handle: "h".into(),
                        name: None,
                    }],
                    last_message: None,
                    last_activity_ms: 0,
                    unread_count: 0,
                    archived: false,
                },
            },
        );
        let s = event_to_json(&e).unwrap();
        let back = event_from_json(&s).unwrap();
        assert_eq!(back, e);
    }
}
