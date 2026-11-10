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
    assert!(pending.iter().any(|p| p.client_id == cid));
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
