//! Saves / todos / reminders actions for the TUI.

use tm_shell::state::{
    new_reminder_id, new_todo_id, remind_at_for_preset, save_reminders,
    save_saves, save_todos, snippet_from_message, toggle_pin as flip_pin,
    toggle_save as flip_save, toggle_todo as flip_todo, MessageTodo, Reminder, ReminderPreset,
};
use tm_shell::sync_bridge::Bridge;
use tm_shell::AppState;

use super::{now_ms, spawn_load_older, TOAST_MS};

fn open_messages(state: &AppState, bridge: &Bridge) -> Option<Vec<tm_proto::Message>> {
    let chat = state.open_chat_guid.clone()?;
    let guard = bridge.cache.lock().ok()?;
    guard.messages(&chat, 200, None).ok()
}

pub fn select_pending_message(state: &mut AppState, bridge: &Bridge) {
    let Some(msg_guid) = state.pending_select_message_guid.clone() else {
        return;
    };
    let Some(chat) = state.open_chat_guid.clone() else {
        return;
    };
    let msgs = {
        let Ok(guard) = bridge.cache.lock() else {
            return;
        };
        guard.messages(&chat, 500, None).unwrap_or_default()
    };
    if let Some(idx) = msgs.iter().position(|m| m.guid == msg_guid) {
        let from_bottom = msgs.len().saturating_sub(idx + 1);
        state.thread_sel_from_bottom = from_bottom;
        state.pending_select_message_guid = None;
        return;
    }
    if !state.loading_older {
        state.loading_older = true;
        spawn_load_older(bridge, chat);
    }
}

pub fn toggle_save(state: &mut AppState, bridge: &Bridge) {
    let Some(msgs) = open_messages(state, bridge) else {
        state.toast = Some(("Open a chat first".into(), now_ms() + TOAST_MS));
        return;
    };
    let Some(sel) =
        tm_shell::state::message_saves::selected_message_rev(&msgs, state.thread_sel_from_bottom)
    else {
        state.toast = Some(("No message to save".into(), now_ms() + TOAST_MS));
        return;
    };
    let now = now_ms();
    let (saved, _) = flip_save(
        &mut state.message_saves,
        &sel.guid,
        &sel.chat_guid,
        snippet_from_message(sel),
        now,
    );
    let _ = save_saves(&state.message_saves);
    state.toast = Some((
        if saved { "Saved message" } else { "Unsaved" }.into(),
        now + TOAST_MS,
    ));
}

pub fn toggle_pin(state: &mut AppState, bridge: &Bridge) {
    let Some(msgs) = open_messages(state, bridge) else {
        state.toast = Some(("Open a chat first".into(), now_ms() + TOAST_MS));
        return;
    };
    let Some(sel) =
        tm_shell::state::message_saves::selected_message_rev(&msgs, state.thread_sel_from_bottom)
    else {
        state.toast = Some(("No message selected".into(), now_ms() + TOAST_MS));
        return;
    };
    if !tm_shell::state::is_message_saved(&state.message_saves, &sel.guid) {
        state.toast = Some(("Save the message before pinning".into(), now_ms() + TOAST_MS));
        return;
    }
    let Some(on) = flip_pin(&mut state.message_saves, &sel.guid) else {
        return;
    };
    let _ = save_saves(&state.message_saves);
    state.toast = Some((
        if on { "Pinned in chat" } else { "Unpinned" }.into(),
        now_ms() + TOAST_MS,
    ));
}

pub fn add_todo(state: &mut AppState, bridge: &Bridge) {
    let chat_guid = match state.open_chat_guid.clone() {
        Some(g) => g,
        None => {
            state.toast = Some(("Open a chat first".into(), now_ms() + TOAST_MS));
            return;
        }
    };
    let msgs = open_messages(state, bridge).unwrap_or_default();
    let (message_guid, text) =
        if let Some(sel) = tm_shell::state::message_saves::selected_message_rev(
            &msgs,
            state.thread_sel_from_bottom,
        ) {
            (
                Some(sel.guid.clone()),
                snippet_from_message(sel),
            )
        } else {
            (None, format!("Follow up in {chat_guid}"))
        };
    let now = now_ms();
    let id = new_todo_id(now, state.message_todos.len());
    state.message_todos.push(MessageTodo {
        id,
        message_guid,
        chat_guid,
        text,
        done: false,
        created_ms: now,
        done_ms: None,
    });
    let _ = save_todos(&state.message_todos);
    state.toast = Some(("Todo added".into(), now + TOAST_MS));
}

pub fn toggle_todo(state: &mut AppState, id: &str) {
    let now = now_ms();
    if flip_todo(&mut state.message_todos, id, now).is_some() {
        let _ = save_todos(&state.message_todos);
    }
}

pub fn set_reminder(state: &mut AppState, bridge: &Bridge, preset: ReminderPreset) {
    let chat_guid = match state.open_chat_guid.clone() {
        Some(g) => g,
        None => {
            state.toast = Some(("Open a chat first".into(), now_ms() + TOAST_MS));
            return;
        }
    };
    let msgs = open_messages(state, bridge).unwrap_or_default();
    let (message_guid, text) =
        if let Some(sel) = tm_shell::state::message_saves::selected_message_rev(
            &msgs,
            state.thread_sel_from_bottom,
        ) {
            (
                Some(sel.guid.clone()),
                snippet_from_message(sel),
            )
        } else {
            (None, "Reminder".into())
        };
    let now = now_ms();
    let at = remind_at_for_preset(preset, now);
    let id = new_reminder_id(now, state.message_reminders.len());
    state.message_reminders.push(Reminder {
        id,
        message_guid,
        chat_guid,
        text,
        remind_at_ms: at,
        fired: false,
        dismissed: false,
    });
    let _ = save_reminders(&state.message_reminders);
    state.toast = Some((
        format!("Reminder set {}", tm_shell::state::preset_label(preset)),
        now + TOAST_MS,
    ));
}

pub fn dismiss_reminder(state: &mut AppState, id: &str) {
    if tm_shell::state::dismiss_reminder(&mut state.message_reminders, id) {
        let _ = save_reminders(&state.message_reminders);
        state.toast = Some(("Reminder dismissed".into(), now_ms() + TOAST_MS));
    }
}

pub fn handle_open_saved(state: &mut AppState) {
    state.overlay = Some(tm_shell::OverlayState::SavedMessages {
        filter: String::new(),
        selected: 0,
    });
}

pub fn handle_open_todos(state: &mut AppState) {
    state.overlay = Some(tm_shell::OverlayState::Todos {
        filter: String::new(),
        selected: 0,
    });
}

pub fn handle_open_reminders(state: &mut AppState) {
    state.overlay = Some(tm_shell::OverlayState::Reminders {
        filter: String::new(),
        selected: 0,
    });
}

pub fn handle_open_saved_hit(
    state: &mut AppState,
    bridge: &Bridge,
    chat_guid: String,
    message_guid: String,
) {
    state.pending_select_message_guid = Some(message_guid);
    state.open_chat_guid = Some(chat_guid);
    state.overlay = None;
    select_pending_message(state, bridge);
}

pub fn handle_open_todo_hit(
    state: &mut AppState,
    bridge: &Bridge,
    chat_guid: String,
    message_guid: Option<String>,
) {
    if let Some(g) = message_guid {
        state.pending_select_message_guid = Some(g);
    }
    state.open_chat_guid = Some(chat_guid);
    state.overlay = None;
    select_pending_message(state, bridge);
}
