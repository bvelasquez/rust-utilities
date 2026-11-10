//! Interactive TUI application loop (App agent).

mod terminal;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyEventKind};
use ratatui::backend::CrosstermBackend;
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

const FRAME_MIN_MS: u64 = 16;
const TOAST_MS: i64 = 4_000;
const MIN_MESSAGES: usize = 40;

pub use terminal::{init_terminal, restore_terminal};

pub async fn run(json: bool) -> anyhow::Result<()> {
    let _ = json;
    let Some(config) = onboarding::ensure_config().await? else {
        eprintln!("No configuration. Run `tm connect` to pair with your Mac.");
        return Ok(());
    };

    let (bridge, mut updates) = sync_bridge::start(&config).await?;
    terminal::install_panic_hook();
    terminal::init_terminal()?;

    let run_result = run_loop(bridge, &mut updates).await;
    let _ = terminal::restore_terminal();
    run_result
}

async fn run_loop(
    bridge: Bridge,
    updates: &mut tokio::sync::mpsc::UnboundedReceiver<SyncUpdate>,
) -> anyhow::Result<()> {
    let mut state = AppState {
        sync_status: bridge.initial_status(),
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
                    if handle_crossterm_event(&mut state, &bridge, evt).await? {
                        bridge.shutdown();
                        return Ok(());
                    }
                    dirty = true;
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
    evt: Event,
) -> anyhow::Result<bool> {
    match evt {
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            let snapshot = build_snapshot(bridge, state)?;
            let filtered = filtered_guids(state, &snapshot);
            sync_list_selection(state, &filtered);
            let ctx = build_key_context(state, &snapshot);
            let actions = handle_key(state, key, &ctx);
            return execute_actions(state, bridge, actions).await;
        }
        Event::Paste(text) => {
            apply_paste(state, &text);
        }
        _ => {}
    }
    Ok(false)
}

async fn execute_actions(
    state: &mut AppState,
    bridge: &Bridge,
    actions: Vec<Action>,
) -> anyhow::Result<bool> {
    let mut quit = false;
    for action in actions {
        match action {
            Action::Quit => quit = true,
            Action::OpenChat(guid) => {
                state.open_chat_guid = Some(guid.clone());
                state.draft_to = None;
                state.scroll_from_bottom = 0;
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
        }
    }
    Ok(quit)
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
    let filter = state.chat_filter.trim().to_lowercase();
    let chat_count = data
        .chats
        .iter()
        .filter(|c| {
            filter.is_empty()
                || c.name.to_lowercase().contains(&filter)
                || c.guid.to_lowercase().contains(&filter)
        })
        .count();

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
    let filter = state.chat_filter.trim().to_lowercase();
    let mut rows: Vec<_> = data
        .chats
        .iter()
        .filter(|c| {
            filter.is_empty()
                || c.name.to_lowercase().contains(&filter)
                || c.guid.to_lowercase().contains(&filter)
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
        if event::poll(Duration::from_millis(50)).unwrap_or(false) {
            if let Ok(evt) = event::read() {
                let _ = tx.send(evt);
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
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
