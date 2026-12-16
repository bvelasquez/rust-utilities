mod api_common;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use tm_server::api::{router, ApiState};
use tm_server::auth::AuthStore;
use tm_server::sender::{spawn_worker, MockSender, Sender};
use tm_server::store::Store;
use tm_server::testutil::conformance::sample_chat;
use tm_server::testutil::mem_store::MemStore;
use tokio::net::TcpListener;

#[tokio::test]
async fn tcp_pair_sync_send() {
    let store = Arc::new(MemStore::new());
    let auth = AuthStore::open_in_memory().expect("auth");
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(
        store.clone() as Arc<dyn Store>,
        mock.clone() as Arc<dyn Sender>,
    );
    let state = ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: None,
        automation: None,
        version: "0.1.0-test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    };
    let app: Router = router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let make = app.into_make_service();
    tokio::spawn(async move {
        axum::serve(listener, make).await.expect("serve");
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    let client = reqwest::Client::new();
    let base = format!("http://{addr}");

    let info: serde_json::Value = client
        .get(format!("{base}/v1/info"))
        .send()
        .await
        .expect("info")
        .json()
        .await
        .expect("json");
    assert_eq!(info["protocol"], 1);

    let code = auth.create_pairing_code().expect("code").code;
    let pair: serde_json::Value = client
        .post(format!("{base}/v1/pair"))
        .json(&serde_json::json!({"code": code, "device_name": "reqwest"}))
        .send()
        .await
        .expect("pair")
        .json()
        .await
        .expect("pair json");
    let token = pair["token"].as_str().expect("token");

    api_common::seed_chat(&store, sample_chat("tcp-chat", 1));
    let epoch = store.epoch();

    let sync: serde_json::Value = client
        .get(format!("{base}/v1/sync?cursor=0&epoch={epoch}&wait=0"))
        .bearer_auth(token)
        .send()
        .await
        .expect("sync")
        .json()
        .await
        .expect("sync json");
    assert!(!sync["events"].as_array().expect("events").is_empty());

    let send_body = serde_json::json!({
        "client_id": "tcp-send-1",
        "chat_guid": "tcp-chat",
        "text": "from reqwest",
    });
    let posted = client
        .post(format!("{base}/v1/messages"))
        .bearer_auth(token)
        .json(&send_body)
        .send()
        .await
        .expect("post");
    assert_eq!(posted.status(), reqwest::StatusCode::ACCEPTED);

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(mock.sent().len(), 1);
}
