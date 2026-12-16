//! Route handlers.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::Body,
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Extension, Path, Query, Request, State,
    },
    http::{header, HeaderValue, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use tm_proto::{
    capabilities, Capabilities, ChatsPage, ContactMark, DevicesResponse, EventData, Info,
    MarksPage, MessagesPage, OutboxItem, OutboxState, PairRequest, PutMarkRequest, SearchPage,
    SendRequest, SyncQuery, SyncResponse, PROTOCOL_VERSION,
};
use tokio_util::io::ReaderStream;

use crate::auth::{device_has_any_scope, device_has_scope};
use crate::chatdb::ChatDb;
use crate::store::{OutboxCreate, Store, INGEST_WATERMARK_META};
use tm_proto::capabilities::scope;

use super::error::ApiErrorResponse;
use super::middleware::current_device;
use super::state::ApiState;
use super::util::{
    self, auth_call, bad_request, client_key, conflict, forbidden, not_found, not_implemented,
    store_call, unauthorized, unavailable,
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

struct ServerIdentity {
    name: String,
    server_id: String,
    pairing_open: bool,
}

async fn server_identity(state: &ApiState) -> Result<ServerIdentity, ApiErrorResponse> {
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
    Ok(ServerIdentity {
        name,
        server_id,
        pairing_open,
    })
}

/// Missing or invalid bearer tokens are unauthenticated, not 401.
/// `/v1/info` uses this so a stale token still returns the public document.
async fn presented_token_ok_headers(
    state: &ApiState,
    headers: &axum::http::HeaderMap,
) -> Result<bool, ApiErrorResponse> {
    let Some(token) = util::bearer_token(headers) else {
        return Ok(false);
    };
    let auth = state.auth.clone();
    tokio::task::spawn_blocking(move || auth.authenticate(&token).is_some())
        .await
        .map_err(ApiErrorResponse::spawn_join)
}

async fn build_info(state: &ApiState, authed: bool) -> Result<Info, ApiErrorResponse> {
    let id = server_identity(state).await?;
    let ready = cache_ready(state).await?;
    let mut info = Info {
        name: id.name,
        server_id: id.server_id,
        version: state.version.to_string(),
        protocol: PROTOCOL_VERSION,
        pairing_open: id.pairing_open,
        ready,
        capabilities: vec![],
        epoch: None,
        head: None,
        ingest: None,
        send: None,
    };
    if authed {
        let store = Arc::clone(&state.store);
        let epoch = store_call(store.clone(), |s| Ok(s.epoch())).await?;
        let head = store_call(store, |s| s.head_seq()).await?;
        info.capabilities = vec![
            capabilities::SEND_TEXT.into(),
            capabilities::SYNC_LONGPOLL.into(),
            capabilities::PAIRING.into(),
            capabilities::ATTACHMENTS.into(),
            capabilities::SEARCH.into(),
        ];
        info.epoch = Some(epoch);
        info.head = Some(head);
        if let Some(health) = state.health.clone() {
            let snap = health.lock().unwrap_or_else(|p| p.into_inner()).clone();
            let now = crate::events::now_ms();
            info.ingest = Some(tm_proto::InfoIngest {
                ok: snap.ok,
                live: crate::checks::ingest_is_live(&snap, now),
                last_sync_ms: snap.last_sync_ms,
                schema_profile: snap.schema_profile.clone(),
            });
        }
        if let Some(auto) = state.automation.clone() {
            let snap = auto.lock().unwrap_or_else(|p| p.into_inner()).clone();
            info.send = Some(tm_proto::InfoSend {
                automation_ok: snap.ok,
            });
        }
    }
    Ok(info)
}

pub async fn get_info(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Info>, ApiErrorResponse> {
    let authed = presented_token_ok_headers(&state, &headers).await?;
    Ok(Json(build_info(&state, authed).await?))
}

/// `GET /v1/capabilities`. Public without a valid token; a valid token adds
/// full-trust scopes, limits, and the CLI hint. See [`Capabilities`].
pub async fn get_capabilities(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    authed_device: Option<Extension<tm_proto::Device>>,
) -> Result<Json<Capabilities>, ApiErrorResponse> {
    let device = if let Some(Extension(d)) = authed_device {
        Some(d)
    } else {
        presented_device_from_headers(&state, &headers).await?
    };
    let id = server_identity(&state).await?;
    // Existing devices with no stored scopes are full trust. A token that
    // carries scopes (including agent pairing) keeps that list.
    let scopes = device.map(|d| {
        d.scopes.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            capabilities::FULL_TRUST_SCOPES
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        })
    });
    Ok(Json(Capabilities::from_auth(
        id.name,
        id.server_id,
        id.pairing_open,
        scopes,
    )))
}

async fn presented_device_from_headers(
    state: &ApiState,
    headers: &axum::http::HeaderMap,
) -> Result<Option<tm_proto::Device>, ApiErrorResponse> {
    let Some(token) = util::bearer_token(headers) else {
        return Ok(None);
    };
    let auth = state.auth.clone();
    tokio::task::spawn_blocking(move || auth.authenticate(&token))
        .await
        .map_err(ApiErrorResponse::spawn_join)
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
    let full_trust = body.full_trust;
    tokio::task::spawn_blocking(move || auth.redeem(&client_key, &code, &device_name, full_trust))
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
    #[serde(default)]
    pub before_guid: Option<String>,
}

async fn cache_ready(state: &ApiState) -> Result<bool, ApiErrorResponse> {
    let Some(health) = state.health.clone() else {
        // No ingestor is attached (tests, or a cache used on its own).
        return Ok(true);
    };
    let store = Arc::clone(&state.store);
    let watermark = store_call(store, |s| s.meta_get(INGEST_WATERMARK_META)).await?;
    if watermark.is_some() {
        return Ok(true);
    }
    let snap = health.lock().unwrap_or_else(|p| p.into_inner()).clone();
    Ok(snap.ok && snap.last_sync_ms.is_some())
}

async fn ensure_ready(state: &ApiState) -> Result<(), ApiErrorResponse> {
    if cache_ready(state).await? {
        Ok(())
    } else {
        Err(unavailable("initial sync has not finished"))
    }
}

pub async fn get_chats(
    State(state): State<ApiState>,
    q: Result<Query<ChatsQuery>, QueryRejection>,
) -> Result<Json<ChatsPage>, ApiErrorResponse> {
    let Query(q) = q.map_err(|_| bad_request("invalid query"))?;
    ensure_ready(&state).await?;
    let limit = chats_limit(q.limit);
    let store = Arc::clone(&state.store);
    let epoch = store_call(store.clone(), |s| Ok(s.epoch())).await?;
    let head = store_call(store.clone(), |s| s.head_seq()).await?;
    let before_guid = q.before_guid.filter(|g| !g.is_empty());
    let before = match (q.before, before_guid) {
        (Some(ms), Some(guid)) => Some((ms, guid)),
        (Some(ms), None) => Some((ms, String::new())),
        (None, Some(_)) => return Err(bad_request("before_guid requires before")),
        (None, None) => None,
    };
    let (chats, next) = store_call(store, move |s| s.list_chats(before, limit)).await?;
    let (next_before, next_before_guid) = match next {
        Some((ms, guid)) => (Some(ms), Some(guid)),
        None => (None, None),
    };
    Ok(Json(ChatsPage {
        epoch,
        cursor: head,
        chats,
        next_before,
        next_before_guid,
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
    q: Result<Query<MessagesQuery>, QueryRejection>,
) -> Result<Json<MessagesPage>, ApiErrorResponse> {
    let Query(q) = q.map_err(|_| bad_request("invalid query"))?;
    ensure_ready(&state).await?;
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
    let (mut messages, next_before) = store_call(store, move |s| {
        s.list_messages(&chat_guid, before.as_deref(), limit)
    })
    .await?;
    // Attachment.guid in chat.db can change (e.g. to `at_0_{message_guid}`) while
    // tmd.db still holds a stale UUID. Refresh from live chat.db so downloads work.
    refresh_message_attachments(&state.chat_db_path, &mut messages);
    Ok(Json(MessagesPage {
        chat_guid: guid,
        messages,
        next_before,
    }))
}

/// Replace attachment metadata from live Messages `chat.db` when readable.
fn refresh_message_attachments(chat_db_path: &std::path::Path, messages: &mut [tm_proto::Message]) {
    let Ok(db) = ChatDb::open(chat_db_path) else {
        return;
    };
    for msg in messages.iter_mut() {
        let Ok(Some(raw)) = db.message_by_guid(&msg.guid) else {
            continue;
        };
        let Ok(atts) = db.attachments_for_message(raw.rowid) else {
            continue;
        };
        msg.attachments = crate::chatdb::map_attachments(&atts);
    }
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

async fn token_still_valid(state: &ApiState, token: &str) -> Result<bool, ApiErrorResponse> {
    let auth = state.auth.clone();
    let token = token.to_string();
    auth_call(auth, move |auth| Ok(auth.authenticate(&token).is_some())).await
}

pub async fn get_sync(
    State(state): State<ApiState>,
    query: Result<Query<SyncQuery>, QueryRejection>,
    req: Request,
) -> Result<Json<SyncResponse>, ApiErrorResponse> {
    let Query(query) = query.map_err(|_| bad_request("invalid query"))?;
    ensure_ready(&state).await?;
    let token = util::bearer_token(req.headers()).ok_or_else(unauthorized)?;
    let cursor = query.cursor;
    let limit = query.effective_limit() as usize;
    let wait_secs = query.effective_wait_secs();

    let store = Arc::clone(&state.store);
    // Subscribe first so an append between the snapshot and the wait cannot
    // be missed (watch only wakes receivers that already exist).
    let mut rx = store_call(Arc::clone(&store), |s| Ok(s.subscribe())).await?;
    let bounds = store_call(Arc::clone(&store), |s| s.sync_bounds()).await?;

    if sync_needs_reset(
        &bounds.epoch,
        query.epoch.as_deref(),
        cursor,
        bounds.head,
        bounds.oldest,
    ) {
        return Ok(Json(SyncResponse {
            epoch: bounds.epoch,
            events: vec![],
            next_cursor: bounds.head,
            has_more: false,
            reset: true,
        }));
    }

    let (events, next_cursor, has_more) = load_sync_page(&store, cursor, limit).await?;
    if !events.is_empty() || wait_secs == 0 {
        return Ok(Json(SyncResponse {
            epoch: bounds.epoch,
            events,
            next_cursor,
            has_more,
            reset: false,
        }));
    }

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

        if !token_still_valid(&state, &token).await? {
            return Err(unauthorized());
        }

        let bounds = store_call(Arc::clone(&store), |s| s.sync_bounds()).await?;
        if sync_needs_reset(
            &bounds.epoch,
            query.epoch.as_deref(),
            cursor,
            bounds.head,
            bounds.oldest,
        ) {
            return Ok(Json(SyncResponse {
                epoch: bounds.epoch,
                events: vec![],
                next_cursor: bounds.head,
                has_more: false,
                reset: true,
            }));
        }

        let (events, next_cursor, has_more) = load_sync_page(&store, cursor, limit).await?;
        if !events.is_empty() {
            return Ok(Json(SyncResponse {
                epoch: bounds.epoch,
                events,
                next_cursor,
                has_more,
                reset: false,
            }));
        }
    }

    Ok(Json(SyncResponse {
        epoch: bounds.epoch,
        events: vec![],
        next_cursor: cursor,
        has_more: false,
        reset: false,
    }))
}

fn requested_target(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Idempotency compares the body the client sent. A `to` retry must still match
/// after the server resolved (or later created) a `chat_guid`.
fn same_requested_send(
    existing: &OutboxItem,
    requested_chat: &Option<String>,
    requested_to: &Option<String>,
    text: &str,
    send_at_ms: Option<i64>,
) -> bool {
    if existing.text != text || existing.send_at_ms != send_at_ms {
        return false;
    }
    match (requested_chat, requested_to) {
        (Some(guid), None) => {
            existing.to.is_none() && existing.chat_guid.as_deref() == Some(guid.as_str())
        }
        (None, Some(to)) => existing.to.as_deref() == Some(to.as_str()),
        _ => false,
    }
}

pub async fn post_messages(
    Extension(device): Extension<tm_proto::Device>,
    State(state): State<ApiState>,
    body: Result<Json<SendRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiErrorResponse> {
    let Json(req) = body.map_err(|_| bad_request("invalid json body"))?;
    req.validate().map_err(ApiErrorResponse)?;
    let device = &device;
    if req.require_approval {
        if !device_has_any_scope(device, &[scope::SEND_PENDING, scope::SEND]) {
            return Err(forbidden("token lacks send_pending scope"));
        }
    } else if !device_has_scope(device, scope::SEND) {
        return Err(forbidden("token lacks send scope"));
    }

    let requested_chat = requested_target(&req.chat_guid);
    let requested_to = requested_target(&req.to);

    if let Some(ref guid) = requested_chat {
        let store = Arc::clone(&state.store);
        let guid = guid.clone();
        let chat = store_call(store, move |s| s.get_chat(&guid)).await?;
        if chat.is_none() {
            return Err(not_found("chat not found"));
        }
    }

    let mut stored_chat = requested_chat.clone();
    if stored_chat.is_none() {
        if let Some(ref handle) = requested_to {
            let store = Arc::clone(&state.store);
            let handle = handle.clone();
            if let Some(guid) = store_call(store, move |s| s.find_direct_chat(&handle)).await? {
                stored_chat = Some(guid);
            }
        }
    }

    let attachment_path = if let Some(ref aid) = req.attachment_id {
        let aid = aid.trim();
        if aid.is_empty() || aid.contains('/') || aid.contains("..") {
            return Err(bad_request("invalid attachment_id"));
        }
        let path = materialize_staged_attachment(aid)
            .await
            .map_err(|_| not_found("staged attachment not found; upload first"))?;
        Some(path.to_string_lossy().into_owned())
    } else {
        None
    };

    let now = Utc::now().timestamp_millis();
    let text = if req.text.trim().is_empty() && attachment_path.is_some() {
        String::new()
    } else {
        req.text.clone()
    };
    let initial_state = if req.require_approval {
        OutboxState::AgentPending
    } else {
        OutboxState::Queued
    };
    let item = OutboxItem {
        client_id: req.client_id.clone(),
        chat_guid: stored_chat,
        to: requested_to.clone(),
        text,
        state: initial_state,
        message_guid: None,
        error: None,
        attachment_path,
        created_ms: now,
        updated_ms: now,
        send_at_ms: req.send_at_ms,
    };

    let store = Arc::clone(&state.store);
    let send = state.send.clone();
    let created = store_call(store, move |s| s.outbox_create(item.clone())).await?;

    match created {
        OutboxCreate::Created(out) => {
            if out.state == OutboxState::Queued {
                send.enqueue(out.client_id.clone());
            }
            Ok((StatusCode::ACCEPTED, Json(out)))
        }
        OutboxCreate::Existing(existing) => {
            if same_requested_send(
                &existing,
                &requested_chat,
                &requested_to,
                &req.text,
                req.send_at_ms,
            ) {
                Ok((StatusCode::OK, Json(existing)))
            } else {
                Err(conflict("client_id already used with a different body"))
            }
        }
    }
}

/// List outbox items waiting for human approval.
pub async fn list_agent_pending(
    State(state): State<ApiState>,
) -> Result<Json<serde_json::Value>, ApiErrorResponse> {
    let store = Arc::clone(&state.store);
    let pending = store_call(store, |s| s.outbox_agent_pending()).await?;
    Ok(Json(serde_json::json!({ "pending": pending })))
}

pub async fn approve_agent_pending(
    State(state): State<ApiState>,
    Path(client_id): Path<String>,
) -> Result<Json<OutboxItem>, ApiErrorResponse> {
    let store = Arc::clone(&state.store);
    let cid = client_id.clone();
    let item = store_call(store.clone(), move |s| s.outbox_get(&cid)).await?;
    let Some(item) = item else {
        return Err(not_found("outbox item not found"));
    };
    if item.state != OutboxState::AgentPending {
        return Err(conflict("outbox item is not agent_pending"));
    }
    let store = Arc::clone(&state.store);
    let cid = client_id.clone();
    store_call(store, move |s| {
        s.outbox_set_state(&cid, OutboxState::Queued, None, None)
    })
    .await?;
    state.send.enqueue(client_id.clone());
    let store = Arc::clone(&state.store);
    let item = store_call(store, move |s| s.outbox_get(&client_id)).await?;
    Ok(Json(item.expect("just updated")))
}

pub async fn reject_agent_pending(
    State(state): State<ApiState>,
    Path(client_id): Path<String>,
) -> Result<Json<OutboxItem>, ApiErrorResponse> {
    let store = Arc::clone(&state.store);
    let cid = client_id.clone();
    let item = store_call(store.clone(), move |s| s.outbox_get(&cid)).await?;
    let Some(item) = item else {
        return Err(not_found("outbox item not found"));
    };
    if item.state != OutboxState::AgentPending {
        return Err(conflict("outbox item is not agent_pending"));
    }
    let store = Arc::clone(&state.store);
    let cid = client_id.clone();
    store_call(store, move |s| {
        s.outbox_set_state(&cid, OutboxState::Failed, None, Some("rejected by human"))
    })
    .await?;
    let store = Arc::clone(&state.store);
    let item = store_call(store, move |s| s.outbox_get(&client_id)).await?;
    Ok(Json(item.expect("just updated")))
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

pub async fn mark_read_not_implemented() -> ApiErrorResponse {
    not_implemented()
}

#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// `GET /v1/search?q=&limit=` — fuzzy/substring message search across chats.
pub async fn get_search(
    State(state): State<ApiState>,
    q: Result<Query<SearchQuery>, QueryRejection>,
) -> Result<Json<SearchPage>, ApiErrorResponse> {
    let Query(q) = q.map_err(|_| bad_request("invalid query"))?;
    ensure_ready(&state).await?;
    let query = q.q.unwrap_or_default();
    let limit = super::search::clamp_limit(q.limit);
    let store = Arc::clone(&state.store);
    let q_for_search = query.clone();
    let hits = store_call(store, move |s| {
        super::search::search_store(s.as_ref(), &q_for_search, limit)
    })
    .await?;
    Ok(Json(SearchPage { query, hits }))
}

/// `GET /v1/marks` — every spam/blocked contact. Scope: any authenticated device.
pub async fn get_marks(State(state): State<ApiState>) -> Result<Json<MarksPage>, ApiErrorResponse> {
    let store = Arc::clone(&state.store);
    let marks = store_call(store, |s| s.list_marks()).await?;
    Ok(Json(MarksPage { marks }))
}

/// `PUT /v1/marks` — set or clear a contact mark. Scope: `marks` (full trust).
pub async fn put_mark(
    Extension(device): Extension<tm_proto::Device>,
    State(state): State<ApiState>,
    body: Result<Json<PutMarkRequest>, JsonRejection>,
) -> Result<Json<ContactMark>, ApiErrorResponse> {
    let Json(req) = body.map_err(|_| bad_request("invalid json body"))?;
    if !device_has_scope(&device, scope::MARKS) {
        return Err(forbidden("token lacks marks scope"));
    }
    if req.handle.contains('\0') {
        return Err(bad_request("NUL bytes are not allowed"));
    }
    let Some(handle) = crate::contacts::normalize_handle(req.handle.trim()) else {
        return Err(bad_request("handle must be an email or phone number"));
    };
    let updated_ms = Utc::now().timestamp_millis();
    let status = req.status;
    let store = Arc::clone(&state.store);
    let handle_for_log = handle.clone();
    store_call(store, move |s| {
        s.append(vec![EventData::ContactMark {
            handle: handle_for_log,
            status,
            updated_ms,
        }])
        .map(|_| ())
    })
    .await?;
    Ok(Json(ContactMark {
        handle,
        status,
        updated_ms,
    }))
}

/// Response for `POST /v1/attachments` (staging upload).
#[derive(Debug, serde::Serialize)]
pub struct UploadAttachmentResponse {
    pub id: String,
    pub name: String,
    pub size: u64,
}

/// `POST /v1/attachments` — stage a file for later `SendRequest.attachment_id`.
pub async fn post_attachment(
    State(_state): State<ApiState>,
    req: Request,
) -> Result<Json<UploadAttachmentResponse>, ApiErrorResponse> {
    use tm_proto::MAX_ATTACHMENT_BYTES;

    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), MAX_ATTACHMENT_BYTES + 1)
        .await
        .map_err(|_| bad_request("failed to read body"))?;
    if body.len() > MAX_ATTACHMENT_BYTES {
        return Err(bad_request("attachment too large (max 25 MiB)"));
    }
    if body.is_empty() {
        return Err(bad_request("empty body"));
    }
    let name = headers
        .get("x-filename")
        .and_then(|v| v.to_str().ok())
        .map(sanitize_filename)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "upload.bin".into());
    let id = uuid::Uuid::new_v4().to_string();
    let dir = crate::config::default_data_dir()
        .join("attachments")
        .join("staging");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|_| unavailable("cannot create staging dir"))?;
    // Keep a UUID blob for lookup, plus a named copy so AppleScript/Messages
    // sees a real extension (extensionless staging files often "send" as nothing).
    let path = dir.join(&id);
    tokio::fs::write(&path, &body)
        .await
        .map_err(|_| unavailable("cannot write staged attachment"))?;
    let meta_path = dir.join(format!("{id}.name"));
    let _ = tokio::fs::write(&meta_path, name.as_bytes()).await;
    let named = dir.join(format!("{id}_{name}"));
    let _ = tokio::fs::write(&named, &body).await;
    Ok(Json(UploadAttachmentResponse {
        id,
        name,
        size: body.len() as u64,
    }))
}

/// Prefer `staging/{id}_{original_name}` so Messages gets a file with an extension.
async fn materialize_staged_attachment(aid: &str) -> Result<std::path::PathBuf, ()> {
    let dir = crate::config::default_data_dir()
        .join("attachments")
        .join("staging");
    let blob = dir.join(aid);
    if !blob.is_file() {
        return Err(());
    }
    let raw_name = tokio::fs::read_to_string(dir.join(format!("{aid}.name")))
        .await
        .unwrap_or_else(|_| "upload.bin".into());
    let mut name = sanitize_filename(raw_name.trim());
    if name.is_empty() {
        name = "upload.bin".into();
    }
    if std::path::Path::new(&name).extension().is_none() {
        name = format!("{name}.bin");
    }
    let named = dir.join(format!("{aid}_{name}"));
    if named.is_file() {
        return Ok(named);
    }
    match tokio::fs::copy(&blob, &named).await {
        Ok(_) => Ok(named),
        // Fall back to the UUID blob rather than failing the send entirely.
        Err(_) => Ok(blob),
    }
}

#[derive(Debug, Deserialize)]
pub struct AttachmentQuery {
    /// Message guid — used when `{id}` is a stale UUID; tries `at_0_{message}`…
    #[serde(default)]
    pub message: Option<String>,
}

/// `GET /v1/attachments/{id}` — stream a Messages attachment file (path-jailed).
pub async fn get_attachment(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    q: Result<Query<AttachmentQuery>, QueryRejection>,
) -> Result<impl IntoResponse, ApiErrorResponse> {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(bad_request("invalid attachment id"));
    }
    let Query(q) = q.unwrap_or(Query(AttachmentQuery { message: None }));
    let message_guid = q
        .message
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let chat_db_path = state.chat_db_path.clone();
    let jail = state.attachments_root.clone();
    let row = tokio::task::spawn_blocking(move || -> Result<_, ApiErrorResponse> {
        let db = ChatDb::open(&chat_db_path)
            .map_err(|_| unavailable("Messages database not readable (grant Full Disk Access)"))?;
        if let Some(row) = db
            .attachment_by_guid(&id)
            .map_err(|_| unavailable("failed to query attachment"))?
        {
            return Ok(row);
        }
        // Stale UUID ids: resolve via the message's current attachment rows
        // (`at_0_{message_guid}` is common on modern macOS).
        if let Some(msg_guid) = message_guid {
            if let Some(row) = resolve_attachment_for_message(&db, &msg_guid, &id)? {
                return Ok(row);
            }
        }
        Err(not_found("attachment not found"))
    })
    .await
    .map_err(ApiErrorResponse::spawn_join)??;

    let Some(path_str) = row.filename.filter(|s| !s.is_empty()) else {
        return Err(not_found("attachment file path missing"));
    };
    // chat.db stores paths like `~/Library/Messages/Attachments/...` — expand
    // before the jail check / open, or every download 404s.
    let path = expand_user_path(&path_str);
    if !path_is_under_jail(&path, &jail) {
        return Err(not_found("attachment path outside allowed root"));
    }
    if !path.is_file() {
        return Err(not_found("attachment file not found on disk"));
    }

    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| not_found("attachment file not readable"))?;
    let stream = ReaderStream::new(file);
    let body = Body::from_stream(stream);

    let mime = row
        .mime_type
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());
    let name = row
        .transfer_name
        .filter(|s| !s.is_empty())
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "attachment".into());
    let disp = format!("attachment; filename=\"{}\"", sanitize_filename(&name));

    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&mime)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&disp)
            .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"attachment\"")),
    );
    Ok((StatusCode::OK, headers, body))
}

fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| {
            if matches!(c, '"' | '/' | '\\' | '\0') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

fn resolve_attachment_for_message(
    db: &ChatDb,
    message_guid: &str,
    preferred_id: &str,
) -> Result<Option<crate::chatdb::reader::RawAttachmentRow>, ApiErrorResponse> {
    let Some(raw) = db
        .message_by_guid(message_guid)
        .map_err(|_| unavailable("failed to query message for attachment"))?
    else {
        return Ok(None);
    };
    let atts = db
        .attachments_for_message(raw.rowid)
        .map_err(|_| unavailable("failed to query message attachments"))?;
    if let Some(row) = atts.iter().find(|a| a.guid == preferred_id) {
        return Ok(Some(row.clone()));
    }
    // Prefer the first image-like row, else the first attachment.
    let row = atts
        .iter()
        .find(|a| {
            a.mime_type
                .as_deref()
                .is_some_and(|m| m.starts_with("image/"))
                || a.transfer_name.as_deref().is_some_and(|n| {
                    let n = n.to_ascii_lowercase();
                    n.ends_with(".png")
                        || n.ends_with(".jpg")
                        || n.ends_with(".jpeg")
                        || n.ends_with(".heic")
                        || n.ends_with(".gif")
                        || n.ends_with(".webp")
                })
        })
        .or_else(|| atts.first())
        .cloned();
    Ok(row)
}

/// Expand a leading `~/` using the process home directory (Apple Messages paths).
pub(crate) fn expand_user_path(path: &str) -> PathBuf {
    if path == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(path));
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(path)
}

fn path_is_under_jail(path: &FsPath, jail: &FsPath) -> bool {
    let Ok(canon) = path.canonicalize() else {
        // File may not exist yet for canonicalize of parent — try parent jail check on absolute path.
        return path.starts_with(jail);
    };
    let Ok(root) = jail.canonicalize() else {
        return canon.starts_with(jail);
    };
    canon.starts_with(&root)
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

#[cfg(test)]
mod attachment_path_tests {
    use super::*;

    #[test]
    fn expands_tilde_home_prefix() {
        let home = dirs::home_dir().expect("home");
        let got = expand_user_path("~/Library/Messages/Attachments/a/b/c.jpg");
        assert_eq!(got, home.join("Library/Messages/Attachments/a/b/c.jpg"));
        assert_eq!(expand_user_path("~"), home);
        assert_eq!(
            expand_user_path("/tmp/absolute.jpg"),
            PathBuf::from("/tmp/absolute.jpg")
        );
    }

    #[test]
    fn jail_accepts_expanded_attachments_path() {
        let home = dirs::home_dir().expect("home");
        let jail = home.join("Library/Messages/Attachments");
        let path = expand_user_path("~/Library/Messages/Attachments/ff/15/x.heic");
        // Without a real file, canonicalize fails — starts_with still holds after expand.
        assert!(path.starts_with(&jail));
        assert!(!PathBuf::from("~/Library/Messages/Attachments/x").starts_with(&jail));
    }
}
