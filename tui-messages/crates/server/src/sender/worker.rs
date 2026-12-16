//! Outbox send worker and crash recovery.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tm_proto::OutboxState;
use tokio::sync::mpsc;

use crate::store::Store;

use super::{SendError, SendHandle, SendHandleInner, SendTarget, Sender};

const RESTART_ERROR: &str =
    "interrupted: server restarted while sending; the message may have been sent";
const WORKER_GONE_ERROR: &str = "send worker is not running";

pub(crate) fn spawn_worker(store: Arc<dyn Store>, sender: Arc<dyn Sender>) -> SendHandle {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let store_worker = Arc::clone(&store);
    let sender_worker = Arc::clone(&sender);
    let schedule_tx = tx.clone();
    tokio::spawn(async move {
        while let Some(client_id) = rx.recv().await {
            let store_item = store_worker.clone();
            let sender_item = sender_worker.clone();
            let wake_tx = schedule_tx.clone();
            let id = client_id.clone();
            match tokio::spawn(async move {
                process_client_id(store_item, sender_item, wake_tx, id).await;
            })
            .await
            {
                Ok(()) => {}
                Err(_join_err) => {
                    fail_item(&store_worker, &client_id, "internal: send panicked").await;
                }
            }
        }
    });
    SendHandle {
        inner: Arc::new(SendHandleInner { tx, store }),
    }
}

pub(crate) fn recover(store: &dyn Store) -> anyhow::Result<Vec<String>> {
    let pending = store.outbox_pending()?;
    let mut requeue = Vec::new();
    for item in pending {
        match item.state {
            OutboxState::Sending => {
                let _ = store.outbox_set_state(
                    &item.client_id,
                    OutboxState::Failed,
                    None,
                    Some(RESTART_ERROR),
                );
            }
            OutboxState::Queued => requeue.push(item.client_id),
            _ => {}
        }
    }
    Ok(requeue)
}

pub(crate) fn enqueue_client(handle: &SendHandle, client_id: String) {
    if handle.inner.tx.send(client_id.clone()).is_err() {
        let store = Arc::clone(&handle.inner.store);
        let id = client_id.clone();
        let msg = WORKER_GONE_ERROR.to_string();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            drop(rt.spawn(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = store.outbox_set_state(&id, OutboxState::Failed, None, Some(&msg));
                })
                .await;
            }));
        }
    }
}

async fn process_client_id(
    store: Arc<dyn Store>,
    sender: Arc<dyn Sender>,
    wake_tx: mpsc::UnboundedSender<String>,
    client_id: String,
) {
    let store_load = Arc::clone(&store);
    let id = client_id.clone();
    let item = match tokio::task::spawn_blocking(move || store_load.outbox_get(&id)).await {
        Ok(Ok(Some(item))) => item,
        Ok(Ok(None)) => {
            tracing::warn!(client_id = %client_id, "outbox item missing for send");
            return;
        }
        Ok(Err(e)) => {
            tracing::warn!(client_id = %client_id, error = %e, "outbox load failed");
            return;
        }
        Err(e) => {
            tracing::warn!(client_id = %client_id, error = %e, "outbox load task failed");
            return;
        }
    };

    if item.state != OutboxState::Queued {
        tracing::debug!(client_id = %client_id, state = ?item.state, "skip send; not queued");
        return;
    }

    if let Some(send_at) = item.send_at_ms {
        let now = Utc::now().timestamp_millis();
        if send_at > now {
            tracing::debug!(
                client_id = %client_id,
                send_at_ms = send_at,
                wait_ms = send_at - now,
                "defer send until scheduled time"
            );
            spawn_send_at_wake(Arc::clone(&store), wake_tx, item.client_id.clone(), send_at);
            return;
        }
    }

    let client_id = item.client_id.clone();
    let store_mark = Arc::clone(&store);
    let send_id = client_id.clone();
    let marked = tokio::task::spawn_blocking(move || {
        store_mark.outbox_set_state(&send_id, OutboxState::Sending, None, None)
    })
    .await;
    match marked {
        Ok(Ok(Some(_))) => {}
        _ => {
            tracing::warn!(client_id = %client_id, "failed to mark outbox sending");
            return;
        }
    }

    let target = resolve_target(&store, &item).await;
    let Some(target) = target else {
        fail_item(&store, &client_id, "missing send target").await;
        return;
    };

    let send_result = if let Some(ref path) = item.attachment_path {
        let p = std::path::PathBuf::from(path);
        let path_exists = p.is_file();
        let path_len = std::fs::metadata(&p).ok().map(|m| m.len());
        // Prefer buddy/handle for 1:1 file sends — more reliable than `chat id`
        // on recent macOS. Fall back to chat guid (groups / if handle unknown).
        let primary = file_send_target(&store, &target).await;
        tracing::info!(
            client_id = %client_id,
            target = ?target,
            primary = ?primary,
            path = %p.display(),
            path_exists,
            path_len,
            "file send: starting"
        );
        let first = sender.send_file(&primary, &p).await;
        match first {
            Ok(()) => {
                tracing::info!(client_id = %client_id, via = ?primary, "file send: ok");
                Ok(())
            }
            Err(err) if primary != target => {
                tracing::warn!(
                    client_id = %client_id,
                    error = %err,
                    primary = ?primary,
                    "file send via handle failed; retrying chat id"
                );
                let second = sender.send_file(&target, &p).await;
                if let Err(ref e2) = second {
                    tracing::warn!(
                        client_id = %client_id,
                        first = %err,
                        second = %e2,
                        target = ?target,
                        "file send: both handle and chat id failed"
                    );
                }
                second
            }
            Err(SendError::ChatNotFound) => {
                if let Some(handle) = peer_handle_for_file_send(&store, &target).await {
                    tracing::info!(
                        client_id = %client_id,
                        %handle,
                        "file send: chat id failed; retrying via buddy handle"
                    );
                    sender.send_file(&SendTarget::Handle(handle), &p).await
                } else {
                    tracing::warn!(
                        client_id = %client_id,
                        target = ?target,
                        "file send: chat not found and no peer handle to retry"
                    );
                    Err(SendError::ChatNotFound)
                }
            }
            other => other,
        }
    } else {
        sender.send(&target, &item.text).await
    };
    match send_result {
        Ok(()) => {
            let store_ok = Arc::clone(&store);
            let id = client_id.clone();
            let _ = tokio::task::spawn_blocking(move || {
                store_ok.outbox_set_state(&id, OutboxState::Sent, None, None)
            })
            .await;
        }
        Err(err) => {
            // Include Debug + target so the client toast/logs show usable detail.
            let msg = format!(
                "{}; debug={err:?}; target={target:?}; path={}",
                err.user_message(),
                item.attachment_path.as_deref().unwrap_or("-")
            );
            tracing::warn!(client_id = %client_id, %msg, "send failed");
            fail_item(&store, &client_id, &msg).await;
        }
    }
}

async fn file_send_target(store: &Arc<dyn Store>, target: &SendTarget) -> SendTarget {
    if let Some(handle) = peer_handle_for_file_send(store, target).await {
        SendTarget::Handle(handle)
    } else {
        target.clone()
    }
}

async fn peer_handle_for_file_send(store: &Arc<dyn Store>, target: &SendTarget) -> Option<String> {
    let SendTarget::Chat(guid) = target else {
        return None;
    };
    if let Some(handle) = handle_from_direct_chat_guid(guid) {
        return Some(handle);
    }
    let store = Arc::clone(store);
    let guid = guid.clone();
    let chat = tokio::task::spawn_blocking(move || store.get_chat(&guid))
        .await
        .ok()?
        .ok()??;
    if !matches!(chat.kind, tm_proto::ChatKind::Direct) {
        return None;
    }
    chat.participants.into_iter().next().map(|p| p.handle)
}

/// `any;-;+1555…` / `iMessage;-;…` / `SMS;-;…` → peer handle. Groups (`any;+;…`) → None.
fn handle_from_direct_chat_guid(guid: &str) -> Option<String> {
    for prefix in ["any;-;", "iMessage;-;", "SMS;-;", "RCS;-;"] {
        if let Some(rest) = guid.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() && !rest.starts_with("chat") {
                return Some(rest.to_string());
            }
        }
    }
    None
}

async fn resolve_target(store: &Arc<dyn Store>, item: &tm_proto::OutboxItem) -> Option<SendTarget> {
    if let Some(guid) = item.chat_guid.as_deref() {
        return Some(SendTarget::Chat(guid.to_string()));
    }
    let to = item.to.as_deref()?;
    let store_find = Arc::clone(store);
    let handle = to.to_string();
    let guid = tokio::task::spawn_blocking(move || store_find.find_direct_chat(&handle))
        .await
        .ok()
        .and_then(|r| r.ok())
        .flatten();
    Some(match guid {
        Some(g) => SendTarget::Chat(g),
        None => SendTarget::Handle(to.to_string()),
    })
}

fn spawn_send_at_wake(
    store: Arc<dyn Store>,
    wake_tx: mpsc::UnboundedSender<String>,
    client_id: String,
    send_at_ms: i64,
) {
    tokio::spawn(async move {
        loop {
            let now = Utc::now().timestamp_millis();
            let remaining = send_at_ms.saturating_sub(now);
            if remaining <= 0 {
                break;
            }
            let sleep_ms = remaining.min(60_000) as u64;
            tokio::time::sleep(Duration::from_millis(sleep_ms.max(1))).await;
            let store_check = Arc::clone(&store);
            let id = client_id.clone();
            let still_waiting =
                match tokio::task::spawn_blocking(move || store_check.outbox_get(&id)).await {
                    Ok(Ok(Some(item))) => {
                        item.state == OutboxState::Queued && item.send_at_ms == Some(send_at_ms)
                    }
                    _ => false,
                };
            if !still_waiting {
                return;
            }
        }
        let store_check = Arc::clone(&store);
        let id = client_id.clone();
        let should_wake =
            match tokio::task::spawn_blocking(move || store_check.outbox_get(&id)).await {
                Ok(Ok(Some(item))) => {
                    item.state == OutboxState::Queued
                        && item
                            .send_at_ms
                            .is_some_and(|at| at <= Utc::now().timestamp_millis())
                }
                _ => false,
            };
        if should_wake {
            let id = client_id.clone();
            if wake_tx.send(client_id).is_err() {
                fail_item(&store, &id, WORKER_GONE_ERROR).await;
            }
        }
    });
}

async fn fail_item(store: &Arc<dyn Store>, client_id: &str, message: &str) {
    let store_fail = Arc::clone(store);
    let id = client_id.to_string();
    let msg = message.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        store_fail.outbox_set_state(&id, OutboxState::Failed, None, Some(&msg))
    })
    .await;
}

#[cfg(test)]
mod guid_parse_tests {
    use super::handle_from_direct_chat_guid;

    #[test]
    fn parses_modern_direct_guid() {
        assert_eq!(
            handle_from_direct_chat_guid("any;-;+15551234567").as_deref(),
            Some("+15551234567")
        );
        assert_eq!(
            handle_from_direct_chat_guid("any;-;alice@example.com").as_deref(),
            Some("alice@example.com")
        );
    }

    #[test]
    fn ignores_group_guid() {
        assert_eq!(handle_from_direct_chat_guid("any;+;chat123456"), None);
    }
}
