//! Shared helpers for handlers.

use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::Request;
use tm_proto::ApiError;

use crate::auth::AuthStore;
use crate::store::Store;

use super::error::ApiErrorResponse;

pub(crate) async fn blocking<F, T>(f: F) -> Result<T, ApiErrorResponse>
where
    F: FnOnce() -> Result<T, anyhow::Error> + Send + 'static,
    T: Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(err)) => Err(map_blocking_err(err)),
        Err(err) => Err(ApiErrorResponse::spawn_join(err)),
    }
}

fn map_blocking_err(err: anyhow::Error) -> ApiErrorResponse {
    if let Some(invalid) = err
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::store::InvalidArgument>())
    {
        return bad_request(&invalid.message);
    }
    tracing::error!(error = %err, "request failed");
    ApiErrorResponse::internal("internal error")
}

pub(crate) async fn store_call<T>(
    store: std::sync::Arc<dyn Store>,
    f: impl FnOnce(std::sync::Arc<dyn Store>) -> Result<T, anyhow::Error> + Send + 'static,
) -> Result<T, ApiErrorResponse>
where
    T: Send + 'static,
{
    blocking(move || f(store)).await
}

pub(crate) async fn auth_call<T>(
    auth: AuthStore,
    f: impl FnOnce(AuthStore) -> Result<T, anyhow::Error> + Send + 'static,
) -> Result<T, ApiErrorResponse>
where
    T: Send + 'static,
{
    blocking(move || f(auth)).await
}

pub(crate) fn bearer_token(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let prefix = "Bearer ";
    if !value.starts_with(prefix) {
        return None;
    }
    let token = value[prefix.len()..].trim();
    if token.is_empty() {
        return None;
    }
    Some(token.to_string())
}

pub(crate) fn client_key<B>(req: &Request<B>) -> String {
    let peer = peer_ip(req);
    // `tailscale serve` terminates on loopback and stamps the real client on
    // these headers. Anything else can forge them, so they are ignored.
    if peer.is_some_and(|ip| ip.is_loopback()) {
        if let Some(forwarded) = first_forwarded_for(req.headers()) {
            return forwarded;
        }
        if let Some(login) = header_text(req.headers(), "tailscale-user-login")
            .or_else(|| header_text(req.headers(), "tailscale-user-name"))
        {
            return login;
        }
    }
    match peer {
        Some(ip) => ip.to_string(),
        None => "unknown".to_string(),
    }
}

fn peer_ip<B>(req: &Request<B>) -> Option<std::net::IpAddr> {
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        return Some(addr.ip());
    }
    req.extensions().get::<SocketAddr>().map(SocketAddr::ip)
}

fn header_text(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn first_forwarded_for(headers: &axum::http::HeaderMap) -> Option<String> {
    let raw = header_text(headers, "x-forwarded-for")?;
    let first = raw.split(',').next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

pub(crate) fn bad_request(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(tm_proto::ErrorCode::BadRequest, msg))
}

pub(crate) fn not_found(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(tm_proto::ErrorCode::NotFound, msg))
}

pub(crate) fn unauthorized() -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(
        tm_proto::ErrorCode::Unauthorized,
        "unauthorized",
    ))
}

pub(crate) fn forbidden(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(tm_proto::ErrorCode::Forbidden, msg))
}

pub(crate) fn not_implemented() -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(
        tm_proto::ErrorCode::NotImplemented,
        "not implemented",
    ))
}

pub(crate) fn conflict(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(tm_proto::ErrorCode::Conflict, msg))
}

pub(crate) fn unavailable(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(
        ApiError::new(tm_proto::ErrorCode::Unavailable, msg).with_retry_after_ms(2_000),
    )
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::Request;

    use super::{blocking, client_key};

    fn req(ip: IpAddr, headers: &[(&str, &str)]) -> Request<Body> {
        let mut req = Request::builder()
            .uri("/v1/pair")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(ip, 9)));
        for (name, value) in headers {
            req.headers_mut().insert(
                axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                value.parse().unwrap(),
            );
        }
        req
    }

    #[test]
    fn client_key_uses_forwarded_for_on_loopback() {
        let req = req(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[("x-forwarded-for", "203.0.113.5, 10.0.0.1")],
        );
        assert_eq!(client_key(&req), "203.0.113.5");
    }

    #[test]
    fn client_key_prefers_forwarded_for_over_tailscale_login() {
        let req = req(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[
                ("x-forwarded-for", "203.0.113.9"),
                ("tailscale-user-login", "barry@example.com"),
            ],
        );
        assert_eq!(client_key(&req), "203.0.113.9");
    }

    #[test]
    fn client_key_uses_tailscale_login_on_loopback() {
        let req = req(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[("tailscale-user-login", "barry@example.com")],
        );
        assert_eq!(client_key(&req), "barry@example.com");
    }

    #[test]
    fn client_key_uses_tailscale_name_when_login_absent() {
        let req = req(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            &[("tailscale-user-name", "barry")],
        );
        assert_eq!(client_key(&req), "barry");
    }

    #[test]
    fn client_key_ignores_forwarded_headers_from_non_loopback() {
        let req = req(
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2)),
            &[
                ("x-forwarded-for", "203.0.113.5"),
                ("tailscale-user-login", "barry@example.com"),
            ],
        );
        assert_eq!(client_key(&req), "100.64.0.2");
    }

    #[tokio::test]
    async fn blocking_hides_anyhow_details() {
        let err = blocking(|| Err::<(), _>(anyhow::anyhow!("secret /Users/barry/tmd.db")))
            .await
            .unwrap_err();
        let body = serde_json::to_string(&err.0).unwrap();
        assert!(!body.contains("secret"));
        assert!(!body.contains("tmd.db"));
        assert!(body.contains("internal"));
    }
}
