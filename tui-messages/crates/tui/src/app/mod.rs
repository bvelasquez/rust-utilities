//! Interactive TUI application loop (App agent).

mod terminal;
mod terminal_font;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyEventKind, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;
use tm_client::SyncUpdate;

use crate::onboarding;
use crate::state::overlay;
use crate::state::OverlayState;
use crate::state::{
    apply_paste, build_view_model, handle_key, sync_list_selection, Action, AppState, DataSnapshot,
    KeyContext, OverlayChoice,
};
use crate::sync_bridge::{self, Bridge};
use crate::ui;
use crate::viewmodel::Focus;

const FRAME_MIN_MS: u64 = 16;
const TOAST_MS: i64 = 4_000;
const MIN_MESSAGES: usize = 40;

pub use terminal::{init_terminal, restore_terminal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EventOutcome {
    Quit,
    Dirty,
    Ignored,
}

pub async fn run(json: bool) -> anyhow::Result<()> {
    let _ = json;
    let Some(config) = onboarding::ensure_config().await? else {
        eprintln!("No configuration. Run `tm connect` to pair with your Mac.");
        return Ok(());
    };

    let theme_result = ui::bootstrap_theme(config.theme.as_deref());
    if let Some(w) = &theme_result.warning {
        tracing::warn!("{w}");
    }
    ui::Theme::install(theme_result.theme);
    ui::set_ui_scale(config.ui_scale);
    // Apply saved terminal font size once before the UI loop (kitty/iTerm).
    if let Some(pt) = config.font_size {
        let pt = terminal_font::clamp_points(pt);
        let _ = tokio::task::spawn_blocking(move || terminal_font::set_points(pt)).await;
    }

    let (bridge, mut updates) = sync_bridge::start(&config).await?;
    terminal::install_panic_hook();
    terminal::init_terminal()?;

    let run_result = run_loop(bridge, &mut updates, config).await;
    let _ = terminal::restore_terminal();
    // Background sync/outbox/event-reader tasks can outlive the UI loop; leave
    // the process immediately after a clean quit so the shell prompt returns.
    if run_result.is_ok() {
        std::process::exit(0);
    }
    run_result
}

async fn run_loop(
    bridge: Bridge,
    updates: &mut tokio::sync::mpsc::UnboundedReceiver<SyncUpdate>,
    mut config: tm_client::Config,
) -> anyhow::Result<()> {
    let mut state = AppState {
        sync_status: bridge.initial_status(),
        noise_filter: config.noise_filter,
        ..AppState::default()
    };

    let (evt_tx, mut evt_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    tokio::task::spawn_blocking(move || event_reader_loop(evt_tx));
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut dirty = true;
    let mut last_draw = Instant::now();

    let backend = CrosstermBackend::new(io::stdout());
    let mut term = Terminal::new(backend)?;
    let unicode = terminal_supports_unicode();

    loop {
        tokio::select! {
            maybe_evt = evt_rx.recv() => {
                if let Some(evt) = maybe_evt {
                    match handle_crossterm_event(&mut state, &bridge, &mut config, evt).await? {
                        EventOutcome::Quit => {
                            bridge.shutdown();
                            // Drop the receiver so the event-reader thread observes
                            // a closed channel and exits.
                            drop(evt_rx);
                            return Ok(());
                        }
                        EventOutcome::Dirty => dirty = true,
                        EventOutcome::Ignored => {}
                    }
                }
            }
            maybe_upd = updates.recv() => {
                if let Some(upd) = maybe_upd {
                    on_sync_update(&mut state, &bridge, upd);
                    dirty = true;
                } else {
                    break;
                }
            }
            _ = tick.tick() => {
                dirty = true;
            }
        }

        if !dirty {
            continue;
        }
        let elapsed = last_draw.elapsed();
        if elapsed < Duration::from_millis(FRAME_MIN_MS) {
            tokio::time::sleep(Duration::from_millis(FRAME_MIN_MS) - elapsed).await;
        }

        let now_ms = now_ms();
        state.clear_toast_if_expired(now_ms);

        let snapshot = build_snapshot(&bridge, &state)?;
        let filtered = filtered_guids(&state, &snapshot);
        sync_list_selection(&mut state, &filtered);

        let mut vm = build_view_model(&state, &snapshot, now_ms, local_offset_secs(), unicode);
        let size = term.size()?;
        let area = ratatui::layout::Rect::new(0, 0, size.width, size.height);
        let metrics = ui::thread_metrics(&vm, area);
        if vm.thread.is_some() {
            if state.scroll_from_bottom > metrics.max_scroll {
                state.scroll_from_bottom = metrics.max_scroll;
            }
            if state.scroll_from_bottom >= metrics.max_scroll
                && snapshot.has_older
                && !snapshot.loading_older
            {
                if let Some(guid) = state.open_chat_guid.clone() {
                    state.loading_older = true;
                    spawn_load_older(&bridge, guid);
                }
            }
            if let Some(ref mut thread) = vm.thread {
                thread.scroll_from_bottom = state.scroll_from_bottom;
                thread.loading_older = state.loading_older;
                thread.has_older = snapshot.has_older;
            }
        }

        term.draw(|f| ui::draw(f, &vm))?;
        last_draw = Instant::now();
        dirty = false;
    }

    bridge.shutdown();
    Ok(())
}

async fn handle_crossterm_event(
    state: &mut AppState,
    bridge: &Bridge,
    config: &mut tm_client::Config,
    evt: Event,
) -> anyhow::Result<EventOutcome> {
    match evt {
        Event::Key(key) if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat => {
            let snapshot = build_snapshot(bridge, state)?;
            let filtered = filtered_guids(state, &snapshot);
            sync_list_selection(state, &filtered);
            let ctx = build_key_context(state, &snapshot);
            let actions = handle_key(state, key, &ctx);
            return execute_actions(state, bridge, config, actions).await;
        }
        Event::Mouse(me) => {
            return handle_mouse_event(state, bridge, config, me).await;
        }
        Event::Paste(text) => {
            apply_paste(state, &text);
            return Ok(EventOutcome::Dirty);
        }
        Event::Resize(_, _) => return Ok(EventOutcome::Dirty),
        _ => {}
    }
    Ok(EventOutcome::Ignored)
}

async fn handle_mouse_event(
    state: &mut AppState,
    bridge: &Bridge,
    config: &mut tm_client::Config,
    me: MouseEvent,
) -> anyhow::Result<EventOutcome> {
    // Mouse capture emits a flood of Moved events; never build a ViewModel for them.
    if !matches!(
        me.kind,
        MouseEventKind::Down(MouseButton::Left)
            | MouseEventKind::Down(MouseButton::Right)
            | MouseEventKind::Down(MouseButton::Middle)
            | MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown
    ) {
        return Ok(EventOutcome::Ignored);
    }

    if state.overlay.is_some() {
        if matches!(me.kind, MouseEventKind::Down(MouseButton::Left)) {
            state.overlay = None;
            return Ok(EventOutcome::Dirty);
        }
        return Ok(EventOutcome::Ignored);
    }

    let snapshot = build_snapshot(bridge, state)?;
    let filtered = filtered_guids(state, &snapshot);
    sync_list_selection(state, &filtered);

    let (cols, rows) = crossterm::terminal::size()?;
    let area = Rect::new(0, 0, cols, rows);
    let unicode = terminal_supports_unicode();
    let mut vm = build_view_model(state, &snapshot, now_ms(), local_offset_secs(), unicode);
    let metrics = ui::thread_metrics(&vm, area);
    if let Some(ref mut thread) = vm.thread {
        thread.scroll_from_bottom = state.scroll_from_bottom.min(metrics.max_scroll);
    }

    let hit = ui::hit_test(&vm, area, me.column, me.row);
    let mut actions = Vec::new();
    let mut changed = false;

    match me.kind {
        // Middle-click → paste into composer (replaces broken terminal middle-paste
        // while mouse reporting is on).
        MouseEventKind::Down(MouseButton::Middle) => {
            actions.push(Action::PasteClipboard);
        }
        // Right-click a bubble → select + copy (OTP-aware).
        MouseEventKind::Down(MouseButton::Right) => match hit {
            ui::HitTarget::ThreadMessage { item_index } => {
                if let Some(ref thread) = vm.thread {
                    if let Some(sel) = ui::sel_from_bottom_for_item(thread, item_index) {
                        state.thread_sel_from_bottom = sel;
                        state.focus = Focus::Thread;
                        actions.push(Action::CopySelectedMessage);
                        changed = true;
                    }
                }
            }
            ui::HitTarget::ThreadBody => {
                state.focus = Focus::Thread;
                actions.push(Action::CopySelectedMessage);
            }
            _ => {}
        },
        MouseEventKind::Down(MouseButton::Left) => match hit {
            ui::HitTarget::ListRow { index } => {
                if index < filtered.len() {
                    state.list_cursor = index;
                    state.selected_chat_guid = Some(filtered[index].clone());
                    actions.push(Action::OpenChat(filtered[index].clone()));
                    state.focus = Focus::Composer;
                    changed = true;
                }
            }
            ui::HitTarget::ThreadMessage { item_index } => {
                let now = now_ms();
                let double = state.last_click_item == Some(item_index)
                    && now.saturating_sub(state.last_click_ms) <= 450;
                if let Some(ref thread) = vm.thread {
                    if let Some(sel) = ui::sel_from_bottom_for_item(thread, item_index) {
                        state.thread_sel_from_bottom = sel;
                    }
                }
                state.focus = Focus::Thread;
                state.last_click_ms = now;
                state.last_click_item = Some(item_index);
                if double {
                    actions.push(Action::CopySelectedMessage);
                }
                changed = true;
            }
            ui::HitTarget::ThreadBody => {
                if state.focus != Focus::Thread {
                    state.focus = Focus::Thread;
                    changed = true;
                }
            }
            ui::HitTarget::Composer => {
                if (state.open_chat_guid.is_some() || state.draft_to.is_some())
                    && state.focus != Focus::Composer
                {
                    state.focus = Focus::Composer;
                    changed = true;
                }
            }
            ui::HitTarget::Status | ui::HitTarget::Outside => {}
        },
        MouseEventKind::ScrollUp => match hit {
            ui::HitTarget::ListRow { .. } => {
                if state.list_cursor > 0 {
                    state.list_cursor -= 1;
                    if let Some(g) = filtered.get(state.list_cursor) {
                        state.selected_chat_guid = Some(g.clone());
                    }
                    changed = true;
                }
            }
            ui::HitTarget::ThreadBody | ui::HitTarget::ThreadMessage { .. } => {
                state.scroll_from_bottom = state.scroll_from_bottom.saturating_add(3);
                state.thread_sel_from_bottom = state.thread_sel_from_bottom.saturating_add(3);
                changed = true;
            }
            ui::HitTarget::Composer | ui::HitTarget::Status | ui::HitTarget::Outside => {}
        },
        MouseEventKind::ScrollDown => match hit {
            ui::HitTarget::ListRow { .. } => {
                if !filtered.is_empty() {
                    let next = (state.list_cursor + 1).min(filtered.len() - 1);
                    if next != state.list_cursor {
                        state.list_cursor = next;
                        if let Some(g) = filtered.get(state.list_cursor) {
                            state.selected_chat_guid = Some(g.clone());
                        }
                        changed = true;
                    }
                }
            }
            ui::HitTarget::ThreadBody | ui::HitTarget::ThreadMessage { .. } => {
                let prev = state.scroll_from_bottom;
                state.scroll_from_bottom = state.scroll_from_bottom.saturating_sub(3);
                changed = state.scroll_from_bottom != prev;
                if changed {
                    state.thread_sel_from_bottom = state.thread_sel_from_bottom.saturating_sub(3);
                }
            }
            ui::HitTarget::Composer | ui::HitTarget::Status | ui::HitTarget::Outside => {}
        },
        _ => {}
    }

    if !actions.is_empty() {
        return execute_actions(state, bridge, config, actions).await;
    }
    Ok(if changed {
        EventOutcome::Dirty
    } else {
        EventOutcome::Ignored
    })
}

async fn execute_actions(
    state: &mut AppState,
    bridge: &Bridge,
    config: &mut tm_client::Config,
    actions: Vec<Action>,
) -> anyhow::Result<EventOutcome> {
    let mut quit = false;
    for action in actions {
        match action {
            Action::Quit => quit = true,
            Action::ZoomIn => {
                apply_font_bump(state, config, 1).await;
            }
            Action::ZoomOut => {
                apply_font_bump(state, config, -1).await;
            }
            Action::Refresh => {
                bridge.sync.request_refresh();
                if let Some(guid) = state.open_chat_guid.clone() {
                    spawn_refresh_messages(bridge, guid);
                }
                state.toast = Some(("Refreshing…".into(), now_ms() + TOAST_MS));
            }
            Action::OpenChat(guid) => {
                state.open_chat_guid = Some(guid.clone());
                state.draft_to = None;
                state.scroll_from_bottom = 0;
                state.thread_sel_from_bottom = 0;
                state.loading_older = false;
                maybe_prefetch_history(bridge, &guid).await;
            }
            Action::SendMessage { target, text } => {
                let _ = bridge.outbox.send(target, &text).map_err(log_client_err);
                if state.draft_to.is_some() {
                    state.draft_to = None;
                }
            }
            Action::LoadOlder(guid) => {
                state.loading_older = true;
                spawn_load_older(bridge, guid);
            }
            Action::RetrySend(client_id) => {
                let _ = bridge.outbox.retry(&client_id).map_err(log_client_err);
            }
            Action::MarkViewed(_guid) => {}
            Action::ShowToast(msg) => {
                state.toast = Some((msg, now_ms() + TOAST_MS));
            }
            Action::PersistNoiseFilter => {
                config.noise_filter = state.noise_filter;
                if let Err(e) = config.save() {
                    state.toast = Some((format!("noise filter save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::OpenAttachment => {
                open_newest_attachment(state, bridge).await;
            }
            Action::AttachFile(path) => {
                send_attachment_file(state, bridge, path).await;
            }
            Action::CopySelectedMessage => {
                copy_selected_message(state, bridge, true);
            }
            Action::CopySelectedMessageFull => {
                copy_selected_message(state, bridge, false);
            }
            Action::NudgeThreadSelection { delta } => {
                nudge_thread_selection(state, bridge, delta);
            }
            Action::PasteClipboard => {
                paste_clipboard(state);
            }
        }
    }
    Ok(if quit {
        EventOutcome::Quit
    } else {
        EventOutcome::Dirty
    })
}

async fn apply_font_bump(state: &mut AppState, config: &mut tm_client::Config, steps: i32) {
    let next = terminal_font::bump_points(config.font_size, steps);
    // Never run `kitten` on the UI thread; also time out so a stuck RC can't freeze input.
    let applied = tokio::time::timeout(
        Duration::from_millis(800),
        tokio::task::spawn_blocking(move || terminal_font::set_points(next)),
    )
    .await;
    match applied {
        Ok(Ok(Ok(change))) => {
            config.font_size = Some(change.points);
            if let Err(e) = config.save() {
                state.toast = Some((format!("font save failed: {e}"), now_ms() + TOAST_MS));
            } else {
                state.toast = Some((format!("Font {:.0}pt", change.points), now_ms() + TOAST_MS));
            }
        }
        Ok(Ok(Err(e))) => {
            state.toast = Some((e, now_ms() + TOAST_MS));
        }
        Ok(Err(e)) => {
            state.toast = Some((format!("font change failed: {e}"), now_ms() + TOAST_MS));
        }
        Err(_) => {
            state.toast = Some((
                "Font change timed out (check kitty remote control)".into(),
                now_ms() + TOAST_MS,
            ));
        }
    }
}

fn on_sync_update(state: &mut AppState, bridge: &Bridge, upd: SyncUpdate) {
    match upd {
        SyncUpdate::Status(st) => state.sync_status = st,
        SyncUpdate::ChatsChanged => {}
        SyncUpdate::MessagesChanged { chat_guid } => {
            if state.open_chat_guid.as_deref() == Some(chat_guid.as_str()) {
                state.loading_older = false;
            }
        }
        SyncUpdate::OutboxChanged { .. } => {}
    }
    let _ = bridge;
}

fn build_snapshot(bridge: &Bridge, state: &AppState) -> anyhow::Result<DataSnapshot> {
    let status = state.sync_status.clone();
    let guard = bridge
        .cache
        .lock()
        .map_err(|_| anyhow::anyhow!("cache lock poisoned"))?;
    DataSnapshot::from_cache(
        &guard,
        state.open_chat_guid.as_deref(),
        status,
        state.loading_older,
        MIN_MESSAGES,
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

fn build_key_context(state: &AppState, data: &DataSnapshot) -> KeyContext {
    let filtered_guids: Vec<String> = data
        .chats
        .iter()
        .filter(|c| {
            crate::state::noise::chat_passes_filters(c, &state.chat_filter, state.noise_filter)
        })
        .map(|c| c.guid.clone())
        .collect();
    let chat_count = filtered_guids.len();

    let overlay_choices = match &state.overlay {
        Some(OverlayState::QuickSwitcher { query, .. }) => overlay_choices_from_picker(
            overlay::quick_switcher_results(&data.chats, query, 20).results,
        ),
        Some(OverlayState::NewMessage { to_input, .. }) => {
            overlay_choices_from_picker(overlay::new_message_suggestions(&data.chats, to_input))
        }
        _ => Vec::new(),
    };

    let failed_client_ids: Vec<String> = data
        .pending
        .iter()
        .filter(|p| p.state == "failed")
        .map(|p| p.client_id.clone())
        .collect();

    KeyContext {
        chat_count,
        filtered_guids,
        overlay_choices,
        failed_client_ids,
    }
}

fn overlay_choices_from_picker(items: Vec<crate::viewmodel::PickerItem>) -> Vec<OverlayChoice> {
    items
        .into_iter()
        .map(|i| OverlayChoice {
            chat_guid: i.chat_guid,
            handle: i.handle,
        })
        .collect()
}

fn filtered_guids(state: &AppState, data: &DataSnapshot) -> Vec<String> {
    let mut rows: Vec<_> = data
        .chats
        .iter()
        .filter(|c| {
            crate::state::noise::chat_passes_filters(c, &state.chat_filter, state.noise_filter)
        })
        .collect();
    rows.sort_by_key(|c| std::cmp::Reverse(c.last_activity_ms));
    rows.into_iter().map(|c| c.guid.clone()).collect()
}

async fn maybe_prefetch_history(bridge: &Bridge, guid: &str) {
    let need_fetch = {
        let guard = match bridge.cache.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        guard
            .messages(guid, MIN_MESSAGES, None)
            .map(|m| m.len() < MIN_MESSAGES)
            .unwrap_or(false)
    };
    if need_fetch {
        spawn_load_older(bridge, guid.to_string());
    }
}

fn spawn_load_older(bridge: &Bridge, guid: String) {
    let sync = Arc::clone(&bridge.sync);
    tokio::spawn(async move {
        let _ = sync.load_older(&guid).await;
    });
}

fn spawn_refresh_messages(bridge: &Bridge, guid: String) {
    let sync = Arc::clone(&bridge.sync);
    tokio::spawn(async move {
        let _ = sync.refresh_messages(&guid).await;
    });
}

async fn open_newest_attachment(state: &mut AppState, bridge: &Bridge) {
    let Some(chat) = state.open_chat_guid.clone() else {
        state.toast = Some(("Open a chat first".into(), now_ms() + TOAST_MS));
        return;
    };
    let att_id = {
        let Ok(guard) = bridge.cache.lock() else {
            state.toast = Some(("Cache locked".into(), now_ms() + TOAST_MS));
            return;
        };
        let Ok(msgs) = guard.messages(&chat, 80, None) else {
            state.toast = Some(("No messages".into(), now_ms() + TOAST_MS));
            return;
        };
        // Prefer the selected message's attachment, else newest with one.
        let from_end = state.thread_sel_from_bottom;
        let selected = msgs
            .iter()
            .rev()
            .nth(from_end)
            .and_then(|m| m.attachments.first().map(|a| a.id.clone()));
        selected.or_else(|| {
            msgs.iter()
                .rev()
                .find_map(|m| m.attachments.first().map(|a| a.id.clone()))
        })
    };
    let Some(id) = att_id else {
        state.toast = Some(("No attachment in this chat".into(), now_ms() + TOAST_MS));
        return;
    };
    state.toast = Some(("Opening attachment…".into(), now_ms() + TOAST_MS));
    match bridge.client.download_attachment(&id).await {
        Ok(path) => {
            let open_result = tokio::task::spawn_blocking(move || open_local_path(&path)).await;
            match open_result {
                Ok(Ok(())) => {
                    state.toast = Some(("Opened attachment".into(), now_ms() + TOAST_MS));
                }
                Ok(Err(e)) => {
                    state.toast = Some((format!("open failed: {e}"), now_ms() + TOAST_MS));
                }
                Err(e) => {
                    state.toast = Some((format!("open failed: {e}"), now_ms() + TOAST_MS));
                }
            }
        }
        Err(e) => {
            state.toast = Some((format!("download failed: {e}"), now_ms() + TOAST_MS));
        }
    }
}

fn nudge_thread_selection(state: &mut AppState, bridge: &Bridge, delta: i32) {
    let Some(chat) = state.open_chat_guid.clone() else {
        return;
    };
    let count = {
        let Ok(guard) = bridge.cache.lock() else {
            return;
        };
        guard.messages(&chat, 200, None).map(|m| m.len()).unwrap_or(0)
    };
    if count == 0 {
        state.thread_sel_from_bottom = 0;
        return;
    }
    let max = count.saturating_sub(1);
    if delta == 0 {
        state.thread_sel_from_bottom = state.thread_sel_from_bottom.min(max);
    } else if delta > 0 {
        state.thread_sel_from_bottom = (state.thread_sel_from_bottom + delta as usize).min(max);
    } else {
        state.thread_sel_from_bottom = state
            .thread_sel_from_bottom
            .saturating_sub((-delta) as usize);
    }
    // Keep the selected bubble near the bottom of the viewport.
    // Rough: ~4 lines per bubble; clamp later by draw metrics.
    state.scroll_from_bottom = state.thread_sel_from_bottom.saturating_mul(4);
}

fn copy_selected_message(state: &mut AppState, bridge: &Bridge, prefer_otp: bool) {
    let Some(chat) = state.open_chat_guid.clone() else {
        state.toast = Some(("Open a chat to copy".into(), now_ms() + TOAST_MS));
        return;
    };
    let text = {
        let Ok(guard) = bridge.cache.lock() else {
            state.toast = Some(("Cache locked".into(), now_ms() + TOAST_MS));
            return;
        };
        let Ok(msgs) = guard.messages(&chat, 200, None) else {
            state.toast = Some(("No messages".into(), now_ms() + TOAST_MS));
            return;
        };
        if msgs.is_empty() {
            None
        } else {
            let idx = state.thread_sel_from_bottom.min(msgs.len() - 1);
            msgs.iter().rev().nth(idx).map(|m| {
                let t = m.text.trim();
                if !t.is_empty() {
                    t.to_string()
                } else {
                    m.attachments
                        .first()
                        .and_then(|a| a.name.clone())
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| "[attachment]".into())
                }
            })
        }
    };
    let Some(text) = text else {
        state.toast = Some(("Nothing to copy".into(), now_ms() + TOAST_MS));
        return;
    };
    let (yank, is_code) = if prefer_otp {
        crate::clipboard::yank_message_text(&text)
    } else {
        (text.trim().to_string(), false)
    };
    if yank.is_empty() {
        state.toast = Some(("Nothing to copy".into(), now_ms() + TOAST_MS));
        return;
    }
    match crate::clipboard::copy_text(&yank) {
        Ok(()) => {
            let preview = if yank.chars().count() > 40 {
                let short: String = yank.chars().take(37).collect();
                format!("{short}…")
            } else {
                yank
            };
            let msg = if is_code {
                format!("Copied code {preview}")
            } else {
                format!("Copied: {preview}")
            };
            state.toast = Some((msg, now_ms() + TOAST_MS));
        }
        Err(e) => {
            state.toast = Some((e, now_ms() + TOAST_MS));
        }
    }
}

fn paste_clipboard(state: &mut AppState) {
    match crate::clipboard::paste_text() {
        Ok(text) if !text.is_empty() => {
            if state.focus != Focus::Composer {
                state.focus = Focus::Composer;
            }
            apply_paste(state, &text);
            state.quit_armed = false;
            let n = text.chars().count();
            state.toast = Some((format!("Pasted {n} chars"), now_ms() + TOAST_MS));
        }
        Ok(_) => {
            state.toast = Some(("Clipboard empty".into(), now_ms() + TOAST_MS));
        }
        Err(e) => {
            state.toast = Some((e, now_ms() + TOAST_MS));
        }
    }
}

fn open_local_path(path: &std::path::Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        // Detach: xdg-open often exits 0 before the viewer is up; waiting can hang.
        Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        Err("open not supported on this OS".into())
    }
}

async fn send_attachment_file(state: &mut AppState, bridge: &Bridge, path: String) {
    let Some(chat) = state.open_chat_guid.clone() else {
        state.toast = Some(("Open a chat to attach a file".into(), now_ms() + TOAST_MS));
        return;
    };
    let normalized = crate::clipboard::normalize_path_input(&path);
    let p = std::path::PathBuf::from(&normalized);
    if !p.is_file() {
        state.toast = Some((format!("not a file: {}", p.display()), now_ms() + TOAST_MS));
        return;
    }
    state.toast = Some(("Uploading attachment…".into(), now_ms() + TOAST_MS));
    match bridge.client.upload_and_send_file(&chat, &p).await {
        Ok(_) => {
            state.toast = Some(("Attachment queued".into(), now_ms() + TOAST_MS));
            bridge.sync.request_refresh();
        }
        Err(e) => {
            state.toast = Some((format!("attach failed: {e}"), now_ms() + TOAST_MS));
        }
    }
}

fn log_client_err(err: tm_client::ClientError) {
    tracing::warn!(error = %err, "client action failed");
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn local_offset_secs() -> i32 {
    chrono::Local::now().offset().local_minus_utc()
}

fn event_reader_loop(tx: tokio::sync::mpsc::UnboundedSender<Event>) {
    loop {
        if tx.is_closed() {
            break;
        }
        match event::poll(Duration::from_millis(50)) {
            Ok(true) => match event::read() {
                Ok(evt) => {
                    if !forward_event(&evt) {
                        continue;
                    }
                    if tx.send(evt).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            },
            Ok(false) => {}
            Err(_) => break,
        }
    }
}

/// Drop high-frequency noise before it reaches the async UI loop.
fn forward_event(evt: &Event) -> bool {
    match evt {
        Event::Mouse(me) => matches!(
            me.kind,
            MouseEventKind::Down(MouseButton::Left)
                | MouseEventKind::Down(MouseButton::Right)
                | MouseEventKind::Down(MouseButton::Middle)
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        ),
        Event::Key(key) => key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat,
        Event::Paste(_) | Event::Resize(_, _) => true,
        // FocusGained/FocusLost/etc. — ignore.
        _ => false,
    }
}

fn terminal_supports_unicode() -> bool {
    if std::env::var("TERM").map(|t| t == "dumb").unwrap_or(false) {
        return false;
    }
    for k in ["LANG", "LC_ALL"] {
        if let Ok(v) = std::env::var(k) {
            return v.to_uppercase().contains("UTF-8");
        }
    }
    true
}
