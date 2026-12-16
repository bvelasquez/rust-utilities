mod api_common;

use std::time::Duration;

use tower::ServiceExt;

use api_common::{auth_header, json_value, pair_device, setup};
use axum::body::Body;
use axum::http::Request;
use tm_proto::EventData;
use tm_server::store::Store;
use tm_server::testutil::conformance::sample_chat;
use tm_server::testutil::mem_store::MemStore;

#[tokio::test]
async fn sync_fresh_reset() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let req = Request::builder()
        .uri("/v1/sync?cursor=0&wait=0")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["reset"].as_bool().unwrap());
    assert!(v["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sync_delta_after_append() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let chat = sample_chat("any;-;+1", 1000);
    test.store
        .append(vec![EventData::ChatUpsert { chat }])
        .expect("append");
    let head = test.store.head_seq().unwrap();

    let req = Request::builder()
        .uri(format!("/v1/sync?cursor=0&epoch={epoch}&wait=0&limit=500"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(!v["reset"].as_bool().unwrap());
    assert!(!v["events"].as_array().unwrap().is_empty());
    assert_eq!(v["next_cursor"].as_i64().unwrap(), head);
}

#[tokio::test]
async fn sync_at_head_empty_immediate() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let head = test.store.head_seq().unwrap();
    let req = Request::builder()
        .uri(format!("/v1/sync?cursor={head}&epoch={epoch}&wait=0"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["events"].as_array().unwrap().is_empty());
    assert_eq!(v["next_cursor"].as_i64().unwrap(), head);
}

#[tokio::test]
async fn sync_long_poll_wakes() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let head = test.store.head_seq().unwrap();
    let store = test.store.clone();
    let chat = sample_chat("poll-chat", 1);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _ = store.append(vec![EventData::ChatUpsert { chat }]);
    });

    let req = Request::builder()
        .uri(format!(
            "/v1/sync?cursor={head}&epoch={epoch}&wait=5&limit=10"
        ))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let started = std::time::Instant::now();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(!v["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sync_long_poll_timeout() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let head = test.store.head_seq().unwrap();
    let req = Request::builder()
        .uri(format!(
            "/v1/sync?cursor={head}&epoch={epoch}&wait=1&limit=10"
        ))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let started = std::time::Instant::now();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert!(v["events"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sync_epoch_mismatch_reset() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let req = Request::builder()
        .uri("/v1/sync?cursor=0&epoch=wrong&wait=0")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["reset"].as_bool().unwrap());
}

#[tokio::test]
async fn sync_cursor_ahead_reset() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let req = Request::builder()
        .uri(format!("/v1/sync?cursor=9999&epoch={epoch}&wait=0"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["reset"].as_bool().unwrap());
}

#[tokio::test]
async fn sync_retention_reset() {
    let store = std::sync::Arc::new(MemStore::with_retention(3));
    let auth = tm_server::auth::AuthStore::open_in_memory().unwrap();
    let mock = std::sync::Arc::new(tm_server::sender::MockSender::new());
    let send = tm_server::sender::spawn_worker(
        store.clone() as std::sync::Arc<dyn tm_server::store::Store>,
        mock.clone() as std::sync::Arc<dyn tm_server::sender::Sender>,
    );
    let state = tm_server::api::ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: None,
        automation: None,
        version: "test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    };
    let mut app = tm_server::api::router(state);
    let token = {
        let code = auth.create_pairing_code().unwrap().code;
        let body = serde_json::json!({"code": code, "device_name": "d"});
        let req = Request::builder()
            .method("POST")
            .uri("/v1/pair")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let v = json_value(api_common::call(&mut app, req).await).await;
        v["token"].as_str().unwrap().to_string()
    };
    for i in 0..5 {
        let chat = sample_chat(&format!("c{i}"), i);
        store.append(vec![EventData::ChatUpsert { chat }]).unwrap();
    }
    let epoch = store.epoch();
    let oldest = store.oldest_seq().unwrap();
    let cursor = oldest - 2;
    let req = Request::builder()
        .uri(format!("/v1/sync?cursor={cursor}&epoch={epoch}&wait=0"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut app, req).await).await;
    assert!(v["reset"].as_bool().unwrap());
}

#[tokio::test]
async fn sync_has_more() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    for i in 0..3 {
        let chat = sample_chat(&format!("hm{i}"), i);
        test.store
            .append(vec![EventData::ChatUpsert { chat }])
            .unwrap();
    }
    let req = Request::builder()
        .uri(format!("/v1/sync?cursor=0&epoch={epoch}&wait=0&limit=2"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["has_more"].as_bool().unwrap());
    assert_eq!(v["events"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn sync_long_poll_sees_append_during_subscribe() {
    use std::sync::{Arc, Condvar, Mutex};

    use tm_proto::{Chat, Event, Message, OutboxItem, OutboxState};
    use tm_server::api::{router, ApiState};
    use tm_server::auth::AuthStore;
    use tm_server::sender::{spawn_worker, MockSender, Sender};
    use tm_server::store::{OutboxCreate, StoreResult, SyncBounds};

    struct Gate {
        lock: Mutex<GateState>,
        cv: Condvar,
    }

    struct GateState {
        armed: bool,
        snapshotted: bool,
        released: bool,
    }

    struct GateStore {
        inner: MemStore,
        gate: Arc<Gate>,
    }

    impl GateStore {
        fn new() -> Self {
            Self {
                inner: MemStore::new(),
                gate: Arc::new(Gate {
                    lock: Mutex::new(GateState {
                        armed: true,
                        snapshotted: false,
                        released: false,
                    }),
                    cv: Condvar::new(),
                }),
            }
        }
    }

    impl Store for GateStore {
        fn epoch(&self) -> String {
            self.inner.epoch()
        }
        fn head_seq(&self) -> StoreResult<i64> {
            self.inner.head_seq()
        }
        fn oldest_seq(&self) -> StoreResult<i64> {
            self.inner.oldest_seq()
        }
        fn sync_bounds(&self) -> StoreResult<SyncBounds> {
            self.inner.sync_bounds()
        }
        fn subscribe(&self) -> tokio::sync::watch::Receiver<i64> {
            self.inner.subscribe()
        }
        fn bump_epoch(&self) -> StoreResult<()> {
            self.inner.bump_epoch()
        }
        fn events_after(&self, cursor: i64, limit: usize) -> StoreResult<Vec<Event>> {
            let snapshot = self.inner.events_after(cursor, limit)?;
            let mut guard = self.gate.lock.lock().unwrap();
            if guard.armed {
                guard.armed = false;
                guard.snapshotted = true;
                self.gate.cv.notify_all();
                while !guard.released {
                    guard = self.gate.cv.wait(guard).unwrap();
                }
            }
            Ok(snapshot)
        }
        fn list_chats(
            &self,
            before: Option<(i64, String)>,
            limit: usize,
        ) -> StoreResult<(Vec<Chat>, Option<(i64, String)>)> {
            self.inner.list_chats(before, limit)
        }
        fn get_chat(&self, guid: &str) -> StoreResult<Option<Chat>> {
            self.inner.get_chat(guid)
        }
        fn get_message(&self, guid: &str) -> StoreResult<Option<Message>> {
            self.inner.get_message(guid)
        }
        fn list_messages(
            &self,
            chat_guid: &str,
            before: Option<&str>,
            limit: usize,
        ) -> StoreResult<(Vec<Message>, Option<String>)> {
            self.inner.list_messages(chat_guid, before, limit)
        }
        fn find_direct_chat(&self, handle: &str) -> StoreResult<Option<String>> {
            self.inner.find_direct_chat(handle)
        }
        fn list_marks(&self) -> StoreResult<Vec<tm_proto::ContactMark>> {
            self.inner.list_marks()
        }
        fn append(&self, changes: Vec<EventData>) -> StoreResult<i64> {
            self.inner.append(changes)
        }
        fn rebuild(&self) -> StoreResult<()> {
            self.inner.rebuild()
        }
        fn outbox_get(&self, client_id: &str) -> StoreResult<Option<OutboxItem>> {
            self.inner.outbox_get(client_id)
        }
        fn outbox_create(&self, item: OutboxItem) -> StoreResult<OutboxCreate> {
            self.inner.outbox_create(item)
        }
        fn outbox_set_state(
            &self,
            client_id: &str,
            state: OutboxState,
            message_guid: Option<&str>,
            error: Option<&str>,
        ) -> StoreResult<Option<OutboxItem>> {
            self.inner
                .outbox_set_state(client_id, state, message_guid, error)
        }
        fn outbox_pending(&self) -> StoreResult<Vec<OutboxItem>> {
            self.inner.outbox_pending()
        }
        fn outbox_agent_pending(&self) -> StoreResult<Vec<OutboxItem>> {
            self.inner.outbox_agent_pending()
        }
        fn meta_get(&self, key: &str) -> StoreResult<Option<String>> {
            self.inner.meta_get(key)
        }
        fn meta_set(&self, key: &str, value: &str) -> StoreResult<()> {
            self.inner.meta_set(key, value)
        }
    }

    let store = Arc::new(GateStore::new());
    let auth = AuthStore::open_in_memory().unwrap();
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(
        store.clone() as Arc<dyn Store>,
        mock.clone() as Arc<dyn Sender>,
    );
    let epoch = store.epoch();
    let mut app = router(ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: None,
        automation: None,
        version: "0.1.0-test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    });
    let code = auth.create_pairing_code().unwrap();
    let pair_body = serde_json::json!({
        "code": code.code,
        "device_name": "race",
    });
    let pair = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(pair_body.to_string()))
        .unwrap();
    let paired = json_value(api_common::call(&mut app, pair).await).await;
    let token = paired["token"].as_str().unwrap().to_string();
    let auth_h = auth_header(&token);
    let req = Request::builder()
        .uri(format!("/v1/sync?cursor=0&epoch={epoch}&wait=30&limit=10"))
        .header(auth_h.0, auth_h.1)
        .body(Body::empty())
        .unwrap();
    let response = tokio::spawn(async move { app.oneshot(req).await.unwrap() });

    let gate = Arc::clone(&store.gate);
    tokio::task::spawn_blocking(move || {
        let mut guard = gate.lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !guard.snapshotted {
            let now = std::time::Instant::now();
            assert!(now < deadline, "sync did not reach events_after");
            let (next, timeout) = gate.cv.wait_timeout(guard, deadline - now).unwrap();
            guard = next;
            if timeout.timed_out() && !guard.snapshotted {
                panic!("timed out waiting for the sync snapshot");
            }
        }
    })
    .await
    .unwrap();

    store
        .append(vec![EventData::ChatUpsert {
            chat: sample_chat("raced", 1),
        }])
        .unwrap();
    {
        let mut guard = store.gate.lock.lock().unwrap();
        guard.released = true;
        store.gate.cv.notify_all();
    }

    let resp = tokio::time::timeout(Duration::from_secs(2), response)
        .await
        .expect("long-poll missed the append that raced subscribe")
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let v = json_value(resp).await;
    assert!(!v["reset"].as_bool().unwrap());
    assert_eq!(v["events"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn sync_wakes_rechecks_revoked_device() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let head = test.store.head_seq().unwrap();
    let auth_h = auth_header(&token);
    let req = Request::builder()
        .uri(format!(
            "/v1/sync?cursor={head}&epoch={epoch}&wait=5&limit=10"
        ))
        .header(auth_h.0, auth_h.1)
        .body(Body::empty())
        .unwrap();
    let app = std::mem::replace(&mut test.app, axum::Router::new());
    let pending = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let devices = test.auth.list_devices(None).unwrap();
    assert!(test.auth.revoke(&devices[0].id).unwrap());
    test.store
        .append(vec![EventData::ChatUpsert {
            chat: sample_chat("after-revoke", 1),
        }])
        .unwrap();
    let resp = tokio::time::timeout(Duration::from_secs(3), pending)
        .await
        .expect("revoked long-poll did not wake")
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::UNAUTHORIZED);
    let v = json_value(resp).await;
    assert_eq!(v["error"]["code"], "unauthorized");
}
