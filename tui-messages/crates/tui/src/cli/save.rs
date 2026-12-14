//! `tm save` — list / add / remove saved messages.

use serde_json::json;
use tm_shell::state::{load_saves, save_saves, snippet_from_message, SaveRecord};

use crate::args::SaveCmd;

use super::common::{
    connect, fail, fetch_all_chats, print_json, print_text, resolve_chat, CliError,
};

pub async fn run(cmd: &SaveCmd, json: bool) -> anyhow::Result<()> {
    match exec(cmd).await {
        Ok(value) => {
            if json {
                if let Err(err) = print_json(&value) {
                    fail(err.exit, &err.message, true);
                }
            } else if let Err(err) = print_text(&format_text(cmd, &value)) {
                fail(err.exit, &err.message, false);
            }
            Ok(())
        }
        Err(err) => fail(err.exit, &err.message, json),
    }
}

async fn exec(cmd: &SaveCmd) -> Result<serde_json::Value, CliError> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    match cmd {
        SaveCmd::List => {
            let saves = load_saves();
            Ok(json!({ "saves": saves }))
        }
        SaveCmd::Add { chat, message_guid } => {
            let (client, _) = connect()?;
            let chat_guid = resolve_chat_guid(&client, chat).await?;
            let (msg_guid, snippet) = resolve_message(&client, &chat_guid, message_guid.as_deref())
                .await?;
            let mut saves = load_saves();
            let exists = saves.iter().any(|s| s.message_guid == msg_guid);
            let record = SaveRecord {
                message_guid: msg_guid.clone(),
                chat_guid: chat_guid.clone(),
                snippet,
                saved_ms: now_ms,
                pinned_in_chat: false,
            };
            if exists {
                if let Some(s) = saves.iter_mut().find(|s| s.message_guid == msg_guid) {
                    *s = record.clone();
                }
            } else {
                saves.push(record.clone());
            }
            save_saves(&saves).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            Ok(json!({ "saved": true, "record": record, "saves": saves }))
        }
        SaveCmd::Remove { message_guid } => {
            let mut saves = load_saves();
            let before = saves.len();
            saves.retain(|s| s.message_guid != *message_guid);
            if saves.len() != before {
                save_saves(&saves).map_err(|e| CliError::error(format!("save failed: {e}")))?;
            }
            Ok(json!({ "removed": message_guid, "saves": saves }))
        }
    }
}

async fn resolve_chat_guid(
    client: &tm_client::Client,
    chat: &str,
) -> Result<String, CliError> {
    match fetch_all_chats(client).await {
        Ok(chats) => Ok(resolve_chat(&chats, chat)?.guid.clone()),
        Err(_) if looks_like_guid(chat) => Ok(chat.to_string()),
        Err(e) => Err(e),
    }
}

async fn resolve_message(
    client: &tm_client::Client,
    chat_guid: &str,
    message_guid: Option<&str>,
) -> Result<(String, String), CliError> {
    let messages = super::history::fetch_messages(client, chat_guid, 200).await?;
    let msg = if let Some(g) = message_guid {
        messages
            .iter()
            .find(|m| m.guid == g)
            .ok_or_else(|| CliError::error(format!("message not found: {g}")))?
    } else {
        messages
            .last()
            .ok_or_else(|| CliError::error("no messages in chat"))?
    };
    Ok((msg.guid.clone(), snippet_from_message(msg)))
}

fn looks_like_guid(s: &str) -> bool {
    s.contains(';') || s.len() > 20
}

fn format_text(cmd: &SaveCmd, value: &serde_json::Value) -> String {
    match cmd {
        SaveCmd::List => {
            let saves: Vec<SaveRecord> =
                serde_json::from_value(value["saves"].clone()).unwrap_or_default();
            if saves.is_empty() {
                "No saved messages.".into()
            } else {
                saves
                    .iter()
                    .map(|s| {
                        format!(
                            "{} · {} {}",
                            s.chat_guid,
                            if s.pinned_in_chat { "📌" } else { "★" },
                            s.snippet
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        SaveCmd::Add { .. } => {
            if value["saved"].as_bool() == Some(true) {
                format!("Saved: {}", value["record"]["snippet"])
            } else {
                "Already saved (toggled off).".into()
            }
        }
        SaveCmd::Remove { .. } => format!("Removed save {}", value["removed"]),
    }
}