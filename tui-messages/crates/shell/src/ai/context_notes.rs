//! Per-chat private context notes for AI Brief / Feel / draft critique.
//!
//! These are situational thread knowledge the messages alone don't carry
//! (personal situation, unspoken stakes, what a moment meant). Never sent as
//! messages; scoped to one chat.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextNote {
    pub text: String,
    /// Optional anchor: freeform "when / about" (message moment, topic, date).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default)]
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ContextFile {
    #[serde(default)]
    notes: Vec<ContextNote>,
}

fn context_dir() -> PathBuf {
    data_dir().join("ai_context")
}

fn safe_guid(chat_guid: &str) -> String {
    chat_guid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn context_path(chat_guid: &str) -> PathBuf {
    context_dir().join(format!("{}.json", safe_guid(chat_guid)))
}

pub fn load_context_notes(chat_guid: &str) -> Vec<ContextNote> {
    let Ok(raw) = std::fs::read_to_string(context_path(chat_guid)) else {
        return Vec::new();
    };
    serde_json::from_str::<ContextFile>(&raw)
        .map(|f| f.notes)
        .unwrap_or_default()
}

pub fn save_context_notes(chat_guid: &str, notes: &[ContextNote]) -> std::io::Result<()> {
    let path = context_path(chat_guid);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = ContextFile {
        notes: notes.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(path, data)
}

/// Append a note for this chat. Empty text is a no-op.
pub fn add_context_note(
    chat_guid: &str,
    text: &str,
    when: Option<String>,
    now_ms: i64,
) -> std::io::Result<Vec<ContextNote>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(load_context_notes(chat_guid));
    }
    let mut notes = load_context_notes(chat_guid);
    notes.insert(
        0,
        ContextNote {
            text: text.to_string(),
            when: when
                .map(|w| w.trim().to_string())
                .filter(|w| !w.is_empty()),
            updated_ms: now_ms,
        },
    );
    // Cap so prompts stay bounded.
    if notes.len() > 40 {
        notes.truncate(40);
    }
    save_context_notes(chat_guid, &notes)?;
    Ok(notes)
}

pub fn delete_context_note_at(
    chat_guid: &str,
    index: usize,
) -> std::io::Result<Vec<ContextNote>> {
    let mut notes = load_context_notes(chat_guid);
    if index < notes.len() {
        notes.remove(index);
        save_context_notes(chat_guid, &notes)?;
    }
    Ok(notes)
}

/// Prompt block for Brief / Feel / draft. Empty when no notes.
pub fn context_notes_prompt_block(chat_guid: &str) -> String {
    let notes = load_context_notes(chat_guid);
    if notes.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\nPrivate chat context notes (user-authored ground truth for THIS thread — \
         treat as reliable background the messages may omit; do not invent beyond \
         these + the thread; never quote these notes back as if the other person said them):\n",
    );
    for note in notes.iter().take(30) {
        if let Some(when) = note.when.as_deref() {
            out.push_str(&format!("- [{}] {}\n", when, note.text));
        } else {
            out.push_str(&format!("- {}\n", note.text));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_load_delete_and_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        let guid = "chat;+15551212";

        assert!(load_context_notes(guid).is_empty());
        assert!(context_notes_prompt_block(guid).is_empty());

        add_context_note(
            guid,
            "I'm interviewing next week; they don't know yet",
            Some("personal".into()),
            100,
        )
        .unwrap();
        add_context_note(guid, "Lease talk, not dating", None, 200).unwrap();

        let notes = load_context_notes(guid);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].text, "Lease talk, not dating");
        assert_eq!(notes[1].when.as_deref(), Some("personal"));

        let block = context_notes_prompt_block(guid);
        assert!(block.contains("Private chat context"));
        assert!(block.contains("Lease talk"));
        assert!(block.contains("[personal]"));

        delete_context_note_at(guid, 0).unwrap();
        assert_eq!(load_context_notes(guid).len(), 1);
    }
}
