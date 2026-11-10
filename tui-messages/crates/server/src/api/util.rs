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
    tokio::task::spawn_blocking(f)
        .await
        .map_err(ApiErrorResponse::spawn_join)?
        .map_err(|e| ApiErrorResponse::internal(e.to_string()))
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
    if let Some(ConnectInfo(addr)) = req.extensions().get::<ConnectInfo<SocketAddr>>() {
        return addr.ip().to_string();
    }
    if let Some(addr) = req.extensions().get::<SocketAddr>() {
        return addr.ip().to_string();
    }
    "unknown".to_string()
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

pub(crate) fn not_implemented() -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(
        tm_proto::ErrorCode::NotImplemented,
        "not implemented",
    ))
}

pub(crate) fn conflict(msg: &str) -> ApiErrorResponse {
    ApiErrorResponse(ApiError::new(tm_proto::ErrorCode::Conflict, msg))
}
