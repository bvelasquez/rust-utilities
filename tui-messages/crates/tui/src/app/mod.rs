//! Interactive TUI application loop (App agent).

mod message_actions;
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

use crate::ai::{self, AiSession};
use crate::media::{self, GraphicsHost};
use crate::onboarding;
use crate::state::overlay;
use crate::state::OverlayState;
use crate::state::{
    apply_paste, build_view_model_with_ai, handle_key, selected_image_for_graphics,
    sync_list_selection, Action, AppState, DataSnapshot, KeyContext, OverlayChoice,
};
use crate::sync_bridge::{self, Bridge};
use crate::ui;
use crate::viewmodel::Focus;
use image::DynamicImage;

const FRAME_MIN_MS: u64 = 16;
const TOAST_MS: i64 = 4_000;
const MIN_MESSAGES: usize = 40;

#[derive(Debug, Clone)]
enum AiResultMsg {
    Analysis {
        generation: u64,
        chat_guid: String,
        fingerprint: String,
        result: Result<tm_client::ThreadAnalysis, String>,
    },
    Feel {
        generation: u64,
        chat_guid: String,
        fingerprint: String,
        result: Result<tm_client::ThreadFeel, String>,
    },
    DraftCritique {
        generation: u64,
        result: Result<tm_client::DraftCritique, String>,
    },
}

#[derive(Debug)]
struct ImageResultMsg {
    attachment_id: String,
    result: Result<DynamicImage, String>,
}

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
    // Probe Kitty/Sixel/iTerm after raw mode so capability queries work.
    let graphics = GraphicsHost::probe();
    tracing::info!("image preview via {}", graphics.protocol_name());

    let run_result = run_loop(bridge, &mut updates, config, graphics).await;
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
    mut graphics: GraphicsHost,
) -> anyhow::Result<()> {
    let mut state = AppState {
        sync_status: bridge.initial_status(),
        noise_filter: config.noise_filter,
        favorite_guids: config.favorite_guids.clone(),
        noise_guids: config.noise_guids.clone(),
        needs_you: config.needs_you.clone(),
        ai: AiSession::from_config(config.ai.as_ref()),
        message_saves: tm_shell::state::load_saves(),
        message_todos: tm_shell::state::load_todos(),
        message_reminders: tm_shell::state::load_reminders(),
        ..AppState::default()
    };

    let (evt_tx, mut evt_rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    tokio::task::spawn_blocking(move || event_reader_loop(evt_tx));
    let (ai_tx, mut ai_rx) = tokio::sync::mpsc::unbounded_channel::<AiResultMsg>();
    let (img_tx, mut img_rx) = tokio::sync::mpsc::unbounded_channel::<ImageResultMsg>();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut dirty = true;
    let mut last_draw = Instant::now();
    let mut ai_refresh = ai::AiRefreshScheduler::default();

    let backend = CrosstermBackend::new(io::stdout());
    let mut term = Terminal::new(backend)?;
    let unicode = terminal_supports_unicode();
    refresh_agent_pending(&mut state, &bridge).await;

    loop {
        tokio::select! {
            maybe_evt = evt_rx.recv() => {
                if let Some(evt) = maybe_evt {
                    match handle_crossterm_event(&mut state, &bridge, &mut config, &ai_tx, evt).await? {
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
                    on_sync_update(&mut state, &bridge, &config, &mut ai_refresh, upd);
                    dirty = true;
                } else {
                    break;
                }
            }
            maybe_ai = ai_rx.recv() => {
                if let Some(msg) = maybe_ai {
                    let chats = build_snapshot(&bridge, &state)
                        .ok()
                        .map(|s| s.chats)
                        .unwrap_or_default();
                    if apply_ai_result(&mut state, &msg, &chats) {
                        ai_refresh.mark_success(Instant::now());
                    }
                    dirty = true;
                }
            }
            maybe_img = img_rx.recv() => {
                if let Some(msg) = maybe_img {
                    match msg.result {
                        Ok(img) => state.images.finish_ok(msg.attachment_id, img),
                        Err(err) => state.images.finish_err(msg.attachment_id, err),
                    }
                    dirty = true;
                }
            }
            _ = tick.tick() => {
                let now = now_ms();
                for t in tm_shell::state::tick_reminder_due(&mut state, now) {
                    state.toast = Some((t, now + TOAST_MS));
                }
                dirty = true;
            }
        }

        if state.ai.watchdog_loading(ai::AI_LOADING_WATCHDOG) {
            dirty = true;
        }
        if state.ai_request_pending {
            state.ai_request_pending = false;
            if let Some(guid) = state.open_chat_guid.clone() {
                ai_refresh.request_manual(guid, Instant::now(), ai::MANUAL_DEBOUNCE);
            }
        }
        let min_interval = config
            .ai
            .as_ref()
            .map(|a| Duration::from_millis(a.auto_refresh_min_interval_ms))
            .unwrap_or(ai::DEFAULT_AUTO_MIN_INTERVAL);
        if let Some(ready) = ai_refresh.poll(Instant::now(), min_interval) {
            let force = ready.kind == ai::AiRefreshKind::Manual;
            match state.ai.strip_mode {
                ai::AiStripMode::Brief => {
                    maybe_spawn_ai_analysis(
                        &mut state,
                        &bridge,
                        &config,
                        &ai_tx,
                        &ready.guid,
                        force,
                    );
                }
                ai::AiStripMode::Feel => {
                    maybe_spawn_ai_feel(&mut state, &bridge, &config, &ai_tx, &ready.guid, force);
                }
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
        message_actions::select_pending_message(&mut state, &bridge);
        mark_open_chat_viewed(&mut state, &snapshot);
        let filtered = filtered_guids(&state, &snapshot);
        sync_list_selection(&mut state, &filtered);
        maybe_prefetch_images(&mut state, &bridge, &snapshot.open_messages, &img_tx);

        let (ai_hint, ai_configured) = ai_ui_flags(&config);
        let mut vm = build_view_model_with_ai(
            &state,
            &snapshot,
            now_ms,
            local_offset_secs(),
            unicode,
            ai_hint,
            ai_configured,
        );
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

        if graphics.pixel_capable {
            if let Some(ref mut thread) = vm.thread {
                if let Some((id, img)) = selected_image_for_graphics(thread, &state.images) {
                    graphics.bind(&id, img.as_ref());
                } else {
                    graphics.clear();
                }
            } else {
                graphics.clear();
            }
        }

        term.draw(|f| {
            let graphics_area = ui::draw(f, &vm);
            if let Some(area) = graphics_area {
                if graphics.pixel_capable {
                    graphics.render(f, area);
                }
            }
        })?;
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
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
    evt: Event,
) -> anyhow::Result<EventOutcome> {
    match evt {
        Event::Key(key) if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat => {
            let snapshot = build_snapshot(bridge, state)?;
            let filtered = filtered_guids(state, &snapshot);
            sync_list_selection(state, &filtered);
            let ctx = build_key_context(state, &snapshot);
            let actions = handle_key(state, key, &ctx);
            return execute_actions(state, bridge, config, ai_tx, actions).await;
        }
        Event::Mouse(me) => {
            return handle_mouse_event(state, bridge, config, ai_tx, me).await;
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
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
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
    let (ai_hint, ai_configured) = ai_ui_flags(config);
    let mut vm = build_view_model_with_ai(
        state,
        &snapshot,
        now_ms(),
        local_offset_secs(),
        unicode,
        ai_hint,
        ai_configured,
    );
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
            ui::HitTarget::Composer | ui::HitTarget::AiStrip => {
                if (state.open_chat_guid.is_some() || state.draft_to.is_some())
                    && state.focus != Focus::Composer
                {
                    state.focus = Focus::Composer;
                    changed = true;
                }
            }
            ui::HitTarget::AiReplyChip { index } => {
                if let Some(text) = state.ai.display_replies().get(index).cloned() {
                    actions.push(Action::FillComposer(text));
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
            ui::HitTarget::AiStrip | ui::HitTarget::AiReplyChip { .. } => {
                let max = ai_strip_scroll_max(&vm, area.width);
                let prev = state.ai.summary_scroll.min(max);
                state.ai.scroll_summary(-1, max);
                changed = state.ai.summary_scroll != prev;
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
            ui::HitTarget::AiStrip | ui::HitTarget::AiReplyChip { .. } => {
                let max = ai_strip_scroll_max(&vm, area.width);
                let prev = state.ai.summary_scroll.min(max);
                state.ai.scroll_summary(1, max);
                changed = state.ai.summary_scroll != prev;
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
        return execute_actions(state, bridge, config, ai_tx, actions).await;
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
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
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
                refresh_agent_pending(state, bridge).await;
                state.toast = Some(("Refreshing…".into(), now_ms() + TOAST_MS));
            }
            Action::OpenChat(guid) => {
                let switched = state.open_chat_guid.as_deref() != Some(guid.as_str());
                state.open_chat_guid = Some(guid.clone());
                state.draft_to = None;
                state.reply_target = None;
                state.scroll_from_bottom = 0;
                state.thread_sel_from_bottom = 0;
                state.loading_older = false;
                if switched {
                    state.ai.generation = state.ai.generation.saturating_add(1);
                    state.ai.chat_guid = Some(guid.clone());
                    state.ai.clear_display();
                }
                mark_chat_viewed_from_cache(state, bridge, &guid);
                maybe_prefetch_history(bridge, &guid).await;
                let _ = std::fs::write(
                    tm_client::data_dir().join("last_open_chat"),
                    guid.as_bytes(),
                );
                if state.ai.strip_visible {
                    // Restore from cache when possible; only hit the API if messages changed.
                    if !restore_ai_from_cache(state, bridge, config, &guid) {
                        state.ai_request_pending = true;
                    }
                }
            }
            Action::SendMessage {
                target,
                text,
                send_at_ms,
            } => {
                let chat_guid = match &target {
                    tm_client::SendTarget::Chat(g) => g.clone(),
                    tm_client::SendTarget::To(_) => String::new(),
                };
                let source = state.composer_source;
                state.tag_composer(ai::ToneSampleSource::Typed);
                if bridge
                    .outbox
                    .send_at(target, &text, send_at_ms)
                    .map_err(log_client_err)
                    .is_ok()
                    && send_at_ms.is_none()
                {
                    let _ = ai::record_outgoing(&text, &chat_guid, source, now_ms());
                }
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
            Action::MarkViewed(guid) => {
                mark_chat_viewed_from_cache(state, bridge, &guid);
            }
            Action::ShowToast(msg) => {
                state.toast = Some((msg, now_ms() + TOAST_MS));
            }
            Action::PersistNoiseFilter => {
                config.noise_filter = state.noise_filter;
                if let Err(e) = config.save() {
                    state.toast = Some((
                        format!("noise filter save failed: {e}"),
                        now_ms() + TOAST_MS,
                    ));
                }
            }
            Action::PersistFavorites => {
                config.favorite_guids = state.favorite_guids.clone();
                if let Err(e) = config.save() {
                    state.toast =
                        Some((format!("favorites save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::PersistNoiseGuids => {
                config.noise_guids = state.noise_guids.clone();
                if let Err(e) = config.save() {
                    state.toast =
                        Some((format!("noise marks save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::SnoozeNeedsYou(guid) => {
                let activity = chat_last_activity(bridge, &guid);
                state.snooze_needs_you(&guid, activity);
                config.needs_you = state.needs_you.clone();
                let _ = config.save();
                state.toast = Some(("Snoozed until new activity".into(), now_ms() + TOAST_MS));
            }
            Action::IgnoreNeedsYou(guid) => {
                let activity = chat_last_activity(bridge, &guid);
                state.ignore_needs_you(&guid, activity);
                config.needs_you = state.needs_you.clone();
                let _ = config.save();
                state.toast = Some(("Ignored on Needs You".into(), now_ms() + TOAST_MS));
            }
            Action::ClearNeedsYouDismiss(guid) => {
                if state.needs_you.clear_dismissal(&guid) {
                    config.needs_you = state.needs_you.clone();
                    let _ = config.save();
                    state.toast = Some(("Needs You dismiss cleared".into(), now_ms() + TOAST_MS));
                }
            }
            Action::ToggleNeedsYouKind(key) => {
                state.needs_you.toggle_kind(key);
                config.needs_you = state.needs_you.clone();
                let _ = config.save();
                state.toast = Some((
                    format!(
                        "{}: {}",
                        key.label(),
                        if state.needs_you.kind_enabled(key) {
                            "on"
                        } else {
                            "off"
                        }
                    ),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::CycleNeedsYouAge { forward } => {
                state.needs_you.cycle_max_age(forward);
                config.needs_you = state.needs_you.clone();
                let _ = config.save();
                state.toast = Some((
                    format!("Needs You age: {}", state.needs_you.age_label()),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::PersistNeedsYou => {
                config.needs_you = state.needs_you.clone();
                if let Err(e) = config.save() {
                    state.toast =
                        Some((format!("needs_you save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::ApproveAgentPending(client_id) => {
                match bridge.client.approve_agent_pending(&client_id).await {
                    Ok(item) => {
                        let _ = tm_shell::ai::append_audit(&tm_shell::ai::AuditEntry {
                            ts_ms: now_ms(),
                            kind: "agent_approve".into(),
                            device_id: None,
                            chat_guid: item.chat_guid.clone(),
                            client_id: Some(client_id),
                            preview: item.text.chars().take(80).collect(),
                            decision: Some("approved".into()),
                        });
                        refresh_agent_pending(state, bridge).await;
                        state.overlay = None;
                        state.toast = Some(("Approved — sending…".into(), now_ms() + TOAST_MS));
                    }
                    Err(e) => {
                        state.toast = Some((format!("Approve failed: {e}"), now_ms() + TOAST_MS));
                    }
                }
            }
            Action::RejectAgentPending(client_id) => {
                match bridge.client.reject_agent_pending(&client_id).await {
                    Ok(item) => {
                        let _ = tm_shell::ai::append_audit(&tm_shell::ai::AuditEntry {
                            ts_ms: now_ms(),
                            kind: "agent_reject".into(),
                            device_id: None,
                            chat_guid: item.chat_guid.clone(),
                            client_id: Some(client_id),
                            preview: item.text.chars().take(80).collect(),
                            decision: Some("rejected".into()),
                        });
                        refresh_agent_pending(state, bridge).await;
                        state.overlay = None;
                        state.toast = Some(("Rejected pending send".into(), now_ms() + TOAST_MS));
                    }
                    Err(e) => {
                        state.toast = Some((format!("Reject failed: {e}"), now_ms() + TOAST_MS));
                    }
                }
            }
            Action::SetReplyTarget { message_guid } => {
                if let Some(t) = resolve_reply_target(state, bridge, &message_guid) {
                    state.reply_target = Some(t);
                    state.focus = Focus::Composer;
                }
            }
            Action::ClearReplyTarget => {
                state.reply_target = None;
            }
            Action::SetOpenChatMark(status) => {
                let handle = {
                    let chats = bridge
                        .cache
                        .lock()
                        .ok()
                        .and_then(|cache| cache.chats().ok())
                        .unwrap_or_default();
                    crate::state::marks::open_chat_handle(&chats, state.open_chat_guid.as_deref())
                };
                match handle {
                    Some(handle) => apply_contact_mark(state, bridge, &handle, status).await,
                    None => {
                        state.toast = Some((
                            "Only a direct chat with a phone or email can be marked".into(),
                            now_ms() + TOAST_MS,
                        ));
                    }
                }
            }
            Action::SetMark { handle, status } => {
                apply_contact_mark(state, bridge, &handle, status).await;
            }
            Action::SendReadyReply => {
                if let Some(rr) = state.ready_replies.get(state.ready_reply_cursor).cloned() {
                    // Mirror OpenChat so AI generation/loading reset on switch.
                    let switched = state.open_chat_guid.as_deref() != Some(rr.chat_guid.as_str());
                    state.open_chat_guid = Some(rr.chat_guid.clone());
                    state.selected_chat_guid = Some(rr.chat_guid.clone());
                    if switched {
                        state.ai.generation = state.ai.generation.saturating_add(1);
                        state.ai.chat_guid = Some(rr.chat_guid.clone());
                        state.ai.clear_display();
                        if state.ai.strip_visible
                            && !restore_ai_from_cache(state, bridge, config, &rr.chat_guid)
                        {
                            state.ai_request_pending = true;
                        }
                    }
                    state.composer_text = rr.draft;
                    state.composer_cursor = state.composer_text.chars().count();
                    state.tag_composer(ai::ToneSampleSource::Ready);
                    state.focus = Focus::Composer;
                    state.toast = Some((
                        "Ready reply in composer — Enter to send".into(),
                        now_ms() + TOAST_MS,
                    ));
                }
            }
            Action::DiscardReadyReply => {
                if state.ready_reply_cursor < state.ready_replies.len() {
                    state.ready_replies.remove(state.ready_reply_cursor);
                    if !state.ready_replies.is_empty()
                        && state.ready_reply_cursor >= state.ready_replies.len()
                    {
                        state.ready_reply_cursor = state.ready_replies.len() - 1;
                    } else if state.ready_replies.is_empty() {
                        state.ready_reply_cursor = 0;
                    }
                }
            }
            Action::BackfillTone { limit } => {
                let Ok(guard) = bridge.cache.lock() else {
                    state.toast = Some(("Cache locked — try again".into(), now_ms() + TOAST_MS));
                    continue;
                };
                match guard.recent_from_me(limit.saturating_mul(2).max(limit)) {
                    Ok(msgs) => {
                        let iter = msgs
                            .iter()
                            .map(|m| (m.chat_guid.as_str(), m.text.as_str(), m.sent_ms));
                        match ai::backfill_from_outgoing(iter, limit) {
                            Ok(r) => {
                                state.toast = Some((
                                    format!("Tone backfill: {} new sample(s)", r.added),
                                    now_ms() + TOAST_MS,
                                ));
                            }
                            Err(e) => {
                                state.toast = Some((
                                    format!("Tone backfill failed: {e}"),
                                    now_ms() + TOAST_MS,
                                ));
                            }
                        }
                    }
                    Err(e) => {
                        state.toast = Some((
                            format!("Tone backfill scan failed: {e}"),
                            now_ms() + TOAST_MS,
                        ));
                    }
                }
            }
            Action::PersistAiStripVisible => {
                let ai = config.ai.get_or_insert_with(tm_client::AiConfig::default);
                ai.strip_visible = state.ai.strip_visible;
                if let Err(e) = config.save() {
                    state.toast = Some((format!("AI prefs save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::OpenAttachment => {
                open_newest_attachment(state, bridge).await;
            }
            Action::SaveAttachment => {
                save_newest_attachment(state, bridge).await;
            }
            Action::OpenAttachmentFile {
                attachment_id,
                message_guid,
            } => {
                open_attachment_file(
                    state,
                    bridge,
                    &attachment_id,
                    message_guid.as_deref(),
                    false,
                )
                .await;
            }
            Action::RevealAttachmentFile {
                attachment_id,
                message_guid,
            } => {
                open_attachment_file(state, bridge, &attachment_id, message_guid.as_deref(), true)
                    .await;
            }
            Action::SaveAttachmentFile {
                attachment_id,
                message_guid,
                suggested_name,
            } => {
                save_attachment_file(
                    state,
                    bridge,
                    &attachment_id,
                    message_guid.as_deref(),
                    suggested_name.as_deref(),
                )
                .await;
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
            Action::FillComposer(text) => {
                state.composer_text = text;
                state.composer_cursor = state.composer_text.chars().count();
                state.tag_composer(ai::ToneSampleSource::Chip);
                state.focus = Focus::Composer;
            }
            Action::RequestAiAnalysis => {
                state.ai.strip_mode = ai::AiStripMode::Brief;
                state.ai_request_pending = true;
            }
            Action::RequestAiFeel => {
                state.ai.strip_mode = ai::AiStripMode::Feel;
                state.ai_request_pending = true;
            }
            Action::OpenAiCoach
            | Action::SendAiCoach
            | Action::ClearAiCoach
            | Action::SaveCoachAsContext => {
                state.toast = Some((
                    "AI Coach is in tm-gui (Ask / Ctrl+Shift+A)".into(),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::RequestDraftCritique => {
                spawn_draft_critique(state, bridge, config, ai_tx);
            }
            Action::ApplyDraftRewrite => {
                if let Some(rewrite) = state.ai.draft_review.rewrite.clone() {
                    let text = rewrite.trim().to_string();
                    if !text.is_empty() {
                        state.composer_text = text;
                        state.composer_cursor = state.composer_text.chars().count();
                        state.tag_composer(ai::ToneSampleSource::Chip);
                        state.focus = Focus::Composer;
                        state.toast = Some(("Rewrite applied".into(), now_ms() + TOAST_MS));
                    }
                }
            }
            Action::CopySelectedFact => {
                copy_selected_fact(state);
            }
            Action::CopySelectedDossierFact
            | Action::AddDossierFact
            | Action::DeleteDossierFact => {
                state.toast = Some((
                    "Me dossier editing is in tm-gui (Me / Shift+D)".into(),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::CopySelectedContextNote => {
                copy_selected_context_note(state);
            }
            Action::AddContextNote | Action::DeleteContextNote => {
                state.toast = Some((
                    "Context notes editing is in tm-gui (Context / Shift+C)".into(),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::OpenSearchHit { .. } => {
                state.toast = Some((
                    "Message search is available in tm-gui (Ctrl+F)".into(),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::OpenAlbum | Action::OpenAlbumHit { .. } => {
                state.toast = Some((
                    "Photo album is available in tm-gui (Shift+P)".into(),
                    now_ms() + TOAST_MS,
                ));
            }
            Action::OpenSavedMessages => message_actions::handle_open_saved(state),
            Action::OpenTodos => message_actions::handle_open_todos(state),
            Action::OpenReminders => message_actions::handle_open_reminders(state),
            Action::OpenSavedHit {
                chat_guid,
                message_guid,
            } => message_actions::handle_open_saved_hit(state, bridge, chat_guid, message_guid),
            Action::OpenTodoHit {
                chat_guid,
                message_guid,
            } => message_actions::handle_open_todo_hit(state, bridge, chat_guid, message_guid),
            Action::ToggleSaveSelectedMessage => message_actions::toggle_save(state, bridge),
            Action::TogglePinSelectedMessage => message_actions::toggle_pin(state, bridge),
            Action::AddTodoFromSelected => message_actions::add_todo(state, bridge),
            Action::ToggleTodo(id) => message_actions::toggle_todo(state, &id),
            Action::SetReminderOnSelected { preset } => {
                message_actions::set_reminder(state, bridge, preset);
            }
            Action::DismissReminder(id) => message_actions::dismiss_reminder(state, &id),
            Action::PersistMessageSaves => {
                if let Err(e) = tm_shell::state::save_saves(&state.message_saves) {
                    state.toast = Some((format!("saves save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::PersistMessageTodos => {
                if let Err(e) = tm_shell::state::save_todos(&state.message_todos) {
                    state.toast = Some((format!("todos save failed: {e}"), now_ms() + TOAST_MS));
                }
            }
            Action::PersistMessageReminders => {
                if let Err(e) = tm_shell::state::save_reminders(&state.message_reminders) {
                    state.toast =
                        Some((format!("reminders save failed: {e}"), now_ms() + TOAST_MS));
                }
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

fn on_sync_update(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    ai_refresh: &mut ai::AiRefreshScheduler,
    upd: SyncUpdate,
) {
    match upd {
        SyncUpdate::Status(st) => state.sync_status = st,
        SyncUpdate::ChatsChanged => {}
        SyncUpdate::MessagesChanged { chat_guid } => {
            if state.open_chat_guid.as_deref() == Some(chat_guid.as_str()) {
                state.loading_older = false;
                let auto = config
                    .ai
                    .as_ref()
                    .is_some_and(|a| a.enabled && a.auto_refresh);
                if auto && state.ai.strip_visible {
                    let settle = config
                        .ai
                        .as_ref()
                        .map(|a| Duration::from_millis(a.auto_refresh_settle_ms))
                        .unwrap_or(ai::DEFAULT_AUTO_SETTLE);
                    ai_refresh.request_auto(chat_guid, Instant::now(), settle);
                }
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

fn mark_open_chat_viewed(state: &mut AppState, snap: &DataSnapshot) {
    let Some(guid) = state.open_chat_guid.clone() else {
        return;
    };
    if let Some(chat) = snap.chats.iter().find(|c| c.guid == guid) {
        state.mark_chat_viewed(&guid, chat.last_activity_ms);
    }
}

fn mark_chat_viewed_from_cache(state: &mut AppState, bridge: &Bridge, guid: &str) {
    let activity = bridge
        .cache
        .lock()
        .ok()
        .and_then(|guard| {
            guard.chats().ok().and_then(|chats| {
                chats
                    .into_iter()
                    .find(|c| c.guid == guid)
                    .map(|c| c.last_activity_ms)
            })
        })
        .unwrap_or(0);
    state.mark_chat_viewed(guid, activity);
}

fn resolve_reply_target(
    state: &AppState,
    bridge: &Bridge,
    message_guid: &str,
) -> Option<tm_shell::state::ReplyComposerTarget> {
    let open = state.open_chat_guid.as_ref()?;
    let Ok(guard) = bridge.cache.lock() else {
        return None;
    };
    let msgs = guard.messages(open, 500, None).ok()?;
    let pending: Vec<tm_client::PendingMessage> = guard
        .pending_for_chat(open)
        .ok()?
        .into_iter()
        .map(|r| tm_client::PendingMessage {
            client_id: r.client_id,
            text: r.text,
            created_ms: r.created_ms,
            state: r.state,
            error: r.error,
        })
        .collect();
    tm_shell::state::resolve_reply_composer_target(message_guid, &msgs, &pending)
}

fn build_key_context(state: &AppState, data: &DataSnapshot) -> KeyContext {
    let filtered_guids = filtered_guids(state, data);
    let chat_count = filtered_guids.len();

    let overlay_choices = match &state.overlay {
        Some(OverlayState::QuickSwitcher { query, .. }) => {
            let inbox = crate::state::marks::inbox_chats(&data.chats, &data.marks);
            overlay_choices_from_picker(overlay::quick_switcher_results(&inbox, query, 20).results)
        }
        Some(OverlayState::Spam { .. }) => {
            crate::state::marks::spam_contacts(&data.chats, &data.marks)
                .into_iter()
                .map(|row| OverlayChoice {
                    chat_guid: row.chat_guid,
                    handle: Some(row.handle),
                    message_guid: None,
                })
                .collect()
        }
        Some(OverlayState::NewMessage { to_input, .. }) => {
            overlay_choices_from_picker(overlay::new_message_suggestions(&data.chats, to_input))
        }
        Some(OverlayState::NeedsYou {
            filter,
            show_ignored,
            ..
        }) => {
            let now = chrono::Utc::now().timestamp_millis();
            let inbox: Vec<_> = data
                .chats
                .iter()
                .filter(|chat| !crate::state::marks::is_marked(chat, &data.marks))
                .cloned()
                .collect();
            let index = tm_shell::state::needs_you::index_needs_you(
                &inbox,
                &state.noise_guids,
                now,
                |_| Vec::new(),
                &state.needs_you,
                *show_ignored,
            );
            let q = filter.trim().to_ascii_lowercase();
            index
                .visible
                .into_iter()
                .filter(|i| {
                    q.is_empty()
                        || i.title.to_ascii_lowercase().contains(&q)
                        || i.beat.to_ascii_lowercase().contains(&q)
                        || i.kind.label().to_ascii_lowercase().contains(&q)
                })
                .map(|i| OverlayChoice {
                    chat_guid: Some(i.chat_guid),
                    handle: None,
                    message_guid: None,
                })
                .collect()
        }
        Some(OverlayState::SavedMessages { filter, .. }) => {
            let q = filter.trim().to_ascii_lowercase();
            let mut rows: Vec<_> = state
                .message_saves
                .iter()
                .filter(|s| {
                    q.is_empty()
                        || s.snippet.to_ascii_lowercase().contains(&q)
                        || s.chat_guid.to_ascii_lowercase().contains(&q)
                })
                .collect();
            rows.sort_by_key(|row| std::cmp::Reverse(row.saved_ms));
            rows.into_iter()
                .map(|s| OverlayChoice {
                    chat_guid: Some(s.chat_guid.clone()),
                    handle: None,
                    message_guid: Some(s.message_guid.clone()),
                })
                .collect()
        }
        Some(OverlayState::Todos { filter, .. }) => {
            let q = filter.trim().to_ascii_lowercase();
            state
                .message_todos
                .iter()
                .filter(|t| {
                    q.is_empty()
                        || t.text.to_ascii_lowercase().contains(&q)
                        || t.chat_guid.to_ascii_lowercase().contains(&q)
                })
                .map(|t| OverlayChoice {
                    chat_guid: Some(t.chat_guid.clone()),
                    handle: Some(t.id.clone()),
                    message_guid: t.message_guid.clone(),
                })
                .collect()
        }
        Some(OverlayState::Reminders { filter, .. }) => {
            let q = filter.trim().to_ascii_lowercase();
            state
                .message_reminders
                .iter()
                .filter(|r| !r.dismissed)
                .filter(|r| {
                    q.is_empty()
                        || r.text.to_ascii_lowercase().contains(&q)
                        || r.chat_guid.to_ascii_lowercase().contains(&q)
                })
                .map(|r| OverlayChoice {
                    chat_guid: Some(r.chat_guid.clone()),
                    handle: Some(r.id.clone()),
                    message_guid: r.message_guid.clone(),
                })
                .collect()
        }
        Some(OverlayState::AgentPending { .. }) => state
            .agent_pending
            .iter()
            .filter_map(|e| {
                e.chat_guid.clone().map(|g| OverlayChoice {
                    chat_guid: Some(g),
                    handle: None,
                    message_guid: None,
                })
            })
            .collect(),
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
        selected_bubble_key: tm_shell::state::selected_bubble_key(state, data),
    }
}

fn overlay_choices_from_picker(items: Vec<crate::viewmodel::PickerItem>) -> Vec<OverlayChoice> {
    items
        .into_iter()
        .map(|i| OverlayChoice {
            chat_guid: i.chat_guid,
            handle: i.handle,
            message_guid: None,
        })
        .collect()
}

fn filtered_guids(state: &AppState, data: &DataSnapshot) -> Vec<String> {
    let mut rows: Vec<crate::viewmodel::ChatRow> = data
        .chats
        .iter()
        .filter(|c| {
            crate::state::noise::chat_passes_filters(
                c,
                &state.chat_filter,
                state.noise_filter,
                &state.noise_guids,
            ) && !crate::state::marks::is_marked(c, &data.marks)
        })
        .map(|c| crate::viewmodel::ChatRow {
            guid: c.guid.clone(),
            title: c.name.clone(),
            preview: String::new(),
            preview_from_me: false,
            last_activity_ms: c.last_activity_ms,
            unread: 0,
            is_group: false,
            favorited: state.is_favorite(&c.guid),
            noise_marked: state.is_noise_marked(&c.guid),
            needs_you: None,
        })
        .collect();
    crate::state::sort_chats_favorites_first(&mut rows);
    rows.into_iter().map(|c| c.guid).collect()
}

fn chat_last_activity(bridge: &Bridge, guid: &str) -> i64 {
    let Ok(guard) = bridge.cache.lock() else {
        return 0;
    };
    guard
        .chats()
        .ok()
        .and_then(|chats| {
            chats
                .into_iter()
                .find(|c| c.guid == guid)
                .map(|c| c.last_activity_ms)
        })
        .unwrap_or(0)
}

fn ai_strip_scroll_max(vm: &crate::viewmodel::ViewModel, area_width: u16) -> usize {
    let dock_w = if area_width < ui::layout_narrow_break {
        area_width
    } else {
        area_width
            .saturating_sub(ui::list_width_for_area(area_width))
            .saturating_sub(1)
    };
    vm.ai_strip
        .as_ref()
        .map(|s| ui::ai_strip_max_scroll(s, dock_w))
        .unwrap_or(0)
}

fn ai_ui_flags(config: &tm_client::Config) -> (Option<String>, bool) {
    let Some(ai) = config.ai.as_ref() else {
        return (None, false);
    };
    if !ai.enabled {
        return (None, false);
    }
    let configured = ai.has_credentials();
    let hint = if configured {
        None
    } else {
        Some("Set [ai] api_key / api_key_cmd or TM_AI_API_KEY in ~/.config/tm/config.toml".into())
    };
    (hint, true)
}

async fn apply_contact_mark(
    state: &mut AppState,
    bridge: &Bridge,
    handle: &str,
    status: tm_proto::MarkStatus,
) {
    match bridge.client.put_mark(handle, status).await {
        Ok(mark) => {
            if let Ok(mut cache) = bridge.cache.lock() {
                let _ = cache.apply_mark(&mark);
            }
            state.toast = Some((
                crate::state::marks::mark_toast(status).into(),
                now_ms() + TOAST_MS,
            ));
        }
        Err(err) => {
            state.toast = Some((format!("Mark failed: {err}"), now_ms() + TOAST_MS));
        }
    }
}

async fn refresh_agent_pending(state: &mut AppState, bridge: &Bridge) {
    match bridge.client.agent_pending().await {
        Ok(items) => tm_shell::state::replace_agent_pending(state, items),
        Err(e) => tracing::debug!("agent_pending refresh: {e}"),
    }
}

/// Apply an AI result. Returns true when Brief/Feel succeeded (for auto min-interval).
fn apply_ai_result(state: &mut AppState, msg: &AiResultMsg, chats: &[tm_proto::Chat]) -> bool {
    match msg {
        AiResultMsg::Analysis {
            generation,
            chat_guid,
            fingerprint,
            result,
        } => {
            if *generation != state.ai.generation {
                return false;
            }
            // Clear spinner even if the user switched chats mid-request.
            state.ai.loading = false;
            state.ai.loading_started = None;
            if state.open_chat_guid.as_deref() != Some(chat_guid.as_str()) {
                return false;
            }
            match result {
                Ok(analysis) => {
                    let analysis = ai::normalize_analysis(analysis.clone());
                    let summary = ai::format_brief_with_timing(&analysis);
                    state.ai.error = None;
                    state.ai.summary = summary.clone();
                    state.ai.suggested_replies = analysis.suggested_replies.clone();
                    // Chronological beats; keep the newest visible after each refresh.
                    state.ai.pin_summary_to_end();
                    state.ai.last_fingerprint = Some(fingerprint.clone());
                    let _ = ai::save_analysis(
                        chat_guid,
                        &ai::CachedAnalysis {
                            fingerprint: fingerprint.clone(),
                            summary,
                            suggested_replies: analysis.suggested_replies.clone(),
                            updated_ms: now_ms(),
                        },
                    );
                    let _ = ai::merge_and_save_facts(chat_guid, &analysis.facts, now_ms());
                    let _ = ai::merge_ai_user_facts(&analysis.user_facts, now_ms());
                    if let Some(chat) = chats.iter().find(|c| &c.guid == chat_guid) {
                        tm_shell::state::maybe_queue_ready_reply(
                            state,
                            chat,
                            &analysis.suggested_replies,
                            now_ms(),
                        );
                    }
                    true
                }
                Err(e) => {
                    state.ai.error = Some(e.clone());
                    false
                }
            }
        }
        AiResultMsg::Feel {
            generation,
            chat_guid,
            fingerprint,
            result,
        } => {
            if *generation != state.ai.generation {
                return false;
            }
            state.ai.loading = false;
            state.ai.loading_started = None;
            if state.open_chat_guid.as_deref() != Some(chat_guid.as_str()) {
                return false;
            }
            match result {
                Ok(feel) => {
                    let feel = ai::normalize_feel(feel.clone());
                    let formatted = ai::format_feel(&feel);
                    state.ai.error = None;
                    state.ai.feel_summary = formatted.clone();
                    state.ai.feel_replies = feel.suggested_replies.clone();
                    state.ai.pin_summary_to_end();
                    state.ai.feel_fingerprint = Some(fingerprint.clone());
                    let _ = ai::save_feel(
                        chat_guid,
                        &ai::CachedFeel {
                            fingerprint: fingerprint.clone(),
                            summary: formatted,
                            suggested_replies: feel.suggested_replies.clone(),
                            updated_ms: now_ms(),
                        },
                    );
                    let _ = ai::merge_ai_user_facts(&feel.user_facts, now_ms());
                    true
                }
                Err(e) => {
                    state.ai.error = Some(e.clone());
                    false
                }
            }
        }
        AiResultMsg::DraftCritique { generation, result } => {
            if *generation != state.ai.draft_review.generation {
                return false;
            }
            state.ai.draft_review.loading = false;
            match result {
                Ok(critique) => {
                    state.ai.draft_review.error = None;
                    state.ai.draft_review.score = Some(critique.score);
                    state.ai.draft_review.fit = critique.fit.clone();
                    state.ai.draft_review.summary = critique.summary.clone();
                    state.ai.draft_review.issues = critique.issues.clone();
                    state.ai.draft_review.rewrite =
                        critique.rewrite.clone().filter(|s| !s.trim().is_empty());
                    if !matches!(state.overlay, Some(OverlayState::DraftReview)) {
                        state.overlay = Some(OverlayState::DraftReview);
                    }
                }
                Err(e) => {
                    state.ai.draft_review.error = Some(e.clone());
                    if !matches!(state.overlay, Some(OverlayState::DraftReview)) {
                        state.overlay = Some(OverlayState::DraftReview);
                    }
                }
            }
            false
        }
    }
}

/// Restore cached commentary when the message fingerprint is unchanged.
/// Returns true if the strip is already up to date (no API call needed).
fn restore_ai_from_cache(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    chat_guid: &str,
) -> bool {
    let Some(ai_cfg) = config.ai.as_ref() else {
        return true;
    };
    if !ai_cfg.enabled || !ai_cfg.has_credentials() {
        return true;
    }
    let messages = {
        let Ok(guard) = bridge.cache.lock() else {
            return false;
        };
        guard
            .messages(chat_guid, ai_cfg.message_window as usize, None)
            .unwrap_or_default()
    };
    let fp = ai::message_fingerprint_for(chat_guid, &messages);
    if state.ai.chat_guid.as_deref() == Some(chat_guid)
        && state.ai.last_fingerprint.as_deref() == Some(fp.as_str())
        && !state.ai.summary.is_empty()
        && state.ai.error.is_none()
    {
        state.ai.loading = false;
        state.ai.loading_started = None;
        return true;
    }
    if let Some(cached) = ai::load_if_fingerprint(chat_guid, &fp) {
        state.ai.chat_guid = Some(chat_guid.to_string());
        state.ai.apply_cached(&cached);
        return true;
    }
    false
}

fn maybe_spawn_ai_analysis(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
    chat_guid: &str,
    force: bool,
) {
    if !state.ai.strip_visible {
        return;
    }
    let Some(ai_cfg) = config.ai.clone() else {
        return;
    };
    if !ai_cfg.enabled {
        return;
    }
    if !ai_cfg.has_credentials() {
        state.ai.loading = false;
        state.ai.loading_started = None;
        state.ai.error = None;
        return;
    }

    if !force && restore_ai_from_cache(state, bridge, config, chat_guid) {
        return;
    }

    let messages = {
        let Ok(guard) = bridge.cache.lock() else {
            return;
        };
        guard
            .messages(chat_guid, ai_cfg.message_window as usize, None)
            .unwrap_or_default()
    };
    let fp = ai::message_fingerprint_for(chat_guid, &messages);
    // Auto: skip duplicate in-flight. Manual (a/e): always re-request.
    if !force && state.ai.last_fingerprint.as_deref() == Some(fp.as_str()) && state.ai.loading {
        return;
    }
    // Invalidate in-flight results so overlapping auto refreshes don't race.
    state.ai.generation = state.ai.generation.saturating_add(1);
    state.ai.last_fingerprint = Some(fp.clone());
    state.ai.begin_loading();
    state.ai.chat_guid = Some(chat_guid.to_string());

    let title = bridge
        .cache
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .chats()
                .ok()
                .and_then(|cs| cs.into_iter().find(|c| c.guid == chat_guid).map(|c| c.name))
        })
        .unwrap_or_else(|| chat_guid.to_string());

    let generation = state.ai.generation;
    let guid = chat_guid.to_string();
    let tx = ai_tx.clone();
    let media = bridge.client.clone();
    tokio::spawn(async move {
        let result = ai::analyze(&ai_cfg, &messages, &guid, &title, Some(&media)).await;
        let fingerprint = ai::message_fingerprint_for(&guid, &messages);
        let _ = tx.send(AiResultMsg::Analysis {
            generation,
            chat_guid: guid,
            fingerprint,
            result,
        });
    });
}

fn restore_feel_from_cache(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    chat_guid: &str,
) -> bool {
    let Some(ai_cfg) = config.ai.as_ref() else {
        return true;
    };
    if !ai_cfg.enabled || !ai_cfg.has_credentials() {
        return true;
    }
    let messages = {
        let Ok(guard) = bridge.cache.lock() else {
            return false;
        };
        guard
            .messages(chat_guid, ai_cfg.message_window as usize, None)
            .unwrap_or_default()
    };
    let fp = ai::message_fingerprint_for(chat_guid, &messages);
    if state.ai.chat_guid.as_deref() == Some(chat_guid)
        && state.ai.feel_fingerprint.as_deref() == Some(fp.as_str())
        && !state.ai.feel_summary.is_empty()
        && state.ai.error.is_none()
    {
        state.ai.loading = false;
        state.ai.loading_started = None;
        return true;
    }
    if let Some(cached) = ai::load_feel_if_fingerprint(chat_guid, &fp) {
        state.ai.chat_guid = Some(chat_guid.to_string());
        state.ai.apply_cached_feel(&cached);
        return true;
    }
    false
}

fn maybe_spawn_ai_feel(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
    chat_guid: &str,
    force: bool,
) {
    if !state.ai.strip_visible {
        return;
    }
    let Some(ai_cfg) = config.ai.clone() else {
        return;
    };
    if !ai_cfg.enabled {
        return;
    }
    if !ai_cfg.has_credentials() {
        state.ai.loading = false;
        state.ai.loading_started = None;
        state.ai.error = None;
        return;
    }

    if !force && restore_feel_from_cache(state, bridge, config, chat_guid) {
        return;
    }

    let messages = {
        let Ok(guard) = bridge.cache.lock() else {
            return;
        };
        guard
            .messages(chat_guid, ai_cfg.message_window as usize, None)
            .unwrap_or_default()
    };
    let fp = ai::message_fingerprint_for(chat_guid, &messages);
    if !force && state.ai.feel_fingerprint.as_deref() == Some(fp.as_str()) && state.ai.loading {
        return;
    }
    state.ai.generation = state.ai.generation.saturating_add(1);
    state.ai.feel_fingerprint = Some(fp);
    state.ai.begin_loading();
    state.ai.chat_guid = Some(chat_guid.to_string());

    let title = bridge
        .cache
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .chats()
                .ok()
                .and_then(|cs| cs.into_iter().find(|c| c.guid == chat_guid).map(|c| c.name))
        })
        .unwrap_or_else(|| chat_guid.to_string());

    let generation = state.ai.generation;
    let guid = chat_guid.to_string();
    let tx = ai_tx.clone();
    let media = bridge.client.clone();
    tokio::spawn(async move {
        let result = ai::analyze_feel(&ai_cfg, &messages, &guid, &title, Some(&media)).await;
        let fingerprint = ai::message_fingerprint_for(&guid, &messages);
        let _ = tx.send(AiResultMsg::Feel {
            generation,
            chat_guid: guid,
            fingerprint,
            result,
        });
    });
}

fn spawn_draft_critique(
    state: &mut AppState,
    bridge: &Bridge,
    config: &tm_client::Config,
    ai_tx: &tokio::sync::mpsc::UnboundedSender<AiResultMsg>,
) {
    let draft = state.composer_text.trim().to_string();
    if draft.is_empty() {
        state.ai.draft_review.loading = false;
        state.ai.draft_review.error = Some("Composer is empty".into());
        return;
    }
    let Some(ai_cfg) = config.ai.clone() else {
        state.ai.draft_review.loading = false;
        state.ai.draft_review.error = Some("Enable [ai] in ~/.config/tm/config.toml".into());
        return;
    };
    if !ai_cfg.enabled || !ai_cfg.has_credentials() {
        state.ai.draft_review.loading = false;
        state.ai.draft_review.error =
            Some("AI credentials missing ([ai] api_key / api_key_cmd)".into());
        return;
    }

    let model = ai_cfg.effective_draft_model();
    state.ai.draft_review.model = model;
    state.ai.draft_review.generation = state.ai.draft_review.generation.saturating_add(1);
    state.ai.draft_review.loading = true;
    state.ai.draft_review.error = None;
    let generation = state.ai.draft_review.generation;

    let (messages, chat_guid, title) = if let Some(guid) = state.open_chat_guid.clone() {
        let messages = {
            let Ok(guard) = bridge.cache.lock() else {
                state.ai.draft_review.loading = false;
                state.ai.draft_review.error = Some("Cache lock failed".into());
                return;
            };
            guard
                .messages(&guid, ai_cfg.message_window.clamp(6, 20) as usize, None)
                .unwrap_or_default()
        };
        let title = bridge
            .cache
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .chats()
                    .ok()
                    .and_then(|cs| cs.into_iter().find(|c| c.guid == guid).map(|c| c.name))
            })
            .unwrap_or_else(|| guid.clone());
        (messages, guid, title)
    } else {
        (
            Vec::new(),
            String::new(),
            state.draft_to.clone().unwrap_or_else(|| "Draft".into()),
        )
    };

    let tx = ai_tx.clone();
    tokio::spawn(async move {
        let result = ai::critique_draft(&ai_cfg, &messages, &chat_guid, &title, &draft).await;
        let _ = tx.send(AiResultMsg::DraftCritique { generation, result });
    });
}

fn copy_selected_fact(state: &mut AppState) {
    let Some(OverlayState::Facts { selected, filter }) = state.overlay.as_ref() else {
        return;
    };
    let Some(guid) = state.open_chat_guid.as_deref() else {
        return;
    };
    let facts = ai::load_facts(guid);
    let idxs = ai::filter_fact_indices(
        &facts,
        filter,
        |f| f.text.as_str(),
        |f| f.category.as_deref(),
    );
    let Some(&orig) = idxs.get(*selected) else {
        state.toast = Some(("No fact selected".into(), now_ms() + TOAST_MS));
        return;
    };
    let Some(fact) = facts.get(orig) else {
        state.toast = Some(("No fact selected".into(), now_ms() + TOAST_MS));
        return;
    };
    match crate::clipboard::copy_text(&fact.text) {
        Ok(()) => {
            state.toast = Some(("Fact copied".into(), now_ms() + TOAST_MS));
        }
        Err(e) => {
            state.toast = Some((format!("Copy failed: {e}"), now_ms() + TOAST_MS));
        }
    }
}

fn copy_selected_context_note(state: &mut AppState) {
    let Some(OverlayState::ContextNotes {
        selected, filter, ..
    }) = state.overlay.as_ref()
    else {
        return;
    };
    let Some(guid) = state.open_chat_guid.as_deref() else {
        return;
    };
    let notes = ai::load_context_notes(guid);
    let idxs = ai::filter_fact_indices(&notes, filter, |n| n.text.as_str(), |n| n.when.as_deref());
    let Some(&orig) = idxs.get(*selected) else {
        state.toast = Some(("No note selected".into(), now_ms() + TOAST_MS));
        return;
    };
    let Some(note) = notes.get(orig) else {
        state.toast = Some(("No note selected".into(), now_ms() + TOAST_MS));
        return;
    };
    match crate::clipboard::copy_text(&note.text) {
        Ok(()) => {
            state.toast = Some(("Context note copied".into(), now_ms() + TOAST_MS));
        }
        Err(e) => {
            state.toast = Some((format!("Copy failed: {e}"), now_ms() + TOAST_MS));
        }
    }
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

fn maybe_prefetch_images(
    state: &mut AppState,
    bridge: &Bridge,
    messages: &[tm_proto::Message],
    img_tx: &tokio::sync::mpsc::UnboundedSender<ImageResultMsg>,
) {
    const MAX_NEW_PER_FRAME: usize = 2;
    let mut spawned = 0usize;
    // Prefer newest messages first (likely on screen).
    for msg in messages.iter().rev() {
        if spawned >= MAX_NEW_PER_FRAME {
            break;
        }
        let Some(att) = msg.attachments.first() else {
            continue;
        };
        if !media::looks_like_image(att.mime.as_deref(), att.name.as_deref()) {
            continue;
        }
        if state.images.is_pending_or_ready(&att.id) {
            continue;
        }
        state.images.mark_pending(&att.id);
        let id = att.id.clone();
        let mime = att.mime.clone();
        let message_guid = msg.guid.clone();
        let client = bridge.client.clone();
        let tx = img_tx.clone();
        spawned += 1;
        tokio::spawn(async move {
            let result = match client
                .download_attachment(&id, Some(message_guid.as_str()))
                .await
            {
                Ok(path) => {
                    match tokio::task::spawn_blocking(move || {
                        media::decode_image_path(&path, mime.as_deref())
                    })
                    .await
                    {
                        Ok(inner) => inner,
                        Err(e) => Err(format!("image decode task: {e}")),
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(ImageResultMsg {
                attachment_id: id,
                result,
            });
        });
    }
}

fn spawn_refresh_messages(bridge: &Bridge, guid: String) {
    let sync = Arc::clone(&bridge.sync);
    tokio::spawn(async move {
        let _ = sync.refresh_messages(&guid).await;
    });
}

fn pick_thread_attachment(
    state: &AppState,
    bridge: &Bridge,
) -> Result<(String, String, Option<String>), String> {
    let chat = state
        .open_chat_guid
        .clone()
        .ok_or_else(|| "Open a chat first".to_string())?;
    let Ok(guard) = bridge.cache.lock() else {
        return Err("Cache locked".into());
    };
    let Ok(msgs) = guard.messages(&chat, 80, None) else {
        return Err("No messages".into());
    };
    // Prefer the selected message's attachment, else newest with one.
    let from_end = state.thread_sel_from_bottom;
    let selected = msgs.iter().rev().nth(from_end).and_then(|m| {
        m.attachments
            .first()
            .map(|a| (a.id.clone(), m.guid.clone(), a.name.clone()))
    });
    selected
        .or_else(|| {
            msgs.iter().rev().find_map(|m| {
                m.attachments
                    .first()
                    .map(|a| (a.id.clone(), m.guid.clone(), a.name.clone()))
            })
        })
        .ok_or_else(|| "No attachment in this chat".into())
}

async fn open_newest_attachment(state: &mut AppState, bridge: &Bridge) {
    match pick_thread_attachment(state, bridge) {
        Ok((id, message_guid, _)) => {
            open_attachment_file(state, bridge, &id, Some(message_guid.as_str()), false).await;
        }
        Err(msg) => {
            state.toast = Some((msg, now_ms() + TOAST_MS));
        }
    }
}

async fn save_newest_attachment(state: &mut AppState, bridge: &Bridge) {
    match pick_thread_attachment(state, bridge) {
        Ok((id, message_guid, name)) => {
            save_attachment_file(
                state,
                bridge,
                &id,
                Some(message_guid.as_str()),
                name.as_deref(),
            )
            .await;
        }
        Err(msg) => {
            state.toast = Some((msg, now_ms() + TOAST_MS));
        }
    }
}

async fn open_attachment_file(
    state: &mut AppState,
    bridge: &Bridge,
    id: &str,
    message_guid: Option<&str>,
    reveal: bool,
) {
    state.toast = Some((
        if reveal {
            "Downloading attachment…"
        } else {
            "Opening attachment…"
        }
        .into(),
        now_ms() + TOAST_MS,
    ));
    match bridge.client.download_attachment(id, message_guid).await {
        Ok(path) => {
            let open_result = tokio::task::spawn_blocking(move || {
                if reveal {
                    tm_shell::media::reveal_local_path(&path)
                        .map(|_| format!("Folder: {}", path.display()))
                } else {
                    tm_shell::media::open_local_path(&path).map(|_| "Opened attachment".into())
                }
            })
            .await;
            match open_result {
                Ok(Ok(msg)) => {
                    state.toast = Some((msg, now_ms() + TOAST_MS));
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

async fn save_attachment_file(
    state: &mut AppState,
    bridge: &Bridge,
    id: &str,
    message_guid: Option<&str>,
    suggested_name: Option<&str>,
) {
    state.toast = Some(("Saving attachment…".into(), now_ms() + TOAST_MS));
    let suggested = suggested_name.map(str::to_string);
    match bridge.client.download_attachment(id, message_guid).await {
        Ok(path) => {
            let save_result = tokio::task::spawn_blocking(move || {
                tm_shell::media::copy_to_downloads(&path, suggested.as_deref())
            })
            .await;
            match save_result {
                Ok(Ok(dest)) => {
                    state.toast = Some((format!("Saved {}", dest.display()), now_ms() + TOAST_MS));
                }
                Ok(Err(e)) => {
                    state.toast = Some((format!("save failed: {e}"), now_ms() + TOAST_MS));
                }
                Err(e) => {
                    state.toast = Some((format!("save failed: {e}"), now_ms() + TOAST_MS));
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
        guard
            .messages(&chat, 200, None)
            .map(|m| m.len())
            .unwrap_or(0)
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
