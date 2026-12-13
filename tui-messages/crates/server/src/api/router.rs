//! Axum router wiring.

use std::time::Duration;

use axum::{
    extract::{DefaultBodyLimit, MatchedPath},
    http::StatusCode,
    middleware,
    routing::{delete, get, post},
    Router,
};
use tm_proto::{MAX_ATTACHMENT_BYTES, MAX_WAIT_SECS};
use tower_http::compression::CompressionLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use tracing::Level;

use super::handlers;
use super::middleware::require_auth;
use super::state::ApiState;

/// Large enough for attachment uploads (25 MiB) plus a small margin.
const BODY_LIMIT: usize = MAX_ATTACHMENT_BYTES + 64 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub fn router(state: ApiState) -> Router {
    let public = Router::new()
        .route("/v1/info", get(handlers::get_info))
        .route("/v1/pair", post(handlers::post_pair))
        .route("/v1/openapi.json", get(handlers::get_openapi))
        .route("/v1/capabilities", get(handlers::get_capabilities))
        .route("/v1/help", get(super::help::get_help))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .with_state(state.clone());

    let authed = Router::new()
        .route("/v1/devices", get(handlers::get_devices))
        .route("/v1/devices/{id}", delete(handlers::delete_device))
        .route("/v1/chats", get(handlers::get_chats))
        .route(
            "/v1/chats/{guid}/messages",
            get(handlers::get_chat_messages),
        )
        .route("/v1/messages", post(handlers::post_messages))
        .route("/v1/outbox/{client_id}", get(handlers::get_outbox))
        .route(
            "/v1/agent/pending/{client_id}/approve",
            post(handlers::approve_agent_pending),
        )
        .route(
            "/v1/agent/pending/{client_id}/reject",
            post(handlers::reject_agent_pending),
        )
        .route("/v1/agent/pending", get(handlers::list_agent_pending))
        .route(
            "/v1/attachments",
            axum::routing::post(handlers::post_attachment),
        )
        .route("/v1/attachments/{id}", get(handlers::get_attachment))
        .route("/v1/search", get(handlers::get_search))
        .route(
            "/v1/marks",
            get(handlers::get_marks).put(handlers::put_mark),
        )
        .route(
            "/v1/chats/{guid}/read",
            post(handlers::mark_read_not_implemented),
        )
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            REQUEST_TIMEOUT,
        ))
        .with_state(state.clone());

    let sync_timeout = Duration::from_secs(u64::from(MAX_WAIT_SECS) + 15);
    let sync = Router::new()
        .route("/v1/sync", get(handlers::get_sync))
        .layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::GATEWAY_TIMEOUT,
            sync_timeout,
        ))
        .with_state(state.clone());

    Router::new()
        .merge(public)
        .merge(authed)
        .merge(sync)
        .fallback(handlers::fallback)
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(CompressionLayer::new())
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|req: &axum::http::Request<_>| {
                    let path = req
                        .extensions()
                        .get::<MatchedPath>()
                        .map(MatchedPath::as_str)
                        .unwrap_or_else(|| req.uri().path());
                    tracing::span!(Level::INFO, "http", method = %req.method(), path = %path)
                })
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
}
