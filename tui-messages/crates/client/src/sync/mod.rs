//! Pull sync from tmd.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tm_proto::{EventData, SyncQuery};
use tokio::sync::mpsc;
use tokio::sync::watch;
use tracing::warn;

use crate::cache::Cache;
use crate::error::{ClientError, Result};
use crate::http::Client;

#[derive(Debug, Clone)]
pub struct SyncOpts {
    pub wait_secs: u32,
    pub backoff_schedule_secs: Vec<u32>,
    pub jitter_ms: u64,
}

impl Default for SyncOpts {
    fn default() -> Self {
        Self {
            wait_secs: 25,
            backoff_schedule_secs: vec![1, 2, 4, 8, 16, 30],
            jitter_ms: 500,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    Connecting,
    Online {
        last_sync_ms: i64,
    },
    Reconnecting {
        attempt: u32,
        retry_in_secs: u32,
        error: Option<String>,
    },
    Offline {
        error: String,
    },
    /// Local apply failed. The same cursor is retried after backoff.
    /// `error` is safe to show: it never includes message bodies.
    Degraded {
        error: String,
    },
}

/// Shown while the server answers 503 `unavailable` or `/v1/info` is not ready.
pub const STARTUP_STATUS: &str = "Server is starting up (initial scan)";

#[derive(Debug, Clone)]
pub enum SyncUpdate {
    Status(SyncStatus),
    ChatsChanged,
    MessagesChanged { chat_guid: String },
    OutboxChanged { client_id: String },
}

pub struct SyncEngine;

impl SyncEngine {
    pub fn spawn(client: Client, cache: Arc<Mutex<Cache>>, opts: SyncOpts) -> SyncHandle {
        let (updates_tx, updates_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (refresh_tx, refresh_rx) = watch::channel(0u64);
        let status = Arc::new(Mutex::new(SyncStatus::Connecting));

        let status_clone = Arc::clone(&status);
        let client_clone = client.clone();
        let cache_clone = Arc::clone(&cache);

        tokio::spawn(async move {
            run_loop(
                client_clone,
                cache_clone,
                opts,
                updates_tx,
                shutdown_rx,
                refresh_rx,
                status_clone,
            )
            .await;
        });

        SyncHandle {
            updates_rx: Some(updates_rx),
            client,
            cache,
            shutdown: shutdown_tx,
            refresh: refresh_tx,
            status,
        }
    }
}

pub struct SyncHandle {
    updates_rx: Option<mpsc::UnboundedReceiver<SyncUpdate>>,
    client: Client,
    cache: Arc<Mutex<Cache>>,
    shutdown: watch::Sender<bool>,
    refresh: watch::Sender<u64>,
    status: Arc<Mutex<SyncStatus>>,
}

impl SyncHandle {
    pub fn updates(&mut self) -> Option<mpsc::UnboundedReceiver<SyncUpdate>> {
        self.updates_rx.take()
    }

    pub fn status(&self) -> SyncStatus {
        self.status
            .lock()
            .map(|s| s.clone())
            .unwrap_or(SyncStatus::Offline {
                error: "status lock poisoned".into(),
            })
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(true);
    }

    /// Ask the sync loop to drop any long-poll and pull immediately (`wait=0`).
    pub fn request_refresh(&self) {
        let next = self.refresh.borrow().wrapping_add(1);
        let _ = self.refresh.send(next);
    }

    pub async fn load_older(&self, chat_guid: &str) -> Result<usize> {
        let before = {
            let cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("cache lock poisoned".into()))?;
            cache.oldest_message_key(chat_guid)?
        };
        let before_token = before.as_ref().map(|(ms, g)| format!("{ms}:{g}"));
        let page = self
            .client
            .messages(chat_guid, 50, before_token.as_deref())
            .await?;
        let count = page.messages.len();
        if count > 0 {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("cache lock poisoned".into()))?;
            cache.store_messages(chat_guid, &page.messages)?;
        }
        Ok(count)
    }

    /// Pull the newest page of messages for a chat (manual refresh helper).
    pub async fn refresh_messages(&self, chat_guid: &str) -> Result<usize> {
        let page = self.client.messages(chat_guid, 50, None).await?;
        let count = page.messages.len();
        if count > 0 {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("cache lock poisoned".into()))?;
            cache.store_messages(chat_guid, &page.messages)?;
        }
        Ok(count)
    }
}

async fn run_loop(
    client: Client,
    cache: Arc<Mutex<Cache>>,
    opts: SyncOpts,
    updates_tx: mpsc::UnboundedSender<SyncUpdate>,
    mut shutdown_rx: watch::Receiver<bool>,
    mut refresh_rx: watch::Receiver<u64>,
    status: Arc<Mutex<SyncStatus>>,
) {
    let _ = send_status(&updates_tx, &status, SyncStatus::Connecting);
    let mut attempt: u32 = 0;
    let mut protocol_checked = false;
    // First pull should not sit in a 25s long-poll while the UI says Connecting.
    let mut force_immediate = true;

    'outer: loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if !protocol_checked {
            match client.info_with_readiness().await {
                Ok((info, ready)) => {
                    if !ready {
                        let e = startup_error(None);
                        if handle_sync_error(
                            &client,
                            e,
                            &mut attempt,
                            &opts,
                            &updates_tx,
                            &status,
                            &mut shutdown_rx,
                        )
                        .await
                        {
                            break 'outer;
                        }
                        continue;
                    }
                    if let Err(e) = Client::check_protocol(&info) {
                        set_fatal(&updates_tx, &status, e.user_message());
                        break;
                    }
                    protocol_checked = true;
                }
                Err(e) => {
                    if handle_sync_error(
                        &client,
                        e,
                        &mut attempt,
                        &opts,
                        &updates_tx,
                        &status,
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        break 'outer;
                    }
                    continue;
                }
            }
        }

        let (cursor, epoch) = {
            let guard = cache.lock();
            match guard {
                Ok(c) => (c.cursor(), c.epoch()),
                Err(_) => {
                    set_fatal(&updates_tx, &status, "cache lock poisoned".into());
                    break;
                }
            }
        };

        let wait = if force_immediate {
            force_immediate = false;
            0
        } else {
            opts.wait_secs
        };

        let query = SyncQuery {
            cursor,
            epoch,
            wait: Some(wait),
            limit: None,
        };

        let sync_fut = client.sync(&query);
        tokio::pin!(sync_fut);

        let outcome = tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break 'outer;
                }
                continue 'outer;
            }
            _ = refresh_rx.changed() => {
                force_immediate = true;
                continue 'outer;
            }
            result = &mut sync_fut => result,
        };

        match outcome {
            Ok(resp) => {
                if resp.reset {
                    if let Err(e) = handle_reset(&client, &cache, &resp, &updates_tx).await {
                        warn!(error = %e, "reset snapshot failed");
                        if handle_sync_error(
                            &client,
                            e,
                            &mut attempt,
                            &opts,
                            &updates_tx,
                            &status,
                            &mut shutdown_rx,
                        )
                        .await
                        {
                            break 'outer;
                        }
                        continue;
                    }
                } else if let Err(e) = apply_delta(&cache, &resp, &updates_tx) {
                    warn!(error = %e, "apply delta failed");
                    if handle_apply_error(
                        e,
                        &mut attempt,
                        &opts,
                        &updates_tx,
                        &status,
                        &mut shutdown_rx,
                    )
                    .await
                    {
                        break 'outer;
                    }
                    continue;
                }

                attempt = 0;
                let now = now_ms();
                let next = match client.info().await {
                    Ok(info) if info.ingest.as_ref().is_some_and(|ingest| !ingest.ok) => {
                        SyncStatus::Degraded {
                            error: "Mac cache is stale; check tmd doctor on the Mac".into(),
                        }
                    }
                    _ => SyncStatus::Online { last_sync_ms: now },
                };
                let _ = send_status(&updates_tx, &status, next);

                if resp.has_more {
                    force_immediate = true;
                    continue;
                }
            }
            Err(e) => {
                if handle_sync_error(
                    &client,
                    e,
                    &mut attempt,
                    &opts,
                    &updates_tx,
                    &status,
                    &mut shutdown_rx,
                )
                .await
                {
                    break 'outer;
                }
            }
        }
    }
}

async fn handle_reset(
    client: &Client,
    cache: &Arc<Mutex<Cache>>,
    resp: &tm_proto::SyncResponse,
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
) -> Result<()> {
    let marks = client.marks_snapshot().await?;
    let mut all_chats = Vec::new();
    let mut before: Option<i64> = None;
    let mut before_guid: Option<String> = None;
    for _ in 0..10_000 {
        let page = client.chats(100, before, before_guid.as_deref()).await?;
        let page_len = page.chats.len();
        all_chats.extend(page.chats);
        match page.next_before {
            None => break,
            Some(ms) => {
                if page_len == 0 {
                    break;
                }
                let next_guid = page.next_before_guid.clone();
                if before == Some(ms) && before_guid == next_guid {
                    break;
                }
                before = Some(ms);
                // Absent `next_before_guid` falls back to `before` alone.
                before_guid = next_guid;
            }
        }
    }

    {
        let mut c = cache
            .lock()
            .map_err(|_| ClientError::Cache("lock".into()))?;
        c.reset(&resp.epoch, resp.next_cursor)?;
        c.store_chats(&all_chats)?;
        c.replace_marks(&marks)?;
    }

    let _ = updates_tx.send(SyncUpdate::ChatsChanged);
    Ok(())
}

fn apply_delta(
    cache: &Arc<Mutex<Cache>>,
    resp: &tm_proto::SyncResponse,
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
) -> Result<()> {
    let mut chats_changed = false;
    let mut message_chats = HashSet::new();
    let mut outbox_ids = HashSet::new();

    for event in &resp.events {
        match &event.data {
            EventData::ChatUpsert { chat } => {
                chats_changed = true;
                let _ = chat;
            }
            EventData::MessageUpsert { message } => {
                message_chats.insert(message.chat_guid.clone());
                if let Some(ref cid) = message.client_id {
                    outbox_ids.insert(cid.clone());
                }
            }
            EventData::MessageDelete { chat_guid, .. } => {
                message_chats.insert(chat_guid.clone());
            }
            EventData::OutboxUpdate { outbox } => {
                outbox_ids.insert(outbox.client_id.clone());
            }
            EventData::ContactMark { .. } => {
                chats_changed = true;
            }
            EventData::Unknown => {}
        }
    }

    {
        let mut c = cache
            .lock()
            .map_err(|_| ClientError::Cache("lock".into()))?;
        c.apply_events(&resp.epoch, &resp.events, resp.next_cursor)?;
    }

    if chats_changed {
        let _ = updates_tx.send(SyncUpdate::ChatsChanged);
    }
    for guid in message_chats {
        let _ = updates_tx.send(SyncUpdate::MessagesChanged { chat_guid: guid });
    }
    for cid in outbox_ids {
        let _ = updates_tx.send(SyncUpdate::OutboxChanged { client_id: cid });
    }
    Ok(())
}

async fn handle_sync_error(
    client: &Client,
    err: ClientError,
    attempt: &mut u32,
    opts: &SyncOpts,
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
    status: &Arc<Mutex<SyncStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    if matches!(
        err,
        ClientError::Unauthorized | ClientError::ProtocolMismatch { .. }
    ) {
        if let ClientError::ProtocolMismatch { server, client: c } = &err {
            let _ = client;
            set_fatal(
                updates_tx,
                status,
                ClientError::ProtocolMismatch {
                    server: *server,
                    client: *c,
                }
                .user_message(),
            );
        } else {
            set_fatal(updates_tx, status, err.user_message());
        }
        return true;
    }

    if !err.is_retryable() {
        set_fatal(updates_tx, status, err.user_message());
        return true;
    }

    *attempt += 1;
    let idx = (*attempt as usize)
        .saturating_sub(1)
        .min(opts.backoff_schedule_secs.len().saturating_sub(1));
    let base = opts.backoff_schedule_secs.get(idx).copied().unwrap_or(1);
    let jitter = pseudo_jitter_ms(opts.jitter_ms);
    let startup = is_startup(&err);
    let delay_ms = retry_delay_ms(&err, base, jitter);
    let retry_in_secs = u32::try_from(delay_ms.div_ceil(1000)).unwrap_or(u32::MAX);
    let shown = if startup {
        STARTUP_STATUS.to_string()
    } else {
        err.user_message()
    };
    let _ = send_status(
        updates_tx,
        status,
        SyncStatus::Reconnecting {
            attempt: *attempt,
            retry_in_secs,
            error: Some(shown),
        },
    );

    wait_for_backoff(shutdown_rx, delay_ms).await
}

async fn handle_apply_error(
    err: ClientError,
    attempt: &mut u32,
    opts: &SyncOpts,
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
    status: &Arc<Mutex<SyncStatus>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    *attempt += 1;
    let idx = (*attempt as usize)
        .saturating_sub(1)
        .min(opts.backoff_schedule_secs.len().saturating_sub(1));
    let base = opts.backoff_schedule_secs.get(idx).copied().unwrap_or(1);
    let jitter = pseudo_jitter_ms(opts.jitter_ms);
    let delay_ms = u64::from(base).saturating_mul(1000).saturating_add(jitter);
    let _ = send_status(
        updates_tx,
        status,
        SyncStatus::Degraded {
            error: apply_error_text(&err),
        },
    );
    wait_for_backoff(shutdown_rx, delay_ms).await
}

/// One wait: either the backoff elapses, shutdown is signaled, or the
/// shutdown sender is dropped (treated as shutdown). A dropped sender used to
/// make `changed()` return immediately and the loop spin; a timeout used to
/// be followed by a second sleep.
async fn wait_for_backoff(shutdown_rx: &mut watch::Receiver<bool>, sleep_ms: u64) -> bool {
    if *shutdown_rx.borrow() {
        return true;
    }
    let sleep = tokio::time::sleep(std::time::Duration::from_millis(sleep_ms));
    tokio::pin!(sleep);
    tokio::select! {
        _ = &mut sleep => false,
        changed = shutdown_rx.changed() => match changed {
            Ok(()) => *shutdown_rx.borrow(),
            Err(_) => true,
        },
    }
}

fn is_startup(err: &ClientError) -> bool {
    match err {
        ClientError::Api(api) if api.code() == tm_proto::ErrorCode::Unavailable => {
            let msg = api.error.message.to_ascii_lowercase();
            msg.contains("initial sync")
                || msg.contains("starting up")
                || msg.contains("initial scan")
        }
        _ => false,
    }
}

fn startup_error(retry_after_ms: Option<u64>) -> ClientError {
    let mut api = tm_proto::ApiError::new(tm_proto::ErrorCode::Unavailable, STARTUP_STATUS);
    if let Some(ms) = retry_after_ms {
        api = api.with_retry_after_ms(ms);
    }
    ClientError::Api(api)
}

fn retry_delay_ms(err: &ClientError, base_secs: u32, jitter_ms: u64) -> u64 {
    if let ClientError::Api(api) = err {
        if api.code() == tm_proto::ErrorCode::Unavailable {
            if let Some(ms) = api.error.retry_after_ms {
                return ms;
            }
        }
    }
    u64::from(base_secs)
        .saturating_mul(1000)
        .saturating_add(jitter_ms)
}

/// Status text for a local apply failure. Cache errors keep their detail out
/// of the UI so a stored message body cannot leak into the status line.
fn apply_error_text(err: &ClientError) -> String {
    match err {
        ClientError::Cache(_) => "A local storage error occurred.".into(),
        other => other.user_message(),
    }
}

fn set_fatal(
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
    status: &Arc<Mutex<SyncStatus>>,
    error: String,
) {
    let st = SyncStatus::Offline { error };
    let _ = send_status(updates_tx, status, st);
}

fn send_status(
    updates_tx: &mpsc::UnboundedSender<SyncUpdate>,
    status: &Arc<Mutex<SyncStatus>>,
    st: SyncStatus,
) -> Result<()> {
    if let Ok(mut guard) = status.lock() {
        *guard = st.clone();
    }
    updates_tx
        .send(SyncUpdate::Status(st))
        .map_err(|_| ClientError::Network("sync receiver dropped".into()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn pseudo_jitter_ms(cap: u64) -> u64 {
    if cap == 0 {
        return 0;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    u64::from(nanos % 1_000_000) % cap
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::sync::{mpsc, watch};

    use super::*;
    use super::{
        apply_error_text, handle_apply_error, is_startup, retry_delay_ms, startup_error,
        wait_for_backoff,
    };
    use crate::error::ClientError;

    #[test]
    fn backoff_schedule_default() {
        let o = SyncOpts::default();
        assert_eq!(o.wait_secs, 25);
        assert_eq!(o.backoff_schedule_secs.len(), 6);
    }

    #[test]
    fn apply_error_text_omits_message_body() {
        let err = ClientError::Cache("failed to store message body: hello secret".into());
        let text = apply_error_text(&err);
        assert_eq!(text, "A local storage error occurred.");
        assert!(!text.contains("hello secret"));
    }

    #[test]
    fn unavailable_uses_retry_after_delay() {
        let err = startup_error(Some(1500));
        assert!(is_startup(&err));
        assert_eq!(retry_delay_ms(&err, 30, 500), 1500);
    }

    #[tokio::test]
    async fn backoff_waits_once() {
        let (_tx, mut rx) = watch::channel(false);
        let start = tokio::time::Instant::now();
        let shutdown = wait_for_backoff(&mut rx, 80).await;
        let elapsed = start.elapsed();
        assert!(!shutdown);
        assert!(elapsed >= std::time::Duration::from_millis(70));
        assert!(elapsed < std::time::Duration::from_millis(250));
    }

    #[tokio::test]
    async fn dropped_shutdown_sender_is_shutdown() {
        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        let start = tokio::time::Instant::now();
        assert!(wait_for_backoff(&mut rx, 10_000).await);
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
    }

    #[tokio::test]
    async fn apply_error_sets_degraded_without_body() {
        let status = Arc::new(Mutex::new(SyncStatus::Online { last_sync_ms: 1 }));
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_shut_tx, mut shut_rx) = watch::channel(false);
        let opts = SyncOpts {
            backoff_schedule_secs: vec![0],
            jitter_ms: 0,
            ..SyncOpts::default()
        };
        let mut attempt = 0;
        let err = ClientError::Cache("failed to store message body: hello secret".into());
        let stop = handle_apply_error(err, &mut attempt, &opts, &tx, &status, &mut shut_rx).await;
        assert!(!stop);
        let current = status.lock().unwrap().clone();
        match current {
            SyncStatus::Degraded { error } => {
                assert_eq!(error, "A local storage error occurred.");
                assert!(!error.contains("hello secret"));
            }
            other => panic!("expected Degraded, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn shutdown_during_backoff_returns_early() {
        let (tx, mut rx) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let _ = tx.send(true);
        });
        let start = tokio::time::Instant::now();
        assert!(wait_for_backoff(&mut rx, 5_000).await);
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
    }
}
