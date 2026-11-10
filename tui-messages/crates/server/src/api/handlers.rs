//! Route handlers.

use std::sync::Arc;
use std::time::Duration;

use axum::{
    extract::{Path, Query, Request, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use tm_proto::{
    capabilities, ChatsPage, DevicesResponse, Info, MessagesPage, OutboxItem, OutboxState,
    PairRequest, SendRequest, SyncQuery, SyncResponse, PROTOCOL_VERSION,
};

use crate::store::{OutboxCreate, Store};

use super::error::ApiErrorResponse;
use super::middleware::current_device;
use super::state::ApiState;
use super::util::{
    self, auth_call, bad_request, client_key, conflict, not_found, not_implemented, store_call,
};

const DEFAULT_CHATS_LIMIT: u32 = 100;
const MAX_CHATS_LIMIT: u32 = 200;
const DEFAULT_MESSAGES_LIMIT: u32 = 50;
const MAX_MESSAGES_LIMIT: u32 = 200;

fn chats_limit(limit: Option<u32>) -> usize {
    limit
        .unwrap_or(DEFAULT_CHATS_LIMIT)
        .clamp(1, MAX_CHATS_LIMIT) as usize
}

fn messages_limit(limit: Option<u32>) -> usize {
    limit
        .unwrap_or(DEFAULT_MESSAGES_LIMIT)
        .clamp(1, MAX_MESSAGES_LIMIT) as usize
}

async fn build_info(state: &ApiState, authed: bool) -> Result<Info, ApiErrorResponse> {
    let name = {
        let a = state.auth.clone();
        auth_call(a, |auth| Ok(auth.server_name())).await?
    };
    let server_id = {
        let a = state.auth.clone();
        auth_call(a, |auth| Ok(auth.server_id())).await?
    };
    let pairing_open = {
        let a = state.auth.clone();
        auth_call(a, |auth| Ok(auth.pairing_open())).await?
    };
    let mut info = Info {
        name,
        server_id,
        version: state.version.to_string(),
        protocol: PROTOCOL_VERSION,
        pairing_open,
        capabilities: vec![],
        epoch: None,
        head: None,
    };
    if authed {
        let store = Arc::clone(&state.store);
        let epoch = store_call(store.clone(), |s| Ok(s.epoch())).await?;
        let head = store_call(store, |s| s.head_seq()).await?;
        info.capabilities = vec![
            capabilities::SEND_TEXT.into(),
            capabilities::SYNC_LONGPOLL.into(),
            capabilities::PAIRING.into(),
        ];
        info.epoch = Some(epoch);
        info.head = Some(head);
    }
    Ok(info)
}

pub async fn get_info(
    State(state): State<ApiState>,
    req: Request,
) -> Result<Json<Info>, ApiErrorResponse> {
    let authed = if let Some(token) = util::bearer_token(req.headers()) {
        let auth = state.auth.clone();
        let ok = tokio::task::spawn_blocking(move || auth.authenticate(&token).is_some())
            .await
            .map_err(ApiErrorResponse::spawn_join)?;
        ok
    } else {
        false
    };
    Ok(Json(build_info(&state, authed).await?))
}

pub async fn post_pair(
    State(state): State<ApiState>,
    req: Request,
) -> Result<Json<tm_proto::PairResponse>, ApiErrorResponse> {
    let client_key = client_key(&req);
    let body = axum::body::to_bytes(req.into_body(), 64 * 1024)
        .await
        .map_err(|_| bad_request("failed to read body"))?;
    let body: PairRequest =
        serde_json::from_slice(&body).map_err(|_| bad_request("invalid json body"))?;
    let auth = state.auth.clone();
    let code = body.code;
    let device_name = body.device_name;
    tokio::task::spawn_blocking(move || auth.redeem(&client_key, &code, &device_name))
        .await
        .map_err(ApiErrorResponse::spawn_join)?
        .map(Json)
        .map_err(ApiErrorResponse)
}

pub async fn get_devices(
    State(state): State<ApiState>,
    req: Request,
) -> Result<Json<DevicesResponse>, ApiErrorResponse> {
    let current = current_device(&req).map(|d| d.id.clone());
    let auth = state.auth.clone();
    let devices = auth_call(auth, move |auth| auth.list_devices(current.as_deref())).await?;
    Ok(Json(DevicesResponse { devices }))
}

pub async fn delete_device(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiErrorResponse> {
    let auth = state.auth.clone();
    let removed = auth_call(auth, move |auth| auth.revoke(&id)).await?;
    if removed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(not_found("device not found"))
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatsQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub before: Option<i64>,
}

pub async fn get_chats(
    State(state): State<ApiState>,
    Query(q): Query<ChatsQuery>,
) -> Result<Json<ChatsPage>, ApiErrorResponse> {
    let limit = chats_limit(q.limit);
    let store = Arc::clone(&state.store);
    let epoch = store_call(store.clone(), |s| Ok(s.epoch())).await?;
    let head = store_call(store.clone(), |s| s.head_seq()).await?;
    let before = q.before;
    let (chats, next_before) = store_call(store, move |s| s.list_chats(before, limit)).await?;
    Ok(Json(ChatsPage {
        epoch,
        cursor: head,
        chats,
        next_before,
    }))
}

#[derive(Debug, Deserialize)]
pub struct MessagesQuery {
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub before: Option<String>,
}

pub async fn get_chat_messages(
    State(state): State<ApiState>,
    Path(guid): Path<String>,
    Query(q): Query<MessagesQuery>,
) -> Result<Json<MessagesPage>, ApiErrorResponse> {
    let limit = messages_limit(q.limit);
    let store = Arc::clone(&state.store);
    let exists = store_call(store.clone(), {
        let g = guid.clone();
        move |s| s.get_chat(&g)
    })
    .await?;
    if exists.is_none() {
        return Err(not_found("chat not found"));
    }
    let before = q.before;
    let chat_guid = guid.clone();
    let (messages, next_before) = store_call(store, move |s| {
        s.list_messages(&chat_guid, before.as_deref(), limit)
    })
    .await?;
    Ok(Json(MessagesPage {
        chat_guid: guid,
        messages,
        next_before,
    }))
}

fn sync_needs_reset(
    store_epoch: &str,
    query_epoch: Option<&str>,
    cursor: i64,
    head: i64,
    oldest: i64,
) -> bool {
    match query_epoch {
        None => true,
        Some(e) if e != store_epoch => true,
        _ => cursor > head || cursor + 1 < oldest,
    }
}

async fn load_sync_page(
    store: &Arc<dyn Store>,
    cursor: i64,
    limit: usize,
) -> Result<(Vec<tm_proto::Event>, i64, bool), ApiErrorResponse> {
    let store = Arc::clone(store);
    let fetch = limit.saturating_add(1);
    let mut events = store_call(store, move |s| s.events_after(cursor, fetch)).await?;
    let has_more = events.len() > limit;
    if has_more {
        events.truncate(limit);
    }
    let next_cursor = events.last().map(|e| e.seq).unwrap_or(cursor);
    Ok((events, next_cursor, has_more))
}

pub async fn get_sync(
    State(state): State<ApiState>,
    Query(query): Query<SyncQuery>,
) -> Result<Json<SyncResponse>, ApiErrorResponse> {
    let cursor = query.cursor;
    let limit = query.effective_limit() as usize;
    let wait_secs = query.effective_wait_secs();

    let store = Arc::clone(&state.store);
    let epoch = store_call(store.clone(), |s| Ok(s.epoch())).await?;
    let head = store_call(store.clone(), |s| s.head_seq()).await?;
    let oldest = store_call(store.clone(), |s| s.oldest_seq()).await?;

    if sync_needs_reset(&epoch, query.epoch.as_deref(), cursor, head, oldest) {
        return Ok(Json(SyncResponse {
            epoch,
            events: vec![],
            next_cursor: head,
            has_more: false,
            reset: true,
        }));
    }

    let (events, next_cursor, has_more) = load_sync_page(&store, cursor, limit).await?;
    if !events.is_empty() || wait_secs == 0 {
        return Ok(Json(SyncResponse {
            epoch,
            events,
            next_cursor,
            has_more,
            reset: false,
        }));
    }

    let mut rx = {
        let store = Arc::clone(&store);
        store_call(store, |s| Ok(s.subscribe())).await?
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs as u64);

    loop {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        let sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(sleep);
        tokio::select! {
            () = &mut sleep => break,
            res = rx.changed() => {
                if res.is_err() {
                    break;
                }
            }
        }

        let epoch_now = store_call(Arc::clone(&store), |s| Ok(s.epoch())).await?;
        let head_now = store_call(Arc::clone(&store), |s| s.head_seq()).await?;
        let oldest_now = store_call(Arc::clone(&store), |s| s.oldest_seq()).await?;
        if sync_needs_reset(
            &epoch_now,
            query.epoch.as_deref(),
            cursor,
            head_now,
            oldest_now,
        ) {
            return Ok(Json(SyncResponse {
                epoch: epoch_now,
                events: vec![],
                next_cursor: head_now,
                has_more: false,
                reset: true,
            }));
        }

        let (events, next_cursor, has_more) = load_sync_page(&store, cursor, limit).await?;
        if !events.is_empty() {
            return Ok(Json(SyncResponse {
                epoch: epoch_now,
                events,
                next_cursor,
                has_more,
                reset: false,
            }));
        }
    }

    Ok(Json(SyncResponse {
        epoch,
        events: vec![],
        next_cursor: cursor,
        has_more: false,
        reset: false,
    }))
}

pub async fn post_messages(
    State(state): State<ApiState>,
    Json(req): Json<SendRequest>,
) -> Result<impl IntoResponse, ApiErrorResponse> {
    req.validate().map_err(ApiErrorResponse)?;

    if let Some(ref g) = req.chat_guid {
        let store = Arc::clone(&state.store);
        let guid = g.clone();
        let chat = store_call(store, move |s| s.get_chat(&guid)).await?;
        if chat.is_none() {
            return Err(not_found("chat not found"));
        }
    }

    let to = req
        .to
        .as_ref()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let mut chat_guid = req
        .chat_guid
        .clone()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());
    if let Some(ref handle) = to {
        let store = Arc::clone(&state.store);
        let handle = handle.clone();
        if let Some(guid) = store_call(store, move |s| s.find_direct_chat(&handle)).await? {
            chat_guid = Some(guid);
        }
    }

    let now = Utc::now().timestamp_millis();
    let item = OutboxItem {
        client_id: req.client_id.clone(),
        chat_guid: chat_guid.clone(),
        to: to.clone(),
        text: req.text.clone(),
        state: OutboxState::Queued,
        message_guid: None,
        error: None,
        created_ms: now,
        updated_ms: now,
    };

    let store = Arc::clone(&state.store);
    let send = state.send.clone();
    let created = store_call(store, move |s| s.outbox_create(item.clone())).await?;

    match created {
        OutboxCreate::Created(out) => {
            send.enqueue(out.client_id.clone());
            Ok((StatusCode::ACCEPTED, Json(out)))
        }
        OutboxCreate::Existing(existing) => {
            let same =
                existing.text == req.text && existing.chat_guid == chat_guid && existing.to == to;
            if same {
                Ok((StatusCode::OK, Json(existing)))
            } else {
                Err(conflict("client_id already used with a different body"))
            }
        }
    }
}

pub async fn get_outbox(
    State(state): State<ApiState>,
    Path(client_id): Path<String>,
) -> Result<Json<OutboxItem>, ApiErrorResponse> {
    let store = Arc::clone(&state.store);
    let item = store_call(store, move |s| s.outbox_get(&client_id)).await?;
    match item {
        Some(i) => Ok(Json(i)),
        None => Err(not_found("outbox item not found")),
    }
}

pub async fn reserved_not_implemented() -> ApiErrorResponse {
    not_implemented()
}

pub async fn mark_read_not_implemented() -> ApiErrorResponse {
    not_implemented()
}

pub async fn get_openapi() -> impl IntoResponse {
    static SPEC: &str = include_str!("../../../../docs/openapi.json");
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "application/json; charset=utf-8",
        )],
        SPEC,
    )
}

pub async fn fallback() -> ApiErrorResponse {
    not_found("not found")
}
