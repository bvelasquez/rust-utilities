//! Client-local saved / pinned messages (`message_saves.json`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;
use tm_proto::Message;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SaveRecord {
    pub message_guid: String,
    pub chat_guid: String,
    pub snippet: String,
    pub saved_ms: i64,
    #[serde(default)]
    pub pinned_in_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SavesFile {
    #[serde(default)]
    saves: Vec<SaveRecord>,
}

pub fn saves_path() -> PathBuf {
    data_dir().join("message_saves.json")
}

pub fn load_saves() -> Vec<SaveRecord> {
    let path = saves_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<SavesFile>(&raw)
        .map(|f| f.saves)
        .unwrap_or_default()
}

pub fn save_saves(records: &[SaveRecord]) -> std::io::Result<()> {
    let file = SavesFile {
        saves: records.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    let path = saves_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, data)
}

pub fn snippet_from_message(msg: &Message) -> String {
    let t = msg.text.trim();
    let base = if !t.is_empty() {
        t.to_string()
    } else {
        msg.attachments
            .first()
            .and_then(|a| a.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "[attachment]".into())
    };
    truncate_snippet(&base, 160)
}

pub fn truncate_snippet(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    let short: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{short}…")
}

pub fn saves_for_chat<'a>(saves: &'a [SaveRecord], chat_guid: &str) -> Vec<&'a SaveRecord> {
    saves
        .iter()
        .filter(|s| s.chat_guid == chat_guid)
        .collect()
}

pub fn is_message_saved(saves: &[SaveRecord], message_guid: &str) -> bool {
    saves.iter().any(|s| s.message_guid == message_guid)
}

pub fn pin_status(saves: &[SaveRecord], message_guid: &str) -> bool {
    saves
        .iter()
        .find(|s| s.message_guid == message_guid)
        .is_some_and(|s| s.pinned_in_chat)
}

/// Toggle save for a message. Returns `(now_saved, record)` when added.
pub fn toggle_save(
    saves: &mut Vec<SaveRecord>,
    message_guid: &str,
    chat_guid: &str,
    snippet: String,
    now_ms: i64,
) -> (bool, Option<SaveRecord>) {
    if let Some(pos) = saves.iter().position(|s| s.message_guid == message_guid) {
        saves.remove(pos);
        (false, None)
    } else {
        let record = SaveRecord {
            message_guid: message_guid.to_string(),
            chat_guid: chat_guid.to_string(),
            snippet,
            saved_ms: now_ms,
            pinned_in_chat: false,
        };
        saves.push(record.clone());
        (true, Some(record))
    }
}

pub fn toggle_pin(saves: &mut Vec<SaveRecord>, message_guid: &str) -> Option<bool> {
    let rec = saves.iter_mut().find(|s| s.message_guid == message_guid)?;
    rec.pinned_in_chat = !rec.pinned_in_chat;
    Some(rec.pinned_in_chat)
}

pub fn selected_message_rev<'a>(
    messages: &'a [Message],
    sel_from_bottom: usize,
) -> Option<&'a Message> {
    if messages.is_empty() {
        return None;
    }
    let idx = sel_from_bottom.min(messages.len() - 1);
    messages.iter().rev().nth(idx)
}