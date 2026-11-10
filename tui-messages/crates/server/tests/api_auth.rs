mod api_common;

use api_common::{auth_header, json_value, pair_device, setup};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

#[tokio::test]
async fn unauthorized_without_token() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/chats")
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let v = json_value(resp).await;
    assert_eq!(v["error"]["code"], "unauthorized");
}

#[tokio::test]
async fn unauthorized_with_bad_token() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/chats")
        .header("authorization", "Bearer tm_badtoken")
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn info_minimal_then_extended() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/info")
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v.get("capabilities").is_none() || v["capabilities"].as_array().unwrap().is_empty());
    assert!(v.get("epoch").is_none());

    let token = pair_device(&mut test, "laptop", None).await;
    let req = Request::builder()
        .uri("/v1/info")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let caps = v["capabilities"].as_array().unwrap();
    assert!(caps.iter().any(|c| c == "send.text"));
    assert!(v.get("epoch").is_some());
    assert!(v.get("head").is_some());
}

#[tokio::test]
async fn invalid_bearer_still_minimal_info() {
    let mut test = setup();
    let req = Request::builder()
        .uri("/v1/info")
        .header("authorization", "Bearer tm_notvalid000000000000")
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    assert!(v.get("epoch").is_none());
}

#[tokio::test]
async fn pairing_success_and_single_use() {
    let mut test = setup();
    let code = test.auth.create_pairing_code().unwrap().code;
    let body = serde_json::json!({"code": code, "device_name": "phone"});
    let req = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::OK);

    let req2 = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp2 = api_common::call(&mut test.app, req2).await;
    assert_eq!(resp2.status(), StatusCode::FORBIDDEN);
    let v = json_value(resp2).await;
    assert_eq!(v["error"]["code"], "pairing_code_invalid");
}

#[tokio::test]
async fn pairing_wrong_code_forbidden() {
    let mut test = setup();
    let _ = test.auth.create_pairing_code().unwrap();
    let body = serde_json::json!({"code": "0000-0000", "device_name": "x"});
    let req = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn pairing_rate_limit_retry_after() {
    let mut test = setup();
    let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)), 12345);
    test.auth.create_pairing_code().unwrap();
    for _ in 0..6 {
        let body = serde_json::json!({"code": "0000-0000", "device_name": "x"});
        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/pair")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        let _ = api_common::call(&mut test.app, req).await;
    }
    let body = serde_json::json!({"code": "0000-0000", "device_name": "x"});
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/pair")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(resp.headers().get("retry-after").is_some());
    let v = json_value(resp).await;
    assert_eq!(v["error"]["code"], "rate_limited");
}

#[tokio::test]
async fn device_list_and_revoke() {
    let mut test = setup();
    let token = pair_device(&mut test, "one", None).await;
    let req = Request::builder()
        .uri("/v1/devices")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let v = json_value(api_common::call(&mut test.app, req).await).await;
    let devices = v["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0]["current"].as_bool().unwrap());
    let id = devices[0]["id"].as_str().unwrap();

    let req = Request::builder()
        .method("DELETE")
        .uri(format!("/v1/devices/{id}"))
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    let resp = api_common::call(&mut test.app, req).await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let req = Request::builder()
        .uri("/v1/chats")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn revoke_unknown_device_404() {
    let mut test = setup();
    let token = pair_device(&mut test, "one", None).await;
    let req = Request::builder()
        .method("DELETE")
        .uri("/v1/devices/does-not-exist")
        .header(auth_header(&token).0, auth_header(&token).1)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        api_common::call(&mut test.app, req).await.status(),
        StatusCode::NOT_FOUND
    );
}
