mod mock_server;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tm_client::cache::Cache;
use tm_client::http::Client;
use tm_client::outbox::{Outbox, SendTarget};
use tm_proto::events::{Event, EventData};

async fn start_mock(state: mock_server::MockState) -> String {
    let app = state.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    base
}

#[tokio::test]
async fn send_idempotent_after_failure() {
    let state = mock_server::MockState::new();
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    state.set_fail_next_sends(1);
    let outbox = Outbox::new(client, Arc::clone(&cache));
    let chat = state.first_chat().guid;
    let cid = outbox
        .send(SendTarget::Chat(chat.clone()), "hello")
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(state.send_attempts(&cid), 2);
    let pending = outbox.pending_views(&chat).unwrap();
    let row = pending.iter().find(|p| p.client_id == cid).unwrap();
    assert_ne!(row.state, "sent");
    assert_eq!(row.state, "sending");
}

#[tokio::test]
async fn terminal_failed_is_not_marked_sent() {
    let state = mock_server::MockState::new();
    state.set_terminal_fail(true);
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let outbox = Outbox::new(client, Arc::clone(&cache));
    let chat = state.first_chat().guid;
    let cid = outbox
        .send(SendTarget::Chat(chat.clone()), "hello")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(state.send_attempts(&cid), 1);
    let pending = outbox.pending_views(&chat).unwrap();
    let row = pending.iter().find(|p| p.client_id == cid).unwrap();
    assert_eq!(row.state, "failed");
}

#[tokio::test]
async fn retry_failed_uses_new_client_id_same_position() {
    let state = mock_server::MockState::new();
    state.set_terminal_fail(true);
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let outbox = Outbox::new(client, Arc::clone(&cache));
    let chat = state.first_chat().guid;
    let cid = outbox
        .send(SendTarget::Chat(chat.clone()), "hello again")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let created = outbox
        .pending_views(&chat)
        .unwrap()
        .into_iter()
        .find(|p| p.client_id == cid)
        .unwrap()
        .created_ms;
    state.set_terminal_fail(false);
    state.set_accept_as_sent(true);
    outbox.retry(&cid).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(state.send_attempts(&cid), 1);
    let pending = outbox.pending_views(&chat).unwrap();
    assert!(!pending.iter().any(|p| p.client_id == cid));
    let row = pending.iter().find(|p| p.text == "hello again").unwrap();
    assert_ne!(row.client_id, cid);
    assert_eq!(row.created_ms, created);
    assert_eq!(row.state, "sent");
    assert_eq!(state.send_attempts(&row.client_id), 1);
}

#[tokio::test]
async fn sent_state_marks_pending_sent() {
    let state = mock_server::MockState::new();
    state.set_accept_as_sent(true);
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let outbox = Outbox::new(client, cache);
    let chat = state.first_chat().guid;
    let cid = outbox.send(SendTarget::Chat(chat.clone()), "ok").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let row = outbox
        .pending_views(&chat)
        .unwrap()
        .into_iter()
        .find(|p| p.client_id == cid)
        .unwrap();
    assert_eq!(row.state, "sent");
}

#[tokio::test]
async fn pending_removed_on_message_upsert() {
    let state = mock_server::MockState::new();
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let outbox = Outbox::new(client, Arc::clone(&cache));
    let chat = state.first_chat().guid;
    let cid = outbox.send(SendTarget::Chat(chat.clone()), "yo").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let msg = mock_server::sample_message("real-msg", &chat, 5000, Some(&cid));
    let ev = Event {
        seq: 1,
        ts_ms: 1,
        data: EventData::MessageUpsert { message: msg },
    };
    cache.lock().unwrap().apply_events("e", &[ev], 1).unwrap();
    let pending = outbox.pending_views(&chat).unwrap();
    assert!(!pending.iter().any(|p| p.client_id == cid));
}
