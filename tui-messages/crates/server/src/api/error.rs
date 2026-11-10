//! HTTP mapping for [`ApiError`].

use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use tm_proto::ApiError;

#[derive(Debug, Clone)]
pub struct ApiErrorResponse(pub ApiError);

impl From<ApiError> for ApiErrorResponse {
    fn from(e: ApiError) -> Self {
        Self(e)
    }
}

impl ApiErrorResponse {
    pub fn internal(message: impl Into<String>) -> Self {
        Self(ApiError::new(tm_proto::ErrorCode::Internal, message))
    }

    pub fn spawn_join(err: tokio::task::JoinError) -> Self {
        tracing::error!(error = %err, "blocking task failed to join");
        Self::internal("internal error")
    }
}

impl IntoResponse for ApiErrorResponse {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, Json(self.0.clone())).into_response();
        let headers = response.headers_mut();
        if self.0.code() == tm_proto::ErrorCode::Unauthorized {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if matches!(
            self.0.code(),
            tm_proto::ErrorCode::RateLimited | tm_proto::ErrorCode::Unavailable
        ) {
            if let Some(ms) = self.0.error.retry_after_ms {
                let secs = ms.div_ceil(1000).max(1);
                if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                    headers.insert(header::RETRY_AFTER, v);
                }
            }
        }
        response
    }
}
