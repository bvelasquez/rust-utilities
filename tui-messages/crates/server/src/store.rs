//! The `Store` trait: the single boundary between ingestion (the only writer
//! of chats/messages) and the HTTP API (reader, plus outbox writer).
//!
//! Implementations: `cache::SqliteStore` (production, `tmd.db`) and
//! `testutil::mem_store::MemStore` (tests). Both must pass
//! `testutil::conformance`.
//!
//! All methods are **blocking** (rusqlite); async callers wrap them in
//! `tokio::task::spawn_blocking`. Implementations must be internally
//! synchronized (`Send + Sync`).
//!
//! # Semantics every implementation MUST follow
//!
//! * **Event log.** `append` applies each [`EventData`] to the materialized
//!   tables AND records one [`Event`] per item, all in one atomic transaction.
//!   `seq` is strictly increasing starting at 1 within an epoch, gap-free.
//!   After a successful `append` the `subscribe()` channel is notified with the
//!   new head.
//! * **Idempotent upserts.** `ChatUpsert`/`MessageUpsert` replace by `guid`.
//!   `MessageDelete` of an unknown guid is a no-op: nothing is logged and the
//!   head does not move for that item.
//! * **Chat `last_message`/`last_activity_ms`** are whatever the writer put in
//!   the `Chat` it upserted; the store does not recompute them.
//! * **Ordering.** `list_chats`: `last_activity_ms` DESC, then `guid` ASC.
//!   A cursor is `(last_activity_ms, guid)` of the last row returned. An empty
//!   guid means the legacy `before` cut (`last_activity_ms` strictly less).
//!   `list_messages`: see below.
//! * **Retention.** `oldest_seq()` is the smallest `seq` still available (head+1
//!   when the log is empty). A cursor `c` can continue iff `c >= oldest_seq()-1`.
//!   Implementations prune to at least 7 days AND 100_000 events, whichever
//!   retains more.
//! * **Outbox.** `outbox_create` is idempotent on `client_id` and appends an
//!   `outbox.update` event (state `queued`) only when it creates.
//!   `outbox_set_state` updates the item, bumps `updated_ms`, and appends an
//!   `outbox.update` event. State only moves forward
//!   (`queued < sending < sent < confirmed|failed`); an attempt to move a
//!   terminal item or move backwards returns the unchanged item and appends
//!   nothing.
//! * **Epoch.** A random string chosen when the cache is created; `rebuild()`
//!   drops chats, messages, and events. Outbox rows and contact marks are kept.
//!   A new epoch is chosen and seq restarts at 0.

use tm_proto::{Chat, ContactMark, Event, EventData, Message, OutboxItem, OutboxState};
use tokio::sync::watch;

pub type StoreResult<T> = anyhow::Result<T>;

/// Caller passed a cursor or token the store cannot parse. HTTP handlers map
/// this to `400 bad_request` and do not forward the underlying message.
#[derive(Debug, Clone)]
pub struct InvalidArgument {
    pub message: String,
}

impl std::fmt::Display for InvalidArgument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for InvalidArgument {}

impl InvalidArgument {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Epoch, head, and oldest sequence read under one lock (or one transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncBounds {
    pub epoch: String,
    pub head: i64,
    pub oldest: i64,
}

/// Meta key ingest writes after each successful sync tick, including the
/// initial `chat.db` scan (`ingest::WATERMARK_KEY`). Absent until that scan
/// has committed.
pub const INGEST_WATERMARK_META: &str = "ingest.watermark";

/// Result of [`Store::outbox_create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxCreate {
    /// New item stored (state `queued`).
    Created(OutboxItem),
    /// An item with this `client_id` already existed; returned unchanged.
    Existing(OutboxItem),
}

pub trait Store: Send + Sync + 'static {
    // ---- identity / log position -------------------------------------
    /// Current cache epoch.
    fn epoch(&self) -> String;
    /// Highest `seq` in the log (0 if none yet).
    fn head_seq(&self) -> StoreResult<i64>;
    /// Smallest retained `seq` (head+1 when the log is empty).
    fn oldest_seq(&self) -> StoreResult<i64>;
    /// [`epoch`](Store::epoch), [`head_seq`](Store::head_seq), and
    /// [`oldest_seq`](Store::oldest_seq) from one critical section so a
    /// rebuild cannot publish a new epoch against the previous log (or the
    /// reverse).
    fn sync_bounds(&self) -> StoreResult<SyncBounds> {
        Ok(SyncBounds {
            epoch: self.epoch(),
            head: self.head_seq()?,
            oldest: self.oldest_seq()?,
        })
    }
    /// Receiver that yields the new head after each successful `append`
    /// (and after `rebuild`). Used for long-poll wakeups.
    fn subscribe(&self) -> watch::Receiver<i64>;

    // ---- reads (API) --------------------------------------------------
    /// Events with `seq > cursor`, ascending, at most `limit`.
    fn events_after(&self, cursor: i64, limit: usize) -> StoreResult<Vec<Event>>;
    /// Chats ordered by `last_activity_ms` DESC then `guid` ASC.
    ///
    /// `before` is the cursor of the last row the client already has:
    /// `(last_activity_ms, guid)`. A non-empty guid selects
    /// `(last_activity_ms < ms) OR (last_activity_ms = ms AND guid > cursor_guid)`.
    /// An empty guid keeps the legacy cut: `last_activity_ms < ms` only
    /// (`before` without `before_guid`). `None` is the first page.
    ///
    /// `next` is `Some((last_activity_ms, guid))` of the last returned chat
    /// iff more chats remain.
    #[allow(clippy::type_complexity)]
    fn list_chats(
        &self,
        before: Option<(i64, String)>,
        limit: usize,
    ) -> StoreResult<(Vec<Chat>, Option<(i64, String)>)>;
    fn get_chat(&self, guid: &str) -> StoreResult<Option<Chat>>;
    fn get_message(&self, guid: &str) -> StoreResult<Option<Message>>;
    /// The newest `limit` messages of `chat_guid` strictly older than the
    /// `before` token, returned ASCENDING by `(sent_ms, guid)`. `before` is an
    /// token previously returned as `next_before`. The format is fixed as
    /// `"{sent_ms}:{guid}"` (the first-party client derives it from its cache;
    /// third-party clients must treat it as opaque and only echo it back).
    /// `next_before` is `Some` iff older messages remain.
    fn list_messages(
        &self,
        chat_guid: &str,
        before: Option<&str>,
        limit: usize,
    ) -> StoreResult<(Vec<Message>, Option<String>)>;
    /// Guid of the existing 1:1 chat whose only participant is `handle`
    /// (compared case-insensitively for emails, exact for phone numbers).
    fn find_direct_chat(&self, handle: &str) -> StoreResult<Option<String>>;
    /// Spam and blocked contact marks, newest `updated_ms` first.
    ///
    /// These rows survive [`Store::rebuild`].
    fn list_marks(&self) -> StoreResult<Vec<ContactMark>>;

    // ---- writes (ingest + outbox) ------------------------------------------
    /// Apply changes and log them atomically. Returns the new head.
    fn append(&self, changes: Vec<EventData>) -> StoreResult<i64>;
    /// Drop chats/messages/events and start a new epoch (see module docs).
    fn rebuild(&self) -> StoreResult<()>;
    /// Apply many changes WITHOUT logging events or notifying subscribers.
    /// Only for the initial backfill right after the cache was created or
    /// `rebuild()` (head must still be 0): every client holds a stale epoch and
    /// will resnapshot anyway, so logging 70k historical events would only
    /// waste retention. Default falls back to `append` (correct but noisy).
    fn bulk_load(&self, changes: Vec<EventData>) -> StoreResult<()> {
        self.append(changes).map(|_| ())
    }

    /// Start a new epoch WITHOUT dropping data or events. Used after a rebuild +
    /// `bulk_load` so a client that snapshotted the half-empty store in between
    /// sees an epoch mismatch and resnapshots the complete store.
    fn bump_epoch(&self) -> StoreResult<()>;

    // ---- outbox -------------------------------------------------------
    fn outbox_get(&self, client_id: &str) -> StoreResult<Option<OutboxItem>>;
    fn outbox_create(&self, item: OutboxItem) -> StoreResult<OutboxCreate>;
    /// Move an item to `state` (see module docs for forward-only rule).
    /// Returns the (possibly unchanged) item, or `None` if unknown.
    fn outbox_set_state(
        &self,
        client_id: &str,
        state: OutboxState,
        message_guid: Option<&str>,
        error: Option<&str>,
    ) -> StoreResult<Option<OutboxItem>>;
    /// Non-terminal items (`queued`, `sending`, `sent`), oldest `created_ms` first.
    fn outbox_pending(&self) -> StoreResult<Vec<OutboxItem>>;
    /// Items waiting for human approval (`agent_pending`).
    fn outbox_agent_pending(&self) -> StoreResult<Vec<OutboxItem>>;

    // ---- small key/value metadata (ingest watermark, etc.) ---------------------
    fn meta_get(&self, key: &str) -> StoreResult<Option<String>>;
    fn meta_set(&self, key: &str, value: &str) -> StoreResult<()>;
}

/// A `failed` item whose error says the send may still have gone through
/// (`timeout:` / `interrupted:`). Reconcile may promote it to `confirmed` when
/// the real message shows up in chat.db; this is the only terminal exception.
pub fn is_retryable_failure(item: &tm_proto::OutboxItem) -> bool {
    item.state == tm_proto::OutboxState::Failed
        && item.error.as_deref().is_some_and(|e| {
            e.starts_with(crate::sender::SEND_ERR_TIMEOUT_PREFIX)
                || e.starts_with(crate::sender::SEND_ERR_INTERRUPTED_PREFIX)
        })
}
