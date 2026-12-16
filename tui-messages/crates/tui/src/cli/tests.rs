//! Pure helpers plus an in-process HTTP mock (no axum / uuid in tm-tui).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tm_proto::{Chat, ChatKind, Message, MessageKind, MessagePreview, OutboxState, Participant};
use unicode_width::UnicodeWidthStr;

use super::chats::{format_chat_row, format_chats_table, preview_width, title_width};
use super::common::{
    error_json, exit_code_name, fit_cols, format_relative, message_text, new_client_id,
    resolve_chat, trim_one_trailing_newline, truncate_cols, uuid_v4_from_bytes, CliError,
    EXIT_AMBIGUOUS, EXIT_ERROR, EXIT_NOT_CONFIGURED, EXIT_NOT_FOUND, EXIT_OK, EXIT_SEND_FAILED,
    EXIT_TIMEOUT,
};
use super::history::{self, merge_newest_pages};
use super::send::{self, format_send_text, SendOpts};
use crate::args::{ChatsArgs, HistoryArgs, SendArgs};

fn participant(handle: &str, name: Option<&str>) -> Participant {
    Participant {
        handle: handle.to_string(),
        name: name.map(str::to_string),
    }
}

fn chat(guid: &str, name: &str, activity: i64, unread: u32) -> Chat {
    Chat {
        guid: guid.to_string(),
        kind: if name == "Family" {
            ChatKind::Group
        } else {
            ChatKind::Direct
        },
        name: name.to_string(),
        group_name: if name == "Family" {
            Some(name.to_string())
        } else {
            None
        },
        service: "iMessage".to_string(),
        participants: vec![participant("+15551230000", Some(name))],
        last_message: Some(MessagePreview {
            guid: format!("p-{guid}"),
            text: format!("preview {name}"),
            is_from_me: false,
            sent_ms: activity,
        }),
        last_activity_ms: activity,
        unread_count: unread,
        archived: false,
    }
}

fn message(guid: &str, chat_guid: &str, sent_ms: i64, from_me: bool, text: &str) -> Message {
    Message {
        guid: guid.to_string(),
        chat_guid: chat_guid.to_string(),
        is_from_me: from_me,
        sender: if from_me {
            None
        } else {
            Some(participant("+15551230000", Some("Alex")))
        },
        kind: MessageKind::Text,
        text: text.to_string(),
        sent_ms,
        delivered_ms: None,
        read_ms: None,
        edited_ms: None,
        retracted: false,
        service: "iMessage".to_string(),
        state: None,
        client_id: None,
        reply_to_guid: None,
        attachments: vec![],
        reactions: vec![],
    }
}

#[test]
fn truncate_and_table_honor_display_width() {
    assert_eq!(truncate_cols("你好世界", 3), "你…");
    assert_eq!(truncate_cols("hello", 10), "hello");
    assert_eq!(truncate_cols("", 4), "");
    assert_eq!(truncate_cols("ab", 0), "");
    let emoji = "👋".repeat(20);
    let cell = truncate_cols(&emoji, preview_width());
    assert!(cell.width() <= preview_width());
    assert!(cell.ends_with('…'));
    let body: String = cell.chars().filter(|ch| *ch != '…').collect();
    assert_eq!(body.width() % 2, 0, "emoji must not be split");

    let wide_name = "你好".repeat(12);
    assert!(wide_name.width() > title_width());
    let row_chat = chat("g1", &wide_name, 1_700_000_000_000, 3);
    let mut wide = row_chat.clone();
    wide.last_message = Some(MessagePreview {
        guid: "p".into(),
        text: emoji.clone(),
        is_from_me: false,
        sent_ms: 1,
    });
    let row = format_chat_row(&wide, 1_700_000_060_000);
    let title = truncate_cols(&wide_name, title_width());
    let preview = truncate_cols(&emoji, preview_width());
    assert!(row.contains(&title));
    assert!(row.contains(&preview));
    assert_eq!(fit_cols(&title, title_width()).width(), title_width());

    let table = format_chats_table(&[row_chat], 1_700_000_060_000);
    assert!(table.lines().next().is_some_and(|h| h.contains("UNREAD")));
    assert!(table.contains("direct") || table.contains("group"));
}

#[test]
fn relative_activity_buckets() {
    let now = 1_700_000_000_000i64;
    assert_eq!(format_relative(now, now), "now");
    assert_eq!(format_relative(now + 5_000, now), "now");
    assert_eq!(format_relative(now - 30_000, now), "now");
    assert_eq!(format_relative(now - 5 * 60_000, now), "5m");
    assert_eq!(format_relative(now - 3 * 3_600_000, now), "3h");
    assert_eq!(format_relative(now - 2 * 86_400_000, now), "2d");
}

#[test]
fn chat_reference_exact_fragment_ambiguous_missing() {
    let chats = vec![
        chat("guid-sam", "Other", 3, 0),
        chat("guid-alex", "Alex", 2, 1),
        chat("guid-alice", "Alice", 1, 0),
        chat("guid-family", "Family", 4, 2),
    ];
    let mut with_handle = chats.clone();
    with_handle[1].participants = vec![participant("alex@example.com", Some("Alex"))];

    assert_eq!(resolve_chat(&chats, "guid-sam").unwrap().name, "Other");
    assert_eq!(resolve_chat(&chats, "ALEX").unwrap().guid, "guid-alex");
    assert_eq!(
        resolve_chat(&with_handle, "example.com").unwrap().guid,
        "guid-alex"
    );
    assert_eq!(resolve_chat(&chats, "fam").unwrap().guid, "guid-family");

    let err = resolve_chat(&chats, "al").unwrap_err();
    assert_eq!(err.exit, EXIT_AMBIGUOUS);
    assert_eq!(err.code, "ambiguous");
    assert!(err.message.contains("Alex"));
    assert!(err.message.contains("Alice"));

    let missing = resolve_chat(&chats, "nobody").unwrap_err();
    assert_eq!(missing.exit, EXIT_NOT_FOUND);
    assert_eq!(missing.code, "not_found");
    assert_eq!(resolve_chat(&chats, "  ").unwrap_err().exit, EXIT_NOT_FOUND);
}

#[test]
fn stdin_text_trims_one_newline() {
    assert_eq!(trim_one_trailing_newline("hello\n"), "hello");
    assert_eq!(trim_one_trailing_newline("hello\r\n"), "hello");
    assert_eq!(trim_one_trailing_newline("hello\n\n"), "hello\n");
    assert_eq!(trim_one_trailing_newline("hello"), "hello");
    assert_eq!(trim_one_trailing_newline("\n"), "");
    assert_eq!(message_text(Some("hi\n"), true, "ignored\n").unwrap(), "hi");
    assert_eq!(
        message_text(None, false, "from stdin\r\n").unwrap(),
        "from stdin"
    );
    let err = message_text(None, true, "").unwrap_err();
    assert_eq!(err.exit, EXIT_ERROR);
    assert!(err.message.contains("stdin"));
}

#[test]
fn exit_codes_and_error_json_shape() {
    assert_eq!(exit_code_name(EXIT_OK), "ok");
    assert_eq!(exit_code_name(EXIT_ERROR), "error");
    assert_eq!(exit_code_name(EXIT_NOT_CONFIGURED), "not_configured");
    assert_eq!(exit_code_name(EXIT_AMBIGUOUS), "ambiguous");
    assert_eq!(exit_code_name(EXIT_NOT_FOUND), "not_found");
    assert_eq!(exit_code_name(EXIT_SEND_FAILED), "send_failed");
    assert_eq!(exit_code_name(EXIT_TIMEOUT), "timeout");
    assert_eq!(exit_code_name(99), "error");

    let value = error_json(EXIT_NOT_FOUND, "missing chat");
    assert_eq!(value["error"]["code"], "not_found");
    assert_eq!(value["error"]["message"], "missing chat");
    assert!(value["error"].get("token").is_none());

    let unauthorized = CliError::not_configured("unauthorized; run `tm connect`");
    assert_eq!(unauthorized.exit, 2);
    let encoded = error_json(unauthorized.exit, &unauthorized.message);
    assert_eq!(encoded["error"]["code"], "not_configured");
}

#[test]
fn search_limit_and_hit_line() {
    assert_eq!(super::search::checked_limit(50).unwrap(), 50);
    assert_eq!(super::search::checked_limit(100).unwrap(), 100);
    let too_big = super::search::checked_limit(101).unwrap_err();
    assert_eq!(too_big.exit, EXIT_ERROR);
    assert!(too_big.message.contains("1 and 100"));
    assert_eq!(
        super::search::checked_limit(0).unwrap_err().exit,
        EXIT_ERROR
    );

    let hit = tm_proto::SearchHit {
        chat_guid: "g1".into(),
        message_guid: "m1".into(),
        sent_ms: 1_700_000_000_000,
        chat_title: "Family".into(),
        snippet: "see you\n thursday".into(),
        score: 10,
    };
    let line = super::search::format_hit_line(&hit);
    assert!(line.starts_with('['));
    assert!(line.contains("Family"));
    assert!(line.contains("see you thursday"));
    assert!(!line.contains('\n'));

    let untitled = tm_proto::SearchHit {
        chat_title: "  ".into(),
        snippet: "hi".into(),
        ..hit
    };
    let fallback = super::search::format_hit_line(&untitled);
    assert!(fallback.contains("g1"));
    assert!(fallback.contains("hi"));
}

#[test]
fn uuid_v4_bits_and_history_lines() {
    let id = uuid_v4_from_bytes(&[0xff; 16]);
    assert_eq!(id.as_bytes()[14], b'4');
    assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    let generated = new_client_id();
    assert_eq!(generated.len(), 36);
    assert_eq!(generated.as_bytes()[14], b'4');

    let mine = message("m1", "c", 1_700_000_000_000, true, "hey");
    let line = history::format_message_line(&mine);
    assert!(line.starts_with('['));
    assert!(line.contains("] You: hey"));

    let mut attachment = message("m2", "c", 1_700_000_000_000, false, "");
    attachment.kind = MessageKind::Attachment;
    let shown = history::format_message_line(&attachment);
    assert!(shown.contains("Alex: [Attachment]"));

    let merged = merge_newest_pages(
        vec![
            vec![
                message("3", "c", 3, false, "c"),
                message("4", "c", 4, false, "d"),
            ],
            vec![
                message("1", "c", 1, false, "a"),
                message("2", "c", 2, false, "b"),
            ],
        ],
        3,
    );
    let texts: Vec<_> = merged.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["b", "c", "d"]);
}

#[test]
fn send_requires_one_target() {
    let err = futures_executor();
    assert_eq!(err.exit, EXIT_ERROR);
    assert!(err.message.contains("--chat"));
}

fn futures_executor() -> CliError {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(send::perform(
            &SendArgs {
                chat: Some("a".into()),
                to: Some("+1".into()),
                text: Some("hi".into()),
                no_wait: true,
                pending: false,
                send_at: None,
            },
            fast_opts(),
        ))
        .unwrap_err()
}

fn fast_opts() -> SendOpts {
    SendOpts {
        poll_interval: Duration::from_millis(5),
        poll_timeout: Duration::from_millis(40),
        retry_delay: Duration::from_millis(1),
        max_attempts: 3,
    }
}

#[test]
fn send_text_mentions_unconfirmed_note() {
    let item = tm_proto::OutboxItem {
        client_id: "cid".into(),
        chat_guid: Some("g".into()),
        to: None,
        text: "hi".into(),
        state: OutboxState::Sent,
        message_guid: None,
        error: None,
        attachment_path: None,
        created_ms: 1,
        updated_ms: 2,
        send_at_ms: None,
    };
    let text = format_send_text(&send::SendOutcome {
        item,
        note: Some("accepted by Messages, not yet confirmed".into()),
    });
    assert!(text.contains("sent client_id=cid"));
    assert!(text.contains("accepted by Messages, not yet confirmed"));
}

struct EnvLock {
    done: Option<std::sync::mpsc::Sender<()>>,
}

impl EnvLock {
    fn acquire() -> Self {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _guard = env_mutex().lock().unwrap_or_else(|err| err.into_inner());
            let _ = ready_tx.send(());
            let _ = done_rx.recv();
        });
        let _ = ready_rx.recv();
        Self {
            done: Some(done_tx),
        }
    }
}

impl Drop for EnvLock {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

fn env_mutex() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

struct VarGuard {
    saved: Vec<(String, Option<String>)>,
    _lock: EnvLock,
}

impl VarGuard {
    fn set(pairs: &[(&str, Option<&str>)]) -> Self {
        let lock = EnvLock::acquire();
        let mut saved = Vec::new();
        for (key, value) in pairs {
            let previous = std::env::var(key).ok();
            saved.push(((*key).to_string(), previous));
            // SAFETY: tests serialize env writes with EnvLock and restore on drop.
            unsafe {
                match value {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { saved, _lock: lock }
    }
}

impl Drop for VarGuard {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            unsafe {
                match value {
                    Some(val) => std::env::set_var(key, val),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

struct HttpResp {
    status: u16,
    body: String,
}

struct World {
    chats: Vec<Chat>,
    messages: Vec<Message>,
    page_cap: usize,
    fail_sends: u32,
    posts: Vec<Value>,
    polls: u32,
    mode: Mode,
}

#[derive(Clone, Copy)]
enum Mode {
    Confirm,
    Fail,
    StayQueued,
    StaySent,
}

fn spawn_mock(world: std::sync::Arc<Mutex<World>>) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(format!("http://{addr}")).unwrap();
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    break;
                };
                let world = std::sync::Arc::clone(&world);
                tokio::spawn(async move {
                    let _ = serve_conn(sock, world).await;
                });
            }
        });
    });
    rx.recv().unwrap()
}

async fn serve_conn(
    mut sock: tokio::net::TcpStream,
    world: std::sync::Arc<Mutex<World>>,
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut body = buf[header_end + 4..].to_vec();
    let len = header_value(&head, "content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0usize);
    while body.len() < len {
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(len);
    let request_line = head.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let resp = dispatch(method, target, &body, &world);
    let reason = match resp.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let bytes = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        resp.status,
        reason,
        resp.body.len(),
        resp.body
    );
    sock.write_all(bytes.as_bytes()).await?;
    let _ = sock.shutdown().await;
    Ok(())
}

fn header_value(head: &str, name: &str) -> Option<String> {
    for line in head.split("\r\n") {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.eq_ignore_ascii_case(name) {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn dispatch(method: &str, target: &str, body: &[u8], world: &Mutex<World>) -> HttpResp {
    let path = target.split('?').next().unwrap_or(target);
    let path = percent_decode(path);
    let query = query_map(target);
    let mut world = world.lock().unwrap_or_else(|err| err.into_inner());
    if method == "GET" && path == "/v1/info" {
        return json_resp(
            200,
            json!({
                "name": "mock-mac",
                "server_id": "srv",
                "version": "9.9.9",
                "protocol": 1,
                "pairing_open": false,
                "capabilities": ["send.text", "sync.longpoll"],
                "epoch": "e",
                "head": 3
            }),
        );
    }
    if method == "GET" && path == "/v1/chats" {
        return chats_page(&world, &query);
    }
    if method == "GET" {
        if let Some(guid) = path
            .strip_prefix("/v1/chats/")
            .and_then(|rest| rest.strip_suffix("/messages"))
        {
            return messages_page(&world, guid, &query);
        }
    }
    if method == "POST" && path == "/v1/messages" {
        return post_message(&mut world, body);
    }
    if method == "GET" {
        if let Some(id) = path.strip_prefix("/v1/outbox/") {
            return get_outbox(&mut world, id);
        }
    }
    json_resp(
        404,
        json!({"error": {"code": "not_found", "message": "no route"}}),
    )
}

fn chats_page(world: &World, query: &HashMap<String, String>) -> HttpResp {
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .min(world.page_cap);
    let before = query.get("before").and_then(|v| v.parse::<i64>().ok());
    let filtered: Vec<&Chat> = world
        .chats
        .iter()
        .filter(|chat| before.is_none_or(|cursor| chat.last_activity_ms < cursor))
        .collect();
    let page: Vec<&Chat> = filtered.iter().copied().take(limit).collect();
    let next = if filtered.len() > limit {
        page.last().map(|chat| chat.last_activity_ms)
    } else {
        None
    };
    json_resp(
        200,
        json!({
            "epoch": "e",
            "cursor": 1,
            "chats": page,
            "next_before": next,
        }),
    )
}

fn messages_page(world: &World, guid: &str, query: &HashMap<String, String>) -> HttpResp {
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let before = query.get("before").and_then(|v| v.parse::<i64>().ok());
    let mut filtered: Vec<&Message> = world
        .messages
        .iter()
        .filter(|msg| msg.chat_guid == guid)
        .filter(|msg| before.is_none_or(|cursor| msg.sent_ms < cursor))
        .collect();
    filtered.sort_by_key(|msg| msg.sent_ms);
    let start = filtered.len().saturating_sub(limit);
    let page: Vec<&Message> = filtered[start..].to_vec();
    let next = if start > 0 {
        page.first().map(|msg| msg.sent_ms.to_string())
    } else {
        None
    };
    json_resp(
        200,
        json!({
            "chat_guid": guid,
            "messages": page,
            "next_before": next,
        }),
    )
}

fn post_message(world: &mut World, body: &[u8]) -> HttpResp {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(json!({}));
    world.posts.push(parsed.clone());
    if world.fail_sends > 0 {
        world.fail_sends -= 1;
        return json_resp(
            503,
            json!({"error": {"code": "unavailable", "message": "try again"}}),
        );
    }
    let state = if parsed
        .get("require_approval")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "agent_pending"
    } else {
        "queued"
    };
    json_resp(202, outbox_json(&parsed, state, None, None))
}

fn get_outbox(world: &mut World, id: &str) -> HttpResp {
    world.polls += 1;
    let posted = world
        .posts
        .iter()
        .rev()
        .find(|post| post["client_id"].as_str() == Some(id));
    let Some(posted) = posted else {
        return json_resp(
            404,
            json!({"error": {"code": "not_found", "message": "missing"}}),
        );
    };
    let posted = posted.clone();
    if posted
        .get("require_approval")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return json_resp(200, outbox_json(&posted, "agent_pending", None, None));
    }
    match world.mode {
        Mode::Confirm => json_resp(
            200,
            outbox_json(&posted, "confirmed", Some("msg-guid"), None),
        ),
        Mode::Fail => json_resp(200, outbox_json(&posted, "failed", None, Some("boom"))),
        Mode::StayQueued => json_resp(200, outbox_json(&posted, "queued", None, None)),
        Mode::StaySent => json_resp(200, outbox_json(&posted, "sent", None, None)),
    }
}

fn outbox_json(
    posted: &Value,
    state: &str,
    message_guid: Option<&str>,
    error: Option<&str>,
) -> Value {
    json!({
        "client_id": posted["client_id"],
        "chat_guid": posted.get("chat_guid").cloned().filter(|v| !v.is_null()),
        "to": posted.get("to").cloned().filter(|v| !v.is_null()),
        "text": posted["text"],
        "state": state,
        "message_guid": message_guid,
        "error": error,
        "created_ms": 1,
        "updated_ms": 2
    })
}

fn json_resp(status: u16, body: Value) -> HttpResp {
    HttpResp {
        status,
        body: body.to_string(),
    }
}

fn query_map(target: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(query) = target.split_once('?').map(|(_, q)| q) else {
        return map;
    };
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(key), percent_decode(value));
    }
    map
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn write_config(dir: &std::path::Path, server: &str) {
    let token = "tm_supersecretvalue";
    std::fs::write(
        dir.join("config.toml"),
        format!("server_url = \"{server}\"\ntoken = \"{token}\"\n"),
    )
    .unwrap();
}

fn guard_config(dir: &std::path::Path) -> VarGuard {
    VarGuard::set(&[
        ("TM_CONFIG_DIR", Some(dir.to_str().unwrap())),
        ("TM_DATA_DIR", Some(dir.to_str().unwrap())),
        ("TM_SERVER", None),
        ("TM_TOKEN", None),
    ])
}

fn sample_world(mode: Mode, fail_sends: u32, page_cap: usize) -> World {
    let mut chats = vec![
        chat("any;-;+1555", "Alex", 40, 2),
        chat("any;-;+1666", "Alice", 30, 0),
        chat("guid-family", "Family", 20, 5),
        chat("guid-sam", "Sam", 10, 0),
    ];
    chats[0].participants = vec![participant("+15551234567", Some("Alex"))];
    let messages = (0..300)
        .map(|n| {
            message(
                &format!("m{n}"),
                "any;-;+1555",
                n,
                n % 2 == 0,
                &format!("t{n}"),
            )
        })
        .collect();
    World {
        chats,
        messages,
        page_cap,
        fail_sends,
        posts: Vec::new(),
        polls: 0,
        mode,
    }
}

#[tokio::test]
async fn http_chats_history_and_send_flows() {
    let world = std::sync::Arc::new(Mutex::new(sample_world(Mode::Confirm, 1, 2)));
    let base = spawn_mock(std::sync::Arc::clone(&world));
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &base);
    let _guard = guard_config(dir.path());

    let chats = super::chats::load(&ChatsArgs {
        limit: 4,
        spam: false,
    })
    .await
    .unwrap();
    assert_eq!(chats.len(), 4);
    assert_eq!(chats[0].name, "Alex");
    assert_eq!(chats[3].name, "Sam");
    let listed = serde_json::json!({"chats": chats});
    assert!(listed["chats"].is_array());
    assert!(listed.to_string().contains("any;-;+1555"));

    let history = history::load(&HistoryArgs {
        chat: "alex".into(),
        limit: 250,
    })
    .await
    .unwrap();
    assert_eq!(history.messages.len(), 250);
    assert_eq!(history.messages.first().unwrap().sent_ms, 50);
    assert_eq!(history.messages.last().unwrap().sent_ms, 299);
    let shape = serde_json::to_value(&history).unwrap();
    assert_eq!(shape["chat"]["guid"], "any;-;+1555");
    assert_eq!(shape["messages"].as_array().unwrap().len(), 250);

    let ambiguous = history::load(&HistoryArgs {
        chat: "al".into(),
        limit: 1,
    })
    .await
    .unwrap_err();
    assert_eq!(ambiguous.exit, EXIT_AMBIGUOUS);

    let missing = history::load(&HistoryArgs {
        chat: "nobody".into(),
        limit: 1,
    })
    .await
    .unwrap_err();
    assert_eq!(missing.exit, EXIT_NOT_FOUND);

    let outcome = send::perform(
        &SendArgs {
            chat: Some("Alex".into()),
            to: None,
            text: Some("hello\n".into()),
            no_wait: false,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.item.state, OutboxState::Confirmed);
    assert_eq!(outcome.item.message_guid.as_deref(), Some("msg-guid"));
    assert_eq!(outcome.item.text, "hello");
    let posts = world.lock().unwrap().posts.clone();
    assert_eq!(
        posts.len(),
        2,
        "retryable 503 then one success, same client_id"
    );
    assert_eq!(posts[0]["client_id"], posts[1]["client_id"]);
    assert_eq!(posts[1]["chat_guid"], "any;-;+1555");
    let rendered = serde_json::to_value(&outcome.item).unwrap();
    assert_eq!(rendered["state"], "confirmed");

    world.lock().unwrap().mode = Mode::Fail;
    world.lock().unwrap().fail_sends = 0;
    let failed = send::perform(
        &SendArgs {
            chat: None,
            to: Some("+15559999".into()),
            text: Some("nope".into()),
            no_wait: false,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap_err();
    assert_eq!(failed.exit, EXIT_SEND_FAILED);
    assert_eq!(failed.message, "boom");

    world.lock().unwrap().mode = Mode::StayQueued;
    let timed_out = send::perform(
        &SendArgs {
            chat: None,
            to: Some("+15559999".into()),
            text: Some("later".into()),
            no_wait: false,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap_err();
    assert_eq!(timed_out.exit, EXIT_TIMEOUT);
    assert!(timed_out.message.contains("may still be delivered"));
    assert!(timed_out.message.contains("client_id="));

    world.lock().unwrap().mode = Mode::StaySent;
    let sent = send::perform(
        &SendArgs {
            chat: None,
            to: Some("+15559999".into()),
            text: Some("accepted".into()),
            no_wait: false,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap();
    assert_eq!(sent.item.state, OutboxState::Sent);
    assert_eq!(
        sent.note.as_deref(),
        Some("accepted by Messages, not yet confirmed")
    );

    let polls_before = world.lock().unwrap().polls;
    let queued = send::perform(
        &SendArgs {
            chat: None,
            to: Some("+15559999".into()),
            text: Some("quick".into()),
            no_wait: true,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap();
    assert_eq!(queued.item.state, OutboxState::Queued);
    assert!(queued.note.is_none());
    assert_eq!(world.lock().unwrap().polls, polls_before);

    let pending = send::perform(
        &SendArgs {
            chat: Some("Alex".into()),
            to: None,
            text: Some("draft".into()),
            no_wait: false,
            pending: true,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap();
    assert_eq!(pending.item.state, OutboxState::AgentPending);
    assert!(pending
        .note
        .as_ref()
        .is_some_and(|n| n.contains("approval")));

    let empty = send::perform(
        &SendArgs {
            chat: None,
            to: Some("+1".into()),
            text: Some("   ".into()),
            no_wait: true,
            pending: false,
            send_at: None,
        },
        fast_opts(),
    )
    .await
    .unwrap_err();
    assert_eq!(empty.exit, EXIT_ERROR);
    assert!(empty.message.contains("text is empty"));

    let doc = super::capabilities::document().await;
    assert_eq!(doc["name"], "tm");
    assert_eq!(doc["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(doc["protocol"], 1);
    let cmd_names: Vec<_> = doc["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    for name in ["search", "facts", "noise", "tone", "help", "marks"] {
        assert!(cmd_names.contains(&name), "missing command {name}");
    }
    assert!(doc["http"].as_array().unwrap().len() >= 3);
    assert!(doc["exit_codes"].as_array().is_some());
    assert!(doc["env"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["name"] == "TM_TOKEN"));
    assert_eq!(doc["server"]["name"], "mock-mac");
    assert_eq!(doc["server"]["version"], "9.9.9");
    assert_eq!(doc["server"]["protocol"], 1);

    let report = super::config_cmd::load_report().unwrap();
    assert!(report.configured);
    assert!(report.token_present);
    assert!(report.env.tm_config_dir);
    let blob = serde_json::to_string(&report).unwrap();
    assert!(!blob.contains("tm_supersecretvalue"));
    assert!(report.redacted.unwrap().contains("server_url"));
}

#[test]
fn help_offline_document_shapes() {
    let doc = super::help::offline_document();
    assert_eq!(doc["protocol"], 1);
    assert_eq!(doc["source"], "offline");
    assert!(doc["cli"]["commands"].as_array().unwrap().len() >= 5);
}

#[tokio::test]
async fn capabilities_probe_does_not_fail_when_server_hangs() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            if let Ok((sock, _)) = listener.accept().await {
                tokio::time::sleep(Duration::from_secs(30)).await;
                drop(sock);
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    write_config(dir.path(), &format!("http://{addr}"));
    let _guard = guard_config(dir.path());
    let started = tokio::time::Instant::now();
    let doc = super::capabilities::document().await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(doc["server"].is_null());
    assert_eq!(doc["name"], "tm");
}
