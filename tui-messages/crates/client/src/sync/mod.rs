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
}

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
                status_clone,
            )
            .await;
        });

        SyncHandle {
            updates_rx: Some(updates_rx),
            client,
            cache,
            shutdown: shutdown_tx,
            status,
        }
    }
}

pub struct SyncHandle {
    updates_rx: Option<mpsc::UnboundedReceiver<SyncUpdate>>,
    client: Client,
    cache: Arc<Mutex<Cache>>,
    shutdown: watch::Sender<bool>,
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
}

async fn run_loop(
    client: Client,
    cache: Arc<Mutex<Cache>>,
    opts: SyncOpts,
    updates_tx: mpsc::UnboundedSender<SyncUpdate>,
    mut shutdown_rx: watch::Receiver<bool>,
    status: Arc<Mutex<SyncStatus>>,
) {
    let _ = send_status(&updates_tx, &status, SyncStatus::Connecting);
    let mut attempt: u32 = 0;
    let mut protocol_checked = false;

    'outer: loop {
        if *shutdown_rx.borrow() {
            break;
        }

        if !protocol_checked {
            match client.info().await {
                Ok(info) => {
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

        let query = SyncQuery {
            cursor,
            epoch,
            wait: Some(opts.wait_secs),
            limit: None,
        };

        match client.sync(&query).await {
            Ok(resp) => {
                attempt = 0;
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
                } else {
                    if let Err(e) = apply_delta(&cache, &resp, &updates_tx) {
                        warn!(error = %e, "apply delta failed");
                    }
                }

                let now = now_ms();
                let _ = send_status(
                    &updates_tx,
                    &status,
                    SyncStatus::Online { last_sync_ms: now },
                );

                if resp.has_more {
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
    let mut all_chats = Vec::new();
    let mut before: Option<i64> = None;
    loop {
        let page = client.chats(100, before).await?;
        all_chats.extend(page.chats);
        before = page.next_before;
        if before.is_none() {
            break;
        }
    }

    {
        let mut c = cache
            .lock()
            .map_err(|_| ClientError::Cache("lock".into()))?;
        c.reset(&resp.epoch, resp.next_cursor)?;
        c.store_chats(&all_chats)?;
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
        .min(opts.backoff_schedule_secs.len() - 1);
    let base = opts.backoff_schedule_secs[idx];
    let jitter = pseudo_jitter_ms(opts.jitter_ms);
    let retry_in = base;
    let _ = send_status(
        updates_tx,
        status,
        SyncStatus::Reconnecting {
            attempt: *attempt,
            retry_in_secs: retry_in,
            error: Some(err.user_message()),
        },
    );

    let sleep_ms = u64::from(retry_in) * 1000 + jitter;
    let slept = tokio::time::timeout(
        std::time::Duration::from_millis(sleep_ms),
        shutdown_rx.changed(),
    )
    .await;
    if slept.is_ok() && *shutdown_rx.borrow() {
        return true;
    }
    if slept.is_err() {
        tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
    }
    false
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
    use super::*;

    #[test]
    fn backoff_schedule_default() {
        let o = SyncOpts::default();
        assert_eq!(o.wait_secs, 25);
        assert_eq!(o.backoff_schedule_secs.len(), 6);
    }
}
