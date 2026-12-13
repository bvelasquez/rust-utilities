//! `tm marks` — list or set server-synced spam/blocked contacts.

use serde_json::json;
use tm_proto::MarkStatus;
use tm_shell::state::marks::mark_handle;

use crate::args::MarksCmd;

use super::common::{
    connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError,
};

pub async fn run(cmd: &MarksCmd, json: bool) -> anyhow::Result<()> {
    match exec(cmd).await {
        Ok(value) => {
            if json {
                if let Err(err) = print_json(&value) {
                    fail(err.exit, &err.message, true);
                }
            } else if let Err(err) = print_text(&format_text(&value)) {
                fail(err.exit, &err.message, false);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

async fn exec(cmd: &MarksCmd) -> Result<serde_json::Value, CliError> {
    let (client, _) = connect()?;
    match cmd {
        MarksCmd::List => {
            let page = client
                .marks_snapshot()
                .await
                .map_err(super::common::from_client)?;
            Ok(json!({ "marks": page }))
        }
        MarksCmd::Set { chat, status } => {
            let status = parse_status(status)?;
            let handle = resolve_handle(&client, chat).await?;
            let written = client
                .put_mark(&handle, status)
                .await
                .map_err(super::common::from_client)?;
            Ok(json!({
                "handle": written.handle,
                "status": written.status,
                "updated_ms": written.updated_ms,
            }))
        }
    }
}

fn parse_status(raw: &str) -> Result<MarkStatus, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "spam" => Ok(MarkStatus::Spam),
        "blocked" => Ok(MarkStatus::Blocked),
        "clear" => Ok(MarkStatus::Clear),
        _ => Err(CliError::error("status must be spam, blocked, or clear")),
    }
}

async fn resolve_handle(client: &tm_client::Client, chat: &str) -> Result<String, CliError> {
    let chats = fetch_all_chats(client).await?;
    if let Ok(found) = resolve_chat(&chats, chat) {
        return mark_handle(found).ok_or_else(|| {
            CliError::error("only a direct chat with a phone or email can be marked")
        });
    }
    tm_proto::normalize_handle(chat)
        .ok_or_else(|| CliError::not_found("chat not found, and that is not a phone or email"))
}

fn format_text(value: &serde_json::Value) -> String {
    if let Some(marks) = value.get("marks").and_then(|m| m.as_array()) {
        if marks.is_empty() {
            return "no spam or blocked contacts".into();
        }
        return marks
            .iter()
            .map(|mark| {
                format!(
                    "{}  {}",
                    mark["status"].as_str().unwrap_or("?"),
                    mark["handle"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    format!(
        "{} {}",
        value["status"].as_str().unwrap_or("updated"),
        value["handle"].as_str().unwrap_or("")
    )
}
