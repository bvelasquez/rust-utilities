#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use tm_proto::{Chat, ChatKind, EventData, Participant};
use tm_server::api::{router, ApiState};
use tm_server::auth::AuthStore;
use tm_server::sender::{spawn_worker, MockSender, SendHandle, Sender};
use tm_server::store::Store;
use tm_server::testutil::conformance::sample_chat;
use tm_server::testutil::mem_store::MemStore;
use tower::ServiceExt;

pub struct TestApi {
    pub app: Router,
    pub store: Arc<MemStore>,
    pub auth: AuthStore,
    pub mock: Arc<MockSender>,
    pub send: SendHandle,
}

pub fn setup() -> TestApi {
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
        send: send.clone(),
        health: None,
        automation: None,
        version: "0.1.0-test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    };
    TestApi {
        app: router(state),
        store,
        auth,
        mock,
        send,
    }
}

pub async fn call(app: &mut Router, req: Request<Body>) -> axum::response::Response {
    app.oneshot(req).await.expect("oneshot")
}

pub async fn json_value(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    serde_json::from_slice(&bytes).expect("json")
}

pub fn auth_header(token: &str) -> (&'static str, String) {
    ("authorization", format!("Bearer {token}"))
}

pub async fn pair_device(
    test: &mut TestApi,
    device_name: &str,
    peer: Option<SocketAddr>,
) -> String {
    let code = test.auth.create_pairing_code().expect("code");
    let body = serde_json::json!({
        "code": code.code,
        "device_name": device_name,
    });
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("req");
    if let Some(addr) = peer {
        req.extensions_mut().insert(ConnectInfo(addr));
    }
    let resp = call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::OK, "pair failed");
    let v = json_value(resp).await;
    v["token"].as_str().expect("token").to_string()
}

pub fn direct_chat(guid: &str, handle: &str, last_activity_ms: i64) -> Chat {
    let mut chat = sample_chat(guid, last_activity_ms);
    chat.kind = ChatKind::Direct;
    chat.participants = vec![Participant {
        handle: handle.to_string(),
        name: None,
    }];
    chat
}

pub fn seed_chat(store: &MemStore, chat: Chat) {
    store
        .append(vec![EventData::ChatUpsert { chat }])
        .expect("append chat");
}
