//! Cross-chat message search for `GET /v1/search`.
//!
//! v1 scans message JSON text in the store (no FTS index). Prefer an extracted
//! `text` column + SQLite FTS5 if this becomes slow on large corpora.

use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use tm_proto::{Message, SearchHit};

use crate::store::{Store, StoreResult};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 100;
/// Soft cap on messages scanned per request (keeps worst-case bounded).
const MAX_SCAN: usize = 80_000;

pub fn clamp_limit(limit: Option<u32>) -> usize {
    limit.unwrap_or(DEFAULT_LIMIT as u32).clamp(1, MAX_LIMIT as u32) as usize
}

/// Rank messages against `query`; returns up to `limit` hits, best first.
pub fn search_store(store: &dyn Store, query: &str, limit: usize) -> StoreResult<Vec<SearchHit>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let matcher = SkimMatcherV2::default();
    let q_lower = q.to_lowercase();
    let mut scored: Vec<(i64, SearchHit)> = Vec::new();
    let mut scanned = 0usize;

    let mut before: Option<(i64, String)> = None;
    loop {
        let (chats, next) = store.list_chats(before.clone(), 200)?;
        if chats.is_empty() {
            break;
        }
        for chat in &chats {
            let mut msg_before: Option<String> = None;
            loop {
                let (page, next_before) = store.list_messages(&chat.guid, msg_before.as_deref(), 200)?;
                for msg in page {
                    scanned += 1;
                    if scanned > MAX_SCAN {
                        scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
                        return Ok(scored
                            .into_iter()
                            .take(limit)
                            .map(|(_, h)| h)
                            .collect());
                    }
                    if let Some(score) = score_message(&matcher, &q_lower, q, &msg) {
                        scored.push((
                            score,
                            SearchHit {
                                chat_guid: chat.guid.clone(),
                                message_guid: msg.guid.clone(),
                                sent_ms: msg.sent_ms,
                                chat_title: chat.name.clone(),
                                snippet: snippet(&msg.display_text(), 120),
                                score,
                            },
                        ));
                    }
                }
                match next_before {
                    Some(tok) => msg_before = Some(tok),
                    None => break,
                }
            }
        }
        match next {
            Some(tok) => before = Some(tok),
            None => break,
        }
    }

    scored.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    Ok(scored.into_iter().take(limit).map(|(_, h)| h).collect())
}

fn score_message(
    matcher: &SkimMatcherV2,
    q_lower: &str,
    q: &str,
    msg: &Message,
) -> Option<i64> {
    let text = msg.display_text();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if lower.contains(q_lower) {
        // Substring hits outrank pure fuzzy; boost shorter messages slightly.
        let boost = 10_000i64.saturating_sub(lower.len() as i64);
        return Some(50_000 + boost);
    }
    matcher.fuzzy_match(trimmed, q).filter(|&s| s >= 40)
}

fn snippet(text: &str, max_chars: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(max_chars).collect();
    if flat.chars().count() > max_chars {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{ChatKind, MessageKind};
    use tm_proto::{Chat, EventData};
    use crate::testutil::mem_store::MemStore;

    fn seed() -> MemStore {
        let store = MemStore::new();
        store
            .bulk_load(vec![
                EventData::ChatUpsert {
                    chat: Chat {
                        guid: "c1".into(),
                        kind: ChatKind::Direct,
                        name: "Alex".into(),
                        group_name: None,
                        service: "iMessage".into(),
                        participants: vec![],
                        last_message: None,
                        last_activity_ms: 100,
                        unread_count: 0,
                        archived: false,
                    },
                },
                EventData::MessageUpsert {
                    message: Message {
                        guid: "m1".into(),
                        chat_guid: "c1".into(),
                        is_from_me: false,
                        sender: None,
                        kind: MessageKind::Text,
                        text: "Meeting at the coffee shop tomorrow".into(),
                        sent_ms: 50,
                        delivered_ms: None,
                        read_ms: None,
                        edited_ms: None,
                        retracted: false,
                        service: "iMessage".into(),
                        state: None,
                        client_id: None,
                        reply_to_guid: None,
                        attachments: vec![],
                        reactions: vec![],
                    },
                },
                EventData::MessageUpsert {
                    message: Message {
                        guid: "m2".into(),
                        chat_guid: "c1".into(),
                        is_from_me: true,
                        sender: None,
                        kind: MessageKind::Text,
                        text: "Sounds good".into(),
                        sent_ms: 60,
                        delivered_ms: None,
                        read_ms: None,
                        edited_ms: None,
                        retracted: false,
                        service: "iMessage".into(),
                        state: None,
                        client_id: None,
                        reply_to_guid: None,
                        attachments: vec![],
                        reactions: vec![],
                    },
                },
            ])
            .unwrap();
        store
    }

    #[test]
    fn substring_finds_message() {
        let store = seed();
        let hits = search_store(&store, "coffee", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].message_guid, "m1");
        assert!(hits[0].snippet.to_lowercase().contains("coffee"));
    }

    #[test]
    fn empty_query_returns_nothing() {
        let store = seed();
        assert!(search_store(&store, "  ", 10).unwrap().is_empty());
    }
}
