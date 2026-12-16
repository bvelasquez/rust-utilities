use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{Action, AppState, OverlayState};
use tm_client::SendTarget;
use tm_shell::state::composer_edit;

use crate::viewmodel::Focus;

#[derive(Debug, Clone, Default)]
pub struct OverlayChoice {
    pub chat_guid: Option<String>,
    pub handle: Option<String>,
    pub message_guid: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct KeyContext {
    pub chat_count: usize,
    pub filtered_guids: Vec<String>,
    pub overlay_choices: Vec<OverlayChoice>,
    pub failed_client_ids: Vec<String>,
    /// Selected bubble key in the open thread (for reply).
    pub selected_bubble_key: Option<String>,
}

pub fn handle_key(state: &mut AppState, key: KeyEvent, ctx: &KeyContext) -> Vec<Action> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let super_key = key.modifiers.contains(KeyModifiers::SUPER);

    if ctrl && key.code == KeyCode::Char('c') && !shift {
        return handle_ctrl_c(state);
    }
    if ctrl && key.code == KeyCode::Char('d') {
        return vec![Action::Quit];
    }

    // Clipboard: Ctrl/Cmd+V paste; Ctrl/Cmd+Shift+C or `y` (thread) copy.
    if matches!(key.code, KeyCode::Char('v') | KeyCode::Char('V'))
        && (ctrl || super_key)
        && state.overlay.is_none()
    {
        return vec![Action::PasteClipboard];
    }
    if matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        && shift
        && (ctrl || super_key)
        && state.overlay.is_none()
    {
        return vec![Action::CopySelectedMessage];
    }

    // Font size + refresh work even in composer.
    if ctrl {
        match key.code {
            KeyCode::Char('=') | KeyCode::Char('+') => return vec![Action::ZoomIn],
            KeyCode::Char('-') | KeyCode::Char('_') => return vec![Action::ZoomOut],
            KeyCode::Char('r') => return vec![Action::Refresh],
            KeyCode::Char('g') | KeyCode::Char('G') => {
                return request_draft_critique(state);
            }
            _ => {}
        }
    }
    if matches!(key.code, KeyCode::F(5)) {
        return vec![Action::Refresh];
    }

    if state.overlay.is_some() {
        return handle_overlay_key(state, key, ctx);
    }

    if ctrl && shift {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                if let Some(id) = state.agent_pending.first().map(|e| e.client_id.clone()) {
                    return vec![Action::ApproveAgentPending(id)];
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                if let Some(id) = state.agent_pending.first().map(|e| e.client_id.clone()) {
                    return vec![Action::RejectAgentPending(id)];
                }
            }
            _ => {}
        }
    }

    // Ctrl-T: attach composer text as a local file path. Works from any focus,
    // so you don't have to be sitting in the composer to attach a file.
    if ctrl && matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T')) {
        let path = state.composer_text.trim().to_string();
        if !path.is_empty() {
            state.composer_text.clear();
            state.composer_cursor = 0;
            return vec![Action::AttachFile(path)];
        }
        return vec![Action::ShowToast(
            "Type a file path in the composer, then press Ctrl-T".into(),
        )];
    }

    // Shift+T opens a read-only peek. Composer still types a capital T.
    if shift
        && !ctrl
        && !super_key
        && matches!(key.code, KeyCode::Char('T'))
        && state.focus != Focus::Composer
    {
        state.overlay = Some(OverlayState::Tone);
        return vec![Action::ShowToast("Edit Tone in tm-gui".into())];
    }

    // Shift+C — private chat context notes (edit in tm-gui).
    if shift
        && !ctrl
        && !super_key
        && matches!(key.code, KeyCode::Char('C'))
        && state.focus != Focus::Composer
    {
        return open_context_notes_overlay(state);
    }

    match state.focus {
        Focus::ChatList => handle_chat_list(state, key, ctx),
        Focus::Thread => handle_thread(state, key, ctx),
        Focus::Composer => handle_composer(state, key),
    }
}

fn handle_ctrl_c(state: &mut AppState) -> Vec<Action> {
    if state.focus == Focus::Composer && !state.composer_text.is_empty() {
        if state.quit_armed {
            return vec![Action::Quit];
        }
        state.quit_armed = true;
        return vec![Action::ShowToast("Press Ctrl-C again to quit".into())];
    }
    vec![Action::Quit]
}

fn handle_chat_list(state: &mut AppState, key: KeyEvent, ctx: &KeyContext) -> Vec<Action> {
    if state.filter_active {
        return handle_filter_keys(state, key, ctx);
    }

    let mut actions = Vec::new();
    match (key.modifiers, key.code) {
        (_, KeyCode::Char('/')) => {
            state.filter_active = true;
        }
        (m, KeyCode::Char('n')) if !m.contains(KeyModifiers::CONTROL) => {
            state.overlay = Some(OverlayState::NewMessage {
                to_input: String::new(),
                selected: 0,
            });
        }
        (m, KeyCode::Char('k')) if m.contains(KeyModifiers::CONTROL) => {
            state.overlay = Some(OverlayState::QuickSwitcher {
                query: String::new(),
                selected: 0,
            });
        }
        (_, KeyCode::Char('U')) => {
            if !typing_in_filter(state) {
                state.overlay = Some(OverlayState::NeedsYou {
                    filter: String::new(),
                    selected: 0,
                    show_ignored: false,
                });
            }
        }
        (_, KeyCode::Char('S')) => {
            if !typing_in_filter(state) {
                state.overlay = Some(OverlayState::Spam { selected: 0 });
            }
        }
        (_, KeyCode::Char('V')) => {
            if !typing_in_filter(state) {
                actions.push(Action::OpenSavedMessages);
            }
        }
        (_, KeyCode::Char('L')) => {
            if !typing_in_filter(state) {
                actions.push(Action::OpenTodos);
            }
        }
        (_, KeyCode::Char('@')) => {
            if !typing_in_filter(state) {
                actions.push(Action::OpenReminders);
            }
        }
        (m, KeyCode::Char('A')) if m.contains(KeyModifiers::SHIFT) && !typing_in_filter(state) => {
            if !state.agent_pending.is_empty() {
                state.overlay = Some(OverlayState::AgentPending { selected: 0 });
            } else {
                actions.push(Action::ShowToast("No agent sends pending".into()));
            }
        }
        (_, KeyCode::Char(']')) => {
            if !typing_in_filter(state) && !state.ready_replies.is_empty() {
                state.ready_reply_cursor =
                    (state.ready_reply_cursor + 1) % state.ready_replies.len();
                let title = state.ready_replies[state.ready_reply_cursor]
                    .chat_title
                    .clone();
                actions.push(Action::ShowToast(format!(
                    "Ready reply {}/{} · {title}",
                    state.ready_reply_cursor + 1,
                    state.ready_replies.len()
                )));
            }
        }
        (_, KeyCode::Char('[')) => {
            if !typing_in_filter(state) && !state.ready_replies.is_empty() {
                if state.ready_reply_cursor == 0 {
                    state.ready_reply_cursor = state.ready_replies.len() - 1;
                } else {
                    state.ready_reply_cursor -= 1;
                }
                let title = state.ready_replies[state.ready_reply_cursor]
                    .chat_title
                    .clone();
                actions.push(Action::ShowToast(format!(
                    "Ready reply {}/{} · {title}",
                    state.ready_reply_cursor + 1,
                    state.ready_replies.len()
                )));
            }
        }
        (m, KeyCode::Char('y'))
            if m.contains(KeyModifiers::CONTROL) && !typing_in_filter(state) =>
        {
            if !state.ready_replies.is_empty() {
                actions.push(Action::SendReadyReply);
            }
        }
        (m, KeyCode::Char('x'))
            if m.contains(KeyModifiers::CONTROL) && !typing_in_filter(state) =>
        {
            if !state.ready_replies.is_empty() {
                actions.push(Action::DiscardReadyReply);
            }
        }
        (_, KeyCode::Char('?')) => {
            state.overlay = Some(OverlayState::Help);
        }
        (_, KeyCode::Char('+') | KeyCode::Char('=')) => {
            if !typing_in_filter(state) {
                actions.push(Action::ZoomIn);
            }
        }
        (_, KeyCode::Char('-')) => {
            if !typing_in_filter(state) {
                actions.push(Action::ZoomOut);
            }
        }
        (_, KeyCode::Char('q')) => {
            if !typing_in_filter(state) {
                actions.push(Action::Quit);
            }
        }
        (_, KeyCode::Char('R')) => {
            if !typing_in_filter(state) {
                actions.push(Action::Refresh);
            }
        }
        (m, KeyCode::Char('f')) if !m.contains(KeyModifiers::CONTROL) => {
            if !typing_in_filter(state) {
                state.noise_filter = state.noise_filter.cycle();
                state.list_cursor = 0;
                actions.push(Action::PersistNoiseFilter);
                actions.push(Action::ShowToast(state.noise_filter.toast_label().into()));
            }
        }
        (_, KeyCode::Char('*')) => {
            if !typing_in_filter(state) {
                actions.extend(toggle_favorite_action(state));
            }
        }
        (_, KeyCode::Char('#')) => {
            if !typing_in_filter(state) {
                actions.extend(toggle_noise_action(state));
            }
        }
        (_, KeyCode::Char('a')) => {
            if !typing_in_filter(state) {
                actions.extend(toggle_ai_strip(state));
            }
        }
        (_, KeyCode::Char('e')) => {
            if !typing_in_filter(state) {
                actions.extend(activate_feel_mode(state));
            }
        }
        (_, KeyCode::Char('F')) => {
            if !typing_in_filter(state) {
                actions.extend(open_facts_overlay(state));
            }
        }
        (_, KeyCode::Char('j') | KeyCode::Down) => {
            move_list(state, 1, ctx.chat_count);
            push_open_chat(&mut actions, state, ctx);
        }
        (_, KeyCode::Char('k') | KeyCode::Up) => {
            move_list(state, -1, ctx.chat_count);
            push_open_chat(&mut actions, state, ctx);
        }
        (_, KeyCode::Char('g')) => {
            state.list_cursor = 0;
            push_open_chat(&mut actions, state, ctx);
        }
        (_, KeyCode::Char('G')) => {
            if ctx.chat_count > 0 {
                state.list_cursor = ctx.chat_count - 1;
                push_open_chat(&mut actions, state, ctx);
            }
        }
        (_, KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right) => {
            if let Some(guid) = state.selected_chat_guid.clone() {
                actions.push(Action::OpenChat(guid));
                state.focus = Focus::Composer;
            }
        }
        (_, KeyCode::Tab) if state.open_chat_guid.is_some() => {
            state.focus = Focus::Thread;
        }
        _ => {}
    }
    actions
}

fn handle_filter_keys(state: &mut AppState, key: KeyEvent, ctx: &KeyContext) -> Vec<Action> {
    match key.code {
        KeyCode::Esc => {
            state.filter_active = false;
        }
        KeyCode::Backspace => {
            state.chat_filter.pop();
            state.list_cursor = 0;
        }
        KeyCode::Enter => {
            state.filter_active = false;
        }
        KeyCode::Down => {
            move_list(state, 1, ctx.chat_count);
        }
        KeyCode::Up => {
            move_list(state, -1, ctx.chat_count);
        }
        KeyCode::Char(c) => {
            if c == 'j' {
                move_list(state, 1, ctx.chat_count);
            } else if c == 'k' {
                move_list(state, -1, ctx.chat_count);
            } else {
                state.chat_filter.push(c);
                state.list_cursor = 0;
            }
        }
        _ => {}
    }
    Vec::new()
}

fn handle_thread(state: &mut AppState, key: KeyEvent, ctx: &KeyContext) -> Vec<Action> {
    let mut actions = Vec::new();
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    match key.code {
        // j/k select among messages (copy target). PgUp/PgDn still line-scroll.
        KeyCode::Char('j') | KeyCode::Down => {
            actions.push(Action::NudgeThreadSelection { delta: 1 });
        }
        KeyCode::Char('k') | KeyCode::Up => {
            actions.push(Action::NudgeThreadSelection { delta: -1 });
        }
        KeyCode::PageDown => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(10);
        }
        KeyCode::PageUp => {
            state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(10);
        }
        KeyCode::Home => {
            state.scroll_from_bottom = usize::MAX / 2;
            state.thread_sel_from_bottom = usize::MAX / 4;
            actions.push(Action::NudgeThreadSelection { delta: 0 });
        }
        KeyCode::End => {
            state.scroll_from_bottom = 0;
            state.thread_sel_from_bottom = 0;
        }
        KeyCode::Tab | KeyCode::Esc => {
            cycle_focus(state);
        }
        KeyCode::Char('?') => {
            state.overlay = Some(OverlayState::Help);
        }
        KeyCode::Char('+') | KeyCode::Char('=') => {
            actions.push(Action::ZoomIn);
        }
        KeyCode::Char('-') => {
            actions.push(Action::ZoomOut);
        }
        KeyCode::Char('q') => {
            actions.push(Action::Quit);
        }
        KeyCode::Char('R') => {
            actions.push(Action::Refresh);
        }
        KeyCode::Char('r') => {
            if let Some(cid) = ctx_first_failed(ctx) {
                actions.push(Action::RetrySend(cid));
            }
        }
        KeyCode::Char('O') => {
            actions.push(Action::SaveAttachment);
        }
        KeyCode::Char('o') => {
            actions.push(Action::OpenAttachment);
        }
        KeyCode::Char('T') => {
            if let Some(guid) = ctx.selected_bubble_key.clone() {
                actions.push(Action::SetReplyTarget { message_guid: guid });
            }
        }
        KeyCode::Char('y') if shift => {
            actions.push(Action::CopySelectedMessageFull);
        }
        KeyCode::Char('y') => {
            actions.push(Action::CopySelectedMessage);
        }
        KeyCode::Char('c') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            // `c` = copy code / message (same as y smart yank).
            actions.push(Action::CopySelectedMessage);
        }
        KeyCode::Char('*') => {
            actions.extend(toggle_favorite_action(state));
        }
        KeyCode::Char('a') => {
            actions.extend(toggle_ai_strip(state));
        }
        KeyCode::Char('e') => {
            actions.extend(activate_feel_mode(state));
        }
        KeyCode::Char('F') => {
            actions.extend(open_facts_overlay(state));
        }
        KeyCode::Char('s') => {
            actions.push(Action::ToggleSaveSelectedMessage);
        }
        KeyCode::Char('p') => {
            actions.push(Action::TogglePinSelectedMessage);
        }
        KeyCode::Char('d') => {
            actions.push(Action::AddTodoFromSelected);
        }
        KeyCode::Char('H') => {
            actions.push(Action::SetReminderOnSelected {
                preset: tm_shell::state::ReminderPreset::OneHour,
            });
        }
        KeyCode::Char('M') => {
            actions.push(Action::SetReminderOnSelected {
                preset: tm_shell::state::ReminderPreset::TomorrowMorning,
            });
        }
        KeyCode::Char('S') if shift => {
            actions.push(Action::SetOpenChatMark(tm_proto::MarkStatus::Spam));
        }
        KeyCode::Char('B') if shift => {
            actions.push(Action::SetOpenChatMark(tm_proto::MarkStatus::Blocked));
        }
        KeyCode::Char('1') | KeyCode::Char('2') | KeyCode::Char('3') => {
            if let Some(idx) = reply_chip_index(key.code) {
                actions.extend(fill_suggested_reply(state, idx));
            }
        }
        _ => {}
    }
    actions
}

fn handle_composer(state: &mut AppState, key: KeyEvent) -> Vec<Action> {
    let mut actions = Vec::new();
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

    match key.code {
        KeyCode::Enter if !(shift || alt || ctrl) => {
            let body = state.composer_text.trim().to_string();
            if !body.is_empty() {
                let target = if let Some(ref g) = state.open_chat_guid {
                    SendTarget::Chat(g.clone())
                } else if let Some(ref h) = state.draft_to {
                    SendTarget::To(h.clone())
                } else {
                    return actions;
                };
                let text = if let Some(ref rt) = state.reply_target {
                    tm_shell::state::prepend_soft_quote(&body, rt)
                } else {
                    body
                };
                state.reply_target = None;
                actions.push(Action::SendMessage {
                    target,
                    text,
                    send_at_ms: None,
                });
                state.composer_text.clear();
                state.composer_cursor = 0;
                return actions;
            }
        }
        KeyCode::Esc => {
            if state.reply_target.is_some() {
                actions.push(Action::ClearReplyTarget);
            } else {
                state.focus = Focus::Thread;
            }
        }
        KeyCode::Char('q') if ctrl => {
            actions.push(Action::Quit);
        }
        KeyCode::Tab => cycle_focus(state),
        KeyCode::Backspace => {
            composer_edit::backspace(&mut state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Delete => {
            composer_edit::delete_forward(&mut state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Left if ctrl => {
            composer_edit::move_word_left(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Right if ctrl => {
            composer_edit::move_word_right(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Left if alt => {
            composer_edit::move_word_left(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Right if alt => {
            composer_edit::move_word_right(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Left => composer_edit::move_left(&mut state.composer_cursor),
        KeyCode::Right => {
            composer_edit::move_right(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Home if ctrl => composer_edit::move_home(&mut state.composer_cursor),
        KeyCode::End if ctrl => {
            composer_edit::move_end(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Home => composer_edit::move_home(&mut state.composer_cursor),
        KeyCode::End => composer_edit::move_end(&state.composer_text, &mut state.composer_cursor),
        KeyCode::Char('a') if ctrl => composer_edit::move_home(&mut state.composer_cursor),
        KeyCode::Char('e') if ctrl => {
            composer_edit::move_end(&state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Char('w') if ctrl => composer_edit::delete_word_backward(
            &mut state.composer_text,
            &mut state.composer_cursor,
        ),
        KeyCode::Char('u') if ctrl => {
            composer_edit::clear_line(&mut state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Char('y') if ctrl => {
            actions.push(Action::CopySelectedMessage);
        }
        KeyCode::Char('j') if shift || alt || ctrl => {
            composer_edit::insert_newline(&mut state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Enter if shift || alt || ctrl => {
            composer_edit::insert_newline(&mut state.composer_text, &mut state.composer_cursor)
        }
        KeyCode::Char('1') | KeyCode::Char('2') | KeyCode::Char('3')
            if !ctrl && state.composer_text.is_empty() && state.ai.strip_visible =>
        {
            if let Some(idx) = reply_chip_index(key.code) {
                actions.extend(fill_suggested_reply(state, idx));
            }
        }
        KeyCode::Char(c) if !ctrl => {
            composer_edit::insert_char(&mut state.composer_text, &mut state.composer_cursor, c);
            state.quit_armed = false;
        }
        _ => {}
    }
    state.note_composer_if_blank();
    actions
}

fn handle_overlay_key(state: &mut AppState, key: KeyEvent, ctx: &KeyContext) -> Vec<Action> {
    let mut actions = Vec::new();
    if matches!(state.overlay, Some(OverlayState::DraftReview)) {
        match key.code {
            KeyCode::Esc => {
                state.overlay = None;
            }
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                if state
                    .ai
                    .draft_review
                    .rewrite
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    actions.push(Action::ApplyDraftRewrite);
                }
                state.overlay = None;
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::Facts { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up => bump_overlay_selection(state, -1),
            KeyCode::Down => bump_overlay_selection(state, 1),
            KeyCode::Char('k') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                bump_overlay_selection(state, -1);
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                bump_overlay_selection(state, 1);
            }
            KeyCode::Backspace => {
                if let Some(OverlayState::Facts {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.pop();
                    *selected = 0;
                }
            }
            KeyCode::Char('y') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                actions.push(Action::CopySelectedFact);
            }
            KeyCode::Enter => {
                actions.push(Action::CopySelectedFact);
                state.overlay = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::Facts {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.push(c);
                    *selected = 0;
                }
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::Dossier { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up => bump_overlay_selection(state, -1),
            KeyCode::Down => bump_overlay_selection(state, 1),
            KeyCode::Backspace => {
                if let Some(OverlayState::Dossier {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.pop();
                    *selected = 0;
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::Dossier {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.push(c);
                    *selected = 0;
                }
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::ContextNotes { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up => bump_overlay_selection(state, -1),
            KeyCode::Down => bump_overlay_selection(state, 1),
            KeyCode::Backspace => {
                if let Some(OverlayState::ContextNotes {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.pop();
                    *selected = 0;
                }
            }
            KeyCode::Char('y') => {
                actions.push(Action::CopySelectedContextNote);
            }
            KeyCode::Enter => {
                actions.push(Action::CopySelectedContextNote);
                state.overlay = None;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::ContextNotes {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.push(c);
                    *selected = 0;
                }
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::NeedsYou { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up | KeyCode::Char('k') => bump_overlay_selection(state, -1),
            KeyCode::Down | KeyCode::Char('j') => bump_overlay_selection(state, 1),
            KeyCode::Backspace => {
                if let Some(OverlayState::NeedsYou {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.pop();
                    *selected = 0;
                }
            }
            KeyCode::Char('1') => {
                actions.push(Action::ToggleNeedsYouKind(
                    tm_client::NeedsYouKindKey::Waiting,
                ));
            }
            KeyCode::Char('2') => {
                actions.push(Action::ToggleNeedsYouKind(
                    tm_client::NeedsYouKindKey::Promised,
                ));
            }
            KeyCode::Char('3') => {
                actions.push(Action::ToggleNeedsYouKind(tm_client::NeedsYouKindKey::Cold));
            }
            KeyCode::Char('4') => {
                actions.push(Action::ToggleNeedsYouKind(
                    tm_client::NeedsYouKindKey::Noise,
                ));
            }
            KeyCode::Char('[') => {
                actions.push(Action::CycleNeedsYouAge { forward: false });
            }
            KeyCode::Char(']') => {
                actions.push(Action::CycleNeedsYouAge { forward: true });
            }
            KeyCode::Char('i') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::NeedsYou {
                    show_ignored,
                    selected,
                    ..
                }) = state.overlay.as_mut()
                {
                    *show_ignored = !*show_ignored;
                    *selected = 0;
                }
            }
            KeyCode::Char('h') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::NeedsYou { selected, .. }) = state.overlay.as_ref() {
                    let sel = *selected;
                    if let Some(choice) = ctx.overlay_choices.get(sel) {
                        if let Some(ref g) = choice.chat_guid {
                            actions.push(Action::SnoozeNeedsYou(g.clone()));
                        }
                    }
                }
            }
            KeyCode::Char('x') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::NeedsYou {
                    selected,
                    show_ignored,
                    ..
                }) = state.overlay.as_ref()
                {
                    let sel = *selected;
                    let show_ignored = *show_ignored;
                    if let Some(choice) = ctx.overlay_choices.get(sel) {
                        if let Some(ref g) = choice.chat_guid {
                            let ignored = state.needs_you.dismissal(g).is_some_and(|d| {
                                matches!(d.mode, tm_client::NeedsYouDismissMode::Ignore)
                            });
                            if show_ignored && ignored {
                                actions.push(Action::ClearNeedsYouDismiss(g.clone()));
                            } else {
                                actions.push(Action::IgnoreNeedsYou(g.clone()));
                            }
                        }
                    }
                }
            }
            KeyCode::Enter => {
                actions.extend(overlay_confirm(state, ctx));
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !c.is_ascii_digit()
                    && c != '['
                    && c != ']' =>
            {
                if let Some(OverlayState::NeedsYou {
                    filter, selected, ..
                }) = state.overlay.as_mut()
                {
                    filter.push(c);
                    *selected = 0;
                }
            }
            _ => {}
        }
        return actions;
    }
    if matches!(
        state.overlay,
        Some(OverlayState::SavedMessages { .. })
            | Some(OverlayState::Todos { .. })
            | Some(OverlayState::Reminders { .. })
    ) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up | KeyCode::Char('k') => bump_overlay_selection(state, -1),
            KeyCode::Down | KeyCode::Char('j') => bump_overlay_selection(state, 1),
            KeyCode::Backspace => {
                match state.overlay.as_mut() {
                    Some(
                        OverlayState::SavedMessages {
                            filter, selected, ..
                        }
                        | OverlayState::Todos {
                            filter, selected, ..
                        }
                        | OverlayState::Reminders {
                            filter, selected, ..
                        },
                    ) => {
                        filter.pop();
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            KeyCode::Char('x') if matches!(state.overlay, Some(OverlayState::Todos { .. })) => {
                if let Some(OverlayState::Todos { selected, .. }) = state.overlay.as_ref() {
                    if let Some(choice) = ctx.overlay_choices.get(*selected) {
                        if let Some(ref id) = choice.handle {
                            actions.push(Action::ToggleTodo(id.clone()));
                        }
                    }
                }
            }
            KeyCode::Char('x')
                if matches!(state.overlay, Some(OverlayState::Reminders { .. })) =>
            {
                if let Some(OverlayState::Reminders { selected, .. }) = state.overlay.as_ref() {
                    if let Some(choice) = ctx.overlay_choices.get(*selected) {
                        if let Some(ref id) = choice.handle {
                            actions.push(Action::DismissReminder(id.clone()));
                        }
                    }
                }
            }
            KeyCode::Enter => actions.extend(overlay_confirm(state, ctx)),
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL) && c != 'x' =>
            {
                match state.overlay.as_mut() {
                    Some(
                        OverlayState::SavedMessages {
                            filter, selected, ..
                        }
                        | OverlayState::Todos {
                            filter, selected, ..
                        }
                        | OverlayState::Reminders {
                            filter, selected, ..
                        },
                    ) => {
                        filter.push(c);
                        *selected = 0;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::Spam { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up | KeyCode::Char('k') => bump_overlay_selection(state, -1),
            KeyCode::Down | KeyCode::Char('j') => bump_overlay_selection(state, 1),
            KeyCode::Char('s') => {
                if let Some(handle) = selected_overlay_handle(state, ctx) {
                    actions.push(Action::SetMark {
                        handle,
                        status: tm_proto::MarkStatus::Spam,
                    });
                }
            }
            KeyCode::Char('b') => {
                if let Some(handle) = selected_overlay_handle(state, ctx) {
                    actions.push(Action::SetMark {
                        handle,
                        status: tm_proto::MarkStatus::Blocked,
                    });
                }
            }
            KeyCode::Char('x') => {
                if let Some(handle) = selected_overlay_handle(state, ctx) {
                    actions.push(Action::SetMark {
                        handle,
                        status: tm_proto::MarkStatus::Clear,
                    });
                }
            }
            KeyCode::Enter => {
                actions.extend(overlay_confirm(state, ctx));
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::AgentPending { .. })) {
        match key.code {
            KeyCode::Esc => state.overlay = None,
            KeyCode::Up => bump_overlay_selection(state, -1),
            KeyCode::Down => bump_overlay_selection(state, 1),
            KeyCode::Char('y') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::AgentPending { selected, .. }) = state.overlay.as_ref() {
                    if let Some(e) = state.agent_pending.get(*selected) {
                        actions.push(Action::ApproveAgentPending(e.client_id.clone()));
                    }
                }
            }
            KeyCode::Char('x') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(OverlayState::AgentPending { selected, .. }) = state.overlay.as_ref() {
                    if let Some(e) = state.agent_pending.get(*selected) {
                        actions.push(Action::RejectAgentPending(e.client_id.clone()));
                    }
                }
            }
            KeyCode::Enter => {
                actions.extend(overlay_confirm(state, ctx));
            }
            _ => {}
        }
        return actions;
    }
    if matches!(state.overlay, Some(OverlayState::Tone)) {
        if key.code == KeyCode::Esc {
            state.overlay = None;
        } else {
            actions.push(Action::ShowToast("Edit Tone in tm-gui".into()));
        }
        return actions;
    }
    match key.code {
        KeyCode::Esc => {
            state.overlay = None;
        }
        KeyCode::Up | KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            bump_overlay_selection(state, -1);
        }
        KeyCode::Down | KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            bump_overlay_selection(state, 1);
        }
        KeyCode::Up => bump_overlay_selection(state, -1),
        KeyCode::Down => bump_overlay_selection(state, 1),
        KeyCode::Backspace => match state.overlay.as_mut() {
            Some(OverlayState::QuickSwitcher { query, .. }) => {
                query.pop();
            }
            Some(OverlayState::NewMessage { to_input, .. }) => {
                to_input.pop();
            }
            _ => {}
        },
        KeyCode::Enter => {
            actions.extend(overlay_confirm(state, ctx));
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            match state.overlay.as_mut() {
                Some(OverlayState::QuickSwitcher {
                    query, selected, ..
                }) => {
                    query.push(c);
                    *selected = 0;
                }
                Some(OverlayState::NewMessage {
                    to_input, selected, ..
                }) => {
                    to_input.push(c);
                    *selected = 0;
                }
                _ => {}
            }
        }
        _ => {}
    }
    actions
}

fn selected_overlay_handle(state: &AppState, ctx: &KeyContext) -> Option<String> {
    let selected = match state.overlay.as_ref() {
        Some(OverlayState::Spam { selected }) => *selected,
        _ => return None,
    };
    ctx.overlay_choices
        .get(selected)
        .and_then(|choice| choice.handle.clone())
}

fn overlay_confirm(state: &mut AppState, ctx: &KeyContext) -> Vec<Action> {
    let mut actions = Vec::new();
    let kind = state.overlay.clone();
    let Some(overlay) = state.overlay.as_ref() else {
        return actions;
    };
    let selected = match overlay {
        OverlayState::QuickSwitcher { selected, .. }
        | OverlayState::NewMessage { selected, .. }
        | OverlayState::NeedsYou { selected, .. }
        | OverlayState::AgentPending { selected, .. }
        | OverlayState::Spam { selected, .. }
        | OverlayState::SavedMessages { selected, .. }
        | OverlayState::Todos { selected, .. }
        | OverlayState::Reminders { selected, .. } => *selected,
        OverlayState::Help
        | OverlayState::Facts { .. }
        | OverlayState::Dossier { .. }
        | OverlayState::ContextNotes { .. }
        | OverlayState::DraftReview
        | OverlayState::AiCoach
        | OverlayState::MessageSearch
        | OverlayState::Album
        | OverlayState::Tone => {
            state.overlay = None;
            return actions;
        }
    };
    let Some(choice) = ctx.overlay_choices.get(selected) else {
        return actions;
    };
    state.overlay = None;
    if let Some(ref g) = choice.chat_guid {
        match kind {
            Some(OverlayState::SavedMessages { .. }) => {
                if let Some(ref mg) = choice.message_guid {
                    actions.push(Action::OpenSavedHit {
                        chat_guid: g.clone(),
                        message_guid: mg.clone(),
                    });
                    state.focus = Focus::Thread;
                    return actions;
                }
            }
            Some(OverlayState::Todos { .. }) => {
                actions.push(Action::OpenTodoHit {
                    chat_guid: g.clone(),
                    message_guid: choice.message_guid.clone(),
                });
                state.focus = Focus::Thread;
                return actions;
            }
            Some(OverlayState::Reminders { .. }) => {
                actions.push(Action::OpenTodoHit {
                    chat_guid: g.clone(),
                    message_guid: choice.message_guid.clone(),
                });
                state.focus = Focus::Thread;
                return actions;
            }
            _ => {}
        }
        actions.push(Action::OpenChat(g.clone()));
        actions.push(Action::MarkViewed(g.clone()));
        state.focus = Focus::Composer;
    } else if let Some(ref h) = choice.handle {
        state.open_chat_guid = None;
        state.draft_to = Some(h.clone());
        state.focus = Focus::Composer;
    }
    actions
}

fn move_list(state: &mut AppState, delta: i32, count: usize) -> Vec<Action> {
    if count == 0 {
        return Vec::new();
    }
    let next = if delta < 0 {
        state.list_cursor.saturating_sub(1)
    } else {
        (state.list_cursor + 1).min(count - 1)
    };
    state.list_cursor = next;
    Vec::new()
}

fn cycle_focus(state: &mut AppState) {
    state.focus = match state.focus {
        Focus::ChatList => Focus::Thread,
        Focus::Thread => {
            if state.open_chat_guid.is_some() || state.draft_to.is_some() {
                Focus::Composer
            } else {
                Focus::ChatList
            }
        }
        Focus::Composer => Focus::ChatList,
    };
}

fn bump_overlay_selection(state: &mut AppState, delta: i32) {
    let Some(overlay) = state.overlay.as_mut() else {
        return;
    };
    match overlay {
        OverlayState::QuickSwitcher { selected, .. }
        | OverlayState::NewMessage { selected, .. }
        | OverlayState::Facts { selected, .. }
        | OverlayState::Dossier { selected, .. }
        | OverlayState::ContextNotes { selected, .. }
        | OverlayState::NeedsYou { selected, .. }
        | OverlayState::AgentPending { selected, .. }
        | OverlayState::Spam { selected, .. }
        | OverlayState::SavedMessages { selected, .. }
        | OverlayState::Todos { selected, .. }
        | OverlayState::Reminders { selected, .. } => {
            if delta < 0 {
                *selected = selected.saturating_sub(1);
            } else {
                *selected = selected.saturating_add(1);
            }
        }
        OverlayState::Help
        | OverlayState::DraftReview
        | OverlayState::AiCoach
        | OverlayState::MessageSearch
        | OverlayState::Album
        | OverlayState::Tone => {}
    }
}

fn request_draft_critique(state: &mut AppState) -> Vec<Action> {
    let draft = state.composer_text.trim().to_string();
    if draft.is_empty() {
        return vec![Action::ShowToast(
            "Type a reply in the composer, then Ctrl-G to review".into(),
        )];
    }
    if state.open_chat_guid.is_none() && state.draft_to.is_none() {
        return vec![Action::ShowToast("Open a chat first".into())];
    }
    state.focus = Focus::Composer;
    state.overlay = Some(OverlayState::DraftReview);
    state.ai.draft_review.clear_result();
    state.ai.draft_review.loading = true;
    state.ai.draft_review.error = None;
    vec![Action::RequestDraftCritique]
}

fn toggle_favorite_action(state: &mut AppState) -> Vec<Action> {
    let Some(guid) = state
        .open_chat_guid
        .clone()
        .or_else(|| state.selected_chat_guid.clone())
    else {
        return vec![Action::ShowToast("No chat to favorite".into())];
    };
    let now_fav = state.toggle_favorite(&guid);
    vec![
        Action::PersistFavorites,
        Action::ShowToast(if now_fav {
            "Favorited".into()
        } else {
            "Unfavorited".into()
        }),
    ]
}

fn toggle_noise_action(state: &mut AppState) -> Vec<Action> {
    let Some(guid) = state
        .open_chat_guid
        .clone()
        .or_else(|| state.selected_chat_guid.clone())
    else {
        return vec![Action::ShowToast("No chat to mark as noise".into())];
    };
    let on = state.toggle_noise(&guid);
    vec![
        Action::PersistNoiseGuids,
        Action::ShowToast(if on {
            "Marked as noise".into()
        } else {
            "Unmarked noise".into()
        }),
    ]
}

fn toggle_ai_strip(state: &mut AppState) -> Vec<Action> {
    if state.ai.strip_visible && state.ai.strip_mode == tm_shell::ai::AiStripMode::Brief {
        state.ai.strip_visible = false;
        return vec![
            Action::PersistAiStripVisible,
            Action::ShowToast("AI strip off".into()),
        ];
    }
    state.ai.strip_visible = true;
    state.ai.strip_mode = tm_shell::ai::AiStripMode::Brief;
    let mut actions = vec![
        Action::PersistAiStripVisible,
        Action::ShowToast("AI brief on".into()),
    ];
    if state.open_chat_guid.is_some() {
        actions.push(Action::RequestAiAnalysis);
    }
    actions
}

fn activate_feel_mode(state: &mut AppState) -> Vec<Action> {
    state.ai.strip_visible = true;
    state.ai.strip_mode = tm_shell::ai::AiStripMode::Feel;
    let mut actions = vec![
        Action::PersistAiStripVisible,
        Action::ShowToast("Feel reading…".into()),
    ];
    if state.open_chat_guid.is_some() {
        actions.push(Action::RequestAiFeel);
    }
    actions
}

fn open_facts_overlay(state: &mut AppState) -> Vec<Action> {
    if state.open_chat_guid.is_none() {
        return vec![Action::ShowToast("Open a chat to view facts".into())];
    }
    state.overlay = Some(OverlayState::Facts {
        selected: 0,
        filter: String::new(),
    });
    Vec::new()
}

fn open_context_notes_overlay(state: &mut AppState) -> Vec<Action> {
    if state.open_chat_guid.is_none() {
        return vec![Action::ShowToast("Open a chat to view context notes".into())];
    }
    state.overlay = Some(OverlayState::ContextNotes {
        selected: 0,
        draft: String::new(),
        when: String::new(),
        filter: String::new(),
    });
    vec![Action::ShowToast("Edit Context in tm-gui (Shift+C)".into())]
}

fn reply_chip_index(code: KeyCode) -> Option<usize> {
    match code {
        KeyCode::Char('1') => Some(0),
        KeyCode::Char('2') => Some(1),
        KeyCode::Char('3') => Some(2),
        _ => None,
    }
}

fn fill_suggested_reply(state: &AppState, index: usize) -> Vec<Action> {
    if !state.ai.strip_visible {
        return Vec::new();
    }
    match state.ai.display_replies().get(index) {
        Some(text) if !text.is_empty() => vec![Action::FillComposer(text.clone())],
        _ => Vec::new(),
    }
}

fn typing_in_filter(state: &AppState) -> bool {
    state.filter_active && !state.chat_filter.is_empty()
}

fn ctx_first_failed(ctx: &KeyContext) -> Option<String> {
    ctx.failed_client_ids.last().cloned()
}

pub fn apply_paste(state: &mut AppState, paste: &str) {
    if state.focus == Focus::Composer {
        composer_edit::insert_paste(&mut state.composer_text, &mut state.composer_cursor, paste);
    }
}

/// Sync `selected_chat_guid` from `list_cursor` and `filtered_guids`, then
/// push an `OpenChat` action so the thread view follows selection immediately.
fn push_open_chat(actions: &mut Vec<Action>, state: &mut AppState, ctx: &KeyContext) {
    let idx = state.list_cursor;
    if let Some(guid) = ctx.filtered_guids.get(idx) {
        state.selected_chat_guid = Some(guid.clone());
        actions.push(Action::OpenChat(guid.clone()));
    }
}

/// Update list selection from filtered chat guids (newest-first order).
pub fn sync_list_selection(state: &mut AppState, filtered_guids: &[String]) {
    if filtered_guids.is_empty() {
        state.selected_chat_guid = None;
        return;
    }
    if state.list_cursor >= filtered_guids.len() {
        state.list_cursor = filtered_guids.len() - 1;
    }
    state.selected_chat_guid = Some(filtered_guids[state.list_cursor].clone());
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key_char(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::empty())
    }

    #[test]
    fn chat_list_navigation_and_open() {
        let mut st = AppState::default();
        st.selected_chat_guid = Some("g1".into());
        let ctx = KeyContext {
            chat_count: 3,
            ..Default::default()
        };
        handle_key(&mut st, key_char('j'), &ctx);
        assert_eq!(st.list_cursor, 1);
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
            &ctx,
        );
        assert!(acts.iter().any(|a| matches!(a, Action::OpenChat(_))));
        assert_eq!(st.focus, Focus::Composer);
    }

    #[test]
    fn composer_t_and_shift_t_type_instead_of_tone() {
        let mut st = AppState::default();
        st.focus = Focus::Composer;
        handle_key(&mut st, key_char('t'), &KeyContext::default());
        assert_eq!(st.composer_text, "t");
        assert!(st.overlay.is_none());
        handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT),
            &KeyContext::default(),
        );
        assert_eq!(st.composer_text, "tT");
        assert!(st.overlay.is_none());
    }

    #[test]
    fn composer_send_and_quit_arm() {
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        st.focus = Focus::Composer;
        st.composer_text = "hello".into();
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::SendMessage { .. })));
        assert!(st.composer_text.is_empty());
    }

    #[test]
    fn filter_slash_mode() {
        let mut st = AppState::default();
        handle_key(&mut st, key_char('/'), &KeyContext::default());
        assert!(st.filter_active);
        handle_key(&mut st, key_char('x'), &KeyContext::default());
        assert_eq!(st.chat_filter, "x");
    }

    #[test]
    fn noise_filter_f_cycles() {
        use tm_client::NoiseFilterMode;
        let mut st = AppState::default();
        assert_eq!(st.noise_filter, NoiseFilterMode::Hide);
        let acts = handle_key(&mut st, key_char('f'), &KeyContext::default());
        assert_eq!(st.noise_filter, NoiseFilterMode::Only);
        assert!(acts.iter().any(|a| matches!(a, Action::PersistNoiseFilter)));
        handle_key(&mut st, key_char('f'), &KeyContext::default());
        assert_eq!(st.noise_filter, NoiseFilterMode::All);
        handle_key(&mut st, key_char('f'), &KeyContext::default());
        assert_eq!(st.noise_filter, NoiseFilterMode::Hide);
    }

    #[test]
    fn favorite_star_toggles_and_persists() {
        let mut st = AppState::default();
        st.selected_chat_guid = Some("c1".into());
        let acts = handle_key(&mut st, key_char('*'), &KeyContext::default());
        assert!(st.is_favorite("c1"));
        assert!(acts.iter().any(|a| matches!(a, Action::PersistFavorites)));
        let acts = handle_key(&mut st, key_char('*'), &KeyContext::default());
        assert!(!st.is_favorite("c1"));
        assert!(acts.iter().any(|a| matches!(a, Action::PersistFavorites)));
    }

    #[test]
    fn ctrl_g_requests_draft_critique() {
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        st.composer_text = "Sounds good, see you then.".into();
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            &KeyContext::default(),
        );
        assert!(matches!(st.overlay, Some(OverlayState::DraftReview)));
        assert!(st.ai.draft_review.loading);
        assert!(acts
            .iter()
            .any(|a| matches!(a, Action::RequestDraftCritique)));
    }

    #[test]
    fn ctrl_g_empty_composer_toasts() {
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            &KeyContext::default(),
        );
        assert!(st.overlay.is_none());
        assert!(acts.iter().any(|a| matches!(a, Action::ShowToast(_))));
    }

    #[test]
    fn ai_strip_toggle_requests_analysis() {
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        st.ai.strip_visible = false;
        st.focus = Focus::Thread;
        let acts = handle_key(&mut st, key_char('a'), &KeyContext::default());
        assert!(st.ai.strip_visible);
        assert!(acts
            .iter()
            .any(|a| matches!(a, Action::PersistAiStripVisible)));
        assert!(acts.iter().any(|a| matches!(a, Action::RequestAiAnalysis)));
    }

    #[test]
    fn quit_from_thread_and_ctrl_d() {
        let mut st = AppState::default();
        st.focus = Focus::Thread;
        let acts = handle_key(&mut st, key_char('q'), &KeyContext::default());
        assert!(acts.iter().any(|a| matches!(a, Action::Quit)));

        let mut st = AppState::default();
        st.focus = Focus::Composer;
        st.composer_text = "still typing".into();
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::Quit)));
    }

    #[test]
    fn zoom_keys() {
        let mut st = AppState::default();
        st.focus = Focus::Thread;
        let acts = handle_key(&mut st, key_char('+'), &KeyContext::default());
        assert!(acts.iter().any(|a| matches!(a, Action::ZoomIn)));
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('-'), KeyModifiers::CONTROL),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::ZoomOut)));
    }

    #[test]
    fn refresh_keys() {
        let mut st = AppState::default();
        st.focus = Focus::ChatList;
        let acts = handle_key(&mut st, key_char('R'), &KeyContext::default());
        assert!(acts.iter().any(|a| matches!(a, Action::Refresh)));
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::Refresh)));
        let acts = handle_key(
            &mut st,
            KeyEvent::new(KeyCode::F(5), KeyModifiers::empty()),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::Refresh)));
    }

    #[test]
    fn ctrl_t_attaches_from_any_focus() {
        let ctrl_t = || KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);

        // Composer focus, path in composer text -> attach.
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        st.focus = Focus::Composer;
        st.composer_text = "/tmp/a.pdf".into();
        let acts = handle_key(&mut st, ctrl_t(), &KeyContext::default());
        assert!(acts
            .iter()
            .any(|a| matches!(a, Action::AttachFile(p) if p == "/tmp/a.pdf")));
        assert!(st.composer_text.is_empty());

        // Works even when focus is Thread (not just Composer).
        let mut st = AppState::default();
        st.open_chat_guid = Some("c1".into());
        st.focus = Focus::Thread;
        st.composer_text = "/tmp/a.pdf".into();
        let acts = handle_key(&mut st, ctrl_t(), &KeyContext::default());
        assert!(acts
            .iter()
            .any(|a| matches!(a, Action::AttachFile(p) if p == "/tmp/a.pdf")));

        // Empty composer -> explanatory toast, not silence.
        let mut st = AppState::default();
        st.focus = Focus::Thread;
        let acts = handle_key(&mut st, ctrl_t(), &KeyContext::default());
        assert!(acts.iter().any(|a| matches!(a, Action::ShowToast(_))));
        assert!(!acts.iter().any(|a| matches!(a, Action::AttachFile(_))));
    }
}
