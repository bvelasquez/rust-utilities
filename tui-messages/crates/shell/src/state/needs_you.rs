//! Cross-inbox "Needs You" open-loop radar (client-local).

use std::collections::HashMap;

use tm_client::{NeedsYouConfig, NeedsYouKindKey};
use tm_proto::{Chat, Message};

use crate::ai::{compute_thread_pace, BallIn, CadenceRead, PaceHint};

use super::noise::is_noise_chat;

/// Bucket for a Needs You row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NeedsYouKind {
    /// Ball in your court — they are waiting.
    WaitingOnYou,
    /// You promised / last word was yours and cadence suggests a follow-up.
    YouPromised,
    /// Thread going cold / dropped while something was open.
    GoingCold,
    /// Noise (manual or heuristic) parked out of the main radar.
    NoiseParked,
}

impl NeedsYouKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::WaitingOnYou => "Waiting on you",
            Self::YouPromised => "You promised",
            Self::GoingCold => "Going cold",
            Self::NoiseParked => "Noise parked",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::WaitingOnYou => "Waiting",
            Self::YouPromised => "Promised",
            Self::GoingCold => "Cold",
            Self::NoiseParked => "Noise",
        }
    }

    pub fn key(self) -> NeedsYouKindKey {
        match self {
            Self::WaitingOnYou => NeedsYouKindKey::Waiting,
            Self::YouPromised => NeedsYouKindKey::Promised,
            Self::GoingCold => NeedsYouKindKey::Cold,
            Self::NoiseParked => NeedsYouKindKey::Noise,
        }
    }

    /// ASCII-safe chat-list glyph. Noise has none (not shown on list).
    pub fn list_glyph(self) -> Option<&'static str> {
        match self {
            Self::WaitingOnYou => Some("!"),
            Self::YouPromised => Some("…"),
            Self::GoingCold => Some("~"),
            Self::NoiseParked => None,
        }
    }

    pub fn from_key(key: NeedsYouKindKey) -> Self {
        match key {
            NeedsYouKindKey::Waiting => Self::WaitingOnYou,
            NeedsYouKindKey::Promised => Self::YouPromised,
            NeedsYouKindKey::Cold => Self::GoingCold,
            NeedsYouKindKey::Noise => Self::NoiseParked,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouItem {
    pub kind: NeedsYouKind,
    pub chat_guid: String,
    pub title: String,
    pub beat: String,
    pub age_label: String,
    pub age_ms: i64,
}

/// Build Needs You rows from chats + optional recent messages per chat.
///
/// `messages_for` should return a recent window (newest last) for pacing; empty
/// is fine (falls back to last-message preview heuristics).
pub fn build_needs_you<F>(
    chats: &[Chat],
    noise_guids: &[String],
    now_ms: i64,
    mut messages_for: F,
) -> Vec<NeedsYouItem>
where
    F: FnMut(&str) -> Vec<Message>,
{
    let mut waiting = Vec::new();
    let mut promised = Vec::new();
    let mut cold = Vec::new();
    let mut noise = Vec::new();

    for chat in chats {
        let preview = chat
            .last_message
            .as_ref()
            .map(|m| m.text.as_str())
            .unwrap_or("")
            .trim();
        let age_ms = (now_ms - chat.last_activity_ms).max(0);
        let age_label = age_label(age_ms);

        if is_noise_chat(chat, noise_guids) {
            noise.push(NeedsYouItem {
                kind: NeedsYouKind::NoiseParked,
                chat_guid: chat.guid.clone(),
                title: chat.name.clone(),
                beat: truncate(preview, 80),
                age_label,
                age_ms,
            });
            continue;
        }

        let msgs = messages_for(&chat.guid);
        let pace = if msgs.is_empty() {
            None
        } else {
            Some(compute_thread_pace(&msgs, now_ms))
        };

        let last_from_me = chat
            .last_message
            .as_ref()
            .map(|m| m.is_from_me)
            .unwrap_or(false);

        if let Some(ref p) = pace {
            match p.ball {
                BallIn::Court if p.needs_reply_likely || matches!(p.pace, PaceHint::ReplySoon) => {
                    waiting.push(NeedsYouItem {
                        kind: NeedsYouKind::WaitingOnYou,
                        chat_guid: chat.guid.clone(),
                        title: chat.name.clone(),
                        beat: truncate(
                            if preview.is_empty() {
                                p.alert.as_str()
                            } else {
                                preview
                            },
                            80,
                        ),
                        age_label: p.since_them_label.clone(),
                        age_ms: p.current_gap_ms,
                    });
                    continue;
                }
                BallIn::TheirCourt
                    if matches!(p.cadence, CadenceRead::Dropped | CadenceRead::Distance)
                        || matches!(p.pace, PaceHint::CanWait) && age_ms > 36 * 3_600_000 =>
                {
                    // You spoke; thread may need a nudge or was left hanging.
                    promised.push(NeedsYouItem {
                        kind: NeedsYouKind::YouPromised,
                        chat_guid: chat.guid.clone(),
                        title: chat.name.clone(),
                        beat: truncate(
                            if preview.is_empty() {
                                p.alert.as_str()
                            } else {
                                preview
                            },
                            80,
                        ),
                        age_label: p.since_me_label.clone(),
                        age_ms: p
                            .last_from_me_ms
                            .map(|t| (now_ms - t).max(0))
                            .unwrap_or(age_ms),
                    });
                    continue;
                }
                _ if matches!(p.cadence, CadenceRead::Dropped | CadenceRead::Distance)
                    && p.ball == BallIn::Court =>
                {
                    cold.push(NeedsYouItem {
                        kind: NeedsYouKind::GoingCold,
                        chat_guid: chat.guid.clone(),
                        title: chat.name.clone(),
                        beat: truncate(preview, 80),
                        age_label: p.last_msg_age_label.clone(),
                        age_ms: p.current_gap_ms,
                    });
                    continue;
                }
                _ => {}
            }
        } else {
            // No local messages: use preview + unread as a weak signal.
            if !last_from_me && chat.unread_count > 0 {
                waiting.push(NeedsYouItem {
                    kind: NeedsYouKind::WaitingOnYou,
                    chat_guid: chat.guid.clone(),
                    title: chat.name.clone(),
                    beat: truncate(preview, 80),
                    age_label,
                    age_ms,
                });
                continue;
            }
            if last_from_me && age_ms > 48 * 3_600_000 {
                cold.push(NeedsYouItem {
                    kind: NeedsYouKind::GoingCold,
                    chat_guid: chat.guid.clone(),
                    title: chat.name.clone(),
                    beat: truncate(preview, 80),
                    age_label,
                    age_ms,
                });
                continue;
            }
        }
    }

    sort_by_age(&mut waiting);
    sort_by_age(&mut promised);
    sort_by_age(&mut cold);
    sort_by_age(&mut noise);

    let mut out = Vec::new();
    out.extend(waiting);
    out.extend(promised);
    out.extend(cold);
    // Cap noise parked so the overlay stays scannable.
    out.extend(noise.into_iter().take(20));
    out
}

fn sort_by_age(items: &mut [NeedsYouItem]) {
    items.sort_by(|a, b| b.age_ms.cmp(&a.age_ms).then_with(|| a.title.cmp(&b.title)));
}

/// Filtered Needs You index shared by the overlay and chat-list glyphs.
#[derive(Debug, Clone, Default)]
pub struct NeedsYouIndex {
    /// Rows that pass age + dismiss + kind mask (and not ignored unless requested).
    pub visible: Vec<NeedsYouItem>,
    /// guid → kind for list glyphs (excludes noise; same membership as `visible`).
    pub by_guid: HashMap<String, NeedsYouKind>,
    /// Counts after age + dismiss, before kind mask (for chip badges).
    pub kind_counts: HashMap<NeedsYouKind, usize>,
    /// Rows after age + dismiss (any kind).
    pub total_triaged: usize,
    /// Hint when the visible list is empty but triage still has items.
    pub hint: Option<String>,
}

/// Classify then apply prefs. `show_ignored` includes Ignore dismissals in `visible`.
pub fn index_needs_you<F>(
    chats: &[Chat],
    noise_guids: &[String],
    now_ms: i64,
    messages_for: F,
    prefs: &NeedsYouConfig,
    show_ignored: bool,
) -> NeedsYouIndex
where
    F: FnMut(&str) -> Vec<Message>,
{
    let raw = build_needs_you(chats, noise_guids, now_ms, messages_for);
    filter_needs_you(raw, chats, prefs, show_ignored)
}

pub fn filter_needs_you(
    raw: Vec<NeedsYouItem>,
    chats: &[Chat],
    prefs: &NeedsYouConfig,
    show_ignored: bool,
) -> NeedsYouIndex {
    let activity: HashMap<&str, i64> = chats
        .iter()
        .map(|c| (c.guid.as_str(), c.last_activity_ms))
        .collect();

    let max_age_ms = if prefs.max_age_days == 0 {
        None
    } else {
        Some(prefs.max_age_days as i64 * 86_400_000)
    };

    let mut kind_counts: HashMap<NeedsYouKind, usize> = HashMap::new();
    let mut after_age_dismiss = Vec::new();

    for item in raw {
        let last_activity = activity.get(item.chat_guid.as_str()).copied().unwrap_or(0);
        let dismissed = prefs.is_dismissed(&item.chat_guid, last_activity);
        let ignored = prefs
            .dismissal(&item.chat_guid)
            .is_some_and(|d| matches!(d.mode, tm_client::NeedsYouDismissMode::Ignore));
        if dismissed && !(show_ignored && ignored) {
            continue;
        }
        if let Some(max) = max_age_ms {
            if item.age_ms > max {
                continue;
            }
        }
        *kind_counts.entry(item.kind).or_insert(0) += 1;
        after_age_dismiss.push(item);
    }

    let total_triaged = after_age_dismiss.len();
    let mut visible = Vec::new();
    let mut by_guid = HashMap::new();
    for item in after_age_dismiss {
        if !prefs.kind_enabled(item.kind.key()) {
            continue;
        }
        if let Some(glyph_kind) = item.kind.list_glyph().map(|_| item.kind) {
            by_guid.insert(item.chat_guid.clone(), glyph_kind);
        }
        visible.push(item);
    }

    let hint = if visible.is_empty() && total_triaged > 0 {
        let mut parts = Vec::new();
        for key in NeedsYouKindKey::all() {
            let kind = NeedsYouKind::from_key(key);
            let n = kind_counts.get(&kind).copied().unwrap_or(0);
            if n > 0 && !prefs.kind_enabled(key) {
                parts.push(format!("enable {}", kind.short_label()));
            }
        }
        if parts.is_empty() {
            Some(format!(
                "{total_triaged} hidden — widen age ({})",
                prefs.age_label()
            ))
        } else {
            Some(format!(
                "{total_triaged} hidden — {} or widen age",
                parts.join(" / ")
            ))
        }
    } else if !visible.is_empty() && total_triaged > visible.len() {
        Some(format!(
            "{} of {total_triaged} — widen age or enable more kinds",
            visible.len()
        ))
    } else {
        None
    };

    NeedsYouIndex {
        visible,
        by_guid,
        kind_counts,
        total_triaged,
        hint,
    }
}

fn truncate(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        t.to_string()
    } else {
        let mut out: String = t.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn age_label(delta_ms: i64) -> String {
    let secs = delta_ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{ChatKind, MessageKind};
    use tm_proto::{Message, MessagePreview, Participant};

    fn chat(guid: &str, name: &str, from_me: bool, text: &str, activity: i64, unread: u32) -> Chat {
        Chat {
            guid: guid.into(),
            name: name.into(),
            kind: ChatKind::Direct,
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+15551234567".into(),
                name: Some(name.into()),
            }],
            last_message: Some(MessagePreview {
                guid: format!("{guid}-m"),
                text: text.into(),
                is_from_me: from_me,
                sent_ms: activity,
            }),
            last_activity_ms: activity,
            unread_count: unread,
            archived: false,
        }
    }

    fn msg(guid: &str, from_me: bool, text: &str, sent_ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c1".into(),
            text: text.into(),
            is_from_me: from_me,
            sender: None,
            sent_ms,
            kind: MessageKind::Text,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: None,
            reply_to_guid: None,
            reactions: vec![],
            attachments: vec![],
            client_id: None,
        }
    }

    #[test]
    fn unread_them_message_is_waiting() {
        let now = 1_000_000_i64;
        let c = chat("c1", "Alex", false, "You free Saturday?", now - 60_000, 1);
        let items = build_needs_you(&[c], &[], now, |_| Vec::new());
        assert!(items.iter().any(|i| i.kind == NeedsYouKind::WaitingOnYou));
    }

    #[test]
    fn pace_court_needs_reply() {
        let now = 10_000_000_i64;
        let c = chat("c1", "Alex", false, "Can you confirm?", now - 5_000, 0);
        let items = build_needs_you(&[c], &[], now, |_| {
            vec![
                msg("m1", true, "I'll check", now - 120_000),
                msg("m2", false, "Can you confirm the time?", now - 5_000),
            ]
        });
        assert!(items
            .iter()
            .any(|i| i.kind == NeedsYouKind::WaitingOnYou && i.title == "Alex"));
    }

    #[test]
    fn manual_noise_parked() {
        let now = 1_000_000_i64;
        let c = chat("c1", "Spammy", false, "hi", now - 1_000, 3);
        let items = build_needs_you(&[c], &["c1".into()], now, |_| Vec::new());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, NeedsYouKind::NoiseParked);
    }

    #[test]
    fn age_and_kind_filters_and_snooze() {
        let now = 10_000_000_i64;
        let waiting = chat("w1", "Wait", false, "hey?", now - 60_000, 1);
        let cold = chat("c1", "Cold", true, "ping", now - 20 * 86_400_000, 0);
        let prefs = NeedsYouConfig {
            show_waiting: true,
            show_promised: true,
            show_cold: false,
            show_noise: false,
            max_age_days: 14,
            dismissals: vec![],
        };
        let idx = index_needs_you(
            &[waiting.clone(), cold.clone()],
            &[],
            now,
            |_| Vec::new(),
            &prefs,
            false,
        );
        assert!(idx.visible.iter().any(|i| i.chat_guid == "w1"));
        assert!(!idx.visible.iter().any(|i| i.chat_guid == "c1"));
        assert!(idx.by_guid.contains_key("w1"));

        let mut snoozed = prefs.clone();
        snoozed.upsert_dismissal(tm_client::NeedsYouDismissal {
            guid: "w1".into(),
            mode: tm_client::NeedsYouDismissMode::Snooze,
            activity_ms: waiting.last_activity_ms,
        });
        let idx2 = index_needs_you(
            std::slice::from_ref(&waiting),
            &[],
            now,
            |_| Vec::new(),
            &snoozed,
            false,
        );
        assert!(idx2.visible.is_empty());

        let mut newer = waiting.clone();
        newer.last_activity_ms += 1;
        let idx3 = index_needs_you(&[newer], &[], now, |_| Vec::new(), &snoozed, false);
        assert_eq!(idx3.visible.len(), 1);
    }

    #[test]
    fn ignore_stays_until_cleared() {
        let now = 1_000_000_i64;
        let c = chat("w1", "Wait", false, "hey?", now - 60_000, 1);
        let mut prefs = NeedsYouConfig::default();
        prefs.upsert_dismissal(tm_client::NeedsYouDismissal {
            guid: "w1".into(),
            mode: tm_client::NeedsYouDismissMode::Ignore,
            activity_ms: c.last_activity_ms,
        });
        let idx = index_needs_you(
            std::slice::from_ref(&c),
            &[],
            now,
            |_| Vec::new(),
            &prefs,
            false,
        );
        assert!(idx.visible.is_empty());
        let shown = index_needs_you(&[c], &[], now, |_| Vec::new(), &prefs, true);
        assert_eq!(shown.visible.len(), 1);
    }
}
