mod api_common;

use std::sync::{Arc, Mutex};

use api_common::{auth_header, json_value, pair_device, seed_chat, setup};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tm_server::api::{router, ApiState};
use tm_server::auth::AuthStore;
use tm_server::ingest::IngestHealth;
use tm_server::sender::{spawn_worker, MockSender, Sender};
use tm_server::store::{Store, INGEST_WATERMARK_META};
use tm_server::testutil::conformance::sample_chat;
use tm_server::testutil::mem_store::MemStore;

#[tokio::test]
async fn reserved_endpoints_501() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    // Message search is implemented; empty/missing corpus still returns 200.
    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .uri("/v1/search?q=hi")
            .header(auth_header(&token).0, auth_header(&token).1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "search");
    let v = json_value(resp).await;
    assert_eq!(v["query"], "hi");
    assert!(v["hits"].as_array().unwrap().is_empty());

    for uri in ["/v1/chats/foo/read"] {
        let mut b = Request::builder()
            .uri(uri)
            .header(auth_header(&token).0, auth_header(&token).1);
        if uri.ends_with("/read") {
            b = b.method("POST");
        }
        let resp = api_common::call(&mut test.app, b.body(Body::empty()).unwrap()).await;
        assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED, "{uri}");
        let v = json_value(resp).await;
        assert_eq!(v["error"]["code"], "not_implemented");
    }
    // Attachments endpoint is implemented; missing id → 404 (or 503 if chat.db unreadable).
    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .uri("/v1/attachments/no-such-id")
            .header(auth_header(&token).0, auth_header(&token).1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert!(
        matches!(
            resp.status(),
            StatusCode::NOT_FOUND | StatusCode::SERVICE_UNAVAILABLE
        ),
        "unexpected {}",
        resp.status()
    );
}

#[tokio::test]
async fn openapi_json() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/openapi.json")
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_value(resp).await;
    assert_eq!(v["openapi"].as_str(), Some("3.1.0"));
}

#[tokio::test]
async fn unknown_route_not_found() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/nope")
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let v = json_value(resp).await;
    assert_eq!(v["error"]["code"], "not_found");
}

#[tokio::test]
async fn gzip_when_accepted() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/info")
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("content-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
}

#[tokio::test]
async fn not_ready_is_503_until_watermark_and_info_stays_up() {
    let store = Arc::new(MemStore::new());
    let auth = AuthStore::open_in_memory().unwrap();
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(store.clone() as Arc<dyn Store>, mock as Arc<dyn Sender>);
    let health = Arc::new(Mutex::new(IngestHealth::default()));
    let mut app = router(ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: Some(health),
        automation: None,
        version: "0.1.0-test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    });
    let info = api_common::call(
        &mut app,
        Request::builder()
            .uri("/v1/info")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(info.status(), StatusCode::OK);
    let info_v = json_value(info).await;
    assert_eq!(info_v["ready"], false);

    let code = auth.create_pairing_code().unwrap();
    let pair = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"code": code.code, "device_name": "wait"}).to_string(),
        ))
        .unwrap();
    let paired = json_value(api_common::call(&mut app, pair).await).await;
    let token = paired["token"].as_str().unwrap().to_string();
    let auth_h = auth_header(&token);
    let chats = api_common::call(
        &mut app,
        Request::builder()
            .uri("/v1/chats")
            .header(auth_h.0, auth_h.1.clone())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(chats.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        chats
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("2")
    );
    let body = json_value(chats).await;
    assert_eq!(body["error"]["code"], "unavailable");
    assert_eq!(body["error"]["retry_after_ms"], 2000);

    store.meta_set(INGEST_WATERMARK_META, "1").unwrap();
    let ready = api_common::call(
        &mut app,
        Request::builder()
            .uri("/v1/info")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(json_value(ready).await["ready"], true);
    let chats = api_common::call(
        &mut app,
        Request::builder()
            .uri("/v1/chats")
            .header(auth_h.0, auth_h.1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(chats.status(), StatusCode::OK);
}

#[tokio::test]
async fn authed_info_reports_stale_ingest_public_info_omits_it() {
    let store = Arc::new(MemStore::new());
    let auth = AuthStore::open_in_memory().unwrap();
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(store.clone() as Arc<dyn Store>, mock as Arc<dyn Sender>);
    store.meta_set(INGEST_WATERMARK_META, "9").unwrap();
    let health = Arc::new(Mutex::new(IngestHealth {
        ok: false,
        last_error: Some("Cannot open /Users/secret/Library/Messages/chat.db".into()),
        last_sync_ms: Some(1),
        messages_ingested: 3,
        watermark: 9,
        schema_profile: Some("macos26".into()),
        fail_kind: Some("fda".into()),
    }));
    let mut app = router(ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: Some(health),
        automation: None,
        version: "0.1.0-test",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    });

    let public = json_value(
        api_common::call(
            &mut app,
            Request::builder()
                .uri("/v1/info")
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(public["ready"], true);
    assert!(public.get("ingest").is_none());
    assert!(public.get("send").is_none());

    let code = auth.create_pairing_code().unwrap();
    let pair = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({"code": code.code, "device_name": "stale"}).to_string(),
        ))
        .unwrap();
    let token = json_value(api_common::call(&mut app, pair).await).await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let authed = json_value(
        api_common::call(
            &mut app,
            Request::builder()
                .uri("/v1/info")
                .header(auth_header(&token).0, auth_header(&token).1)
                .body(Body::empty())
                .unwrap(),
        )
        .await,
    )
    .await;
    assert_eq!(authed["ready"], true);
    assert_eq!(authed["ingest"]["ok"], false);
    assert_eq!(authed["ingest"]["schema_profile"], "macos26");
    let dumped = authed.to_string();
    assert!(!dumped.contains("/Users/secret"), "{dumped}");

    let chats = api_common::call(
        &mut app,
        Request::builder()
            .uri("/v1/chats")
            .header(auth_header(&token).0, auth_header(&token).1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(chats.status(), StatusCode::OK);
}

#[tokio::test]
async fn bad_query_json_and_before_are_400() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let auth_h = auth_header(&token);
    seed_chat(&test.store, sample_chat("any;-;+1", 1));

    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .uri("/v1/chats?limit=nope")
            .header(auth_h.0, auth_h.1.clone())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_value(resp).await["error"]["code"], "bad_request");

    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header(auth_h.0, auth_h.1.clone())
            .header("content-type", "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = json_value(resp).await;
    assert_eq!(body["error"]["code"], "bad_request");
    assert!(!body.to_string().contains("anyhow"));

    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .uri("/v1/chats/any;-;+1/messages?before=not-a-token")
            .header(auth_h.0, auth_h.1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = json_value(resp).await;
    assert_eq!(body["error"]["code"], "bad_request");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(!message.contains("anyhow"));
    assert!(message.contains("before"));
}

#[tokio::test]
async fn marks_roundtrip_and_agent_forbidden() {
    let mut test = setup();
    let agent = pair_device(&mut test, "agent", None).await;
    let code = test.auth.create_pairing_code().expect("code");
    let body = serde_json::json!({
        "code": code.code,
        "device_name": "human",
        "full_trust": true,
    });
    let resp = api_common::call(
        &mut test.app,
        Request::builder()
            .method("POST")
            .uri("/v1/pair")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let human = json_value(resp).await["token"]
        .as_str()
        .unwrap()
        .to_string();

    let denied = api_common::call(
        &mut test.app,
        Request::builder()
            .method("PUT")
            .uri("/v1/marks")
            .header(auth_header(&agent).0, auth_header(&agent).1)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"handle":"+1 (555) 123-4567","status":"spam"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let put = api_common::call(
        &mut test.app,
        Request::builder()
            .method("PUT")
            .uri("/v1/marks")
            .header(auth_header(&human).0, auth_header(&human).1)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"handle":"+1 (555) 123-4567","status":"spam"}"#,
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(put.status(), StatusCode::OK);
    let written = json_value(put).await;
    assert_eq!(written["handle"], "+15551234567");
    assert_eq!(written["status"], "spam");

    let listed = api_common::call(
        &mut test.app,
        Request::builder()
            .uri("/v1/marks")
            .header(auth_header(&human).0, auth_header(&human).1)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let page = json_value(listed).await;
    assert_eq!(page["marks"][0]["handle"], "+15551234567");
    assert_eq!(page["marks"][0]["status"], "spam");

    let events = test.store.events_after(0, 10).unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        tm_proto::EventData::ContactMark {
            handle,
            status: tm_proto::MarkStatus::Spam,
            ..
        } if handle == "+15551234567"
    )));
}
