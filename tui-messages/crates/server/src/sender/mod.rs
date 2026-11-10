//! Sending: the `Sender` trait, the AppleScript implementation, a mock, and
//! the `SendWorker` that drives outbox items through `queued -> sending ->
//! sent|failed`.

mod applescript;
mod worker;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::store::Store;

pub(crate) struct SendHandleInner {
    pub(crate) tx: tokio::sync::mpsc::UnboundedSender<String>,
    pub(crate) store: Arc<dyn Store>,
}

/// Where to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTarget {
    /// Existing chat, by `chat.guid` (verbatim, e.g. `any;-;+1555...`).
    Chat(String),
    /// New 1:1 conversation by phone number or email.
    Handle(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("macOS Automation permission for Messages is missing")]
    NotAuthorized,
    #[error("Messages app is not running or not signed in")]
    MessagesNotRunning,
    #[error("chat not found in Messages")]
    ChatNotFound,
    #[error("Messages did not respond in time")]
    Timeout,
    #[error("{0}")]
    Other(String),
}

impl SendError {
    /// Plain-language text shown to users in `OutboxItem.error`, including the
    /// fix where there is one (e.g. "Run `tmd doctor`").
    pub fn user_message(&self) -> String {
        match self {
            SendError::NotAuthorized => "macOS blocked tmd from controlling Messages. Open System Settings > Privacy & Security > Automation and allow it, or run `tmd doctor`.".into(),
            SendError::MessagesNotRunning => "Messages is not running. Open Messages, sign in, and try again.".into(),
            SendError::ChatNotFound => "That conversation was not found in Messages.".into(),
            SendError::Timeout => "Messages did not respond in time. Try again.".into(),
            SendError::Other(msg) => msg.clone(),
        }
    }
}

pub type SendFuture<'a> = Pin<Box<dyn Future<Output = Result<(), SendError>> + Send + 'a>>;

pub trait Sender: Send + Sync + 'static {
    fn send<'a>(&'a self, target: &'a SendTarget, text: &'a str) -> SendFuture<'a>;
}

/// Sends via `osascript` to Messages.app (see spike/src/send.rs and
/// spike/findings.md section 6): arguments through argv only, hard 15 s
/// timeout, `kill_on_drop`, error classification from stderr codes
/// (-1743 NotAuthorized, -1728 ChatNotFound, -600 MessagesNotRunning, -1712
/// Timeout), one retry after `open -g -j -a Messages` when not running.
pub struct AppleScriptSender;

impl AppleScriptSender {
    pub fn new() -> Self {
        Self
    }
}

impl Default for AppleScriptSender {
    fn default() -> Self {
        Self::new()
    }
}

impl Sender for AppleScriptSender {
    fn send<'a>(&'a self, target: &'a SendTarget, text: &'a str) -> SendFuture<'a> {
        let (script, args) = applescript::script_args(target, text);
        Box::pin(async move {
            if !cfg!(target_os = "macos") {
                return Err(SendError::Other("sending requires macOS".into()));
            }
            applescript::run_applescript_send(script, &args).await
        })
    }
}

#[derive(Default)]
struct MockInner {
    sent: Vec<(SendTarget, String)>,
    fail_queue: VecDeque<SendError>,
    delay_ms: u64,
}

/// Test double: records sends, can be told to fail or delay.
#[derive(Default)]
pub struct MockSender {
    state: Arc<Mutex<MockInner>>,
}

impl MockSender {
    pub fn new() -> Self {
        Self::default()
    }

    /// Successful sends so far, in order.
    pub fn sent(&self) -> Vec<(SendTarget, String)> {
        self.lock_state().sent.clone()
    }

    /// Make the next `n` sends fail with `err` (then succeed again).
    pub fn fail_next(&self, n: usize, err: SendError) {
        let mut guard = self.lock_state();
        for _ in 0..n {
            guard.fail_queue.push_back(err.clone());
        }
    }

    /// Delay every send by `ms` milliseconds.
    pub fn set_delay_ms(&self, ms: u64) {
        self.lock_state().delay_ms = ms;
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, MockInner> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Sender for MockSender {
    fn send<'a>(&'a self, target: &'a SendTarget, text: &'a str) -> SendFuture<'a> {
        let target = target.clone();
        let text = text.to_string();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let (delay, err) = {
                let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                let delay = guard.delay_ms;
                let err = guard.fail_queue.pop_front();
                (delay, err)
            };
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if let Some(err) = err {
                return Err(err);
            }
            let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
            guard.sent.push((target, text));
            Ok(())
        })
    }
}

/// Cheap, cloneable handle to enqueue outbox items for sending.
#[derive(Clone)]
pub struct SendHandle {
    inner: Arc<SendHandleInner>,
}

impl SendHandle {
    /// Queue an existing outbox item (state `queued`) for sending. Never
    /// blocks. If the worker is gone the item is marked `failed`.
    pub fn enqueue(&self, client_id: String) {
        worker::enqueue_client(self, client_id);
    }
}

/// Spawn the single sequential send worker (tokio task). For each queued
/// `client_id`: load the item; set `Sending`; resolve the target (item
/// `chat_guid` => `SendTarget::Chat`; item `to` => if
/// `store.find_direct_chat(to)` finds a chat use `Chat(guid)`, else
/// `Handle(to)`); call the sender; then set `Sent` on success or `Failed` with
/// `SendError::user_message()` on error. All store calls via spawn_blocking.
/// Never panics on a bad item.
pub fn spawn_worker(store: Arc<dyn Store>, sender: Arc<dyn Sender>) -> SendHandle {
    worker::spawn_worker(store, sender)
}

/// Startup recovery: items left in `sending` by a crash/restart are marked
/// `failed` ("interrupted by a server restart; retry"); items still `queued`
/// are returned so the caller can `enqueue` them. `sent` items are untouched.
pub fn recover(store: &dyn Store) -> anyhow::Result<Vec<String>> {
    worker::recover(store)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::now_ms;
    use crate::testutil::mem_store::MemStore;
    use tm_proto::{Chat, ChatKind, EventData, OutboxItem, OutboxState, Participant};
    use tokio::time::{sleep, Duration};

    fn queued_item(
        client_id: &str,
        text: &str,
        to: Option<&str>,
        chat: Option<&str>,
    ) -> OutboxItem {
        let now = now_ms();
        OutboxItem {
            client_id: client_id.to_string(),
            chat_guid: chat.map(str::to_string),
            to: to.map(str::to_string),
            text: text.to_string(),
            state: OutboxState::Queued,
            message_guid: None,
            error: None,
            created_ms: now,
            updated_ms: now,
        }
    }

    #[test]
    fn classify_osascript_errors() {
        assert_eq!(
            applescript::classify_osascript_failure(Some(-1743), ""),
            SendError::NotAuthorized
        );
        assert_eq!(
            applescript::classify_osascript_failure(None, "Not authorized to send"),
            SendError::NotAuthorized
        );
        assert_eq!(
            applescript::classify_osascript_failure(Some(-1728), "Can't get chat"),
            SendError::ChatNotFound
        );
        assert_eq!(
            applescript::classify_osascript_failure(Some(-600), "app isn't running"),
            SendError::MessagesNotRunning
        );
        assert_eq!(
            applescript::classify_osascript_failure(Some(-1712), ""),
            SendError::Timeout
        );
    }

    #[test]
    fn script_args_pass_text_verbatim() {
        let tricky = "say \"hi\"\n\\emoji 🎉";
        let (_, args) = applescript::script_args(&SendTarget::Chat("g".into()), tricky);
        assert_eq!(args.len(), 2);
        assert_eq!(args[1], tricky);
        let (_, args2) = applescript::script_args(&SendTarget::Handle("+1".into()), tricky);
        assert_eq!(args2[1], tricky);
    }

    #[tokio::test]
    async fn worker_success_and_events() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        let handle = spawn_worker(store.clone(), sender.clone());

        let item = queued_item("c1", "hello", Some("+15551234567"), None);
        store.outbox_create(item).unwrap();
        handle.enqueue("c1".into());
        sleep(Duration::from_millis(200)).await;

        let out = store.outbox_get("c1").unwrap().unwrap();
        assert_eq!(out.state, OutboxState::Sent);
        let events = store.events_after(0, 10).unwrap();
        let states: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.data {
                EventData::OutboxUpdate { outbox } => Some(outbox.state),
                _ => None,
            })
            .collect();
        assert!(states.contains(&OutboxState::Queued));
        assert!(states.contains(&OutboxState::Sending));
        assert!(states.contains(&OutboxState::Sent));
        assert_eq!(sender.sent().len(), 1);
    }

    #[tokio::test]
    async fn worker_failure_records_user_message() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        sender.fail_next(1, SendError::NotAuthorized);
        let handle = spawn_worker(store.clone(), sender);

        store
            .outbox_create(queued_item("f1", "x", None, Some("chat-guid")))
            .unwrap();
        handle.enqueue("f1".into());
        sleep(Duration::from_millis(200)).await;

        let out = store.outbox_get("f1").unwrap().unwrap();
        assert_eq!(out.state, OutboxState::Failed);
        assert_eq!(
            out.error.as_deref(),
            Some(SendError::NotAuthorized.user_message().as_str())
        );
    }

    #[tokio::test]
    async fn duplicate_enqueue_sends_once() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        let handle = spawn_worker(store.clone(), sender.clone());
        store
            .outbox_create(queued_item("d1", "once", None, Some("g")))
            .unwrap();
        handle.enqueue("d1".into());
        handle.enqueue("d1".into());
        sleep(Duration::from_millis(300)).await;
        assert_eq!(sender.sent().len(), 1);
    }

    #[tokio::test]
    async fn ordering_preserved() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        sender.set_delay_ms(30);
        let handle = spawn_worker(store.clone(), sender.clone());
        for id in ["a", "b", "c"] {
            store
                .outbox_create(queued_item(id, id, None, Some("g")))
                .unwrap();
            handle.enqueue(id.to_string());
        }
        sleep(Duration::from_millis(500)).await;
        let texts: Vec<_> = sender.sent().into_iter().map(|(_, t)| t).collect();
        assert_eq!(texts, vec!["a", "b", "c"]);
    }

    #[tokio::test]
    async fn resolve_to_direct_chat_uses_chat_target() {
        let store = Arc::new(MemStore::new());
        let chat = Chat {
            guid: "any;-;+15550001111".into(),
            kind: ChatKind::Direct,
            name: "+15550001111".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+15550001111".into(),
                name: None,
            }],
            last_message: None,
            last_activity_ms: now_ms(),
            unread_count: 0,
            archived: false,
        };
        store.append(vec![EventData::ChatUpsert { chat }]).unwrap();

        let sender = Arc::new(MockSender::new());
        let handle = spawn_worker(store.clone(), sender.clone());
        store
            .outbox_create(queued_item("t1", "hi", Some("+15550001111"), None))
            .unwrap();
        handle.enqueue("t1".into());
        sleep(Duration::from_millis(200)).await;

        let sent = sender.sent();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, SendTarget::Chat("any;-;+15550001111".into()));
    }

    #[tokio::test]
    async fn unknown_to_uses_handle() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        let handle = spawn_worker(store.clone(), sender.clone());
        store
            .outbox_create(queued_item("u1", "hi", Some("+19998887777"), None))
            .unwrap();
        handle.enqueue("u1".into());
        sleep(Duration::from_millis(200)).await;
        assert_eq!(
            sender.sent()[0].0,
            SendTarget::Handle("+19998887777".into())
        );
    }

    #[test]
    fn recover_marks_sending_failed_and_returns_queued() {
        let store = MemStore::new();
        let now = now_ms();
        store
            .outbox_create(OutboxItem {
                client_id: "q".into(),
                chat_guid: Some("g".into()),
                to: None,
                text: "t".into(),
                state: OutboxState::Queued,
                message_guid: None,
                error: None,
                created_ms: now,
                updated_ms: now,
            })
            .unwrap();
        store
            .outbox_create(OutboxItem {
                client_id: "s".into(),
                chat_guid: Some("g".into()),
                to: None,
                text: "t".into(),
                state: OutboxState::Queued,
                message_guid: None,
                error: None,
                created_ms: now,
                updated_ms: now,
            })
            .unwrap();
        store
            .outbox_set_state("s", OutboxState::Sending, None, None)
            .unwrap();
        let requeue = recover(&store).unwrap();
        assert_eq!(requeue, vec!["q".to_string()]);
        assert_eq!(
            store.outbox_get("s").unwrap().unwrap().state,
            OutboxState::Failed
        );
        assert_eq!(
            store.outbox_get("q").unwrap().unwrap().state,
            OutboxState::Queued
        );
    }

    #[tokio::test]
    async fn missing_client_id_does_not_break_worker() {
        let store = Arc::new(MemStore::new());
        let sender = Arc::new(MockSender::new());
        let handle = spawn_worker(store.clone(), sender.clone());
        handle.enqueue("missing".into());
        store
            .outbox_create(queued_item("ok", "y", None, Some("g")))
            .unwrap();
        handle.enqueue("ok".into());
        sleep(Duration::from_millis(200)).await;
        assert_eq!(sender.sent().len(), 1);
    }
}
