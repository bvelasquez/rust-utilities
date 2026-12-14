//! Outbound send queue.

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tm_proto::{OutboxState, SendRequest};
use tracing::warn;

use crate::cache::{Cache, PendingRow};
use crate::error::{ClientError, Result};
use crate::http::Client;

#[derive(Debug, Clone)]
pub enum SendTarget {
    Chat(String),
    To(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMessage {
    pub client_id: String,
    pub text: String,
    pub created_ms: i64,
    pub state: String,
    pub error: Option<String>,
}

pub struct Outbox {
    client: Client,
    cache: Arc<Mutex<Cache>>,
    backoff_secs: Vec<u32>,
}

impl Outbox {
    pub fn new(client: Client, cache: Arc<Mutex<Cache>>) -> Self {
        Self {
            client,
            cache,
            backoff_secs: vec![1, 2, 4, 8, 16, 30],
        }
    }

    pub fn send(&self, target: SendTarget, text: &str) -> Result<String> {
        self.send_at(target, text, None)
    }

    pub fn send_at(&self, target: SendTarget, text: &str, send_at_ms: Option<i64>) -> Result<String> {
        let client_id = uuid::Uuid::new_v4().to_string();
        let created_ms = now_ms();
        let (chat_guid, to_handle) = match &target {
            SendTarget::Chat(g) => (Some(g.as_str()), None),
            SendTarget::To(h) => (None, Some(h.as_str())),
        };
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("lock".into()))?;
            cache.add_pending(&client_id, chat_guid, to_handle, text, created_ms)?;
        }
        self.spawn_send(client_id.clone(), target, text.to_string(), send_at_ms);
        Ok(client_id)
    }

    /// User retry of a terminal failure. The server treats `client_id` as an
    /// idempotency key, so re-POSTing the failed id returns the same `failed`
    /// item and sends nothing. A new id is stored in the same thread position.
    pub fn retry(&self, client_id: &str) -> Result<()> {
        let row = {
            let cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("lock".into()))?;
            cache
                .pending()?
                .into_iter()
                .find(|p| p.client_id == client_id)
                .ok_or_else(|| ClientError::Config("unknown pending client_id".into()))?
        };
        if row.state != "failed" {
            return Err(ClientError::Config(
                "only failed sends can be retried".into(),
            ));
        }
        let new_id = uuid::Uuid::new_v4().to_string();
        let target = pending_row_target(&row);
        let text = row.text.clone();
        {
            let mut cache = self
                .cache
                .lock()
                .map_err(|_| ClientError::Cache("lock".into()))?;
            cache.replace_pending(client_id, &new_id, &row)?;
        }
        self.spawn_send(new_id, target, text, None);
        Ok(())
    }

    pub fn resume(&self) {
        let rows: Vec<PendingRow> = match self.cache.lock() {
            Ok(cache) => match cache.pending() {
                Ok(r) => r,
                Err(e) => {
                    warn!(error = %e, "resume: list pending failed");
                    return;
                }
            },
            Err(_) => return,
        };
        for row in rows {
            if row.is_terminal() {
                continue;
            }
            if row.state == "failed" {
                continue;
            }
            let target = pending_row_target(&row);
            self.spawn_send(row.client_id.clone(), target, row.text, None);
        }
    }

    pub fn pending_views(&self, chat_guid: &str) -> Result<Vec<PendingMessage>> {
        let cache = self
            .cache
            .lock()
            .map_err(|_| ClientError::Cache("lock".into()))?;
        let rows = cache.pending_for_chat(chat_guid)?;
        Ok(rows
            .into_iter()
            .map(|r| PendingMessage {
                client_id: r.client_id,
                text: r.text,
                created_ms: r.created_ms,
                state: r.state,
                error: r.error,
            })
            .collect())
    }

    fn spawn_send(
        &self,
        client_id: String,
        target: SendTarget,
        text: String,
        send_at_ms: Option<i64>,
    ) {
        let client = self.client.clone();
        let cache = Arc::clone(&self.cache);
        let backoff = self.backoff_secs.clone();
        tokio::spawn(async move {
            if let Err(e) = post_with_retry(
                &client,
                &cache,
                &client_id,
                target,
                &text,
                send_at_ms,
                &backoff,
            )
            .await
            {
                warn!(client_id = %client_id, error = %e, "outbox send failed");
            }
        });
    }
}

async fn post_with_retry(
    client: &Client,
    cache: &Arc<Mutex<Cache>>,
    client_id: &str,
    target: SendTarget,
    text: &str,
    send_at_ms: Option<i64>,
    backoff_secs: &[u32],
) -> Result<()> {
    let mut attempt: usize = 0;
    loop {
        {
            let mut c = cache
                .lock()
                .map_err(|_| ClientError::Cache("lock".into()))?;
            c.update_pending(client_id, "sending", None, 0)?;
        }

        let req = SendRequest {
            client_id: client_id.to_string(),
            chat_guid: match &target {
                SendTarget::Chat(g) => Some(g.clone()),
                SendTarget::To(_) => None,
            },
            to: match &target {
                SendTarget::To(h) => Some(h.clone()),
                SendTarget::Chat(_) => None,
            },
            text: text.to_string(),
            attachment_id: None,
            require_approval: false,
            send_at_ms,
        };

        match client.send(&req).await {
            Ok(item) => match item.state {
                OutboxState::Sent | OutboxState::Confirmed => {
                    let mut c = cache
                        .lock()
                        .map_err(|_| ClientError::Cache("lock".into()))?;
                    c.update_pending(client_id, "sent", None, 0)?;
                    return Ok(());
                }
                OutboxState::Failed => {
                    let msg = item
                        .error
                        .clone()
                        .unwrap_or_else(|| "The message could not be sent.".into());
                    let mut c = cache
                        .lock()
                        .map_err(|_| ClientError::Cache("lock".into()))?;
                    c.update_pending(client_id, "failed", Some(&msg), 0)?;
                    return Err(ClientError::Config(msg));
                }
                OutboxState::Queued | OutboxState::Sending | OutboxState::AgentPending => {
                    let mut c = cache
                        .lock()
                        .map_err(|_| ClientError::Cache("lock".into()))?;
                    c.update_pending(client_id, "sending", None, 0)?;
                    return Ok(());
                }
            },
            Err(e) => {
                if !e.is_retryable() {
                    let mut c = cache
                        .lock()
                        .map_err(|_| ClientError::Cache("lock".into()))?;
                    c.update_pending(client_id, "failed", Some(&e.user_message()), 0)?;
                    return Err(e);
                }
                let idx = attempt.min(backoff_secs.len().saturating_sub(1));
                let wait = backoff_secs[idx];
                attempt += 1;
                {
                    let mut c = cache
                        .lock()
                        .map_err(|_| ClientError::Cache("lock".into()))?;
                    let next = now_ms() + i64::from(wait) * 1000;
                    c.update_pending(client_id, "pending", None, next)?;
                }
                tokio::time::sleep(std::time::Duration::from_secs(u64::from(wait))).await;
            }
        }
    }
}

fn pending_row_target(row: &PendingRow) -> SendTarget {
    if let Some(ref g) = row.chat_guid {
        SendTarget::Chat(g.clone())
    } else if let Some(ref h) = row.to_handle {
        SendTarget::To(h.clone())
    } else {
        SendTarget::Chat(String::new())
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
