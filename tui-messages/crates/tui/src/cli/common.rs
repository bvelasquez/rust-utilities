//! Shared connect, chat lookup, JSON, and process-exit helpers for `tm` commands.
//!
//! Specific statuses are delivered by [`fail`], which prints and then
//! `std::process::exit`s. `main` turns any returned `Err` into exit code 1, so
//! a command calls [`fail`] only as the last action of `run`.

use std::io::Write;
use std::time::Duration;

use chrono::{Local, LocalResult, TimeZone};
use serde::Serialize;
use serde_json::json;
use tm_client::{Client, ClientError, Config};
use tm_proto::{Chat, ErrorCode, Participant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_NOT_CONFIGURED: i32 = 2;
pub const EXIT_AMBIGUOUS: i32 = 3;
pub const EXIT_NOT_FOUND: i32 = 4;
pub const EXIT_SEND_FAILED: i32 = 5;
pub const EXIT_TIMEOUT: i32 = 6;

/// How long `capabilities` waits for `GET /v1/info` before skipping it.
pub const INFO_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Recoverable CLI failure. `exit` is the process status; `code` is the stable
/// JSON `error.code` (see [`exit_code_name`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub exit: i32,
    pub code: &'static str,
    pub message: String,
}

impl CliError {
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(EXIT_ERROR, message)
    }

    pub fn not_configured(message: impl Into<String>) -> Self {
        Self::new(EXIT_NOT_CONFIGURED, message)
    }

    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self::new(EXIT_AMBIGUOUS, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(EXIT_NOT_FOUND, message)
    }

    pub fn send_failed(message: impl Into<String>) -> Self {
        Self::new(EXIT_SEND_FAILED, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(EXIT_TIMEOUT, message)
    }

    fn new(exit: i32, message: impl Into<String>) -> Self {
        Self {
            exit,
            code: exit_code_name(exit),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CliError {}

/// Stable `error.code` string for a process exit status.
pub fn exit_code_name(code: i32) -> &'static str {
    match code {
        EXIT_OK => "ok",
        EXIT_ERROR => "error",
        EXIT_NOT_CONFIGURED => "not_configured",
        EXIT_AMBIGUOUS => "ambiguous",
        EXIT_NOT_FOUND => "not_found",
        EXIT_SEND_FAILED => "send_failed",
        EXIT_TIMEOUT => "timeout",
        _ => "error",
    }
}

/// JSON object written to stderr by [`fail`] when `--json` is set.
pub fn error_json(code: i32, message: &str) -> serde_json::Value {
    json!({
        "error": {
            "code": exit_code_name(code),
            "message": message,
        }
    })
}

/// Print `msg` and terminate the process with `code`.
///
/// Call this only at the end of a command's `run`, after any successful output
/// has already been written. `main` cannot surface a non-1 status: it prints
/// `error: {err:#}` and exits 1 for every returned error.
///
/// `--json` writes one object to stderr:
/// `{"error":{"code":"<stable>","message":"…"}}`.
/// Otherwise stderr gets a single `error: …` line. Nothing is written to stdout.
pub fn fail(code: i32, msg: &str, json: bool) -> ! {
    if json {
        let body = error_json(code, msg);
        match serde_json::to_string_pretty(&body) {
            Ok(text) => write_stderr(&text),
            Err(_) => write_stderr(
                "{\"error\":{\"code\":\"error\",\"message\":\"failed to encode error\"}}",
            ),
        }
    } else {
        write_stderr(&format!("error: {msg}"));
    }
    std::process::exit(code);
}

fn write_stderr(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{text}");
}

/// Load config, require a token, and build an HTTP client.
///
/// A missing config file (and no `TM_SERVER` + `TM_TOKEN` pair) is exit 2 and
/// tells the user to run `tm connect`.
pub fn connect() -> Result<(Client, Config), CliError> {
    let cfg = Config::load().map_err(from_client)?;
    let Some(cfg) = cfg else {
        return Err(CliError::not_configured("not configured; run `tm connect`"));
    };
    let token = cfg.resolve_token().map_err(from_client)?;
    let client = Client::new(&cfg.server_url, Some(token)).map_err(from_client)?;
    Ok((client, cfg))
}

pub fn from_client(err: ClientError) -> CliError {
    match &err {
        ClientError::Unauthorized => CliError::not_configured("unauthorized; run `tm connect`"),
        ClientError::Config(msg) => CliError::not_configured(format!("{msg}; run `tm connect`")),
        ClientError::Timeout => CliError::timeout(err.user_message()),
        ClientError::Api(api) if api.code() == ErrorCode::NotFound => {
            CliError::not_found(api.error.message.clone())
        }
        ClientError::Api(api)
            if matches!(
                api.code(),
                ErrorCode::Unauthorized | ErrorCode::Forbidden | ErrorCode::PairingCodeInvalid
            ) =>
        {
            CliError::not_configured(format!("{}; run `tm connect`", api.error.message))
        }
        _ => CliError::error(err.user_message()),
    }
}

/// Every chat, newest first, following `next_before` until the server is done.
pub async fn fetch_all_chats(client: &Client) -> Result<Vec<Chat>, CliError> {
    let mut out = Vec::new();
    let mut cursor: Option<(i64, Option<String>)> = None;
    for _ in 0..10_000 {
        let (before, before_guid) = match &cursor {
            Some((b, g)) => (Some(*b), g.as_deref()),
            None => (None, None),
        };
        let page = client
            .chats(200, before, before_guid)
            .await
            .map_err(from_client)?;
        if page.chats.is_empty() {
            break;
        }
        let next = page.next_before.map(|b| (b, page.next_before_guid.clone()));
        out.extend(page.chats);
        match next {
            Some(n) if cursor.as_ref() != Some(&n) => cursor = Some(n),
            _ => break,
        }
    }
    Ok(out)
}

/// Newest `limit` chats (the server already orders by activity descending).
pub async fn fetch_chats(client: &Client, limit: u32) -> Result<Vec<Chat>, CliError> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut cursor: Option<(i64, Option<String>)> = None;
    for _ in 0..10_000 {
        if out.len() as u32 >= limit {
            break;
        }
        let page_limit = (limit - out.len() as u32).clamp(1, 200);
        let (before, before_guid) = match &cursor {
            Some((b, g)) => (Some(*b), g.as_deref()),
            None => (None, None),
        };
        let page = client
            .chats(page_limit, before, before_guid)
            .await
            .map_err(from_client)?;
        if page.chats.is_empty() {
            break;
        }
        let next = page.next_before.map(|b| (b, page.next_before_guid.clone()));
        out.extend(page.chats);
        match next {
            Some(n) if cursor.as_ref() != Some(&n) && (out.len() as u32) < limit => {
                cursor = Some(n);
            }
            _ => break,
        }
    }
    if out.len() > limit as usize {
        out.truncate(limit as usize);
    }
    Ok(out)
}

/// Exact GUID, otherwise one case-insensitive title / participant / handle fragment.
pub fn resolve_chat<'a>(chats: &'a [Chat], query: &str) -> Result<&'a Chat, CliError> {
    let query = query.trim();
    if query.is_empty() {
        return Err(CliError::not_found("empty chat reference"));
    }
    if let Some(exact) = chats.iter().find(|chat| chat.guid == query) {
        return Ok(exact);
    }
    let needle = query.to_lowercase();
    let mut hits: Vec<&Chat> = chats
        .iter()
        .filter(|chat| fragment_match(chat, &needle))
        .collect();
    hits.sort_by(|a, b| a.guid.cmp(&b.guid));
    hits.dedup_by(|a, b| a.guid == b.guid);
    match hits.as_slice() {
        [] => Err(CliError::not_found(format!("no chat matching '{query}'"))),
        [one] => Ok(*one),
        many => {
            let mut lines = vec![format!("ambiguous chat reference '{query}'; candidates:")];
            for chat in many {
                lines.push(format!("  {} ({})", chat.name, chat.guid));
            }
            Err(CliError::ambiguous(lines.join("\n")))
        }
    }
}

fn fragment_match(chat: &Chat, needle: &str) -> bool {
    contains_ci(&chat.name, needle)
        || chat
            .group_name
            .as_deref()
            .is_some_and(|name| contains_ci(name, needle))
        || chat
            .participants
            .iter()
            .any(|p| participant_match(p, needle))
}

fn participant_match(participant: &Participant, needle: &str) -> bool {
    contains_ci(&participant.handle, needle)
        || participant
            .name
            .as_deref()
            .is_some_and(|name| contains_ci(name, needle))
}

fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

/// One pretty JSON object on stdout.
pub fn print_json(value: &impl Serialize) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|err| CliError::error(format!("json encode: {err}")))?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{text}").map_err(|err| CliError::error(format!("write stdout: {err}")))?;
    Ok(())
}

pub fn print_text(text: &str) -> Result<(), CliError> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{text}").map_err(|err| CliError::error(format!("write stdout: {err}")))?;
    Ok(())
}

/// Drop a single trailing `\n` or `\r\n`. Earlier newlines are kept.
pub fn trim_one_trailing_newline(text: &str) -> String {
    if let Some(rest) = text.strip_suffix("\r\n") {
        rest.to_string()
    } else if let Some(rest) = text.strip_suffix('\n') {
        rest.to_string()
    } else {
        text.to_string()
    }
}

/// Positional text, or all of stdin when stdout's peer is not a terminal.
pub fn message_text(
    positional: Option<&str>,
    stdin_is_tty: bool,
    stdin_text: &str,
) -> Result<String, CliError> {
    let raw = if let Some(text) = positional {
        text
    } else if stdin_is_tty {
        return Err(CliError::error(
            "message text required: pass text or pipe it on stdin",
        ));
    } else {
        stdin_text
    };
    Ok(trim_one_trailing_newline(raw))
}

/// Truncate to `max_cols` display columns, keeping the ellipsis inside the budget.
pub fn truncate_cols(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if text.width() <= max_cols {
        return text.to_string();
    }
    let budget = max_cols - 1;
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + width > budget {
            break;
        }
        out.push(ch);
        used += width;
    }
    out.push('…');
    out
}

/// Pad or truncate so the display width is exactly `cols` (when `cols > 0`).
pub fn fit_cols(text: &str, cols: usize) -> String {
    let truncated = truncate_cols(text, cols);
    let width = truncated.width();
    if width >= cols {
        truncated
    } else {
        let mut padded = truncated;
        padded.extend(std::iter::repeat_n(' ', cols - width));
        padded
    }
}

pub fn format_relative(ms: i64, now_ms: i64) -> String {
    if ms >= now_ms {
        return "now".to_string();
    }
    let secs = (now_ms - ms) / 1000;
    if secs < 60 {
        "now".to_string()
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

/// Local `YYYY-MM-DD HH:MM`.
pub fn format_stamp(ms: i64) -> String {
    match Local.timestamp_millis_opt(ms) {
        LocalResult::Single(dt) | LocalResult::Ambiguous(dt, _) => {
            dt.format("%Y-%m-%d %H:%M").to_string()
        }
        LocalResult::None => "unknown".to_string(),
    }
}

pub fn format_activity(ms: i64, now_ms: i64) -> String {
    format!("{} {}", format_relative(ms, now_ms), format_stamp(ms))
}

/// UUID version-4 string from 16 random bytes (version and variant bits set here).
pub fn uuid_v4_from_bytes(bytes: &[u8; 16]) -> String {
    let mut b = *bytes;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15]
    )
}

/// New idempotency key. Prefers 128 bits from `/dev/urandom`.
pub fn new_client_id() -> String {
    match read_urandom() {
        Ok(bytes) => uuid_v4_from_bytes(&bytes),
        Err(_) => uuid_v4_from_bytes(&fallback_bytes()),
    }
}

fn read_urandom() -> std::io::Result<[u8; 16]> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    let mut file = std::fs::File::open("/dev/urandom")?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn fallback_bytes() -> [u8; 16] {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    std::process::id().hash(&mut hasher);
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        .hash(&mut hasher);
    let first = hasher.finish();
    std::thread::current().id().hash(&mut hasher);
    let second = hasher.finish();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&first.to_le_bytes());
    bytes[8..].copy_from_slice(&second.to_le_bytes());
    bytes
}

pub fn env_active(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|value| !value.is_empty())
}
