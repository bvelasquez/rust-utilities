//! `tm help` — thin client for `GET /v1/help`, with an offline cookbook fallback.

use serde_json::{json, Value};
use tm_client::{Client, Config};
use tm_proto::PROTOCOL_VERSION;

use super::common::{fail, print_json, print_text, INFO_PROBE_TIMEOUT};

pub async fn run(json_mode: bool) -> anyhow::Result<()> {
    let value = fetch().await;
    if json_mode {
        if let Err(err) = print_json(&value) {
            fail(err.exit, &err.message, true);
        }
    } else if let Err(err) = print_text(&format_summary(&value)) {
        fail(err.exit, &err.message, false);
    }
    Ok(())
}

async fn fetch() -> Value {
    if let Some(doc) = try_remote().await {
        return doc;
    }
    offline_document()
}

async fn try_remote() -> Option<Value> {
    let server_url = resolve_server_url()?;
    let token = Config::load()
        .ok()
        .flatten()
        .and_then(|cfg| cfg.resolve_token().ok());
    let client = Client::new(&server_url, token).ok()?;
    match tokio::time::timeout(INFO_PROBE_TIMEOUT, client.help_doc()).await {
        Ok(Ok(doc)) => Some(doc),
        _ => None,
    }
}

fn resolve_server_url() -> Option<String> {
    if let Ok(url) = std::env::var("TM_SERVER") {
        let url = url.trim();
        if !url.is_empty() {
            return Some(url.to_string());
        }
    }
    let cfg = Config::load().ok().flatten()?;
    Some(cfg.server_url)
}

/// Static cookbook when the Mac server is unreachable (matches `GET /v1/help` shape).
pub(crate) fn offline_document() -> Value {
    json!({
        "protocol": PROTOCOL_VERSION,
        "title": "tui-messages agent help",
        "source": "offline",
        "auth": {
            "header": "Authorization: Bearer tm_…",
            "config": "~/.config/tm/config.toml",
            "env": ["TM_SERVER", "TM_TOKEN", "TM_CONFIG_DIR", "TM_DATA_DIR"]
        },
        "prefer": "cli",
        "cli": {
            "note": "Prefer tm … --json when on PATH; same token as HTTP",
            "commands": [
                {"name": "help", "summary": "This cookbook (live from server when reachable)", "example": "tm help --json"},
                {"name": "capabilities", "summary": "CLI command table + optional server probe", "example": "tm capabilities --json"},
                {"name": "chats", "summary": "List chats", "example": "tm chats --limit 50 --json"},
                {"name": "history", "summary": "Messages for one chat", "example": "tm history <chat> --limit 50 --json"},
                {"name": "search", "summary": "Cross-chat search", "example": "tm search \"saturday\" --limit 50 --json"},
                {"name": "send", "summary": "Send text; --pending for approval; --at for server send-later", "example": "tm send --chat <ref> --at 2026-12-15T09:00:00-08:00 \"reminder\""},
                {"name": "facts", "summary": "Local Them facts for a chat", "example": "tm facts --open --json"},
                {"name": "noise", "summary": "Manual noise marks", "example": "tm noise list --json"},
                {"name": "marks", "summary": "Server-synced spam and blocked contacts", "example": "tm marks list --json"},
                {"name": "tone", "summary": "User tone profile", "example": "tm tone show --json"},
                {"name": "audit", "summary": "Recent agent send / approve audit lines", "example": "tm audit --json"}
            ]
        },
        "http": {
            "endpoints": [
                {"method": "GET", "path": "/v1/capabilities", "auth": false, "summary": "Feature flags, limits, scopes when authenticated"},
                {"method": "GET", "path": "/v1/help", "auth": false, "summary": "This cookbook"},
                {"method": "GET", "path": "/v1/search", "auth": true, "summary": "Search message text"},
                {"method": "GET", "path": "/v1/marks", "auth": true, "summary": "List spam and blocked contacts"},
                {"method": "PUT", "path": "/v1/marks", "auth": true, "summary": "Set or clear a contact mark (full trust)"},
                {"method": "POST", "path": "/v1/messages", "auth": true, "summary": "Queue a send; require_approval:true for agent_pending"},
                {"method": "GET", "path": "/v1/agent/pending", "auth": true, "summary": "List agent_pending outbox items"},
                {"method": "POST", "path": "/v1/agent/pending/{client_id}/approve", "auth": true, "summary": "Approve a pending agent send"},
                {"method": "POST", "path": "/v1/agent/pending/{client_id}/reject", "auth": true, "summary": "Reject a pending agent send"}
            ]
        },
        "workflows": [
            {
                "name": "send_with_approval",
                "steps": [
                    "draft text",
                    "tm send --pending --chat <ref> \"…\" (or POST /v1/messages with require_approval:true)",
                    "human Approves in tm / tm-gui (or POST …/approve)",
                    "poll GET /v1/outbox/{client_id}"
                ]
            }
        ],
        "safety": [
            "Never print or log the bearer token or Authorization header",
            "Default: do not send; queue --pending or ask the human to Approve"
        ],
        "exit_codes": {
            "0": "ok",
            "1": "error",
            "2": "not_configured / unauthorized",
            "3": "ambiguous chat",
            "4": "not found",
            "5": "send failed",
            "6": "timeout"
        },
        "openapi": "/v1/openapi.json"
    })
}

fn format_summary(doc: &Value) -> String {
    let title = doc
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("tui-messages agent help");
    let source = doc
        .get("source")
        .and_then(Value::as_str)
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let mut lines = vec![format!("{title}{source}"), String::new()];

    if let Some(prefer) = doc.get("prefer").and_then(Value::as_str) {
        lines.push(format!("prefer: {prefer}"));
    }
    if let Some(note) = doc
        .get("cli")
        .and_then(|c| c.get("note"))
        .and_then(Value::as_str)
    {
        lines.push(note.to_string());
    }
    lines.push(String::new());

    if let Some(commands) = doc
        .get("cli")
        .and_then(|c| c.get("commands"))
        .and_then(Value::as_array)
    {
        lines.push("cli commands:".to_string());
        for cmd in commands {
            let name = cmd.get("name").and_then(Value::as_str).unwrap_or("?");
            let summary = cmd.get("summary").and_then(Value::as_str).unwrap_or("");
            let example = cmd
                .get("example")
                .and_then(Value::as_str)
                .map(|e| format!("  example: {e}"))
                .unwrap_or_default();
            lines.push(format!("  {name}: {summary}"));
            if !example.is_empty() {
                lines.push(example);
            }
        }
        lines.push(String::new());
    }

    if let Some(endpoints) = doc
        .get("http")
        .and_then(|h| h.get("endpoints"))
        .and_then(Value::as_array)
    {
        lines.push("http:".to_string());
        for ep in endpoints {
            let method = ep.get("method").and_then(Value::as_str).unwrap_or("?");
            let path = ep.get("path").and_then(Value::as_str).unwrap_or("?");
            let summary = ep.get("summary").and_then(Value::as_str).unwrap_or("");
            lines.push(format!("  {method} {path} — {summary}"));
        }
        lines.push(String::new());
    }

    if let Some(safety) = doc.get("safety").and_then(Value::as_array) {
        lines.push("safety:".to_string());
        for line in safety {
            if let Some(s) = line.as_str() {
                lines.push(format!("  - {s}"));
            }
        }
    }

    lines.join("\n")
}
