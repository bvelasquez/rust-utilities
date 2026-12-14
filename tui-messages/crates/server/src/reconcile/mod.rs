//! Reconcile chat.db rows with pending outbox items.
//!
//! AppleScript returns no message guid, so when the ingestor sees a new
//! outgoing row we link it back to the outbox item that produced it.
//!
//! # Matching rules ([`find_match`])
//!
//! A pending item matches a message when ALL of these hold:
//!
//! * the message is `is_from_me` and `kind == Text`;
//! * the item state is `Sending` or `Sent` (a row cannot exist before osascript
//!   ran; `Sending` is allowed because the row may be ingested before the send
//!   worker records `Sent`). `Queued` and terminal items never match;
//! * chat: `item.chat_guid == msg.chat_guid`, OR `item.to` is set, the chat has
//!   exactly one participant handle (direct chat) and the normalized `to` equals
//!   that normalized handle (emails lowercased; phones reduced to `+` and
//!   digits; US 10-digit => `+1…`, 11-digit starting with `1` => `+1…`);
//! * text: [`normalize_text`] of both sides is equal (whole text, no splitting);
//! * time: `item.created_ms - 2000 <= msg.sent_ms <= item.updated_ms + 60_000`;
//! * FIFO: candidates are ordered by `(created_ms, client_id)` and the oldest
//!   unclaimed one wins, so two identical texts match in send order;
//! * a client_id in `claimed` is never matched again.
//!
//! [`claim`] is read-only; [`confirm`] performs the state transition.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use tm_proto::{ChatKind, DeliveryState, EventData, Message, MessageKind, OutboxItem, OutboxState};
use unicode_normalization::UnicodeNormalization;

use crate::events::now_ms;
use crate::store::Store;

/// Clock skew tolerated when the row is stamped before the item was created.
const SKEW_BEFORE_MS: i64 = 2_000;
/// Window after the item's last update within which a row may still appear.
const LATE_AFTER_MS: i64 = 60_000;
/// `sent` items with no matching row move to `failed` after this.
const UNCONFIRMED_SENT_MS: i64 = 600_000;

const RETRYABLE_FAILED_PREFIXES: &[&str] = &["timeout:", "interrupted:"];

pub const UNCONFIRMED_FAIL_MSG: &str = "unconfirmed: no matching message appeared";

fn is_retryable_failed(item: &OutboxItem) -> bool {
    item.state == OutboxState::Failed
        && item
            .error
            .as_deref()
            .is_some_and(|e| RETRYABLE_FAILED_PREFIXES.iter().any(|p| e.starts_with(p)))
}

fn reconcile_state_ok(item: &OutboxItem) -> bool {
    matches!(item.state, OutboxState::Sending | OutboxState::Sent) || is_retryable_failed(item)
}

/// Text normalization used for matching: NFC, CRLF/CR -> LF, trimmed, with
/// U+FFFC and U+FFFD removed.
pub fn normalize_text(s: &str) -> String {
    let nfc: String = s
        .nfc()
        .filter(|c| *c != '\u{FFFC}' && *c != '\u{FFFD}')
        .collect();
    let unified = nfc.replace("\r\n", "\n").replace('\r', "\n");
    unified.trim().to_string()
}

/// Normalize a handle for comparison (see module docs).
fn normalize_handle(h: &str) -> String {
    let h = h.trim();
    if h.contains('@') {
        return h.to_lowercase();
    }
    let digits: String = h.chars().filter(|c| c.is_ascii_digit()).collect();
    // 11 digits starting with 1 already yields +1... via the default arm.
    if !h.starts_with('+') && digits.len() == 10 {
        format!("+1{digits}")
    } else {
        format!("+{digits}")
    }
}

fn item_matches(item: &OutboxItem, msg: &Message, chat_handles: &[String], text: &str) -> bool {
    if !reconcile_state_ok(item) {
        return false;
    }
    let chat_ok = item.chat_guid.as_deref() == Some(msg.chat_guid.as_str())
        || match (&item.to, chat_handles) {
            (Some(to), [only]) => normalize_handle(to) == normalize_handle(only),
            _ => false,
        };
    if !chat_ok {
        return false;
    }
    if msg.sent_ms < item.created_ms - SKEW_BEFORE_MS
        || msg.sent_ms > item.updated_ms + LATE_AFTER_MS
    {
        return false;
    }
    normalize_text(&item.text) == text
}

/// Pure matching; see module docs. `pending` may be in any order.
pub fn find_match(
    pending: &[OutboxItem],
    msg: &Message,
    chat_handles: &[String],
    claimed: &HashSet<String>,
) -> Option<String> {
    if !msg.is_from_me {
        return None;
    }
    if msg.kind == MessageKind::Attachment
        || (msg.kind == MessageKind::Text
            && msg.text.trim().is_empty()
            && !msg.attachments.is_empty())
    {
        return find_attachment_match(pending, msg, chat_handles, claimed);
    }
    if msg.kind != MessageKind::Text {
        return None;
    }
    let text = normalize_text(&msg.text);
    pending
        .iter()
        .filter(|i| !claimed.contains(&i.client_id))
        .filter(|i| i.attachment_path.is_none())
        .filter(|i| item_matches(i, msg, chat_handles, &text))
        .min_by(|a, b| (a.created_ms, &a.client_id).cmp(&(b.created_ms, &b.client_id)))
        .map(|i| i.client_id.clone())
}

fn find_attachment_match(
    pending: &[OutboxItem],
    msg: &Message,
    chat_handles: &[String],
    claimed: &HashSet<String>,
) -> Option<String> {
    pending
        .iter()
        .filter(|i| !claimed.contains(&i.client_id))
        .filter(|i| i.attachment_path.is_some())
        .filter(|i| {
            if !reconcile_state_ok(i) {
                return false;
            }
            let chat_ok = i.chat_guid.as_deref() == Some(msg.chat_guid.as_str())
                || match (&i.to, chat_handles) {
                    (Some(to), [only]) => normalize_handle(to) == normalize_handle(only),
                    _ => false,
                };
            if !chat_ok {
                return false;
            }
            msg.sent_ms >= i.created_ms - SKEW_BEFORE_MS
                && msg.sent_ms <= i.updated_ms + LATE_AFTER_MS
        })
        .min_by(|a, b| (a.created_ms, &a.client_id).cmp(&(b.created_ms, &b.client_id)))
        .map(|i| i.client_id.clone())
}

/// Pending outbox items plus retryable `failed` rows (timeout/interrupted sends).
fn reconcile_candidates(store: &dyn Store) -> Result<Vec<OutboxItem>> {
    let mut items = store.outbox_pending()?;
    for item in retryable_failed_from_log(store)? {
        if items.iter().any(|i| i.client_id == item.client_id) {
            continue;
        }
        items.push(item);
    }
    items.sort_by(|a, b| {
        a.created_ms
            .cmp(&b.created_ms)
            .then_with(|| a.client_id.cmp(&b.client_id))
    });
    Ok(items)
}

fn retryable_failed_from_log(store: &dyn Store) -> Result<Vec<OutboxItem>> {
    let oldest = store.oldest_seq()?.max(1);
    let cursor = (oldest - 1).max(0);
    let events = store.events_after(cursor, 100_000)?;
    let mut latest: HashMap<String, OutboxItem> = HashMap::new();
    for event in events {
        if let EventData::OutboxUpdate { outbox } = event.data {
            latest.insert(outbox.client_id.clone(), outbox);
        }
    }
    Ok(latest.into_values().filter(is_retryable_failed).collect())
}

/// Mark stale `sent` items as `failed` when no chat.db row ever matched.
pub fn expire_unconfirmed_sent(store: &dyn Store) -> Result<u32> {
    expire_unconfirmed_sent_at(store, now_ms())
}

fn expire_unconfirmed_sent_at(store: &dyn Store, now: i64) -> Result<u32> {
    let mut n = 0u32;
    for item in store.outbox_pending()? {
        if item.state != OutboxState::Sent {
            continue;
        }
        if now.saturating_sub(item.updated_ms) <= UNCONFIRMED_SENT_MS {
            continue;
        }
        if let Some(updated) = store.outbox_set_state(
            &item.client_id,
            OutboxState::Failed,
            None,
            Some(UNCONFIRMED_FAIL_MSG),
        )? {
            if updated.state == OutboxState::Failed
                && updated.error.as_deref() == Some(UNCONFIRMED_FAIL_MSG)
            {
                n += 1;
            }
        }
    }
    Ok(n)
}

/// Read-only: loads pending items and the chat's handles, then [`find_match`].
pub fn claim(
    store: &dyn Store,
    msg: &Message,
    claimed: &HashSet<String>,
) -> Result<Option<String>> {
    if !msg.is_from_me || msg.kind != MessageKind::Text {
        return Ok(None);
    }
    let pending = reconcile_candidates(store)?;
    if pending.is_empty() {
        return Ok(None);
    }
    let handles: Vec<String> = match store.get_chat(&msg.chat_guid)? {
        Some(c) if c.kind == ChatKind::Direct => {
            c.participants.into_iter().map(|p| p.handle).collect()
        }
        _ => Vec::new(),
    };
    Ok(find_match(&pending, msg, &handles, claimed))
}

/// Move the item to `Confirmed` (with `message_guid`), or to `Failed` when the
/// message's delivery state is `Failed`. Idempotent: the store ignores moves of
/// terminal items and returns them unchanged.
pub fn confirm(store: &dyn Store, client_id: &str, msg: &Message) -> Result<Option<OutboxItem>> {
    if msg.state == Some(DeliveryState::Failed) {
        store.outbox_set_state(
            client_id,
            OutboxState::Failed,
            Some(&msg.guid),
            Some("Messages reported that delivery failed"),
        )
    } else {
        store.outbox_set_state(client_id, OutboxState::Confirmed, Some(&msg.guid), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "any;-;+15551234567";

    fn item(id: &str, text: &str, created: i64) -> OutboxItem {
        OutboxItem {
            client_id: id.into(),
            chat_guid: Some(CHAT.into()),
            to: None,
            text: text.into(),
            state: OutboxState::Sent,
            message_guid: None,
            error: None,
            attachment_path: None,
            created_ms: created,
            updated_ms: created + 500,
            send_at_ms: None,
        }
    }

    fn msg(text: &str, sent: i64) -> Message {
        Message {
            guid: "M1".into(),
            chat_guid: CHAT.into(),
            is_from_me: true,
            sender: None,
            kind: MessageKind::Text,
            text: text.into(),
            sent_ms: sent,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: Some(DeliveryState::Sent),
            client_id: None,
            reply_to_guid: None,
            attachments: vec![],
            reactions: vec![],
        }
    }

    fn fm(pending: &[OutboxItem], m: &Message) -> Option<String> {
        find_match(pending, m, &[], &HashSet::new())
    }

    #[test]
    fn normalize_text_cases() {
        assert_eq!(normalize_text("  a\r\nb\rc \n"), "a\nb\nc");
        assert_eq!(normalize_text("a\u{FFFC}b\u{FFFD}"), "ab");
        assert_eq!(normalize_text("e\u{301}"), "\u{e9}");
    }

    #[test]
    fn basic_match() {
        let p = [item("c1", "hi", 1000)];
        assert_eq!(fm(&p, &msg("hi", 1500)), Some("c1".into()));
    }

    #[test]
    fn crlf_vs_lf_and_attributed_body_placeholder() {
        let p = [item("c1", "a\r\nb", 1000)];
        assert_eq!(fm(&p, &msg("a\nb\u{FFFC}", 1500)), Some("c1".into()));
    }

    #[test]
    fn emoji_nfc_nfd() {
        let p = [item("c1", "caf\u{e9} \u{1F44B}", 1000)];
        assert_eq!(
            fm(&p, &msg("cafe\u{301} \u{1F44B}", 1500)),
            Some("c1".into())
        );
    }

    #[test]
    fn duplicates_match_in_fifo_order_with_claims() {
        let p = [item("c2", "hi", 2000), item("c1", "hi", 1000)];
        let mut claimed = HashSet::new();
        let m1 = msg("hi", 2100);
        assert_eq!(find_match(&p, &m1, &[], &claimed), Some("c1".into()));
        claimed.insert("c1".to_string());
        assert_eq!(find_match(&p, &m1, &[], &claimed), Some("c2".into()));
        claimed.insert("c2".to_string());
        assert_eq!(find_match(&p, &m1, &[], &claimed), None);
    }

    #[test]
    fn tie_on_created_breaks_by_client_id() {
        let p = [item("b", "hi", 1000), item("a", "hi", 1000)];
        assert_eq!(fm(&p, &msg("hi", 1100)), Some("a".into()));
    }

    #[test]
    fn identical_text_other_chat_does_not_match() {
        let p = [item("c1", "hi", 1000)];
        let mut m = msg("hi", 1500);
        m.chat_guid = "any;-;+15559999999".into();
        assert_eq!(fm(&p, &m), None);
    }

    #[test]
    fn to_targeted_direct_chat() {
        let mut it = item("c1", "hi", 1000);
        it.chat_guid = None;
        it.to = Some("(555) 123-4567".into());
        let m = msg("hi", 1500);
        let handles = vec!["+15551234567".to_string()];
        assert_eq!(
            find_match(&[it.clone()], &m, &handles, &HashSet::new()),
            Some("c1".into())
        );
        // Group chat (multiple handles) or unknown chat: no match.
        let two = vec!["+15551234567".to_string(), "+15550000000".to_string()];
        assert_eq!(find_match(&[it.clone()], &m, &two, &HashSet::new()), None);
        assert_eq!(find_match(&[it], &m, &[], &HashSet::new()), None);
    }

    #[test]
    fn to_email_case_insensitive() {
        let mut it = item("c1", "hi", 1000);
        it.chat_guid = None;
        it.to = Some("Bob@Example.COM".into());
        let handles = vec!["bob@example.com".to_string()];
        assert_eq!(
            find_match(&[it], &msg("hi", 1100), &handles, &HashSet::new()),
            Some("c1".into())
        );
    }

    #[test]
    fn handle_normalization() {
        assert_eq!(normalize_handle("5551234567"), "+15551234567");
        assert_eq!(normalize_handle("1 (555) 123-4567"), "+15551234567");
        assert_eq!(normalize_handle("+1 555-123-4567"), "+15551234567");
        assert_eq!(normalize_handle(" A@B.c "), "a@b.c");
    }

    #[test]
    fn incoming_never_matches() {
        let p = [item("c1", "hi", 1000)];
        let mut m = msg("hi", 1500);
        m.is_from_me = false;
        assert_eq!(fm(&p, &m), None);
    }

    #[test]
    fn non_text_kind_never_matches() {
        let p = [item("c1", "hi", 1000)];
        let mut m = msg("hi", 1500);
        m.kind = MessageKind::Attachment;
        assert_eq!(fm(&p, &m), None);
    }

    #[test]
    fn time_window() {
        let p = [item("c1", "hi", 10_000)]; // updated 10_500
        assert_eq!(fm(&p, &msg("hi", 7_999)), None);
        assert_eq!(fm(&p, &msg("hi", 8_000)), Some("c1".into()));
        assert_eq!(fm(&p, &msg("hi", 70_500)), Some("c1".into()));
        assert_eq!(fm(&p, &msg("hi", 70_501)), None);
    }

    #[test]
    fn state_filtering() {
        let mut it = item("c1", "hi", 1000);
        let m = msg("hi", 1500);
        it.state = OutboxState::Queued;
        assert_eq!(fm(&[it.clone()], &m), None);
        it.state = OutboxState::Sending;
        assert_eq!(fm(&[it.clone()], &m), Some("c1".into()));
        it.state = OutboxState::Confirmed;
        assert_eq!(fm(&[it.clone()], &m), None);
        it.state = OutboxState::Failed;
        assert_eq!(fm(&[it], &m), None);
    }

    #[test]
    fn different_text_does_not_match() {
        let p = [item("c1", "hi", 1000)];
        assert_eq!(fm(&p, &msg("hello", 1500)), None);
    }

    // ---- Store-integrated tests ------------------------------------------

    use crate::testutil::conformance::{sample_chat, sample_message, sample_outbox};
    use crate::testutil::mem_store::MemStore;
    use tm_proto::{EventData, Participant};

    /// Create an outbox item in `state` with the given creation time.
    fn put(store: &MemStore, mut it: OutboxItem, state: OutboxState, created: i64) {
        it.created_ms = created;
        let id = it.client_id.clone();
        store.outbox_create(it).unwrap();
        if state != OutboxState::Queued {
            store.outbox_set_state(&id, state, None, None).unwrap();
        }
    }

    fn outbox_events(store: &MemStore) -> Vec<OutboxItem> {
        store
            .events_after(0, 1000)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.data {
                EventData::OutboxUpdate { outbox } => Some(outbox),
                _ => None,
            })
            .collect()
    }

    fn smsg(guid: &str, text: &str, sent: i64) -> Message {
        sample_message(guid, CHAT, sent, text, true)
    }

    #[test]
    fn claim_finds_sending_and_sent_by_chat_guid() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sending,
            1000,
        );
        put(
            &store,
            sample_outbox("c2", CHAT, "yo"),
            OutboxState::Sent,
            1000,
        );
        let none = HashSet::new();
        assert_eq!(
            claim(&store, &smsg("M1", "hi", 1500), &none).unwrap(),
            Some("c1".into())
        );
        assert_eq!(
            claim(&store, &smsg("M2", "yo", 1500), &none).unwrap(),
            Some("c2".into())
        );
        assert_eq!(
            claim(&store, &smsg("M3", "zzz", 1500), &none).unwrap(),
            None
        );
    }

    #[test]
    fn claim_to_targeted_uses_stored_direct_chat() {
        let store = MemStore::new();
        let mut chat = sample_chat(CHAT, 1);
        chat.participants = vec![Participant {
            handle: "+15551234567".into(),
            name: None,
        }];
        store.append(vec![EventData::ChatUpsert { chat }]).unwrap();
        let mut it = sample_outbox("c1", CHAT, "hi");
        it.chat_guid = None;
        it.to = Some("555-123-4567".into());
        put(&store, it, OutboxState::Sent, 1000);
        assert_eq!(
            claim(&store, &smsg("M1", "hi", 1500), &HashSet::new()).unwrap(),
            Some("c1".into())
        );
        // Unknown chat => no handles => no match.
        let mut other = smsg("M2", "hi", 1500);
        other.chat_guid = "any;-;+19998887777".into();
        assert_eq!(claim(&store, &other, &HashSet::new()).unwrap(), None);
    }

    #[test]
    fn retryable_failed_matches_and_is_confirmed() {
        let store = MemStore::new();
        let mut chat = sample_chat(CHAT, 1);
        chat.participants = vec![Participant {
            handle: "+15551234567".into(),
            name: None,
        }];
        store.append(vec![EventData::ChatUpsert { chat }]).unwrap();
        let it = sample_outbox("c1", CHAT, "hi");
        put(&store, it, OutboxState::Sent, 1000);
        store
            .outbox_set_state("c1", OutboxState::Failed, None, Some("timeout: worker"))
            .unwrap();
        let got = claim(&store, &smsg("M1", "hi", 1500), &HashSet::new()).unwrap();
        assert_eq!(got.as_deref(), Some("c1"));
        let confirmed = confirm(&store, "c1", &smsg("M1", "hi", 1500))
            .unwrap()
            .unwrap();
        // A timed-out/interrupted send that actually went through is promoted.
        assert_eq!(confirmed.state, OutboxState::Confirmed);
        assert_eq!(confirmed.error, None);
    }

    #[test]
    fn expire_unconfirmed_sent_moves_to_failed() {
        let store = MemStore::new();
        let it = sample_outbox("c1", CHAT, "hi");
        put(&store, it, OutboxState::Sent, 1_000_000);
        let sent = store.outbox_get("c1").unwrap().unwrap();
        let now = sent.updated_ms + UNCONFIRMED_SENT_MS + 1;
        assert_eq!(expire_unconfirmed_sent_at(&store, now).unwrap(), 1);
        let ob = store.outbox_get("c1").unwrap().unwrap();
        assert_eq!(ob.state, OutboxState::Failed);
        assert_eq!(ob.error.as_deref(), Some(UNCONFIRMED_FAIL_MSG));
    }

    #[test]
    fn claim_ignores_queued_and_terminal() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("q", CHAT, "hi"),
            OutboxState::Queued,
            1000,
        );
        put(
            &store,
            sample_outbox("d", CHAT, "hi"),
            OutboxState::Confirmed,
            1000,
        );
        put(
            &store,
            sample_outbox("f", CHAT, "hi"),
            OutboxState::Failed,
            1000,
        );
        assert_eq!(
            claim(&store, &smsg("M1", "hi", 1500), &HashSet::new()).unwrap(),
            None
        );
    }

    #[test]
    fn claim_respects_claimed_set() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sent,
            1000,
        );
        let claimed: HashSet<String> = ["c1".to_string()].into();
        assert_eq!(
            claim(&store, &smsg("M1", "hi", 1500), &claimed).unwrap(),
            None
        );
    }

    #[test]
    fn confirm_sets_confirmed_and_emits_event() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sent,
            1000,
        );
        let before = outbox_events(&store).len();
        let got = confirm(&store, "c1", &smsg("M1", "hi", 1500))
            .unwrap()
            .unwrap();
        assert_eq!(got.state, OutboxState::Confirmed);
        assert_eq!(got.message_guid.as_deref(), Some("M1"));
        let evs = outbox_events(&store);
        assert_eq!(evs.len(), before + 1);
        let last = evs.last().unwrap();
        assert_eq!(last.state, OutboxState::Confirmed);
        assert_eq!(last.message_guid.as_deref(), Some("M1"));
        assert_eq!(
            store.outbox_get("c1").unwrap().unwrap().state,
            OutboxState::Confirmed
        );
    }

    #[test]
    fn confirm_failed_message_sets_failed() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sent,
            1000,
        );
        let mut m = smsg("M1", "hi", 1500);
        m.state = Some(DeliveryState::Failed);
        let got = confirm(&store, "c1", &m).unwrap().unwrap();
        assert_eq!(got.state, OutboxState::Failed);
        assert!(got.error.as_deref().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn confirm_is_idempotent() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sent,
            1000,
        );
        let m = smsg("M1", "hi", 1500);
        confirm(&store, "c1", &m).unwrap();
        let head = store.head_seq().unwrap();
        let again = confirm(&store, "c1", &m).unwrap().unwrap();
        assert_eq!(again.state, OutboxState::Confirmed);
        assert_eq!(store.head_seq().unwrap(), head);
    }

    #[test]
    fn confirm_unknown_client_id_is_none() {
        let store = MemStore::new();
        assert!(confirm(&store, "nope", &smsg("M1", "hi", 1500))
            .unwrap()
            .is_none());
    }

    #[test]
    fn fifo_two_identical_texts_across_rounds() {
        let store = MemStore::new();
        put(
            &store,
            sample_outbox("c2", CHAT, "hi"),
            OutboxState::Sent,
            2000,
        );
        put(
            &store,
            sample_outbox("c1", CHAT, "hi"),
            OutboxState::Sent,
            1000,
        );
        let none = HashSet::new();
        let m1 = smsg("M1", "hi", 2100);
        let id1 = claim(&store, &m1, &none).unwrap().unwrap();
        assert_eq!(id1, "c1");
        confirm(&store, &id1, &m1).unwrap();
        let m2 = smsg("M2", "hi", 2200);
        let id2 = claim(&store, &m2, &none).unwrap().unwrap();
        assert_eq!(id2, "c2");
        confirm(&store, &id2, &m2).unwrap();
        assert_eq!(claim(&store, &smsg("M3", "hi", 2300), &none).unwrap(), None);
        assert_eq!(
            store
                .outbox_get("c1")
                .unwrap()
                .unwrap()
                .message_guid
                .as_deref(),
            Some("M1")
        );
        assert_eq!(
            store
                .outbox_get("c2")
                .unwrap()
                .unwrap()
                .message_guid
                .as_deref(),
            Some("M2")
        );
    }
}
