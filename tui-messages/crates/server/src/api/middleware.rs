//! Auth middleware.

use axum::{extract::State, http::Request, middleware::Next, response::Response};

use tm_proto::Device;

use super::error::ApiErrorResponse;
use super::state::ApiState;
use super::util::{self, unauthorized};

pub async fn require_auth(
    State(state): State<ApiState>,
    mut req: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, ApiErrorResponse> {
    let token = util::bearer_token(req.headers()).ok_or_else(unauthorized)?;
    let auth = state.auth.clone();
    let device = tokio::task::spawn_blocking(move || auth.authenticate(&token))
        .await
        .map_err(ApiErrorResponse::spawn_join)?
        .ok_or_else(unauthorized)?;
    req.extensions_mut().insert(device);
    Ok(next.run(req).await)
}

pub(crate) fn current_device(req: &Request<axum::body::Body>) -> Option<&Device> {
    req.extensions().get::<Device>()
}
