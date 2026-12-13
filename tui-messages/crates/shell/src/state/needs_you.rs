//! Cross-inbox "Needs You" open-loop radar (client-local).

use tm_proto::{Chat, Message};

use crate::ai::{compute_thread_pace, BallIn, CadenceRead, PaceHint};

use super::noise::is_noise_chat;

/// Bucket for a Needs You row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
                        || matches!(p.pace, PaceHint::CanWait) && age_ms > 36 * 3600_000 =>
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
            if last_from_me && age_ms > 48 * 3600_000 {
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
}
