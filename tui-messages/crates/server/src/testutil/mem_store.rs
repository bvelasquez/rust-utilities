//! In-memory [`Store`](crate::store::Store) for tests.
//!
//! # Readings where the trait is loose
//!
//! * **Message cursor.** `next_before` is `{sent_ms}:{guid}` of the oldest
//!   message in the returned page (the newest `limit` rows strictly before the
//!   previous cursor, then flipped back to ascending). The next call asks for
//!   rows strictly older than that message. A cursor that is not
//!   `"{sent_ms}:{guid}"` (split on the first `:`) is an error.
//! * **Chat page ties.** Ordering is `last_activity_ms` DESC, `guid` ASC.
//!   `before == Some((ms, guid))` with a non-empty guid keeps rows where
//!   `last_activity_ms < ms` OR (`last_activity_ms == ms` AND `guid > cursor`).
//!   An empty guid is the legacy strict `<` cut on `last_activity_ms` alone
//!   (a page that ends in a tie does not return the rest of that tie).
//!   `limit == 0` yields an empty page and `next == None`.
//! * **`MessageDelete`.** The row is removed when `guid` exists. `chat_guid`
//!   is logged as given and is not checked against the stored message.
//! * **`EventData::Unknown`.** Logged with the next `seq` and applied to no
//!   map, so the log stays gap-free. This is not the unknown-delete no-op.
//! * **Notify.** `append` publishes the new head once, after the whole batch,
//!   and only when at least one event was logged. A batch of unknown deletes
//!   does not wake subscribers. `rebuild` always publishes `0`, including when
//!   the head was already 0, because the epoch changed.
//! * **Retention.** [`MemStore::new`] keeps the newest 100_000 events and also
//!   any event younger than 7 days, matching the trait (whichever retains
//!   more). [`MemStore::with_retention`] drops the oldest events past `max`
//!   even when they are recent, so tests can force a short log. Pruning
//!   removes log rows only; chats, messages, and outbox rows already applied
//!   stay. An empty log reports `oldest_seq() == head + 1`, including after
//!   the log has been pruned down to nothing.
//! * **Direct chats.** A match is `ChatKind::Direct` with exactly one
//!   participant. Handles containing `@` compare ASCII-case-insensitively
//!   (emails). Any other handle compares exactly (phone numbers). When several
//!   chats match, the greatest `last_activity_ms` wins, then `guid` ASC.
//! * **Outbox.** `append(OutboxUpdate)` replaces the item by `client_id` with
//!   no forward-only check (log replay). `outbox_create` forces `queued` and
//!   otherwise stores the caller's item, including timestamps. A repeat
//!   `client_id` returns the stored item and does not compare bodies.
//!   `outbox_set_state` moves only to a strictly higher rank
//!   (`queued < sending < sent < confirmed|failed`); equal rank (same state,
//!   or `confirmed` vs `failed`) is a no-op. `None` guid/error leaves the
//!   existing field in place. `outbox_pending` breaks `created_ms` ties by
//!   `client_id` ASC.
//! * **`rebuild`.** Drops chats, messages, and events. Keeps outbox, contact
//!   marks, and meta (meta is server-local, same class as the outbox the trait
//!   keeps). New epoch; head restarts at 0 so the next event is seq 1.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use tm_proto::{
    Chat, ChatKind, ContactMark, Event, EventData, MarkStatus, Message, OutboxItem, OutboxState,
};
use tokio::sync::watch;
use uuid::Uuid;

use crate::store::{InvalidArgument, OutboxCreate, Store, StoreResult, SyncBounds};

const DEFAULT_MAX_EVENTS: usize = 100_000;
const SEVEN_DAYS_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Process-local store. Internally synchronized; methods are blocking.
pub struct MemStore {
    inner: Mutex<Inner>,
    /// Latest head. Lives outside the mutex so [`Store::subscribe`] does not
    /// take the data lock. Updated with `send_replace` (not `send`) so the
    /// value sticks when nobody is listening yet.
    notify: watch::Sender<i64>,
    max_events: usize,
    /// When set, events younger than 7 days survive even past `max_events`.
    keep_recent_floor: bool,
}

struct Inner {
    epoch: String,
    head: i64,
    chats: HashMap<String, Chat>,
    messages: HashMap<String, Message>,
    events: Vec<Event>,
    outbox: HashMap<String, OutboxItem>,
    marks: HashMap<String, ContactMark>,
    meta: HashMap<String, String>,
}

impl MemStore {
    /// Store that retains at least 7 days and 100_000 events.
    pub fn new() -> Self {
        Self::build(DEFAULT_MAX_EVENTS, true)
    }

    /// Store that keeps at most `max_events` log rows, ignoring the 7-day floor.
    ///
    /// `max_events == 0` retains nothing. Materialized rows are still updated.
    pub fn with_retention(max_events: usize) -> Self {
        Self::build(max_events, false)
    }

    fn build(max_events: usize, keep_recent_floor: bool) -> Self {
        let (notify, rx) = watch::channel(0_i64);
        // Drop the bootstrap receiver. `Sender::subscribe` opens later ones,
        // and `send_replace` records the head with zero receivers.
        drop(rx);
        Self {
            inner: Mutex::new(Inner::new()),
            notify,
            max_events,
            keep_recent_floor,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Critical sections only touch store data, so a poison means a bug
        // inside the store. Recover the guard rather than bricking tests.
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Default for MemStore {
    fn default() -> Self {
        Self::new()
    }
}

impl Inner {
    fn new() -> Self {
        Self {
            epoch: new_epoch(),
            head: 0,
            chats: HashMap::new(),
            messages: HashMap::new(),
            events: Vec::new(),
            outbox: HashMap::new(),
            marks: HashMap::new(),
            meta: HashMap::new(),
        }
    }

    /// Apply one change. `false` means "do not log" (unknown delete).
    fn apply(&mut self, change: &EventData) -> bool {
        match change {
            EventData::ChatUpsert { chat } => {
                let _previous = self.chats.insert(chat.guid.clone(), chat.clone());
                true
            }
            EventData::MessageUpsert { message } => {
                let _previous = self.messages.insert(message.guid.clone(), message.clone());
                true
            }
            EventData::MessageDelete { guid, .. } => self.messages.remove(guid).is_some(),
            EventData::OutboxUpdate { outbox } => {
                let _previous = self.outbox.insert(outbox.client_id.clone(), outbox.clone());
                true
            }
            EventData::ContactMark {
                handle,
                status,
                updated_ms,
            } => {
                match status {
                    MarkStatus::Clear => {
                        self.marks.remove(handle);
                    }
                    MarkStatus::Spam | MarkStatus::Blocked => {
                        self.marks.insert(
                            handle.clone(),
                            ContactMark {
                                handle: handle.clone(),
                                status: *status,
                                updated_ms: *updated_ms,
                            },
                        );
                    }
                }
                true
            }
            EventData::Unknown => true,
        }
    }

    fn push_event(&mut self, data: EventData, ts_ms: i64) {
        self.head += 1;
        self.events.push(Event {
            seq: self.head,
            ts_ms,
            data,
        });
    }

    fn prune(&mut self, max_events: usize, keep_recent_floor: bool) {
        let cutoff = keep_recent_floor.then(|| now_ms().saturating_sub(SEVEN_DAYS_MS));
        let mut drop_count = 0;
        let overflow = self.events.len().saturating_sub(max_events);
        while drop_count < overflow {
            let Some(oldest) = self.events.get(drop_count) else {
                break;
            };
            if let Some(cutoff) = cutoff {
                if oldest.ts_ms >= cutoff {
                    break;
                }
            }
            drop_count += 1;
        }
        if drop_count > 0 {
            self.events.drain(..drop_count);
        }
    }

    fn oldest_seq(&self) -> i64 {
        self.events
            .first()
            .map(|event| event.seq)
            .unwrap_or_else(|| self.head.saturating_add(1))
    }
}

impl Store for MemStore {
    fn epoch(&self) -> String {
        self.lock().epoch.clone()
    }

    fn head_seq(&self) -> StoreResult<i64> {
        Ok(self.lock().head)
    }

    fn oldest_seq(&self) -> StoreResult<i64> {
        Ok(self.lock().oldest_seq())
    }

    fn sync_bounds(&self) -> StoreResult<SyncBounds> {
        let guard = self.lock();
        Ok(SyncBounds {
            epoch: guard.epoch.clone(),
            head: guard.head,
            oldest: guard.oldest_seq(),
        })
    }

    fn subscribe(&self) -> watch::Receiver<i64> {
        self.notify.subscribe()
    }

    fn events_after(&self, cursor: i64, limit: usize) -> StoreResult<Vec<Event>> {
        let guard = self.lock();
        Ok(guard
            .events
            .iter()
            .filter(|event| event.seq > cursor)
            .take(limit)
            .cloned()
            .collect())
    }

    fn list_chats(
        &self,
        before: Option<(i64, String)>,
        limit: usize,
    ) -> StoreResult<(Vec<Chat>, Option<(i64, String)>)> {
        let guard = self.lock();
        let mut chats: Vec<Chat> = guard
            .chats
            .values()
            .filter(|chat| match &before {
                None => true,
                Some((ms, guid)) if guid.is_empty() => chat.last_activity_ms < *ms,
                Some((ms, guid)) => {
                    chat.last_activity_ms < *ms
                        || (chat.last_activity_ms == *ms && chat.guid.as_str() > guid.as_str())
                }
            })
            .cloned()
            .collect();
        chats.sort_by(|left, right| {
            right
                .last_activity_ms
                .cmp(&left.last_activity_ms)
                .then_with(|| left.guid.cmp(&right.guid))
        });
        let more = chats.len() > limit;
        chats.truncate(limit);
        let next = if more {
            chats
                .last()
                .map(|chat| (chat.last_activity_ms, chat.guid.clone()))
        } else {
            None
        };
        Ok((chats, next))
    }

    fn get_chat(&self, guid: &str) -> StoreResult<Option<Chat>> {
        Ok(self.lock().chats.get(guid).cloned())
    }

    fn get_message(&self, guid: &str) -> StoreResult<Option<Message>> {
        Ok(self.lock().messages.get(guid).cloned())
    }

    fn list_messages(
        &self,
        chat_guid: &str,
        before: Option<&str>,
        limit: usize,
    ) -> StoreResult<(Vec<Message>, Option<String>)> {
        let cursor = match before {
            Some(token) => Some(parse_message_cursor(token)?),
            None => None,
        };
        let guard = self.lock();
        let mut messages: Vec<Message> = guard
            .messages
            .values()
            .filter(|message| message.chat_guid == chat_guid)
            .filter(|message| match &cursor {
                Some((sent_ms, guid)) => is_strictly_older(message, *sent_ms, guid),
                None => true,
            })
            .cloned()
            .collect();
        messages.sort_by(|left, right| {
            left.sent_ms
                .cmp(&right.sent_ms)
                .then_with(|| left.guid.cmp(&right.guid))
        });
        let start = messages.len().saturating_sub(limit);
        let older_remain = start > 0;
        let page = messages.split_off(start);
        let next_before = if older_remain {
            page.first()
                .map(|message| format!("{}:{}", message.sent_ms, message.guid))
        } else {
            None
        };
        Ok((page, next_before))
    }

    fn find_direct_chat(&self, handle: &str) -> StoreResult<Option<String>> {
        let guard = self.lock();
        let mut matches: Vec<&Chat> = guard
            .chats
            .values()
            .filter(|chat| {
                chat.kind == ChatKind::Direct
                    && chat.participants.len() == 1
                    && handles_match(&chat.participants[0].handle, handle)
            })
            .collect();
        matches.sort_by(|left, right| {
            right
                .last_activity_ms
                .cmp(&left.last_activity_ms)
                .then_with(|| left.guid.cmp(&right.guid))
        });
        Ok(matches.first().map(|chat| chat.guid.clone()))
    }

    fn list_marks(&self) -> StoreResult<Vec<ContactMark>> {
        let mut marks: Vec<ContactMark> = self.lock().marks.values().cloned().collect();
        marks.sort_by(|left, right| {
            right
                .updated_ms
                .cmp(&left.updated_ms)
                .then_with(|| left.handle.cmp(&right.handle))
        });
        Ok(marks)
    }

    fn append(&self, changes: Vec<EventData>) -> StoreResult<i64> {
        let notify = &self.notify;
        let max_events = self.max_events;
        let keep_recent_floor = self.keep_recent_floor;
        let mut guard = self.lock();
        let ts_ms = now_ms();
        let mut logged = 0_usize;
        for change in changes {
            if guard.apply(&change) {
                guard.push_event(change, ts_ms);
                logged += 1;
            }
        }
        if logged > 0 {
            guard.prune(max_events, keep_recent_floor);
            let _prev = notify.send_replace(guard.head);
        }
        Ok(guard.head)
    }

    fn rebuild(&self) -> StoreResult<()> {
        let notify = &self.notify;
        let mut guard = self.lock();
        guard.chats.clear();
        guard.messages.clear();
        guard.events.clear();
        guard.head = 0;
        guard.epoch = new_epoch();
        // Always wake, even when the watched head was already 0.
        notify.send_modify(|head| *head = 0);
        Ok(())
    }

    fn bump_epoch(&self) -> StoreResult<()> {
        let notify = &self.notify;
        let mut guard = self.lock();
        guard.epoch = new_epoch();
        notify.send_modify(|_| {});
        Ok(())
    }

    fn outbox_get(&self, client_id: &str) -> StoreResult<Option<OutboxItem>> {
        Ok(self.lock().outbox.get(client_id).cloned())
    }

    fn outbox_create(&self, mut item: OutboxItem) -> StoreResult<OutboxCreate> {
        let notify = &self.notify;
        let max_events = self.max_events;
        let keep_recent_floor = self.keep_recent_floor;
        let mut guard = self.lock();
        if let Some(existing) = guard.outbox.get(&item.client_id) {
            return Ok(OutboxCreate::Existing(existing.clone()));
        }
        item.state = OutboxState::Queued;
        let stored = item.clone();
        let _previous = guard
            .outbox
            .insert(stored.client_id.clone(), stored.clone());
        guard.push_event(
            EventData::OutboxUpdate {
                outbox: stored.clone(),
            },
            now_ms(),
        );
        guard.prune(max_events, keep_recent_floor);
        let _prev = notify.send_replace(guard.head);
        Ok(OutboxCreate::Created(stored))
    }

    fn outbox_set_state(
        &self,
        client_id: &str,
        state: OutboxState,
        message_guid: Option<&str>,
        error: Option<&str>,
    ) -> StoreResult<Option<OutboxItem>> {
        let notify = &self.notify;
        let max_events = self.max_events;
        let keep_recent_floor = self.keep_recent_floor;
        let mut guard = self.lock();
        let Some(mut item) = guard.outbox.get(client_id).cloned() else {
            return Ok(None);
        };
        let revive = state == OutboxState::Confirmed && crate::store::is_retryable_failure(&item);
        if !revive && outbox_rank(state) <= outbox_rank(item.state) {
            return Ok(Some(item));
        }
        item.state = state;
        if let Some(guid) = message_guid {
            item.message_guid = Some(guid.to_string());
        }
        if let Some(error) = error {
            item.error = Some(error.to_string());
        } else if revive {
            item.error = None;
        }
        let ts_ms = now_ms();
        item.updated_ms = ts_ms;
        let _previous = guard.outbox.insert(client_id.to_string(), item.clone());
        guard.push_event(
            EventData::OutboxUpdate {
                outbox: item.clone(),
            },
            ts_ms,
        );
        guard.prune(max_events, keep_recent_floor);
        let _prev = notify.send_replace(guard.head);
        Ok(Some(item))
    }

    fn outbox_pending(&self) -> StoreResult<Vec<OutboxItem>> {
        let guard = self.lock();
        let mut items: Vec<OutboxItem> = guard
            .outbox
            .values()
            .filter(|item| {
                matches!(
                    item.state,
                    OutboxState::Queued | OutboxState::Sending | OutboxState::Sent
                )
            })
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            left.created_ms
                .cmp(&right.created_ms)
                .then_with(|| left.client_id.cmp(&right.client_id))
        });
        Ok(items)
    }

    fn outbox_agent_pending(&self) -> StoreResult<Vec<OutboxItem>> {
        let guard = self.lock();
        let mut items: Vec<OutboxItem> = guard
            .outbox
            .values()
            .filter(|item| item.state == OutboxState::AgentPending)
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            left.created_ms
                .cmp(&right.created_ms)
                .then_with(|| left.client_id.cmp(&right.client_id))
        });
        Ok(items)
    }

    fn meta_get(&self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.lock().meta.get(key).cloned())
    }

    fn meta_set(&self, key: &str, value: &str) -> StoreResult<()> {
        let _previous = self.lock().meta.insert(key.to_string(), value.to_string());
        Ok(())
    }
}

fn new_epoch() -> String {
    Uuid::new_v4().to_string()
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn outbox_rank(state: OutboxState) -> u8 {
    match state {
        OutboxState::AgentPending => 0,
        OutboxState::Queued => 1,
        OutboxState::Sending => 2,
        OutboxState::Sent => 3,
        OutboxState::Confirmed | OutboxState::Failed => 4,
    }
}

/// Emails (`@` in the handle) fold ASCII case. Phone numbers compare exactly.
fn handles_match(stored: &str, query: &str) -> bool {
    if stored.contains('@') || query.contains('@') {
        stored.eq_ignore_ascii_case(query)
    } else {
        stored == query
    }
}

fn is_strictly_older(message: &Message, sent_ms: i64, guid: &str) -> bool {
    message.sent_ms < sent_ms || (message.sent_ms == sent_ms && message.guid.as_str() < guid)
}

fn parse_message_cursor(token: &str) -> StoreResult<(i64, String)> {
    let invalid = || {
        anyhow::Error::new(InvalidArgument::new(
            "invalid before token: expected \"{sent_ms}:{guid}\"",
        ))
    };
    let (raw_ms, guid) = token.split_once(':').ok_or_else(invalid)?;
    if guid.is_empty() {
        return Err(invalid());
    }
    let sent_ms = raw_ms.parse::<i64>().map_err(|_| invalid())?;
    Ok((sent_ms, guid.to_string()))
}

#[cfg(test)]
mod tests {
    use super::MemStore;
    use crate::store::Store;
    use crate::testutil::conformance;

    fn make() -> Box<dyn Store> {
        Box::new(MemStore::new())
    }

    fn make_with_retention(max_events: usize) -> Box<dyn Store> {
        Box::new(MemStore::with_retention(max_events))
    }

    #[test]
    fn conformance_suite() {
        conformance::run_all(&make);
        conformance::retention_and_oldest_seq(&make, Some(&make_with_retention));
    }

    #[test]
    fn concurrent_appends_are_gapless() {
        use tm_proto::EventData;

        let store = MemStore::new();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let store = &store;
                scope.spawn(move || {
                    for index in 0..100 {
                        let guid = format!("t{thread}-{index}");
                        store
                            .append(vec![EventData::ChatUpsert {
                                chat: conformance::sample_chat(&guid, index),
                            }])
                            .expect("append");
                    }
                });
            }
        });

        let head = store.head_seq().expect("head");
        assert_eq!(head, 400, "4 threads x 100 events");
        let events = store.events_after(0, 1_000).expect("events");
        assert_eq!(events.len(), 400, "nothing pruned and nothing dropped");
        let seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
        let expected: Vec<i64> = (1..=400).collect();
        assert_eq!(seqs, expected, "seqs are unique and gapless");
    }
}
