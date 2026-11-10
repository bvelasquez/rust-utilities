mod api_common;

use api_common::{auth_header, json_value, pair_device, setup};
use axum::body::Body;
use axum::http::{Request, StatusCode};

#[tokio::test]
async fn reserved_endpoints_501() {
    let mut test = setup();
    let token = pair_device(&mut test, "c", None).await;
    for uri in ["/v1/attachments/x", "/v1/search?q=hi", "/v1/chats/foo/read"] {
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
