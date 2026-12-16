//! In-process axum mock of `GET/POST /v1/*` for client integration tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::{header::RETRY_AFTER, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tm_proto::events::{Event, EventData, OutboxItem, OutboxState};
use tm_proto::model::{ChatKind, MessageKind, Participant};
use tm_proto::{
    ApiError, ChatsPage, ErrorCode, Info, MarksPage, MessagesPage, SendRequest, SyncQuery,
    SyncResponse, PROTOCOL_VERSION,
};
use tm_proto::{Chat, Message};

#[derive(Clone)]
pub struct MockState {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    epoch: String,
    cursor: i64,
    events: Vec<Event>,
    chats: Vec<Chat>,
    messages: HashMap<String, Vec<Message>>,
    outbox: HashMap<String, OutboxItem>,
    send_attempts: HashMap<String, u32>,
    fail_next_sends: u32,
    /// New sends are stored and returned as terminal `failed` (HTTP 200).
    terminal_fail: bool,
    /// New sends are stored as `sent` so the client may mark them sent.
    accept_as_sent: bool,
    sync_unavailable_left: u32,
    info_ready: bool,
    chat_queries: Vec<(Option<i64>, Option<String>)>,
    unauthorized: bool,
    protocol: u32,
    long_poll_pending: bool,
    force_reset: bool,
}

#[allow(dead_code)]
impl MockState {
    pub fn new() -> Self {
        let chat = Chat {
            guid: "any;-;+15551234567".into(),
            kind: ChatKind::Direct,
            name: "Alex".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+15551234567".into(),
                name: Some("Alex".into()),
            }],
            last_message: None,
            last_activity_ms: 1000,
            unread_count: 0,
            archived: false,
        };
        Self {
            inner: Arc::new(Mutex::new(Inner {
                epoch: "epoch-1".into(),
                cursor: 0,
                events: Vec::new(),
                chats: vec![chat],
                messages: HashMap::new(),
                outbox: HashMap::new(),
                send_attempts: HashMap::new(),
                fail_next_sends: 0,
                terminal_fail: false,
                accept_as_sent: false,
                sync_unavailable_left: 0,
                info_ready: true,
                chat_queries: Vec::new(),
                unauthorized: false,
                protocol: PROTOCOL_VERSION,
                long_poll_pending: false,
                force_reset: false,
            })),
        }
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/v1/info", get(info))
            .route("/v1/chats", get(chats))
            .route("/v1/chats/{guid}/messages", get(messages))
            .route("/v1/sync", get(sync))
            .route("/v1/marks", get(marks))
            .route("/v1/messages", post(send_message))
            .route("/v1/outbox/{client_id}", get(outbox_get))
            .with_state(self)
    }

    pub fn push_event(&self, event: Event) {
        let mut g = self.inner.lock().unwrap();
        g.cursor += 1;
        let mut e = event;
        e.seq = g.cursor;
        g.events.push(e);
    }

    pub fn set_unauthorized(&self, v: bool) {
        self.inner.lock().unwrap().unauthorized = v;
    }

    pub fn set_protocol(&self, v: u32) {
        self.inner.lock().unwrap().protocol = v;
    }

    pub fn set_fail_next_sends(&self, n: u32) {
        self.inner.lock().unwrap().fail_next_sends = n;
    }

    pub fn set_terminal_fail(&self, v: bool) {
        self.inner.lock().unwrap().terminal_fail = v;
    }

    pub fn set_accept_as_sent(&self, v: bool) {
        self.inner.lock().unwrap().accept_as_sent = v;
    }

    pub fn set_sync_unavailable(&self, n: u32) {
        self.inner.lock().unwrap().sync_unavailable_left = n;
    }

    pub fn set_info_ready(&self, ready: bool) {
        self.inner.lock().unwrap().info_ready = ready;
    }

    pub fn chat_queries(&self) -> Vec<(Option<i64>, Option<String>)> {
        self.inner.lock().unwrap().chat_queries.clone()
    }

    pub fn set_chats(&self, chats: Vec<Chat>) {
        self.inner.lock().unwrap().chats = chats;
    }

    pub fn send_attempts(&self, client_id: &str) -> u32 {
        self.inner
            .lock()
            .unwrap()
            .send_attempts
            .get(client_id)
            .copied()
            .unwrap_or(0)
    }

    pub fn bump_epoch(&self, new_epoch: &str) {
        let mut g = self.inner.lock().unwrap();
        g.epoch = new_epoch.into();
        g.force_reset = true;
    }

    pub fn arm_long_poll(&self) {
        self.inner.lock().unwrap().long_poll_pending = true;
    }

    pub fn first_chat(&self) -> Chat {
        self.inner.lock().unwrap().chats[0].clone()
    }

    pub fn add_messages(&self, chat_guid: &str, messages: Vec<Message>) {
        self.inner
            .lock()
            .unwrap()
            .messages
            .insert(chat_guid.into(), messages);
    }

    pub fn release_long_poll_with_chat(&self) {
        let mut g = self.inner.lock().unwrap();
        g.long_poll_pending = false;
        let chat = Chat {
            guid: "any;-;+19998887777".into(),
            kind: ChatKind::Direct,
            name: "Bob".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+19998887777".into(),
                name: None,
            }],
            last_message: None,
            last_activity_ms: 2000,
            unread_count: 0,
            archived: false,
        };
        g.chats.push(chat.clone());
        g.cursor += 1;
        let seq = g.cursor;
        g.events.push(Event {
            seq,
            ts_ms: 1,
            data: EventData::ChatUpsert { chat },
        });
    }
}

async fn info(State(st): State<MockState>) -> Json<serde_json::Value> {
    let g = st.inner.lock().unwrap();
    let mut value = serde_json::to_value(Info {
        name: "mock".into(),
        server_id: "srv".into(),
        version: "0.1.0".into(),
        protocol: g.protocol,
        pairing_open: true,
        capabilities: vec!["sync.longpoll".into()],
        epoch: Some(g.epoch.clone()),
        head: Some(g.cursor),
        ready: true,
        ingest: None,
        send: None,
    })
    .unwrap_or_else(|_| serde_json::json!({}));
    if let Some(map) = value.as_object_mut() {
        map.insert("ready".into(), serde_json::Value::Bool(g.info_ready));
    }
    Json(value)
}

async fn chats(
    State(st): State<MockState>,
    Query(q): Query<ChatsQuery>,
) -> Result<Json<ChatsPage>, (StatusCode, Json<ApiError>)> {
    check_auth(&st)?;
    let mut g = st.inner.lock().unwrap();
    g.chat_queries.push((q.before, q.before_guid.clone()));
    let limit = q.limit.unwrap_or(100).clamp(1, 200) as usize;
    let mut page: Vec<Chat> = g
        .chats
        .iter()
        .filter(|c| chat_on_page(c, q.before, q.before_guid.as_deref()))
        .cloned()
        .collect();
    page.sort_by(|a, b| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.guid.cmp(&b.guid))
    });
    page.truncate(limit);
    let full = page.len() == limit;
    let next_before = if full {
        page.last().map(|c| c.last_activity_ms)
    } else {
        None
    };
    let next_before_guid = if full {
        page.last().map(|c| c.guid.clone())
    } else {
        None
    };
    Ok(Json(ChatsPage {
        epoch: g.epoch.clone(),
        cursor: g.cursor,
        chats: page,
        next_before,
        next_before_guid,
    }))
}

fn chat_on_page(chat: &Chat, before: Option<i64>, before_guid: Option<&str>) -> bool {
    let Some(ms) = before else {
        return true;
    };
    if chat.last_activity_ms < ms {
        return true;
    }
    if chat.last_activity_ms > ms {
        return false;
    }
    match before_guid {
        Some(guid) => chat.guid.as_str() > guid,
        None => false,
    }
}

#[derive(serde::Deserialize)]
struct ChatsQuery {
    limit: Option<u32>,
    before: Option<i64>,
    before_guid: Option<String>,
}

async fn messages(
    State(st): State<MockState>,
    Path(guid): Path<String>,
    Query(q): Query<MessagesQuery>,
) -> Result<Json<MessagesPage>, (StatusCode, Json<ApiError>)> {
    check_auth(&st)?;
    let g = st.inner.lock().unwrap();
    let limit = q.limit.unwrap_or(50).clamp(1, 200) as usize;
    let mut msgs = g.messages.get(&guid).cloned().unwrap_or_default();
    if let Some(ref before) = q.before {
        if let Some((ms, id)) = parse_before_token(before) {
            msgs.retain(|m| m.sent_ms < ms || (m.sent_ms == ms && m.guid < id));
        }
    }
    msgs.sort_by(|a, b| b.sent_ms.cmp(&a.sent_ms).then(b.guid.cmp(&a.guid)));
    msgs.truncate(limit);
    let mut out = msgs;
    out.reverse();
    let next_before = out.first().map(|m| format!("{}:{}", m.sent_ms, m.guid));
    let out_len = out.len();
    Ok(Json(MessagesPage {
        chat_guid: guid,
        messages: out,
        next_before: if out_len == limit { next_before } else { None },
    }))
}

#[derive(serde::Deserialize)]
struct MessagesQuery {
    limit: Option<u32>,
    before: Option<String>,
}

fn parse_before_token(s: &str) -> Option<(i64, String)> {
    let (ms, guid) = s.split_once(':')?;
    Some((ms.parse().ok()?, guid.to_string()))
}

#[allow(clippy::result_large_err)]
async fn marks() -> Json<MarksPage> {
    Json(MarksPage { marks: Vec::new() })
}

async fn sync(
    State(st): State<MockState>,
    Query(q): Query<SyncQuery>,
) -> Result<Json<SyncResponse>, Response> {
    if let Err(err) = check_auth(&st) {
        return Err(err.into_response());
    }
    {
        let mut g = st.inner.lock().unwrap();
        if g.sync_unavailable_left > 0 {
            g.sync_unavailable_left -= 1;
            let api = ApiError::new(ErrorCode::Unavailable, "initial scan");
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                [(RETRY_AFTER, "1")],
                Json(api),
            )
                .into_response());
        }
    }
    let wait = q.wait.unwrap_or(0);
    loop {
        let (resp, should_wait) = {
            let g = st.inner.lock().unwrap();
            if g.force_reset || (q.epoch.is_some() && q.epoch.as_deref() != Some(g.epoch.as_str()))
            {
                let epoch = g.epoch.clone();
                let cursor = g.cursor;
                drop(g);
                st.inner.lock().unwrap().force_reset = false;
                (
                    SyncResponse {
                        epoch,
                        events: vec![],
                        next_cursor: cursor,
                        has_more: false,
                        reset: true,
                    },
                    false,
                )
            } else {
                let pending: Vec<Event> = g
                    .events
                    .iter()
                    .filter(|e| e.seq > q.cursor)
                    .take(q.limit.unwrap_or(500) as usize)
                    .cloned()
                    .collect();
                if pending.is_empty() && g.long_poll_pending && wait > 0 {
                    (
                        SyncResponse {
                            epoch: g.epoch.clone(),
                            events: vec![],
                            next_cursor: q.cursor,
                            has_more: false,
                            reset: false,
                        },
                        true,
                    )
                } else {
                    let next = pending.last().map(|e| e.seq).unwrap_or(q.cursor);
                    (
                        SyncResponse {
                            epoch: g.epoch.clone(),
                            events: pending.clone(),
                            next_cursor: next,
                            has_more: g.events.iter().any(|e| e.seq > next),
                            reset: false,
                        },
                        false,
                    )
                }
            }
        };
        if should_wait {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        }
        return Ok(Json(resp));
    }
}

async fn send_message(
    State(st): State<MockState>,
    Json(body): Json<SendRequest>,
) -> Result<(StatusCode, Json<OutboxItem>), (StatusCode, Json<ApiError>)> {
    check_auth(&st)?;
    body.validate().map_err(|e| {
        (
            StatusCode::from_u16(e.http_status()).unwrap_or(StatusCode::BAD_REQUEST),
            Json(e),
        )
    })?;
    let mut g = st.inner.lock().unwrap();
    *g.send_attempts.entry(body.client_id.clone()).or_insert(0) += 1;
    if g.fail_next_sends > 0 {
        g.fail_next_sends -= 1;
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ApiError::new(ErrorCode::Unavailable, "try again")),
        ));
    }
    if let Some(existing) = g.outbox.get(&body.client_id) {
        if existing.text != body.text || existing.send_at_ms != body.send_at_ms {
            return Err((
                StatusCode::CONFLICT,
                Json(ApiError::new(ErrorCode::Conflict, "different body")),
            ));
        }
        return Ok((StatusCode::OK, Json(existing.clone())));
    }
    let (state, error) = if g.terminal_fail {
        (OutboxState::Failed, Some("send failed".into()))
    } else if g.accept_as_sent {
        (OutboxState::Sent, None)
    } else {
        (OutboxState::Queued, None)
    };
    let item = OutboxItem {
        client_id: body.client_id.clone(),
        chat_guid: body.chat_guid.clone(),
        to: body.to.clone(),
        text: body.text.clone(),
        state,
        message_guid: None,
        error,
        attachment_path: None,
        created_ms: 1,
        updated_ms: 2,
        send_at_ms: body.send_at_ms,
    };
    g.outbox.insert(body.client_id.clone(), item.clone());
    Ok((StatusCode::ACCEPTED, Json(item)))
}

async fn outbox_get(
    State(st): State<MockState>,
    Path(client_id): Path<String>,
) -> Result<Json<OutboxItem>, (StatusCode, Json<ApiError>)> {
    check_auth(&st)?;
    let g = st.inner.lock().unwrap();
    g.outbox.get(&client_id).cloned().map(Json).ok_or((
        StatusCode::NOT_FOUND,
        Json(ApiError::new(ErrorCode::NotFound, "missing")),
    ))
}

fn check_auth(st: &MockState) -> Result<(), (StatusCode, Json<ApiError>)> {
    if st.inner.lock().unwrap().unauthorized {
        Err((
            StatusCode::UNAUTHORIZED,
            Json(ApiError::new(ErrorCode::Unauthorized, "nope")),
        ))
    } else {
        Ok(())
    }
}

#[allow(dead_code)]
pub fn sample_chat(guid: &str, activity: i64) -> Chat {
    Chat {
        guid: guid.into(),
        kind: ChatKind::Direct,
        name: guid.into(),
        group_name: None,
        service: "iMessage".into(),
        participants: vec![Participant {
            handle: "+1".into(),
            name: None,
        }],
        last_message: None,
        last_activity_ms: activity,
        unread_count: 0,
        archived: false,
    }
}

#[allow(dead_code)]
pub fn sample_message(guid: &str, chat: &str, sent_ms: i64, client_id: Option<&str>) -> Message {
    Message {
        guid: guid.into(),
        chat_guid: chat.into(),
        is_from_me: true,
        sender: None,
        kind: MessageKind::Text,
        text: "hi".into(),
        sent_ms,
        delivered_ms: None,
        read_ms: None,
        edited_ms: None,
        retracted: false,
        service: "iMessage".into(),
        state: None,
        client_id: client_id.map(str::to_string),
        reply_to_guid: None,
        attachments: vec![],
        reactions: vec![],
    }
}
