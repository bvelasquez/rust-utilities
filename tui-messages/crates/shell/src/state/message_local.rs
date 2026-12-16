//! Shared UI helpers for saves / todos / reminders.

use tm_proto::Message;

use super::app_state::AppState;
use super::message_reminders::{drain_due, save_reminders, try_notify_send};
use super::message_saves::{truncate_snippet, SaveRecord};

/// Fire due reminders: desktop notify + toast lines. Persists when any fire.
pub fn tick_reminder_due(state: &mut AppState, now_ms: i64) -> Vec<String> {
    let fired = drain_due(&mut state.message_reminders, now_ms);
    if fired.is_empty() {
        return Vec::new();
    }
    let mut toasts = Vec::new();
    for r in &fired {
        let body = truncate_snippet(&r.text, 120);
        try_notify_send("tm reminder", &body);
        toasts.push(format!("Reminder: {body}"));
    }
    let _ = save_reminders(&state.message_reminders);
    toasts
}

pub struct SelectedMessage<'a> {
    pub msg: &'a Message,
    pub snippet: String,
}

pub fn selected_in_open_chat<'a>(
    state: &AppState,
    messages: &'a [Message],
) -> Option<SelectedMessage<'a>> {
    let chat = state.open_chat_guid.as_deref()?;
    if messages.is_empty() {
        return None;
    }
    let msg = super::message_saves::selected_message_rev(messages, state.thread_sel_from_bottom)?;
    if msg.chat_guid != chat {
        // Cache messages are always for open chat; trust index.
    }
    let snippet = super::message_saves::snippet_from_message(msg);
    Some(SelectedMessage { msg, snippet })
}

pub fn chat_title_for(chats: &[tm_proto::Chat], guid: &str) -> String {
    chats
        .iter()
        .find(|c| c.guid == guid)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| guid.chars().take(16).collect())
}

/// Pinned strip click target: jump to message guid.
pub fn save_record_for_message<'a>(
    saves: &'a [SaveRecord],
    message_guid: &str,
) -> Option<&'a SaveRecord> {
    saves.iter().find(|s| s.message_guid == message_guid)
}
