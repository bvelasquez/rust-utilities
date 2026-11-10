mod api_common;

use std::time::Duration;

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
        version: "test",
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
