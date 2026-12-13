//! `tm capabilities` — machine-readable description of this CLI.

use serde_json::{json, Value};
use tm_client::{Client, Config};
use tm_proto::PROTOCOL_VERSION;

use super::common::{fail, print_json, print_text, INFO_PROBE_TIMEOUT};

pub async fn run(json_mode: bool) -> anyhow::Result<()> {
    let value = document().await;
    if json_mode {
        if let Err(err) = print_json(&value) {
            fail(err.exit, &err.message, true);
        }
    } else if let Err(err) = print_text(&format_summary(&value)) {
        fail(err.exit, &err.message, false);
    }
    Ok(())
}

/// Full capabilities document. Server info is included only when config exists
/// and `GET /v1/info` returns within [`INFO_PROBE_TIMEOUT`].
pub(crate) async fn document() -> Value {
    let server = probe_server().await;
    json!({
        "name": "tm",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Agent-first CLI for the tmd iMessage sync server",
        "protocol": PROTOCOL_VERSION,
        "commands": commands(),
        "http": agent_pending_http(),
        "exit_codes": exit_codes(),
        "env": env_vars(),
        "server": server,
    })
}

async fn probe_server() -> Option<Value> {
    let cfg = Config::load().ok().flatten()?;
    let token = cfg.resolve_token().ok();
    let client = Client::new(&cfg.server_url, token).ok()?;
    match tokio::time::timeout(INFO_PROBE_TIMEOUT, client.info()).await {
        Ok(Ok(info)) => serde_json::to_value(info).ok(),
        _ => None,
    }
}

fn commands() -> Value {
    json!([
        {
            "name": "connect",
            "summary": "Pair or connect to a tmd host",
            "flags": ["[target]", "--code", "--name", "--json"],
            "output": { "json": "onboarding payload", "text": "pairing instructions" },
            "mutation": true
        },
        {
            "name": "doctor",
            "summary": "Client-side health checks",
            "flags": ["--json"],
            "output": { "json": "check results", "text": "check results" },
            "mutation": false
        },
        {
            "name": "chats",
            "summary": "List chats, newest activity first",
            "flags": ["--limit N", "--json"],
            "output": {
                "json": {"chats": ["Chat"]},
                "text": "table: unread, relative+ISO activity, kind, title, preview"
            },
            "mutation": false
        },
        {
            "name": "history",
            "summary": "Chronological history for one chat",
            "flags": ["<chat>", "--limit N", "--json"],
            "output": {
                "json": {"chat": "Chat", "messages": ["Message"]},
                "text": "[YYYY-MM-DD HH:MM] You|Name: text"
            },
            "mutation": false
        },
        {
            "name": "search",
            "summary": "Search message text across chats",
            "flags": ["<query>", "--limit N (1-100, default 50)", "--json"],
            "output": {
                "json": {"query": "string", "hits": ["SearchHit"]},
                "text": "[YYYY-MM-DD HH:MM] Chat: snippet"
            },
            "mutation": false
        },
        {
            "name": "send",
            "summary": "Send text to a chat or handle and wait for the outbox",
            "flags": ["--chat <ref> | --to <handle>", "[text]", "--pending", "--no-wait", "--json"],
            "output": {
                "json": "OutboxItem",
                "text": "<state> client_id=… [message_guid=…]"
            },
            "mutation": true
        },
        {
            "name": "capabilities",
            "summary": "Describe this CLI for agents",
            "flags": ["--json"],
            "output": { "json": "this document", "text": "readable summary" },
            "mutation": false
        },
        {
            "name": "help",
            "summary": "Agent cookbook (GET /v1/help; offline fallback)",
            "flags": ["--json"],
            "output": { "json": "HelpDocument", "text": "readable summary" },
            "mutation": false
        },
        {
            "name": "config",
            "summary": "Show config path and redacted values",
            "flags": ["--json"],
            "output": {
                "json": {
                    "path": "string",
                    "data_dir": "string",
                    "configured": "bool",
                    "env": "object",
                    "redacted": "string|null"
                },
                "text": "path, env overrides, Config::redacted()"
            },
            "mutation": false
        },
        {
            "name": "facts",
            "summary": "Show AI-extracted facts for a chat",
            "flags": ["[chat]", "--open", "--json"],
            "output": {
                "json": {"chat_guid": "string", "chat_name": "string", "facts": ["Fact"]},
                "text": "chat header plus - [category] fact lines"
            },
            "mutation": false
        },
        {
            "name": "marks",
            "summary": "List or set server-synced spam and blocked contacts",
            "flags": ["list | set <chat> <spam|blocked|clear>", "--json"],
            "output": {
                "json": {"marks": ["ContactMark"]},
                "text": "status and handle, or a confirmation"
            },
            "mutation": true
        },
        {
            "name": "noise",
            "summary": "List, add, or remove manual noise marks",
            "flags": ["list | add <chat> | remove <chat>", "--json"],
            "output": {
                "json": {"noise_guids": ["string"]},
                "text": "one GUID per line, or a marked/unmarked confirmation"
            },
            "mutation": true
        },
        {
            "name": "tone",
            "summary": "Local messaging voice profile (show / overrides / mining)",
            "flags": ["[show] | set <key> <value> | clear | pause | resume", "--json"],
            "output": {
                "json": "ToneProfile object",
                "text": "dimensions and override lines"
            },
            "mutation": true
        }
    ])
}

/// HTTP routes for agent_pending approval (no `tm` subcommand yet).
fn agent_pending_http() -> Value {
    json!([
        {
            "method": "GET",
            "path": "/v1/agent/pending",
            "summary": "List outbox items in agent_pending state",
            "auth": true
        },
        {
            "method": "POST",
            "path": "/v1/agent/pending/{client_id}/approve",
            "summary": "Approve a pending send (moves to queued)",
            "auth": true
        },
        {
            "method": "POST",
            "path": "/v1/agent/pending/{client_id}/reject",
            "summary": "Reject a pending send (outbox failed)",
            "auth": true
        }
    ])
}

fn exit_codes() -> Value {
    json!([
        {"code": 0, "name": "ok", "meaning": "success"},
        {"code": 1, "name": "error", "meaning": "generic or server error"},
        {"code": 2, "name": "not_configured", "meaning": "not configured or unauthorized; run tm connect"},
        {"code": 3, "name": "ambiguous", "meaning": "chat reference matched more than one chat"},
        {"code": 4, "name": "not_found", "meaning": "chat reference matched nothing"},
        {"code": 5, "name": "send_failed", "meaning": "outbox reached failed"},
        {"code": 6, "name": "timeout", "meaning": "send was not confirmed or failed before the wait elapsed"}
    ])
}

fn env_vars() -> Value {
    json!([
        {"name": "TM_SERVER", "description": "Override server URL"},
        {"name": "TM_TOKEN", "description": "Override bearer token"},
        {"name": "TM_CONFIG_DIR", "description": "Directory containing config.toml"},
        {"name": "TM_DATA_DIR", "description": "Directory for local client data"}
    ])
}

fn format_summary(value: &Value) -> String {
    let name = value.get("name").and_then(Value::as_str).unwrap_or("tm");
    let version = value.get("version").and_then(Value::as_str).unwrap_or("");
    let protocol = value.get("protocol").and_then(Value::as_u64).unwrap_or(0);
    let mut lines = vec![
        format!("{name} {version}  protocol {protocol}"),
        String::new(),
        "commands:".to_string(),
    ];
    if let Some(commands) = value.get("commands").and_then(Value::as_array) {
        for command in commands {
            let cmd_name = command.get("name").and_then(Value::as_str).unwrap_or("?");
            let summary = command.get("summary").and_then(Value::as_str).unwrap_or("");
            let flags = command
                .get("flags")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            lines.push(format!("  {cmd_name} {flags}"));
            lines.push(format!("    {summary}"));
        }
    }
    lines.push(String::new());
    lines.push("exit codes:".to_string());
    if let Some(codes) = value.get("exit_codes").and_then(Value::as_array) {
        for code in codes {
            let n = code.get("code").and_then(Value::as_i64).unwrap_or(0);
            let meaning = code.get("meaning").and_then(Value::as_str).unwrap_or("");
            lines.push(format!("  {n} {meaning}"));
        }
    }
    lines.push(String::new());
    lines.push("env: TM_SERVER, TM_TOKEN, TM_CONFIG_DIR, TM_DATA_DIR".to_string());
    match value.get("server") {
        Some(Value::Null) | None => lines.push("server: unreachable or not configured".to_string()),
        Some(info) => {
            let server_name = info.get("name").and_then(Value::as_str).unwrap_or("?");
            let server_version = info.get("version").and_then(Value::as_str).unwrap_or("?");
            let server_protocol = info.get("protocol").and_then(Value::as_u64).unwrap_or(0);
            lines.push(format!(
                "server: {server_name} {server_version} protocol {server_protocol}"
            ));
            if let Some(caps) = info.get("capabilities").and_then(Value::as_array) {
                let names: Vec<&str> = caps.iter().filter_map(Value::as_str).collect();
                if !names.is_empty() {
                    lines.push(format!("capabilities: {}", names.join(", ")));
                }
            }
        }
    }
    lines.join("\n")
}
