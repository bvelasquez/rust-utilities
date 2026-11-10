mod api_common;

use std::time::Duration;

use api_common::{auth_header, direct_chat, json_value, pair_device, seed_chat, setup};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tm_proto::{EventData, OutboxState};
use tm_server::store::Store;
use tm_server::testutil::conformance::{sample_chat, sample_message};

#[tokio::test]
async fn chats_paging() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    for i in 0..3 {
        seed_chat(&test.store, sample_chat(&format!("chat-{i}"), 1000 - i));
    }
    let req = Request::builder()
        .uri("/v1/chats?limit=2")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert_eq!(v["chats"].as_array().unwrap().len(), 2);
    assert!(v["next_before"].is_number());
    let before = v["next_before"].as_i64().unwrap();
    let req = Request::builder()
        .uri(format!("/v1/chats?limit=2&before={before}"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v2 = json_value(api_common::call(&mut test.app, req).await).await;
    assert_eq!(v2["chats"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn messages_paging_token() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let guid = "any;-;+15551234567";
    seed_chat(&test.store, sample_chat(guid, 5000));
    for i in 0..3 {
        let msg = sample_message(&format!("m{i}"), guid, 1000 + i, &format!("t{i}"), false);
        test.store
            .append(vec![EventData::MessageUpsert { message: msg }])
            .unwrap();
    }
    let req = Request::builder()
        .uri(format!("/v1/chats/{guid}/messages?limit=2"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let msgs = v["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["sent_ms"].as_i64().unwrap(), 1001);
    let nb = v["next_before"].as_str().unwrap();
    assert!(nb.contains(':'));

    let req = Request::builder()
        .uri(format!("/v1/chats/{guid}/messages?limit=2&before={nb}"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v2 = json_value(api_common::call(&mut test.app, req).await).await;
    assert_eq!(v2["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn unknown_chat_messages_404() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let req = Request::builder()
        .uri("/v1/chats/missing/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn send_flow_and_idempotency() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let guid = "any;-;+1";
    seed_chat(&test.store, sample_chat(guid, 1));
    let body = serde_json::json!({
        "client_id": "550e8400-e29b-41d4-a716-446655440000",
        "chat_guid": guid,
        "text": "hello api",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::ACCEPTED);
    let queued = json_value(resp).await;
    assert_eq!(queued["state"], "queued");

    tokio::time::sleep(Duration::from_millis(300)).await;
    let out = test
        .store
        .outbox_get("550e8400-e29b-41d4-a716-446655440000")
        .unwrap()
        .unwrap();
    assert_eq!(out.state, OutboxState::Sent);
    assert_eq!(test.mock.sent().len(), 1);

    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(test.mock.sent().len(), 1);
}

#[tokio::test]
async fn send_conflict_and_validation() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let guid = "any;-;+1";
    seed_chat(&test.store, sample_chat(guid, 1));
    let id = "id-1";
    let post = |text: &str| {
        serde_json::json!({
            "client_id": id,
            "chat_guid": guid,
            "text": text,
        })
    };
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(post("a").to_string()))
        .unwrap();
    let _ = api_common::call(&mut test.app, req).await;

    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(post("b").to_string()))
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::CONFLICT
    );

    let bad = serde_json::json!({"client_id": "x", "text": ""});
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(bad.to_string()))
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn send_unknown_chat_404() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let body = serde_json::json!({
        "client_id": "c2",
        "chat_guid": "missing",
        "text": "hi",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn send_to_resolves_direct_chat() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let handle = "+15551234567";
    let guid = "any;-;+15551234567";
    seed_chat(&test.store, direct_chat(guid, handle, 9));
    let body = serde_json::json!({
        "client_id": "to-resolve",
        "to": handle,
        "text": "hey",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert_eq!(v["chat_guid"].as_str(), Some(guid));
    assert_eq!(v["to"].as_str(), Some(handle));
}

#[tokio::test]
async fn send_failure_marks_failed() {
    let mut test = setup();
    test.mock
        .fail_next(1, tm_server::sender::SendError::Timeout);
    let token = pair_device(&mut test, "c", None).await;
    let guid = "any;-;fail";
    seed_chat(&test.store, sample_chat(guid, 1));
    let body = serde_json::json!({
        "client_id": "fail-1",
        "chat_guid": guid,
        "text": "x",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let _ = api_common::call(&mut test.app, req).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let out = test.store.outbox_get("fail-1").unwrap().unwrap();
    assert_eq!(out.state, OutboxState::Failed);
    assert!(out.error.as_ref().is_some_and(|e| !e.is_empty()));
}

#[tokio::test]
async fn outbox_get() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let guid = "g";
    seed_chat(&test.store, sample_chat(guid, 1));
    let body = serde_json::json!({
        "client_id": "ob1",
        "chat_guid": guid,
        "text": "z",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let _ = api_common::call(&mut test.app, req).await;

    let req = Request::builder()
        .uri("/v1/outbox/ob1")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert_eq!(v["client_id"], "ob1");

    let req = Request::builder()
        .uri("/v1/outbox/missing")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn outbox_update_visible_in_sync() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let epoch = test.store.epoch();
    let guid = "sync-outbox";
    seed_chat(&test.store, sample_chat(guid, 1));
    let body = serde_json::json!({
        "client_id": "sync-send",
        "chat_guid": guid,
        "text": "sync me",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header(auth_header(&token).0, auth_header(&token).1)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let _ = api_common::call(&mut test.app, req).await;
    tokio::time::sleep(Duration::from_millis(400)).await;

    let req = Request::builder()
        .uri(format!("/v1/sync?cursor=0&epoch={epoch}&wait=0&limit=50"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let types: Vec<_> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e.get("type").and_then(|t| t.as_str()))
        .collect();
    assert!(types.contains(&"outbox.update"));
}

#[tokio::test]
async fn chats_tied_activity_pages_with_before_guid() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    for guid in ["a", "b", "c", "d", "e"] {
        seed_chat(&test.store, sample_chat(guid, 100));
    }
    let auth = auth_header(&token);
    let req = Request::builder()
        .uri("/v1/chats?limit=2")
        .header(auth.0, auth.1.clone())
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let guids: Vec<_> = v["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["guid"].as_str().unwrap())
        .collect();
    assert_eq!(guids, vec!["a", "b"]);
    assert_eq!(v["next_before"].as_i64(), Some(100));
    assert_eq!(v["next_before_guid"].as_str(), Some("b"));

    let req = Request::builder()
        .uri("/v1/chats?limit=2&before=100&before_guid=b")
        .header(auth.0, auth.1.clone())
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let guids: Vec<_> = v["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["guid"].as_str().unwrap())
        .collect();
    assert_eq!(guids, vec!["c", "d"]);
    assert_eq!(v["next_before_guid"].as_str(), Some("d"));

    let req = Request::builder()
        .uri("/v1/chats?limit=2&before=100")
        .header(auth.0, auth.1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v["chats"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn send_to_retry_after_chat_appears_is_idempotent() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    let handle = "+15557654321";
    let body = serde_json::json!({
        "client_id": "retry-to",
        "to": handle,
        "text": "hey",
    });
    let auth = auth_header(&token);
    let send = || {
        Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header(auth.0, auth.1.clone())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let first = api_common::call(&mut test.app, send()).await;
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    seed_chat(&test.store, direct_chat("any;-;+15557654321", handle, 50));
    let second = api_common::call(&mut test.app, send()).await;
    assert_eq!(second.status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(test.mock.sent().len(), 1);
}
