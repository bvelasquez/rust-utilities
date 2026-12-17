//! Desktop shell: tokio sync bridge polled from each egui frame.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use image::DynamicImage;
use tm_client::{Client, SyncUpdate};
use tm_proto::Chat;
use tm_shell::media::{decode_image_path, ThumbStatus};
use tm_shell::state::{build_view_model_with_ai, sort_chats_favorites_first};
use tm_shell::sync_bridge::{self, Bridge};
use tm_shell::{Action, AppState, ChatRow, DataSnapshot, Focus, OverlayState, ViewModel};

use crate::persist::GuiLayout;
use crate::theme::{self, Theme};
use crate::time::{local_offset_secs, now_ms};
use crate::ui::{self, queue_send};

const TOAST_MS: i64 = 4_000;
const MIN_MESSAGES: usize = 40;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(350);
const REPAINT_IDLE: Duration = Duration::from_millis(500);

enum Inbox {
    Sync(SyncUpdate),
    Ai(AiResultMsg),
    Image(ImageResultMsg),
    Search(SearchResultMsg),
    Toast(String),
    /// Contact mark finished; hide the open thread when spam/blocked.
    MarkDone {
        handle: String,
        status: tm_proto::MarkStatus,
        result: Result<(), String>,
    },
    AgentPending(Result<Vec<tm_proto::OutboxItem>, String>),
}

struct SearchResultMsg {
    generation: u64,
    result: Result<tm_proto::SearchPage, String>,
}

struct AiResultMsg {
    kind: AiKind,
}

enum AiKind {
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
    Coach {
        generation: u64,
        chat_guid: String,
        result: Result<Vec<tm_shell::ai::CoachTurn>, String>,
    },
}

struct ImageResultMsg {
    attachment_id: String,
    result: Result<DynamicImage, String>,
}

#[derive(Clone, Copy)]
enum AttachmentFileOp {
    Open,
    Reveal,
}

pub struct GuiApp {
    rt: tokio::runtime::Handle,
    bridge: Bridge,
    config: tm_client::Config,
    state: AppState,
    inbox_tx: std::sync::mpsc::Sender<Inbox>,
    inbox_rx: std::sync::mpsc::Receiver<Inbox>,
    textures: HashMap<String, egui::TextureHandle>,
    layout: GuiLayout,
    ai_refresh: tm_shell::ai::AiRefreshScheduler,
    /// Query text + when it last changed (debounce clock).
    search_debounce: Option<(String, Instant)>,
    /// Last query we actually dispatched to the server.
    search_fired_query: Option<String>,
    load_older_at: Option<Instant>,
    focus_filter: bool,
    focus_composer: bool,
    scroll_list: bool,
    scroll_thread: bool,
    quit: bool,
    agent_pending_boot: bool,
    /// Chat to prefetch after the first stable paint (avoids open-time bounce).
    pending_prefetch_guid: Option<String>,
}

impl Drop for GuiApp {
    fn drop(&mut self) {
        self.bridge.shutdown();
    }
}

pub fn run() -> anyhow::Result<()> {
    let config = match tm_client::Config::load() {
        Ok(Some(config)) => config,
        Ok(None) => {
            anyhow::bail!("No configuration. Run `tm connect` to pair with your Mac.");
        }
        Err(err) => anyhow::bail!("{err}"),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (bridge, mut updates) = rt.block_on(sync_bridge::start(&config))?;
    let handle = rt.handle().clone();

    let (tx, rx) = std::sync::mpsc::channel();
    let tx_sync = tx.clone();
    handle.spawn(async move {
        while let Some(upd) = updates.recv().await {
            if tx_sync.send(Inbox::Sync(upd)).is_err() {
                break;
            }
        }
    });

    let state = AppState {
        sync_status: bridge.initial_status(),
        noise_filter: config.noise_filter,
        favorite_guids: config.favorite_guids.clone(),
        noise_guids: config.noise_guids.clone(),
        needs_you: config.needs_you.clone(),
        ai: tm_shell::ai::AiSession::from_config(config.ai.as_ref()),
        message_saves: tm_shell::state::load_saves(),
        message_todos: tm_shell::state::load_todos(),
        message_reminders: tm_shell::state::load_reminders(),
        ..AppState::default()
    };

    let app_seed = GuiApp {
        rt: handle,
        bridge,
        config,
        state,
        inbox_tx: tx,
        inbox_rx: rx,
        textures: HashMap::new(),
        layout: GuiLayout::default(),
        ai_refresh: tm_shell::ai::AiRefreshScheduler::default(),
        search_debounce: None,
        search_fired_query: None,
        load_older_at: None,
        focus_filter: false,
        focus_composer: false,
        scroll_list: false,
        scroll_thread: false,
        quit: false,
        agent_pending_boot: false,
        pending_prefetch_guid: None,
    };

    // `enter` lets `tokio::spawn` inside the outbox see this thread's runtime.
    // `block_on` above must finish first; nesting it under `enter` panics.
    let _guard = rt.enter();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([640.0, 420.0])
        .with_title("Messages")
        .with_app_id("tm-gui");
    if let Some(icon) = crate::icon::load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let native = eframe::NativeOptions {
        viewport,
        persist_window: true,
        ..Default::default()
    };
    tracing::info!("opening tm-gui");
    eframe::run_native(
        "tm-gui",
        native,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            let mut app = app_seed;
            app.layout = GuiLayout::load(cc.storage);
            Ok(Box::new(app))
        }),
    )
    .map_err(|err| anyhow::anyhow!("eframe: {err}"))?;
    Ok(())
}

impl eframe::App for GuiApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.layout.save(storage);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_inbox();
        if !self.agent_pending_boot {
            self.agent_pending_boot = true;
            self.spawn_agent_pending_fetch();
        }
        self.state.clear_toast_if_expired(now_ms());
        for msg in tm_shell::state::tick_reminder_due(&mut self.state, now_ms()) {
            self.toast(msg);
        }
        self.tick_load_older();
        self.tick_ai();
        self.tick_message_search();
        self.try_select_pending_message();

        let drop_actions = self.take_dropped_files(ctx);
        if self.execute(drop_actions) {
            ctx.request_repaint();
        }

        let mut snap = self.build_snapshot();
        self.mark_open_chat_viewed(&snap);
        let guids = filtered_guids(&self.state, &snap);
        sync_list_selection(&mut self.state, &guids);
        let key_actions = self.key_actions(ctx, &guids);
        if self.execute(key_actions) {
            snap = self.build_snapshot();
        }
        self.prefetch(snap.open_messages.as_slice());
        self.prefetch_album();
        let vm = self.make_vm(&snap);
        self.sync_textures(ctx, &vm);

        self.draw_drop_overlay(ctx, &vm);

        let ui_actions = self.draw(ctx, &vm, &snap.chats, &snap.marks);
        if self.execute(ui_actions) {
            ctx.request_repaint();
        }
        // Prefetch after paint so LoadOlder doesn't resize the first frame.
        if let Some(guid) = self.pending_prefetch_guid.take() {
            if self.state.open_chat_guid.as_deref() == Some(guid.as_str()) {
                self.maybe_prefetch_history(&guid);
            }
        }
        // Key and button handlers set `ai_request_pending` after the first tick.
        self.tick_ai();
        if self.quit {
            self.bridge.shutdown();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ctx.request_repaint_after(REPAINT_IDLE);
    }
}

impl GuiApp {
    fn drain_inbox(&mut self) {
        while let Ok(msg) = self.inbox_rx.try_recv() {
            match msg {
                Inbox::Sync(upd) => self.on_sync(upd),
                Inbox::Ai(msg) => {
                    let chats = self.build_snapshot().chats;
                    if apply_ai_result(&mut self.state, msg, &chats) {
                        self.ai_refresh.mark_success(Instant::now());
                    }
                }
                Inbox::AgentPending(result) => match result {
                    Ok(items) => tm_shell::state::replace_agent_pending(&mut self.state, items),
                    Err(e) => tracing::debug!("agent_pending: {e}"),
                },
                Inbox::Image(msg) => match msg.result {
                    Ok(img) => self.state.images.finish_ok(msg.attachment_id, img),
                    Err(err) => self.state.images.finish_err(msg.attachment_id, err),
                },
                Inbox::Search(msg) => {
                    if msg.generation != self.state.message_search.generation {
                        continue;
                    }
                    self.state.message_search.loading = false;
                    match msg.result {
                        Ok(page) => {
                            self.state.message_search.error = None;
                            self.state.message_search.results = page.hits;
                            self.state.message_search.selected = 0;
                        }
                        Err(err) => {
                            self.state.message_search.error = Some(err);
                            self.state.message_search.results.clear();
                        }
                    }
                }
                Inbox::Toast(msg) => self.toast(msg),
                Inbox::MarkDone {
                    handle,
                    status,
                    result,
                } => match result {
                    Ok(()) => {
                        self.toast(tm_shell::state::marks::mark_toast(status));
                        if matches!(
                            status,
                            tm_proto::MarkStatus::Spam | tm_proto::MarkStatus::Blocked
                        ) {
                            // Leave the thread so the inbox hide is obvious.
                            if let Some(guid) = self.state.open_chat_guid.clone() {
                                let chats = self.build_snapshot().chats;
                                if tm_shell::state::marks::open_chat_handle(
                                    &chats,
                                    Some(guid.as_str()),
                                )
                                .as_deref()
                                    == Some(handle.as_str())
                                {
                                    self.state.open_chat_guid = None;
                                    self.state.focus = Focus::ChatList;
                                }
                            }
                        }
                    }
                    Err(err) => self.toast(format!("Mark failed: {err}")),
                },
            }
        }
    }

    fn on_sync(&mut self, upd: SyncUpdate) {
        match upd {
            SyncUpdate::Status(status) => self.state.sync_status = status,
            SyncUpdate::ChatsChanged => {}
            SyncUpdate::MessagesChanged { chat_guid } => {
                if self.state.open_chat_guid.as_deref() == Some(chat_guid.as_str()) {
                    self.state.loading_older = false;
                    self.load_older_at = None;
                    self.try_select_pending_message();
                    let auto = self
                        .config
                        .ai
                        .as_ref()
                        .is_some_and(|ai| ai.enabled && ai.auto_refresh);
                    if auto && self.state.ai.strip_visible {
                        let settle = self
                            .config
                            .ai
                            .as_ref()
                            .map(|ai| Duration::from_millis(ai.auto_refresh_settle_ms))
                            .unwrap_or(tm_shell::ai::DEFAULT_AUTO_SETTLE);
                        self.ai_refresh
                            .request_auto(chat_guid, Instant::now(), settle);
                    }
                }
            }
            SyncUpdate::OutboxChanged { .. } => {}
        }
    }

    fn tick_load_older(&mut self) {
        if self.state.loading_older
            && self
                .load_older_at
                .is_some_and(|at| at.elapsed() > Duration::from_secs(8))
        {
            self.state.loading_older = false;
            self.load_older_at = None;
        }
    }

    fn tick_ai(&mut self) {
        // Belt-and-suspenders: clear spinner if the AI task never reports back.
        let _ = self
            .state
            .ai
            .watchdog_loading(tm_shell::ai::AI_LOADING_WATCHDOG);
        if self.state.ai_request_pending {
            self.state.ai_request_pending = false;
            if let Some(guid) = self.state.open_chat_guid.clone() {
                self.ai_refresh
                    .request_manual(guid, Instant::now(), tm_shell::ai::MANUAL_DEBOUNCE);
            }
        }
        let min_interval = self
            .config
            .ai
            .as_ref()
            .map(|ai| Duration::from_millis(ai.auto_refresh_min_interval_ms))
            .unwrap_or(tm_shell::ai::DEFAULT_AUTO_MIN_INTERVAL);
        if let Some(ready) = self.ai_refresh.poll(Instant::now(), min_interval) {
            let force = ready.kind == tm_shell::ai::AiRefreshKind::Manual;
            match self.state.ai.strip_mode {
                tm_shell::ai::AiStripMode::Brief => self.spawn_analysis(&ready.guid, force),
                tm_shell::ai::AiStripMode::Feel => self.spawn_feel(&ready.guid, force),
            }
        }
    }

    fn build_snapshot(&self) -> DataSnapshot {
        let status = self.state.sync_status.clone();
        let Ok(guard) = self.bridge.cache.lock() else {
            tracing::warn!("cache lock poisoned");
            return DataSnapshot {
                status,
                ..DataSnapshot::default()
            };
        };
        match DataSnapshot::from_cache(
            &guard,
            self.state.open_chat_guid.as_deref(),
            status.clone(),
            self.state.loading_older,
            MIN_MESSAGES,
        ) {
            Ok(snap) => snap,
            Err(err) => {
                tracing::warn!("snapshot: {err}");
                DataSnapshot {
                    status,
                    ..DataSnapshot::default()
                }
            }
        }
    }

    fn make_vm(&self, snap: &DataSnapshot) -> ViewModel {
        let (hint, configured) = ai_flags(&self.config);
        build_view_model_with_ai(
            &self.state,
            snap,
            now_ms(),
            local_offset_secs(),
            true,
            hint,
            configured,
        )
    }

    fn draw(
        &mut self,
        ctx: &egui::Context,
        vm: &ViewModel,
        chats: &[Chat],
        marks: &[tm_proto::ContactMark],
    ) -> Vec<Action> {
        let theme = Theme::dark();
        let scroll_list = std::mem::take(&mut self.scroll_list);
        let scroll_thread = std::mem::take(&mut self.scroll_thread);
        let mut actions = Vec::new();

        if vm.operate_banner.is_some() {
            egui::TopBottomPanel::bottom("operate")
                .exact_height(32.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme.surface)
                        .inner_margin(egui::Margin::symmetric(12, 4))
                        .stroke(egui::Stroke::new(1.0_f32, theme.hairline)),
                )
                .show(ctx, |ui| {
                    actions.extend(ui::show_operate_strip(ui, vm, &mut self.state, &theme));
                });
        }

        egui::TopBottomPanel::bottom("status")
            .exact_height(36.0)
            .frame(
                egui::Frame::new()
                    .fill(theme.header)
                    .inner_margin(egui::Margin::symmetric(12, 0))
                    .stroke(egui::Stroke::new(1.0_f32, theme.hairline)),
            )
            .show(ctx, |ui| ui::show_status(ui, vm, &theme));

        let window_w = ctx.screen_rect().width();
        let (min_side, max_side) = GuiLayout::side_width_range(window_w);
        self.layout.side_width = self.layout.side_width.clamp(min_side, max_side);
        crate::persist::store_side_panel_width(ctx, self.layout.side_width);
        let panel_left = crate::persist::chats_panel_left(ctx);

        egui::SidePanel::left(crate::persist::CHATS_PANEL_ID)
            .resizable(true)
            .default_width(self.layout.side_width)
            .width_range(min_side..=max_side)
            .frame(
                panel_frame(theme.bg)
                    .stroke(egui::Stroke::new(1.0_f32, theme.hairline))
                    .inner_margin(egui::Margin::symmetric(14, 12)),
            )
            .show(ctx, |ui| {
                ui.expand_to_include_rect(ui.max_rect());
                actions.extend(ui::show_chat_list(
                    ui,
                    vm,
                    &mut self.state,
                    &theme,
                    &mut self.focus_filter,
                    scroll_list,
                ));
                ui.expand_to_include_rect(ui.max_rect());
            });
        if let Some(w) = crate::persist::dragged_outer_width(ctx, panel_left, min_side, max_side) {
            self.layout.side_width = w;
        }
        crate::persist::store_side_panel_width(ctx, self.layout.side_width);

        egui::CentralPanel::default()
            .frame(panel_frame(theme.bg).inner_margin(egui::Margin::symmetric(16, 12)))
            .show(ctx, |ui| {
                let w = ui.available_width();
                ui.set_min_width(w);
                ui.set_max_width(w);
                actions.extend(ui::show_thread(
                    ui,
                    vm,
                    &mut self.state,
                    &theme,
                    &self.textures,
                    scroll_thread,
                    &mut self.focus_composer,
                    &mut self.layout,
                ));
            });

        actions.extend(ui::show_overlays(
            ctx,
            &mut self.state,
            chats,
            marks,
            &theme,
            &self.textures,
        ));
        actions
    }

    fn key_actions(&mut self, ctx: &egui::Context, guids: &[String]) -> Vec<Action> {
        let mut actions = Vec::new();
        let typing = ctx.wants_keyboard_input()
            || self.state.focus == Focus::Composer
            || self.state.filter_active
            || self.focus_filter;
        ctx.input_mut(|input| {
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                if matches!(self.state.overlay, Some(OverlayState::Album)) {
                    if self.state.album.lightbox.take().is_some() {
                        return;
                    }
                    self.state.overlay = None;
                    return;
                }
                if self.state.overlay.take().is_some() {
                    return;
                }
                if !self.state.chat_filter.is_empty() {
                    self.state.chat_filter.clear();
                    self.state.list_cursor = 0;
                    return;
                }
                if self.state.focus != Focus::ChatList {
                    self.state.focus = Focus::ChatList;
                }
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::Q) {
                self.quit = true;
                actions.push(Action::Quit);
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::K) {
                self.state.overlay = Some(OverlayState::QuickSwitcher {
                    query: String::new(),
                    selected: 0,
                });
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::F) {
                self.open_message_search();
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::G) {
                actions.push(Action::RequestDraftCritique);
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::R) {
                actions.push(Action::Refresh);
                return;
            }
            // Own paste so Flameshot / image clipboard can attach (egui only does text).
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::V) {
                input.events.retain(|e| !matches!(e, egui::Event::Paste(_)));
                actions.push(Action::PasteClipboard);
                return;
            }

            if self.state.overlay.is_some() {
                self.overlay_keys(input, &mut actions);
                return;
            }

            // Match TUI / common chat apps: Enter sends; Shift/Ctrl/Alt+Enter = newline.
            // Consume bare Enter before TextEdit sees it while the composer is focused.
            if self.state.focus == Focus::Composer
                && input.key_pressed(egui::Key::Enter)
                && !input.modifiers.shift
                && !input.modifiers.alt
                && !input.modifiers.command
            {
                input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                actions.extend(queue_send(&mut self.state, None));
                return;
            }

            // Letter overlays (Shift+T/S/U/…) must not fire while a text field
            // wants keys — otherwise you cannot type t/s/u in the composer.
            if typing {
                return;
            }

            if input.modifiers.shift && input.key_pressed(egui::Key::S) {
                self.state.overlay = Some(OverlayState::Spam { selected: 0 });
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::T) {
                self.state.overlay = Some(OverlayState::Tone);
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::U) {
                self.state.overlay = Some(OverlayState::NeedsYou {
                    filter: String::new(),
                    selected: 0,
                    show_ignored: false,
                });
                return;
            }
            if input.modifiers.shift && input.modifiers.command && input.key_pressed(egui::Key::A) {
                actions.push(Action::OpenAiCoach);
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::A) {
                if self.state.agent_pending.is_empty() {
                    actions.push(Action::ShowToast("No agent sends pending".into()));
                } else {
                    self.state.overlay = Some(OverlayState::AgentPending { selected: 0 });
                }
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::D) {
                self.state.overlay = Some(OverlayState::Dossier {
                    selected: 0,
                    draft: String::new(),
                    category: String::new(),
                    filter: String::new(),
                });
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::C) {
                if self.state.open_chat_guid.is_none() {
                    actions.push(Action::ShowToast(
                        "Open a chat to edit context notes".into(),
                    ));
                } else {
                    self.state.overlay = Some(OverlayState::ContextNotes {
                        selected: 0,
                        draft: String::new(),
                        when: String::new(),
                        filter: String::new(),
                    });
                }
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::F) {
                if self.state.open_chat_guid.is_none() {
                    actions.push(Action::ShowToast("Open a chat to view facts".into()));
                } else {
                    self.state.overlay = Some(OverlayState::Facts {
                        selected: 0,
                        filter: String::new(),
                    });
                }
                return;
            }

            if input.key_pressed(egui::Key::CloseBracket) && !self.state.ready_replies.is_empty() {
                self.state.ready_reply_cursor =
                    (self.state.ready_reply_cursor + 1) % self.state.ready_replies.len();
                if let Some(rr) = self.state.ready_replies.get(self.state.ready_reply_cursor) {
                    actions.push(Action::ShowToast(format!(
                        "Ready reply {}/{} · {}",
                        self.state.ready_reply_cursor + 1,
                        self.state.ready_replies.len(),
                        rr.chat_title
                    )));
                }
                return;
            }
            if input.key_pressed(egui::Key::OpenBracket) && !self.state.ready_replies.is_empty() {
                if self.state.ready_reply_cursor == 0 {
                    self.state.ready_reply_cursor = self.state.ready_replies.len() - 1;
                } else {
                    self.state.ready_reply_cursor -= 1;
                }
                if let Some(rr) = self.state.ready_replies.get(self.state.ready_reply_cursor) {
                    actions.push(Action::ShowToast(format!(
                        "Ready reply {}/{} · {}",
                        self.state.ready_reply_cursor + 1,
                        self.state.ready_replies.len(),
                        rr.chat_title
                    )));
                }
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::Y)
                && !self.state.ready_replies.is_empty()
            {
                actions.push(Action::SendReadyReply);
                return;
            }
            if input.consume_key(egui::Modifiers::COMMAND, egui::Key::X)
                && !self.state.ready_replies.is_empty()
            {
                actions.push(Action::DiscardReadyReply);
                return;
            }
            let down = input.key_pressed(egui::Key::J) || input.key_pressed(egui::Key::ArrowDown);
            let up = input.key_pressed(egui::Key::K) || input.key_pressed(egui::Key::ArrowUp);
            if down || up {
                let delta = if down { 1 } else { -1 };
                match self.state.focus {
                    Focus::ChatList => {
                        nudge_list(&mut self.state, guids, delta);
                        self.scroll_list = true;
                    }
                    Focus::Thread | Focus::Composer => {
                        self.nudge_thread(delta);
                    }
                }
                return;
            }
            if input.key_pressed(egui::Key::Enter) {
                if self.state.focus == Focus::ChatList {
                    if let Some(guid) = self.state.selected_chat_guid.clone() {
                        self.state.focus = Focus::Thread;
                        actions.push(Action::OpenChat(guid));
                    }
                }
                return;
            }
            if input.consume_key(egui::Modifiers::SHIFT, egui::Key::Slash) {
                self.state.overlay = Some(OverlayState::Help);
                return;
            }
            if input.consume_key(egui::Modifiers::NONE, egui::Key::Slash) {
                self.focus_filter = true;
                self.state.focus = Focus::ChatList;
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::P) {
                // Always open scoped to the conversation you're viewing.
                self.state.album.chat_only = true;
                actions.push(Action::OpenAlbum);
                return;
            }
            if input.key_pressed(egui::Key::F) {
                actions.extend(self.toggle_favorite(None));
                return;
            }
            if input.modifiers.shift && input.key_pressed(egui::Key::N) {
                actions.extend(self.toggle_noise_mark(None));
                return;
            }
            if input.key_pressed(egui::Key::N) {
                self.state.noise_filter = self.state.noise_filter.cycle();
                actions.push(Action::PersistNoiseFilter);
                actions.push(Action::ShowToast(
                    self.state.noise_filter.toast_label().into(),
                ));
                return;
            }
            if input.key_pressed(egui::Key::A) {
                actions.extend(crate::ui::toggle_ai_strip(&mut self.state));
                return;
            }
            if input.key_pressed(egui::Key::E) {
                actions.extend(crate::ui::activate_feel_mode(&mut self.state));
                return;
            }
            // Reply chips 1–3 when AI strip is visible and not typing.
            for (key, idx) in [
                (egui::Key::Num1, 0usize),
                (egui::Key::Num2, 1),
                (egui::Key::Num3, 2),
            ] {
                if input.key_pressed(key) {
                    if let Some(text) = self.state.ai.display_replies().get(idx).cloned() {
                        if self.state.ai.strip_visible && !text.is_empty() {
                            actions.push(Action::FillComposer(text));
                        }
                    }
                    return;
                }
            }
            if input.key_pressed(egui::Key::Y)
                || (self.state.focus == Focus::Thread
                    && input.consume_key(egui::Modifiers::COMMAND, egui::Key::C))
            {
                actions.push(Action::CopySelectedMessage);
                return;
            }
            if self.state.focus == Focus::Thread && input.key_pressed(egui::Key::T) {
                let snap = self.build_snapshot();
                if let Some(guid) = tm_shell::state::selected_bubble_key(&self.state, &snap) {
                    actions.push(Action::SetReplyTarget { message_guid: guid });
                }
                return;
            }
            if input.key_pressed(egui::Key::Tab) {
                self.state.focus = match self.state.focus {
                    Focus::ChatList => Focus::Thread,
                    Focus::Thread => {
                        self.focus_composer = true;
                        Focus::Composer
                    }
                    Focus::Composer => Focus::ChatList,
                };
                return;
            }
            if input.key_pressed(egui::Key::Q) {
                if self.state.quit_armed {
                    self.quit = true;
                    actions.push(Action::Quit);
                } else {
                    self.state.quit_armed = true;
                    actions.push(Action::ShowToast("Press q again to quit".into()));
                }
            } else if other_key_pressed(input) {
                self.state.quit_armed = false;
            }
        });
        actions
    }

    fn overlay_keys(&mut self, input: &mut egui::InputState, actions: &mut Vec<Action>) {
        let down = input.key_pressed(egui::Key::J) || input.key_pressed(egui::Key::ArrowDown);
        let up = input.key_pressed(egui::Key::K) || input.key_pressed(egui::Key::ArrowUp);
        match self.state.overlay.clone() {
            Some(OverlayState::Facts { selected, filter }) => {
                let n = self
                    .state
                    .open_chat_guid
                    .as_deref()
                    .map(|guid| {
                        let facts = tm_shell::ai::load_facts(guid);
                        tm_shell::ai::filter_fact_indices(
                            &facts,
                            &filter,
                            |f| f.text.as_str(),
                            |f| f.category.as_deref(),
                        )
                        .len()
                    })
                    .unwrap_or(0);
                let mut next = selected;
                if down && n > 0 {
                    next = (selected + 1).min(n.saturating_sub(1));
                } else if up {
                    next = selected.saturating_sub(1);
                }
                if let Some(OverlayState::Facts { selected, .. }) = self.state.overlay.as_mut() {
                    *selected = next;
                }
                if input.key_pressed(egui::Key::Enter) {
                    actions.push(Action::CopySelectedFact);
                }
            }
            Some(OverlayState::Dossier {
                selected, filter, ..
            }) => {
                let facts = tm_shell::ai::load_dossier();
                let n = tm_shell::ai::filter_fact_indices(
                    &facts,
                    &filter,
                    |f| f.text.as_str(),
                    |f| f.category.as_deref(),
                )
                .len();
                let mut next = selected;
                if down && n > 0 {
                    next = (selected + 1).min(n.saturating_sub(1));
                } else if up {
                    next = selected.saturating_sub(1);
                }
                if let Some(OverlayState::Dossier { selected, .. }) = self.state.overlay.as_mut() {
                    *selected = next;
                }
                if input.key_pressed(egui::Key::Enter) && !input.modifiers.shift {
                    // Prefer Add when draft has text; otherwise copy.
                    let has_draft = matches!(
                        self.state.overlay.as_ref(),
                        Some(OverlayState::Dossier { draft, .. }) if !draft.trim().is_empty()
                    );
                    if has_draft {
                        actions.push(Action::AddDossierFact);
                    } else {
                        actions.push(Action::CopySelectedDossierFact);
                    }
                }
                if input.key_pressed(egui::Key::Delete) {
                    actions.push(Action::DeleteDossierFact);
                }
            }
            Some(OverlayState::ContextNotes {
                selected, filter, ..
            }) => {
                let n = self
                    .state
                    .open_chat_guid
                    .as_deref()
                    .map(|guid| {
                        let notes = tm_shell::ai::load_context_notes(guid);
                        tm_shell::ai::filter_fact_indices(
                            &notes,
                            &filter,
                            |n| n.text.as_str(),
                            |n| n.when.as_deref(),
                        )
                        .len()
                    })
                    .unwrap_or(0);
                let mut next = selected;
                if down && n > 0 {
                    next = (selected + 1).min(n.saturating_sub(1));
                } else if up {
                    next = selected.saturating_sub(1);
                }
                if let Some(OverlayState::ContextNotes { selected, .. }) =
                    self.state.overlay.as_mut()
                {
                    *selected = next;
                }
                if input.key_pressed(egui::Key::Enter) && !input.modifiers.shift {
                    let has_draft = matches!(
                        self.state.overlay.as_ref(),
                        Some(OverlayState::ContextNotes { draft, .. }) if !draft.trim().is_empty()
                    );
                    if has_draft {
                        actions.push(Action::AddContextNote);
                    } else {
                        actions.push(Action::CopySelectedContextNote);
                    }
                }
                if input.key_pressed(egui::Key::Delete) {
                    actions.push(Action::DeleteContextNote);
                }
            }
            Some(OverlayState::QuickSwitcher { .. }) => {}
            Some(OverlayState::MessageSearch) => {
                let n = self.state.message_search.results.len();
                if down && n > 0 {
                    self.state.message_search.selected =
                        (self.state.message_search.selected + 1).min(n.saturating_sub(1));
                } else if up {
                    self.state.message_search.selected =
                        self.state.message_search.selected.saturating_sub(1);
                }
                if input.key_pressed(egui::Key::Enter) {
                    if let Some(hit) = self
                        .state
                        .message_search
                        .results
                        .get(self.state.message_search.selected)
                        .cloned()
                    {
                        actions.push(Action::OpenSearchHit {
                            chat_guid: hit.chat_guid,
                            message_guid: hit.message_guid,
                        });
                        self.state.overlay = None;
                        self.state.focus = Focus::Thread;
                    }
                }
            }
            Some(OverlayState::DraftReview)
                if input.key_pressed(egui::Key::Enter) && input.modifiers.command =>
            {
                actions.push(Action::ApplyDraftRewrite);
            }
            Some(OverlayState::Album) => {
                let filtered = self.state.album.filtered_indices();
                let n = filtered.len();
                if n == 0 {
                    // nothing
                } else if let Some(lb) = self.state.album.lightbox {
                    if input.key_pressed(egui::Key::ArrowRight) || input.key_pressed(egui::Key::L) {
                        let next = (lb + 1).min(n.saturating_sub(1));
                        self.state.album.lightbox = Some(next);
                        self.state.album.selected = next;
                    } else if input.key_pressed(egui::Key::ArrowLeft)
                        || input.key_pressed(egui::Key::H)
                    {
                        let prev = lb.saturating_sub(1);
                        self.state.album.lightbox = Some(prev);
                        self.state.album.selected = prev;
                    } else if input.key_pressed(egui::Key::Enter) {
                        if let Some(&orig) = filtered.get(lb) {
                            if let Some(entry) = self.state.album.entries.get(orig).cloned() {
                                actions.push(Action::OpenAlbumHit {
                                    chat_guid: entry.chat_guid,
                                    message_guid: entry.message_guid,
                                    attachment_id: entry.attachment_id,
                                });
                                self.state.overlay = None;
                            }
                        }
                    } else if input.key_pressed(egui::Key::O) {
                        if let Some(&orig) = filtered.get(lb) {
                            if let Some(entry) = self.state.album.entries.get(orig) {
                                actions.push(Action::OpenAttachmentFile {
                                    attachment_id: entry.attachment_id.clone(),
                                    message_guid: Some(entry.message_guid.clone()),
                                });
                            }
                        }
                    } else if input.key_pressed(egui::Key::S) {
                        if let Some(&orig) = filtered.get(lb) {
                            if let Some(entry) = self.state.album.entries.get(orig) {
                                actions.push(Action::SaveAttachmentFile {
                                    attachment_id: entry.attachment_id.clone(),
                                    message_guid: Some(entry.message_guid.clone()),
                                    suggested_name: entry.name.clone(),
                                });
                            }
                        }
                    } else if input.key_pressed(egui::Key::F) {
                        if let Some(&orig) = filtered.get(lb) {
                            if let Some(entry) = self.state.album.entries.get(orig) {
                                actions.push(Action::RevealAttachmentFile {
                                    attachment_id: entry.attachment_id.clone(),
                                    message_guid: Some(entry.message_guid.clone()),
                                });
                            }
                        }
                    }
                } else {
                    if down && n > 0 {
                        self.state.album.selected =
                            (self.state.album.selected + 1).min(n.saturating_sub(1));
                    } else if up {
                        self.state.album.selected = self.state.album.selected.saturating_sub(1);
                    }
                    if input.key_pressed(egui::Key::Enter) {
                        self.state.album.lightbox = Some(self.state.album.selected.min(n - 1));
                    }
                }
            }
            _ => {}
        }
        if let Some(OverlayState::QuickSwitcher { query, selected }) = self.state.overlay.clone() {
            if input.key_pressed(egui::Key::Enter) {
                let chats = self
                    .bridge
                    .cache
                    .lock()
                    .ok()
                    .and_then(|guard| guard.chats().ok())
                    .unwrap_or_default();
                let picker = tm_shell::state::overlay::quick_switcher_results(&chats, &query, 20);
                if let Some(item) = picker.results.get(selected) {
                    if let Some(guid) = item.chat_guid.clone() {
                        self.state.overlay = None;
                        self.state.focus = Focus::Thread;
                        actions.push(Action::OpenChat(guid));
                    }
                }
            }
        }
    }

    fn execute(&mut self, actions: Vec<Action>) -> bool {
        if actions.is_empty() {
            return false;
        }
        for action in actions {
            match action {
                Action::Quit => self.quit = true,
                Action::ZoomIn | Action::ZoomOut => {}
                Action::Refresh => {
                    self.bridge.sync.request_refresh();
                    if let Some(guid) = self.state.open_chat_guid.clone() {
                        let sync = Arc::clone(&self.bridge.sync);
                        self.rt.spawn(async move {
                            let _ = sync.refresh_messages(&guid).await;
                        });
                    }
                    self.spawn_agent_pending_fetch();
                    self.toast("Refreshing…");
                }
                Action::OpenChat(guid) => self.open_chat(guid),
                Action::OpenSearchHit {
                    chat_guid,
                    message_guid,
                } => {
                    self.state.pending_select_message_guid = Some(message_guid);
                    self.open_chat(chat_guid);
                    self.try_select_pending_message();
                }
                Action::OpenAlbum => self.open_album(),
                Action::OpenAlbumHit {
                    chat_guid,
                    message_guid,
                    attachment_id: _,
                } => {
                    self.state.pending_select_message_guid = Some(message_guid);
                    self.open_chat(chat_guid);
                    self.try_select_pending_message();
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
                    let source = self.state.composer_source;
                    self.state
                        .tag_composer(tm_shell::ai::ToneSampleSource::Typed);
                    if let Err(err) = self.bridge.outbox.send_at(target, &text, send_at_ms) {
                        self.toast(format!("Send failed: {err}"));
                    } else if let Some(at) = send_at_ms {
                        self.toast(crate::time::format_scheduled_toast(at));
                    } else {
                        let sent_ms = crate::time::now_ms();
                        let _ = tm_shell::ai::record_outgoing(&text, &chat_guid, source, sent_ms);
                    }
                    self.state.draft_to = None;
                }
                Action::LoadOlder(guid) => self.spawn_load_older(guid),
                Action::RetrySend(client_id) => {
                    if let Err(err) = self.bridge.outbox.retry(&client_id) {
                        self.toast(format!("Retry failed: {err}"));
                    }
                }
                Action::MarkViewed(guid) => self.mark_chat_viewed_guid(&guid),
                Action::ShowToast(msg) => self.toast(msg),
                Action::PersistNoiseFilter => {
                    self.config.noise_filter = self.state.noise_filter;
                    if let Err(err) = self.config.save() {
                        self.toast(format!("noise filter save failed: {err}"));
                    }
                }
                Action::PersistFavorites => {
                    self.config.favorite_guids = self.state.favorite_guids.clone();
                    if let Err(err) = self.config.save() {
                        self.toast(format!("favorites save failed: {err}"));
                    }
                }
                Action::PersistNoiseGuids => {
                    self.config.noise_guids = self.state.noise_guids.clone();
                    if let Err(err) = self.config.save() {
                        self.toast(format!("noise marks save failed: {err}"));
                    }
                }
                Action::PersistAiStripVisible => {
                    let ai = self
                        .config
                        .ai
                        .get_or_insert_with(tm_client::AiConfig::default);
                    ai.strip_visible = self.state.ai.strip_visible;
                    if let Err(err) = self.config.save() {
                        self.toast(format!("AI prefs save failed: {err}"));
                    }
                }
                Action::OpenAttachment => {
                    if let Some((id, guid, _)) = self.selected_attachment() {
                        self.spawn_attachment_file_op(AttachmentFileOp::Open, id, Some(guid), None);
                    } else {
                        self.toast("No attachment on the selected message");
                    }
                }
                Action::SaveAttachment => {
                    if let Some((id, guid, name)) = self.selected_attachment() {
                        let default_name = name
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("tm-attachment.bin");
                        let mut dialog = rfd::FileDialog::new().set_file_name(default_name);
                        if let Some(ext) = std::path::Path::new(default_name)
                            .extension()
                            .and_then(|e| e.to_str())
                        {
                            dialog = dialog.add_filter("Attachment", &[ext]);
                        }
                        dialog = dialog.add_filter("All files", &["*"]);
                        if let Some(dest) = dialog.save_file() {
                            self.spawn_attachment_save(id, Some(guid), dest);
                        }
                    } else {
                        self.toast("No attachment on the selected message");
                    }
                }
                Action::OpenAttachmentFile {
                    attachment_id,
                    message_guid,
                } => {
                    self.spawn_attachment_file_op(
                        AttachmentFileOp::Open,
                        attachment_id,
                        message_guid,
                        None,
                    );
                }
                Action::RevealAttachmentFile {
                    attachment_id,
                    message_guid,
                } => {
                    self.spawn_attachment_file_op(
                        AttachmentFileOp::Reveal,
                        attachment_id,
                        message_guid,
                        None,
                    );
                }
                Action::SaveAttachmentFile {
                    attachment_id,
                    message_guid,
                    suggested_name,
                } => {
                    let default_name = suggested_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("tm-attachment.bin");
                    let mut dialog = rfd::FileDialog::new().set_file_name(default_name);
                    if let Some(ext) = std::path::Path::new(default_name)
                        .extension()
                        .and_then(|e| e.to_str())
                    {
                        dialog = dialog.add_filter("Attachment", &[ext]);
                    }
                    dialog = dialog.add_filter("All files", &["*"]);
                    if let Some(dest) = dialog.save_file() {
                        self.spawn_attachment_save(attachment_id, message_guid, dest);
                    }
                }
                Action::AttachFile(path) => {
                    self.send_attachment_file(path);
                }
                Action::CopySelectedMessage => self.copy_selected(true),
                Action::CopySelectedMessageFull => self.copy_selected(false),
                Action::NudgeThreadSelection { delta } => self.nudge_thread(delta),
                Action::PasteClipboard => match crate::clipboard::paste_payload() {
                    Ok(crate::clipboard::PastePayload::Image(path)) => {
                        self.send_attachment_file_cleanup(path.display().to_string(), true);
                    }
                    Ok(crate::clipboard::PastePayload::Text(text)) => {
                        tm_shell::state::composer_edit::insert_paste(
                            &mut self.state.composer_text,
                            &mut self.state.composer_cursor,
                            &text,
                        );
                        self.state.focus = Focus::Composer;
                        self.focus_composer = true;
                    }
                    Err(err) => self.toast(err),
                },
                Action::FillComposer(text) => {
                    self.state.composer_text = text;
                    self.state.composer_cursor = self.state.composer_text.chars().count();
                    self.state
                        .tag_composer(tm_shell::ai::ToneSampleSource::Chip);
                    self.state.focus = Focus::Composer;
                    self.focus_composer = true;
                }
                Action::RequestAiAnalysis => {
                    self.state.ai.strip_mode = tm_shell::ai::AiStripMode::Brief;
                    self.state.ai_request_pending = true;
                    if !self.state.ai.strip_visible {
                        self.state.ai.strip_visible = true;
                    }
                }
                Action::RequestAiFeel => {
                    self.state.ai.strip_mode = tm_shell::ai::AiStripMode::Feel;
                    self.state.ai_request_pending = true;
                    if !self.state.ai.strip_visible {
                        self.state.ai.strip_visible = true;
                    }
                }
                Action::OpenAiCoach => self.open_ai_coach(),
                Action::SendAiCoach => self.spawn_coach_turn(),
                Action::ClearAiCoach => self.clear_ai_coach(),
                Action::SaveCoachAsContext => self.save_coach_as_context(),
                Action::RequestDraftCritique => self.spawn_critique(),
                Action::ApplyDraftRewrite => {
                    if let Some(rewrite) = self.state.ai.draft_review.rewrite.clone() {
                        let text = rewrite.trim().to_string();
                        if !text.is_empty() {
                            self.state.composer_text = text;
                            self.state.composer_cursor = self.state.composer_text.chars().count();
                            self.state
                                .tag_composer(tm_shell::ai::ToneSampleSource::Chip);
                            self.state.focus = Focus::Composer;
                            self.focus_composer = true;
                            self.state.overlay = None;
                            self.toast("Rewrite applied");
                        }
                    }
                }
                Action::CopySelectedFact => self.copy_fact(),
                Action::CopySelectedDossierFact => self.copy_dossier_fact(),
                Action::AddDossierFact => self.add_dossier_fact(),
                Action::DeleteDossierFact => self.delete_dossier_fact(),
                Action::CopySelectedContextNote => self.copy_context_note(),
                Action::AddContextNote => self.add_context_note(),
                Action::DeleteContextNote => self.delete_context_note(),
                Action::SnoozeNeedsYou(guid) => {
                    let activity = self.chat_last_activity(&guid);
                    self.state.snooze_needs_you(&guid, activity);
                    self.config.needs_you = self.state.needs_you.clone();
                    let _ = self.config.save();
                    self.toast("Snoozed until new activity");
                }
                Action::IgnoreNeedsYou(guid) => {
                    let activity = self.chat_last_activity(&guid);
                    self.state.ignore_needs_you(&guid, activity);
                    self.config.needs_you = self.state.needs_you.clone();
                    let _ = self.config.save();
                    self.toast("Ignored on Needs You");
                }
                Action::ClearNeedsYouDismiss(guid) => {
                    if self.state.needs_you.clear_dismissal(&guid) {
                        self.config.needs_you = self.state.needs_you.clone();
                        let _ = self.config.save();
                        self.toast("Needs You dismiss cleared");
                    }
                }
                Action::ToggleNeedsYouKind(key) => {
                    self.state.needs_you.toggle_kind(key);
                    self.config.needs_you = self.state.needs_you.clone();
                    let _ = self.config.save();
                    self.toast(format!(
                        "{}: {}",
                        key.label(),
                        if self.state.needs_you.kind_enabled(key) {
                            "on"
                        } else {
                            "off"
                        }
                    ));
                }
                Action::CycleNeedsYouAge { forward } => {
                    self.state.needs_you.cycle_max_age(forward);
                    self.config.needs_you = self.state.needs_you.clone();
                    let _ = self.config.save();
                    self.toast(format!(
                        "Needs You age: {}",
                        self.state.needs_you.age_label()
                    ));
                }
                Action::PersistNeedsYou => {
                    self.config.needs_you = self.state.needs_you.clone();
                    if let Err(e) = self.config.save() {
                        self.toast(format!("needs_you save failed: {e}"));
                    }
                }
                Action::ApproveAgentPending(client_id) => {
                    let client = self.bridge.client.clone();
                    let tx = self.inbox_tx.clone();
                    let fetch_tx = self.inbox_tx.clone();
                    self.rt.spawn(async move {
                        let msg = match client.approve_agent_pending(&client_id).await {
                            Ok(item) => {
                                let _ = tm_shell::ai::append_audit(&tm_shell::ai::AuditEntry {
                                    ts_ms: chrono::Utc::now().timestamp_millis(),
                                    kind: "agent_approve".into(),
                                    device_id: None,
                                    chat_guid: item.chat_guid.clone(),
                                    client_id: Some(client_id),
                                    preview: item.text.chars().take(80).collect(),
                                    decision: Some("approved".into()),
                                });
                                "Approved — sending…".into()
                            }
                            Err(e) => format!("Approve failed: {e}"),
                        };
                        let _ = tx.send(Inbox::Toast(msg));
                        if let Ok(items) = client.agent_pending().await {
                            let _ = fetch_tx.send(Inbox::AgentPending(Ok(items)));
                        }
                    });
                    self.state.overlay = None;
                }
                Action::RejectAgentPending(client_id) => {
                    let client = self.bridge.client.clone();
                    let tx = self.inbox_tx.clone();
                    let fetch_tx = self.inbox_tx.clone();
                    self.rt.spawn(async move {
                        let msg = match client.reject_agent_pending(&client_id).await {
                            Ok(item) => {
                                let _ = tm_shell::ai::append_audit(&tm_shell::ai::AuditEntry {
                                    ts_ms: chrono::Utc::now().timestamp_millis(),
                                    kind: "agent_reject".into(),
                                    device_id: None,
                                    chat_guid: item.chat_guid.clone(),
                                    client_id: Some(client_id),
                                    preview: item.text.chars().take(80).collect(),
                                    decision: Some("rejected".into()),
                                });
                                "Rejected pending send".into()
                            }
                            Err(e) => format!("Reject failed: {e}"),
                        };
                        let _ = tx.send(Inbox::Toast(msg));
                        if let Ok(items) = client.agent_pending().await {
                            let _ = fetch_tx.send(Inbox::AgentPending(Ok(items)));
                        }
                    });
                    self.state.overlay = None;
                }
                Action::SetOpenChatMark(status) => {
                    let chats = self.build_snapshot().chats;
                    match tm_shell::state::marks::open_chat_handle(
                        &chats,
                        self.state.open_chat_guid.as_deref(),
                    ) {
                        Some(handle) => self.spawn_put_mark(handle, status),
                        None => {
                            self.toast("Only a direct chat with a phone or email can be marked")
                        }
                    }
                }
                Action::SetMark { handle, status } => self.spawn_put_mark(handle, status),
                Action::SetReplyTarget { message_guid } => {
                    let snap = self.build_snapshot();
                    if let Some(t) = tm_shell::state::resolve_reply_composer_target(
                        &message_guid,
                        &snap.open_messages,
                        &snap.pending,
                    ) {
                        self.state.reply_target = Some(t);
                        self.state.focus = Focus::Composer;
                        self.focus_composer = true;
                    }
                }
                Action::ClearReplyTarget => {
                    self.state.reply_target = None;
                }
                Action::SendReadyReply => {
                    if let Some(rr) = self
                        .state
                        .ready_replies
                        .get(self.state.ready_reply_cursor)
                        .cloned()
                    {
                        // Use open_chat so AI generation/loading reset on switch —
                        // otherwise a Brief/Feel timeout for the old chat can't
                        // clear the spinner (chat_guid mismatch).
                        self.open_chat(rr.chat_guid);
                        self.state.composer_text = rr.draft;
                        self.state.composer_cursor = self.state.composer_text.chars().count();
                        self.state
                            .tag_composer(tm_shell::ai::ToneSampleSource::Ready);
                        self.state.focus = Focus::Composer;
                        self.focus_composer = true;
                        self.toast("Ready reply in composer — Enter to send");
                    }
                }
                Action::DiscardReadyReply => {
                    if self.state.ready_reply_cursor < self.state.ready_replies.len() {
                        self.state
                            .ready_replies
                            .remove(self.state.ready_reply_cursor);
                        if self.state.ready_replies.is_empty() {
                            self.state.ready_reply_cursor = 0;
                        } else if self.state.ready_reply_cursor >= self.state.ready_replies.len() {
                            self.state.ready_reply_cursor = self.state.ready_replies.len() - 1;
                        }
                    }
                }
                Action::BackfillTone { limit } => {
                    let scanned = {
                        let Ok(guard) = self.bridge.cache.lock() else {
                            self.toast("Cache locked — try again");
                            continue;
                        };
                        guard.recent_from_me(limit.saturating_mul(2).max(limit))
                    };
                    match scanned {
                        Ok(msgs) => {
                            let iter = msgs
                                .iter()
                                .map(|m| (m.chat_guid.as_str(), m.text.as_str(), m.sent_ms));
                            match tm_shell::ai::backfill_from_outgoing(iter, limit) {
                                Ok(r) => {
                                    self.toast(format!("Tone backfill: {} new sample(s)", r.added))
                                }
                                Err(e) => self.toast(format!("Tone backfill failed: {e}")),
                            }
                        }
                        Err(e) => self.toast(format!("Tone backfill scan failed: {e}")),
                    }
                }
                Action::OpenSavedMessages => {
                    self.state.overlay = Some(OverlayState::SavedMessages {
                        filter: String::new(),
                        selected: 0,
                    });
                }
                Action::OpenTodos => {
                    self.state.overlay = Some(OverlayState::Todos {
                        filter: String::new(),
                        selected: 0,
                    });
                }
                Action::OpenReminders => {
                    self.state.overlay = Some(OverlayState::Reminders {
                        filter: String::new(),
                        selected: 0,
                    });
                }
                Action::OpenSavedHit {
                    chat_guid,
                    message_guid,
                } => {
                    self.state.pending_select_message_guid = Some(message_guid);
                    self.open_chat(chat_guid);
                    self.try_select_pending_message();
                    self.state.overlay = None;
                }
                Action::OpenTodoHit {
                    chat_guid,
                    message_guid,
                } => {
                    if let Some(g) = message_guid {
                        self.state.pending_select_message_guid = Some(g);
                    }
                    self.open_chat(chat_guid);
                    self.try_select_pending_message();
                    self.state.overlay = None;
                }
                Action::ToggleSaveSelectedMessage => self.toggle_save_selected(),
                Action::TogglePinSelectedMessage => self.toggle_pin_selected(),
                Action::AddTodoFromSelected => self.add_todo_from_selected(),
                Action::ToggleTodo(id) => self.toggle_todo_id(&id),
                Action::SetReminderOnSelected { preset } => {
                    self.set_reminder_on_selected(preset);
                }
                Action::DismissReminder(id) => self.dismiss_reminder_id(&id),
                Action::PersistMessageSaves => {
                    if let Err(e) = tm_shell::state::save_saves(&self.state.message_saves) {
                        self.toast(format!("saves write failed: {e}"));
                    }
                }
                Action::PersistMessageTodos => {
                    if let Err(e) = tm_shell::state::save_todos(&self.state.message_todos) {
                        self.toast(format!("todos write failed: {e}"));
                    }
                }
                Action::PersistMessageReminders => {
                    if let Err(e) = tm_shell::state::save_reminders(&self.state.message_reminders) {
                        self.toast(format!("reminders write failed: {e}"));
                    }
                }
            }
        }
        true
    }

    fn take_dropped_files(&self, ctx: &egui::Context) -> Vec<Action> {
        let paths: Vec<String> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.as_ref().map(|p| p.display().to_string()))
                .collect()
        });
        paths.into_iter().map(Action::AttachFile).collect()
    }

    fn draw_drop_overlay(&self, ctx: &egui::Context, vm: &ViewModel) {
        let hovering = ctx.input(|input| !input.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let theme = Theme::dark();
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("drop-overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.allocate_rect(screen, egui::Sense::hover());
                ui.painter()
                    .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(140));
                let msg = if vm.thread.is_some() {
                    "Drop to attach to this chat"
                } else {
                    "Open a chat first, then drop a file"
                };
                ui.painter().text(
                    screen.center(),
                    egui::Align2::CENTER_CENTER,
                    msg,
                    egui::FontId::proportional(22.0),
                    theme.accent_fg,
                );
            });
    }

    fn send_attachment_file(&mut self, path: String) {
        self.send_attachment_file_cleanup(path, false);
    }

    fn send_attachment_file_cleanup(&mut self, path: String, cleanup: bool) {
        let Some(chat) = self.state.open_chat_guid.clone() else {
            self.toast("Open a chat to attach a file");
            if cleanup {
                let _ = std::fs::remove_file(path.trim().trim_matches('"'));
            }
            return;
        };
        let path = std::path::PathBuf::from(path.trim().trim_matches('"'));
        if !path.is_file() {
            self.toast(format!("not a file: {}", path.display()));
            return;
        }
        let meta = std::fs::metadata(&path).ok();
        let bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        tracing::info!(
            chat = %chat,
            path = %path.display(),
            bytes,
            cleanup,
            "gui: attach start"
        );
        self.toast(if cleanup {
            "Uploading screenshot…"
        } else {
            "Uploading attachment…"
        });
        let client = self.bridge.client.clone();
        let sync = Arc::clone(&self.bridge.sync);
        let tx = self.inbox_tx.clone();
        self.rt.spawn(async move {
            let msg = match client.upload_and_send_file(&chat, &path).await {
                Ok(item) => {
                    sync.request_refresh();
                    use tm_proto::OutboxState;
                    tracing::info!(
                        chat = %chat,
                        client_id = %item.client_id,
                        state = ?item.state,
                        error = ?item.error,
                        outbox_chat = ?item.chat_guid,
                        attachment_path = ?item.attachment_path,
                        "gui: attach outbox result"
                    );
                    match item.state {
                        OutboxState::Sent | OutboxState::Confirmed => {
                            if cleanup {
                                "Screenshot sent".to_string()
                            } else {
                                "Attachment sent".to_string()
                            }
                        }
                        OutboxState::Failed => format!(
                            "attach failed: {}",
                            item.error.unwrap_or_else(|| "unknown".into())
                        ),
                        other => {
                            if cleanup {
                                format!("Screenshot queued ({other:?})…")
                            } else {
                                format!("Attachment queued ({other:?})…")
                            }
                        }
                    }
                }
                Err(err) => {
                    let text = attach_err_text(&err);
                    tracing::warn!(
                        chat = %chat,
                        path = %path.display(),
                        error = %err,
                        text = %text,
                        "gui: attach failed"
                    );
                    format!("attach failed: {text}")
                }
            };
            if cleanup {
                let _ = tokio::fs::remove_file(&path).await;
            }
            let _ = tx.send(Inbox::Toast(msg));
        });
    }

    fn open_chat(&mut self, guid: String) {
        let switched = self.state.open_chat_guid.as_deref() != Some(guid.as_str());
        self.state.open_chat_guid = Some(guid.clone());
        self.state.selected_chat_guid = Some(guid.clone());
        self.state.draft_to = None;
        if switched {
            self.state.reply_target = None;
        }
        self.state.scroll_from_bottom = 0;
        self.state.thread_sel_from_bottom = 0;
        self.state.loading_older = false;
        if switched {
            self.state.ai.generation = self.state.ai.generation.saturating_add(1);
            self.state.ai.chat_guid = Some(guid.clone());
            self.state.ai.clear_display();
            // Keep textures. Do not set scroll_thread here — stick-to-bottom
            // already pins the newest messages; scroll_to_me fought it (bounce).
        }
        self.mark_chat_viewed_guid(&guid);
        // Defer history prefetch one tick so the first paint is stable.
        self.pending_prefetch_guid = Some(guid.clone());
        let _ = std::fs::write(
            tm_client::data_dir().join("last_open_chat"),
            guid.as_bytes(),
        );
        if self.state.ai.strip_visible && !self.restore_ai_from_cache(&guid) {
            self.state.ai_request_pending = true;
        }
    }

    fn mark_open_chat_viewed(&mut self, snap: &DataSnapshot) {
        let Some(guid) = self.state.open_chat_guid.clone() else {
            return;
        };
        if let Some(chat) = snap.chats.iter().find(|c| c.guid == guid) {
            self.state.mark_chat_viewed(&guid, chat.last_activity_ms);
        }
    }

    fn mark_chat_viewed_guid(&mut self, guid: &str) {
        let activity = self
            .bridge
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
        self.state.mark_chat_viewed(guid, activity);
    }

    fn toggle_favorite(&mut self, guid: Option<String>) -> Vec<Action> {
        let guid = guid.or_else(|| match self.state.focus {
            Focus::Thread | Focus::Composer => self
                .state
                .open_chat_guid
                .clone()
                .or_else(|| self.state.selected_chat_guid.clone()),
            Focus::ChatList => self
                .state
                .selected_chat_guid
                .clone()
                .or_else(|| self.state.open_chat_guid.clone()),
        });
        let Some(guid) = guid else {
            return vec![Action::ShowToast("Select a chat first".into())];
        };
        let on = self.state.toggle_favorite(&guid);
        vec![
            Action::PersistFavorites,
            Action::ShowToast(if on { "Favorited" } else { "Unfavorited" }.into()),
        ]
    }

    fn toggle_noise_mark(&mut self, guid: Option<String>) -> Vec<Action> {
        let guid = guid.or_else(|| match self.state.focus {
            Focus::Thread | Focus::Composer => self
                .state
                .open_chat_guid
                .clone()
                .or_else(|| self.state.selected_chat_guid.clone()),
            Focus::ChatList => self
                .state
                .selected_chat_guid
                .clone()
                .or_else(|| self.state.open_chat_guid.clone()),
        });
        let Some(guid) = guid else {
            return vec![Action::ShowToast("Select a chat first".into())];
        };
        let on = self.state.toggle_noise(&guid);
        vec![
            Action::PersistNoiseGuids,
            Action::ShowToast(
                if on {
                    "Marked as noise"
                } else {
                    "Unmarked noise"
                }
                .into(),
            ),
        ]
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.state.toast = Some((msg.into(), now_ms() + TOAST_MS));
    }

    /// Selected thread message's first attachment: `(id, message_guid, suggested_name)`.
    fn selected_attachment(&self) -> Option<(String, String, Option<String>)> {
        let chat = self.state.open_chat_guid.as_deref()?;
        let Ok(guard) = self.bridge.cache.lock() else {
            return None;
        };
        let msgs = guard.messages(chat, 200, None).ok()?;
        let msg = tm_shell::state::message_saves::selected_message_rev(
            &msgs,
            self.state.thread_sel_from_bottom,
        )?;
        let att = msg.attachments.first()?;
        Some((att.id.clone(), msg.guid.clone(), att.name.clone()))
    }

    fn spawn_attachment_file_op(
        &mut self,
        op: AttachmentFileOp,
        attachment_id: String,
        message_guid: Option<String>,
        _suggested_name: Option<String>,
    ) {
        let client = self.bridge.client.clone();
        let tx = self.inbox_tx.clone();
        let label = match op {
            AttachmentFileOp::Open => "Opening…",
            AttachmentFileOp::Reveal => "Downloading…",
        };
        self.toast(label);
        self.rt.spawn(async move {
            match client
                .download_attachment(&attachment_id, message_guid.as_deref())
                .await
            {
                Ok(path) => {
                    let result = tokio::task::spawn_blocking(move || match op {
                        AttachmentFileOp::Open => tm_shell::media::open_local_path(&path)
                            .map(|_| "Opened in system viewer".to_string()),
                        AttachmentFileOp::Reveal => tm_shell::media::reveal_local_path(&path)
                            .map(|_| format!("Folder: {}", path.display())),
                    })
                    .await;
                    let msg = match result {
                        Ok(Ok(m)) => m,
                        Ok(Err(e)) => e,
                        Err(e) => format!("task failed: {e}"),
                    };
                    let _ = tx.send(Inbox::Toast(msg));
                }
                Err(e) => {
                    let _ = tx.send(Inbox::Toast(format!("download failed: {e}")));
                }
            }
        });
    }

    fn spawn_attachment_save(
        &mut self,
        attachment_id: String,
        message_guid: Option<String>,
        dest: std::path::PathBuf,
    ) {
        let client = self.bridge.client.clone();
        let tx = self.inbox_tx.clone();
        self.toast("Downloading…");
        self.rt.spawn(async move {
            match client
                .download_attachment(&attachment_id, message_guid.as_deref())
                .await
            {
                Ok(path) => {
                    let result = tokio::task::spawn_blocking(move || {
                        if let Some(parent) = dest.parent() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| format!("create folder: {e}"))?;
                        }
                        std::fs::copy(&path, &dest).map_err(|e| format!("save failed: {e}"))?;
                        Ok::<_, String>(dest)
                    })
                    .await;
                    let msg = match result {
                        Ok(Ok(dest)) => format!("Saved {}", dest.display()),
                        Ok(Err(e)) => e,
                        Err(e) => format!("task failed: {e}"),
                    };
                    let _ = tx.send(Inbox::Toast(msg));
                }
                Err(e) => {
                    let _ = tx.send(Inbox::Toast(format!("download failed: {e}")));
                }
            }
        });
    }

    fn chat_last_activity(&self, guid: &str) -> i64 {
        let Ok(guard) = self.bridge.cache.lock() else {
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

    fn spawn_load_older(&mut self, guid: String) {
        if self.state.loading_older {
            return;
        }
        self.state.loading_older = true;
        self.load_older_at = Some(Instant::now());
        let sync = Arc::clone(&self.bridge.sync);
        self.rt.spawn(async move {
            let _ = sync.load_older(&guid).await;
        });
    }

    fn maybe_prefetch_history(&mut self, guid: &str) {
        let need = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return;
            };
            guard
                .messages(guid, MIN_MESSAGES, None)
                .map(|msgs| msgs.len() < MIN_MESSAGES)
                .unwrap_or(false)
        };
        if need {
            self.spawn_load_older(guid.to_string());
        }
    }

    fn nudge_thread(&mut self, delta: i32) {
        let Some(chat) = self.state.open_chat_guid.clone() else {
            return;
        };
        let count = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return;
            };
            guard
                .messages(&chat, 200, None)
                .map(|m| m.len())
                .unwrap_or(0)
        };
        if count == 0 {
            self.state.thread_sel_from_bottom = 0;
            return;
        }
        let max = count - 1;
        if delta > 0 {
            self.state.thread_sel_from_bottom =
                (self.state.thread_sel_from_bottom + delta as usize).min(max);
        } else {
            self.state.thread_sel_from_bottom = self
                .state
                .thread_sel_from_bottom
                .saturating_sub((-delta) as usize);
        }
        self.state.focus = Focus::Thread;
        self.scroll_thread = true;
    }

    fn copy_selected(&mut self, prefer_otp: bool) {
        let Some(chat) = self.state.open_chat_guid.clone() else {
            self.toast("Open a chat to copy");
            return;
        };
        let sel = self.state.thread_sel_from_bottom;
        let locked = self.bridge.cache.lock();
        let text = match locked.as_ref() {
            Ok(guard) => match guard.messages(&chat, 200, None) {
                Ok(msgs) if !msgs.is_empty() => {
                    let idx = sel.min(msgs.len() - 1);
                    msgs.iter().rev().nth(idx).map(|msg| {
                        let body = msg.text.trim();
                        if !body.is_empty() {
                            body.to_string()
                        } else {
                            msg.attachments
                                .first()
                                .and_then(|att| att.name.clone())
                                .filter(|name| !name.is_empty())
                                .unwrap_or_else(|| "[attachment]".into())
                        }
                    })
                }
                _ => None,
            },
            Err(_) => None,
        };
        let poisoned = locked.is_err();
        drop(locked);
        if poisoned {
            self.toast("Cache locked");
            return;
        }
        let Some(text) = text else {
            self.toast("Nothing to copy");
            return;
        };
        let (yank, is_code) = if prefer_otp {
            crate::clipboard::message_for_clipboard(&text)
        } else {
            (text.trim().to_string(), false)
        };
        if yank.is_empty() {
            self.toast("Nothing to copy");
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
                self.toast(msg);
            }
            Err(err) => self.toast(err),
        }
    }

    fn open_chat_messages(&self, limit: usize) -> Option<Vec<tm_proto::Message>> {
        let chat = self.state.open_chat_guid.clone()?;
        let guard = self.bridge.cache.lock().ok()?;
        guard.messages(&chat, limit, None).ok()
    }

    fn toggle_save_selected(&mut self) {
        let Some(msgs) = self.open_chat_messages(200) else {
            self.toast("Open a chat first");
            return;
        };
        let Some(sel) = tm_shell::state::message_saves::selected_message_rev(
            &msgs,
            self.state.thread_sel_from_bottom,
        ) else {
            self.toast("No message to save");
            return;
        };
        let now = crate::time::now_ms();
        let (saved, _) = tm_shell::state::toggle_save(
            &mut self.state.message_saves,
            &sel.guid,
            &sel.chat_guid,
            tm_shell::state::snippet_from_message(sel),
            now,
        );
        let _ = tm_shell::state::save_saves(&self.state.message_saves);
        self.toast(if saved { "Saved message" } else { "Unsaved" });
    }

    fn toggle_pin_selected(&mut self) {
        let Some(msgs) = self.open_chat_messages(200) else {
            self.toast("Open a chat first");
            return;
        };
        let Some(sel) = tm_shell::state::message_saves::selected_message_rev(
            &msgs,
            self.state.thread_sel_from_bottom,
        ) else {
            self.toast("No message selected");
            return;
        };
        if !tm_shell::state::is_message_saved(&self.state.message_saves, &sel.guid) {
            self.toast("Save the message before pinning");
            return;
        }
        let Some(on) = tm_shell::state::toggle_pin(&mut self.state.message_saves, &sel.guid) else {
            return;
        };
        let _ = tm_shell::state::save_saves(&self.state.message_saves);
        self.toast(if on { "Pinned in chat" } else { "Unpinned" });
    }

    fn add_todo_from_selected(&mut self) {
        let chat_guid = match self.state.open_chat_guid.clone() {
            Some(g) => g,
            None => {
                self.toast("Open a chat first");
                return;
            }
        };
        let msgs = self.open_chat_messages(200).unwrap_or_default();
        let (message_guid, text) = if let Some(sel) =
            tm_shell::state::message_saves::selected_message_rev(
                &msgs,
                self.state.thread_sel_from_bottom,
            ) {
            (
                Some(sel.guid.clone()),
                tm_shell::state::snippet_from_message(sel),
            )
        } else {
            (None, format!("Follow up in {chat_guid}"))
        };
        let now = crate::time::now_ms();
        let id = tm_shell::state::new_todo_id(now, self.state.message_todos.len());
        self.state.message_todos.push(tm_shell::state::MessageTodo {
            id,
            message_guid,
            chat_guid,
            text,
            done: false,
            created_ms: now,
            done_ms: None,
        });
        let _ = tm_shell::state::save_todos(&self.state.message_todos);
        self.toast("Todo added");
    }

    fn toggle_todo_id(&mut self, id: &str) {
        let now = crate::time::now_ms();
        if tm_shell::state::toggle_todo(&mut self.state.message_todos, id, now).is_some() {
            let _ = tm_shell::state::save_todos(&self.state.message_todos);
        }
    }

    fn set_reminder_on_selected(&mut self, preset: tm_shell::state::ReminderPreset) {
        let chat_guid = match self.state.open_chat_guid.clone() {
            Some(g) => g,
            None => {
                self.toast("Open a chat first");
                return;
            }
        };
        let msgs = self.open_chat_messages(200).unwrap_or_default();
        let (message_guid, text) = if let Some(sel) =
            tm_shell::state::message_saves::selected_message_rev(
                &msgs,
                self.state.thread_sel_from_bottom,
            ) {
            (
                Some(sel.guid.clone()),
                tm_shell::state::snippet_from_message(sel),
            )
        } else {
            (None, "Reminder".into())
        };
        let now = crate::time::now_ms();
        let at = tm_shell::state::remind_at_for_preset(preset, now);
        let id = tm_shell::state::new_reminder_id(now, self.state.message_reminders.len());
        self.state
            .message_reminders
            .push(tm_shell::state::Reminder {
                id,
                message_guid,
                chat_guid,
                text,
                remind_at_ms: at,
                fired: false,
                dismissed: false,
            });
        let _ = tm_shell::state::save_reminders(&self.state.message_reminders);
        self.toast(format!(
            "Reminder set {}",
            tm_shell::state::preset_label(preset)
        ));
    }

    fn dismiss_reminder_id(&mut self, id: &str) {
        if tm_shell::state::dismiss_reminder(&mut self.state.message_reminders, id) {
            let _ = tm_shell::state::save_reminders(&self.state.message_reminders);
            self.toast("Reminder dismissed");
        }
    }

    fn copy_fact(&mut self) {
        let Some(OverlayState::Facts { selected, filter }) = self.state.overlay.as_ref() else {
            return;
        };
        let Some(guid) = self.state.open_chat_guid.as_deref() else {
            return;
        };
        let facts = tm_shell::ai::load_facts(guid);
        let idxs = tm_shell::ai::filter_fact_indices(
            &facts,
            filter,
            |f| f.text.as_str(),
            |f| f.category.as_deref(),
        );
        let Some(&orig) = idxs.get(*selected) else {
            self.toast("No fact selected");
            return;
        };
        let Some(fact) = facts.get(orig) else {
            self.toast("No fact selected");
            return;
        };
        match crate::clipboard::copy_text(&fact.text) {
            Ok(()) => self.toast("Fact copied"),
            Err(err) => self.toast(format!("Copy failed: {err}")),
        }
    }

    fn copy_dossier_fact(&mut self) {
        let Some(OverlayState::Dossier {
            selected, filter, ..
        }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let facts = tm_shell::ai::load_dossier();
        let idxs = tm_shell::ai::filter_fact_indices(
            &facts,
            filter,
            |f| f.text.as_str(),
            |f| f.category.as_deref(),
        );
        let Some(&orig) = idxs.get(*selected) else {
            self.toast("No dossier fact selected");
            return;
        };
        let Some(fact) = facts.get(orig) else {
            self.toast("No dossier fact selected");
            return;
        };
        match crate::clipboard::copy_text(&fact.text) {
            Ok(()) => self.toast("Dossier fact copied"),
            Err(err) => self.toast(format!("Copy failed: {err}")),
        }
    }

    fn add_dossier_fact(&mut self) {
        let Some(OverlayState::Dossier {
            draft, category, ..
        }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let text = draft.trim().to_string();
        if text.is_empty() {
            self.toast("Type a fact first");
            return;
        }
        let cat = category.trim().to_string();
        let cat = (!cat.is_empty()).then_some(cat);
        match tm_shell::ai::add_manual_fact(&text, cat, now_ms()) {
            Ok(_) => {
                if let Some(OverlayState::Dossier {
                    draft,
                    category,
                    selected,
                    ..
                }) = self.state.overlay.as_mut()
                {
                    draft.clear();
                    category.clear();
                    *selected = 0;
                }
                self.toast("Added to dossier");
            }
            Err(err) => self.toast(format!("Save failed: {err}")),
        }
    }

    fn delete_dossier_fact(&mut self) {
        let Some(OverlayState::Dossier {
            selected, filter, ..
        }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let facts = tm_shell::ai::load_dossier();
        let idxs = tm_shell::ai::filter_fact_indices(
            &facts,
            filter,
            |f| f.text.as_str(),
            |f| f.category.as_deref(),
        );
        let Some(&orig) = idxs.get(*selected) else {
            self.toast("No fact selected");
            return;
        };
        let filter = filter.clone();
        match tm_shell::ai::delete_fact_at(orig) {
            Ok(remaining) => {
                let n = tm_shell::ai::filter_fact_indices(
                    &remaining,
                    &filter,
                    |f| f.text.as_str(),
                    |f| f.category.as_deref(),
                )
                .len();
                if let Some(OverlayState::Dossier { selected, .. }) = self.state.overlay.as_mut() {
                    *selected = (*selected).min(n.saturating_sub(1));
                }
                self.toast("Removed from dossier");
            }
            Err(err) => self.toast(format!("Delete failed: {err}")),
        }
    }

    fn copy_context_note(&mut self) {
        let Some(OverlayState::ContextNotes {
            selected, filter, ..
        }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let Some(guid) = self.state.open_chat_guid.clone() else {
            return;
        };
        let notes = tm_shell::ai::load_context_notes(&guid);
        let idxs = tm_shell::ai::filter_fact_indices(
            &notes,
            filter,
            |n| n.text.as_str(),
            |n| n.when.as_deref(),
        );
        let Some(&orig) = idxs.get(*selected) else {
            self.toast("No note selected");
            return;
        };
        let Some(note) = notes.get(orig) else {
            self.toast("No note selected");
            return;
        };
        match crate::clipboard::copy_text(&note.text) {
            Ok(()) => self.toast("Context note copied"),
            Err(err) => self.toast(format!("Copy failed: {err}")),
        }
    }

    fn add_context_note(&mut self) {
        let Some(guid) = self.state.open_chat_guid.clone() else {
            self.toast("Open a chat first");
            return;
        };
        let Some(OverlayState::ContextNotes { draft, when, .. }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let text = draft.trim().to_string();
        if text.is_empty() {
            self.toast("Type a note first");
            return;
        }
        let when = when.trim().to_string();
        let when = (!when.is_empty()).then_some(when);
        match tm_shell::ai::add_context_note(&guid, &text, when, now_ms()) {
            Ok(_) => {
                if let Some(OverlayState::ContextNotes {
                    draft,
                    when,
                    selected,
                    ..
                }) = self.state.overlay.as_mut()
                {
                    draft.clear();
                    when.clear();
                    *selected = 0;
                }
                // Notes change the AI fingerprint — refresh strip if visible.
                if self.state.ai.strip_visible {
                    self.state.ai.last_fingerprint = None;
                    self.state.ai.feel_fingerprint = None;
                    self.state.ai_request_pending = true;
                }
                self.toast("Context note added");
            }
            Err(err) => self.toast(format!("Save failed: {err}")),
        }
    }

    fn delete_context_note(&mut self) {
        let Some(OverlayState::ContextNotes {
            selected, filter, ..
        }) = self.state.overlay.as_ref()
        else {
            return;
        };
        let Some(guid) = self.state.open_chat_guid.clone() else {
            return;
        };
        let notes = tm_shell::ai::load_context_notes(&guid);
        let idxs = tm_shell::ai::filter_fact_indices(
            &notes,
            filter,
            |n| n.text.as_str(),
            |n| n.when.as_deref(),
        );
        let Some(&orig) = idxs.get(*selected) else {
            self.toast("No note selected");
            return;
        };
        let filter = filter.clone();
        match tm_shell::ai::delete_context_note_at(&guid, orig) {
            Ok(remaining) => {
                let n = tm_shell::ai::filter_fact_indices(
                    &remaining,
                    &filter,
                    |n| n.text.as_str(),
                    |n| n.when.as_deref(),
                )
                .len();
                if let Some(OverlayState::ContextNotes { selected, .. }) =
                    self.state.overlay.as_mut()
                {
                    *selected = (*selected).min(n.saturating_sub(1));
                }
                if self.state.ai.strip_visible {
                    self.state.ai.last_fingerprint = None;
                    self.state.ai.feel_fingerprint = None;
                    self.state.ai_request_pending = true;
                }
                self.toast("Context note removed");
            }
            Err(err) => self.toast(format!("Delete failed: {err}")),
        }
    }

    fn prefetch(&mut self, messages: &[tm_proto::Message]) {
        const MAX_NEW: usize = 2;
        let mut spawned = 0usize;
        for msg in messages.iter().rev() {
            if spawned >= MAX_NEW {
                break;
            }
            let Some(att) = msg.attachments.first() else {
                continue;
            };
            if !tm_shell::media::looks_like_image(att.mime.as_deref(), att.name.as_deref()) {
                continue;
            }
            if self.state.images.is_pending_or_ready(&att.id) {
                continue;
            }
            self.state.images.mark_pending(&att.id);
            let id = att.id.clone();
            let mime = att.mime.clone();
            let message_guid = msg.guid.clone();
            let client = self.bridge.client.clone();
            let tx = self.inbox_tx.clone();
            spawned += 1;
            self.rt.spawn(async move {
                let result = download_decode(client, &id, mime, Some(message_guid)).await;
                let _ = tx.send(Inbox::Image(ImageResultMsg {
                    attachment_id: id,
                    result,
                }));
            });
        }
    }

    fn open_album(&mut self) {
        let chat_guid = if self.state.album.chat_only {
            let guid = self
                .state
                .open_chat_guid
                .clone()
                .or_else(|| self.state.album.chat_guid.clone());
            if guid.is_none() {
                self.toast("Open a chat to view its photos");
                return;
            }
            self.state.album.chat_guid = guid.clone();
            guid
        } else {
            None
        };
        let loaded = {
            let Ok(guard) = self.bridge.cache.lock() else {
                self.toast("Cache busy — try again");
                return;
            };
            guard.list_image_attachments(500, chat_guid.as_deref())
        };
        let entries = match loaded {
            Ok(v) => v,
            Err(err) => {
                self.toast(format!("Album load failed: {err}"));
                return;
            }
        };
        self.state.album.entries = entries;
        self.state.album.selected = 0;
        self.state.album.lightbox = None;
        // Drop text filter when scoping to a chat so you see that contact's set.
        if self.state.album.chat_only {
            self.state.album.filter.clear();
        }
        self.state.overlay = Some(OverlayState::Album);
    }

    fn prefetch_album(&mut self) {
        if !matches!(self.state.overlay, Some(OverlayState::Album)) {
            return;
        }
        const MAX_NEW: usize = 4;
        let filtered = self.state.album.filtered_indices();
        if filtered.is_empty() {
            return;
        }
        let mut order: Vec<usize> = Vec::new();
        if let Some(lb) = self.state.album.lightbox {
            if let Some(&orig) = filtered.get(lb) {
                order.push(orig);
            }
            if lb > 0 {
                if let Some(&orig) = filtered.get(lb - 1) {
                    order.push(orig);
                }
            }
            if let Some(&orig) = filtered.get(lb + 1) {
                order.push(orig);
            }
        }
        for &orig in &filtered {
            if !order.contains(&orig) {
                order.push(orig);
            }
            if order.len() >= 48 {
                break;
            }
        }
        let mut spawned = 0usize;
        for orig in order {
            if spawned >= MAX_NEW {
                break;
            }
            let Some(entry) = self.state.album.entries.get(orig) else {
                continue;
            };
            if self.state.images.is_pending_or_ready(&entry.attachment_id) {
                continue;
            }
            self.state.images.mark_pending(&entry.attachment_id);
            let id = entry.attachment_id.clone();
            let mime = entry.mime.clone();
            let message_guid = entry.message_guid.clone();
            let client = self.bridge.client.clone();
            let tx = self.inbox_tx.clone();
            spawned += 1;
            self.rt.spawn(async move {
                let result = download_decode(client, &id, mime, Some(message_guid)).await;
                let _ = tx.send(Inbox::Image(ImageResultMsg {
                    attachment_id: id,
                    result,
                }));
            });
        }
    }

    fn sync_textures(&mut self, ctx: &egui::Context, vm: &ViewModel) {
        let mut keep = HashSet::new();
        if let Some(thread) = vm.thread.as_ref() {
            for item in &thread.items {
                let tm_shell::ThreadItem::Bubble(bubble) = item else {
                    continue;
                };
                if !bubble.attachment_is_image {
                    continue;
                }
                let Some(id) = bubble.attachment_ids.first() else {
                    continue;
                };
                keep.insert(id.clone());
                if self.textures.contains_key(id) {
                    continue;
                }
                let Some(ThumbStatus::Ready(ready)) = self.state.images.get(id) else {
                    continue;
                };
                let image = std::sync::Arc::clone(&ready.image);
                let color = color_image(&image, 1600);
                let handle =
                    ctx.load_texture(format!("att-{id}"), color, egui::TextureOptions::LINEAR);
                self.textures.insert(id.clone(), handle);
            }
        }
        if matches!(self.state.overlay, Some(OverlayState::Album)) {
            let filtered = self.state.album.filtered_indices();
            let lightbox_id = self
                .state
                .album
                .lightbox
                .and_then(|i| filtered.get(i).copied())
                .and_then(|orig| {
                    self.state
                        .album
                        .entries
                        .get(orig)
                        .map(|e| e.attachment_id.clone())
                });
            for &orig in filtered.iter().take(64) {
                let Some(entry) = self.state.album.entries.get(orig) else {
                    continue;
                };
                let id = entry.attachment_id.clone();
                keep.insert(id.clone());
                let is_lightbox = lightbox_id.as_deref() == Some(id.as_str());
                if self.textures.contains_key(&id) && !is_lightbox {
                    continue;
                }
                let Some(ThumbStatus::Ready(ready)) = self.state.images.get(&id) else {
                    continue;
                };
                let image = std::sync::Arc::clone(&ready.image);
                let max_edge = if is_lightbox { 1600 } else { 400 };
                let color = color_image(&image, max_edge);
                let handle =
                    ctx.load_texture(format!("album-{id}"), color, egui::TextureOptions::LINEAR);
                self.textures.insert(id, handle);
            }
        }
        self.textures.retain(|id, _| keep.contains(id));
    }

    fn restore_ai_from_cache(&mut self, chat_guid: &str) -> bool {
        let Some(ai_cfg) = self.config.ai.as_ref() else {
            return true;
        };
        if !ai_cfg.enabled || !ai_cfg.has_credentials() {
            return true;
        }
        let messages = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return false;
            };
            guard
                .messages(chat_guid, ai_cfg.message_window as usize, None)
                .unwrap_or_default()
        };
        let fp = tm_shell::ai::message_fingerprint_for(chat_guid, &messages);
        if self.state.ai.chat_guid.as_deref() == Some(chat_guid)
            && self.state.ai.last_fingerprint.as_deref() == Some(fp.as_str())
            && !self.state.ai.summary.is_empty()
            && self.state.ai.error.is_none()
        {
            // In-memory hit must clear a stuck spinner from a prior in-flight call.
            self.state.ai.loading = false;
            self.state.ai.loading_started = None;
            return true;
        }
        if let Some(cached) = tm_shell::ai::load_if_fingerprint(chat_guid, &fp) {
            self.state.ai.chat_guid = Some(chat_guid.to_string());
            self.state.ai.apply_cached(&cached);
            return true;
        }
        false
    }

    fn restore_feel_from_cache(&mut self, chat_guid: &str) -> bool {
        let Some(ai_cfg) = self.config.ai.as_ref() else {
            return true;
        };
        if !ai_cfg.enabled || !ai_cfg.has_credentials() {
            return true;
        }
        let messages = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return false;
            };
            guard
                .messages(chat_guid, ai_cfg.message_window as usize, None)
                .unwrap_or_default()
        };
        let fp = tm_shell::ai::message_fingerprint_for(chat_guid, &messages);
        if self.state.ai.chat_guid.as_deref() == Some(chat_guid)
            && self.state.ai.feel_fingerprint.as_deref() == Some(fp.as_str())
            && !self.state.ai.feel_summary.is_empty()
            && self.state.ai.error.is_none()
        {
            self.state.ai.loading = false;
            self.state.ai.loading_started = None;
            return true;
        }
        if let Some(cached) = tm_shell::ai::load_feel_if_fingerprint(chat_guid, &fp) {
            self.state.ai.chat_guid = Some(chat_guid.to_string());
            self.state.ai.apply_cached_feel(&cached);
            return true;
        }
        false
    }

    fn chat_title(&self, chat_guid: &str) -> String {
        self.bridge
            .cache
            .lock()
            .ok()
            .and_then(|guard| {
                guard.chats().ok().and_then(|chats| {
                    chats
                        .into_iter()
                        .find(|chat| chat.guid == chat_guid)
                        .map(|chat| chat.name)
                })
            })
            .unwrap_or_else(|| chat_guid.to_string())
    }

    fn spawn_analysis(&mut self, chat_guid: &str, force: bool) {
        if !self.state.ai.strip_visible {
            return;
        }
        let Some(ai_cfg) = self.config.ai.clone() else {
            return;
        };
        if !ai_cfg.enabled {
            return;
        }
        if !ai_cfg.has_credentials() {
            self.state.ai.loading = false;
            self.state.ai.loading_started = None;
            self.state.ai.error = None;
            return;
        }
        if !force && self.restore_ai_from_cache(chat_guid) {
            return;
        }
        let messages = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return;
            };
            guard
                .messages(chat_guid, ai_cfg.message_window as usize, None)
                .unwrap_or_default()
        };
        let fp = tm_shell::ai::message_fingerprint_for(chat_guid, &messages);
        // Auto: skip duplicate in-flight. Manual (a/e): always re-request.
        if !force
            && self.state.ai.last_fingerprint.as_deref() == Some(fp.as_str())
            && self.state.ai.loading
        {
            return;
        }
        // Invalidate in-flight results so overlapping auto refreshes don't race.
        self.state.ai.generation = self.state.ai.generation.saturating_add(1);
        self.state.ai.last_fingerprint = Some(fp);
        self.state.ai.begin_loading();
        self.state.ai.chat_guid = Some(chat_guid.to_string());
        let title = self.chat_title(chat_guid);
        let generation = self.state.ai.generation;
        let guid = chat_guid.to_string();
        let tx = self.inbox_tx.clone();
        let media = self.bridge.client.clone();
        self.rt.spawn(async move {
            let result =
                tm_shell::ai::analyze(&ai_cfg, &messages, &guid, &title, Some(&media)).await;
            let fingerprint = tm_shell::ai::message_fingerprint_for(&guid, &messages);
            let _ = tx.send(Inbox::Ai(AiResultMsg {
                kind: AiKind::Analysis {
                    generation,
                    chat_guid: guid,
                    fingerprint,
                    result,
                },
            }));
        });
    }

    fn spawn_feel(&mut self, chat_guid: &str, force: bool) {
        if !self.state.ai.strip_visible {
            return;
        }
        let Some(ai_cfg) = self.config.ai.clone() else {
            return;
        };
        if !ai_cfg.enabled {
            return;
        }
        if !ai_cfg.has_credentials() {
            self.state.ai.loading = false;
            self.state.ai.loading_started = None;
            self.state.ai.error = None;
            return;
        }
        if !force && self.restore_feel_from_cache(chat_guid) {
            return;
        }
        let messages = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return;
            };
            guard
                .messages(chat_guid, ai_cfg.message_window as usize, None)
                .unwrap_or_default()
        };
        let fp = tm_shell::ai::message_fingerprint_for(chat_guid, &messages);
        if !force
            && self.state.ai.feel_fingerprint.as_deref() == Some(fp.as_str())
            && self.state.ai.loading
        {
            return;
        }
        self.state.ai.generation = self.state.ai.generation.saturating_add(1);
        self.state.ai.feel_fingerprint = Some(fp);
        self.state.ai.begin_loading();
        self.state.ai.chat_guid = Some(chat_guid.to_string());
        let title = self.chat_title(chat_guid);
        let generation = self.state.ai.generation;
        let guid = chat_guid.to_string();
        let tx = self.inbox_tx.clone();
        let media = self.bridge.client.clone();
        self.rt.spawn(async move {
            let result =
                tm_shell::ai::analyze_feel(&ai_cfg, &messages, &guid, &title, Some(&media)).await;
            let fingerprint = tm_shell::ai::message_fingerprint_for(&guid, &messages);
            let _ = tx.send(Inbox::Ai(AiResultMsg {
                kind: AiKind::Feel {
                    generation,
                    chat_guid: guid,
                    fingerprint,
                    result,
                },
            }));
        });
    }

    fn open_message_search(&mut self) {
        self.state.message_search.query.clear();
        self.state.message_search.results.clear();
        self.state.message_search.error = None;
        self.state.message_search.loading = false;
        self.state.message_search.selected = 0;
        self.search_debounce = None;
        self.search_fired_query = None;
        self.state.overlay = Some(OverlayState::MessageSearch);
    }

    fn tick_message_search(&mut self) {
        if !matches!(self.state.overlay, Some(OverlayState::MessageSearch)) {
            return;
        }
        let q = self.state.message_search.query.trim().to_string();
        if q.is_empty() {
            self.state.message_search.loading = false;
            self.state.message_search.results.clear();
            self.state.message_search.error = None;
            self.search_debounce = None;
            self.search_fired_query = None;
            return;
        }
        match &self.search_debounce {
            Some((prev, _)) if prev == &q => {}
            _ => {
                self.search_debounce = Some((q.clone(), Instant::now()));
                return;
            }
        }
        let Some((pending, started)) = &self.search_debounce else {
            return;
        };
        if pending != &q || started.elapsed() < SEARCH_DEBOUNCE {
            return;
        }
        if self.search_fired_query.as_deref() == Some(q.as_str()) {
            return;
        }
        self.search_fired_query = Some(q.clone());
        self.state.message_search.generation =
            self.state.message_search.generation.saturating_add(1);
        self.state.message_search.loading = true;
        self.state.message_search.error = None;
        let generation = self.state.message_search.generation;
        let client = self.bridge.client.clone();
        let tx = self.inbox_tx.clone();
        self.rt.spawn(async move {
            let result = client.search(&q, 50).await.map_err(|e| e.to_string());
            let _ = tx.send(Inbox::Search(SearchResultMsg { generation, result }));
        });
    }

    fn try_select_pending_message(&mut self) {
        let Some(msg_guid) = self.state.pending_select_message_guid.clone() else {
            return;
        };
        let Some(chat) = self.state.open_chat_guid.clone() else {
            return;
        };
        let msgs = {
            let Ok(guard) = self.bridge.cache.lock() else {
                return;
            };
            guard.messages(&chat, 500, None).unwrap_or_default()
        };
        if let Some(idx) = msgs.iter().position(|m| m.guid == msg_guid) {
            // thread_sel_from_bottom: 0 = newest.
            let from_bottom = msgs.len().saturating_sub(idx + 1);
            self.state.thread_sel_from_bottom = from_bottom;
            self.state.pending_select_message_guid = None;
            self.scroll_thread = true;
            return;
        }
        // Not in local window yet — keep paging older history.
        if !self.state.loading_older {
            self.spawn_load_older(chat);
        }
    }

    fn open_ai_coach(&mut self) {
        let Some(guid) = self.state.open_chat_guid.clone() else {
            self.toast("Open a chat to ask the coach");
            return;
        };
        let Some(ai_cfg) = self.config.ai.clone() else {
            self.toast("Enable [ai] in ~/.config/tm/config.toml");
            return;
        };
        if !ai_cfg.enabled || !ai_cfg.has_credentials() {
            self.toast("AI credentials missing ([ai] api_key / api_key_cmd)");
            return;
        }
        let mode = self.state.ai.strip_mode;
        let reading = self.state.ai.display_summary().to_string();
        let messages = {
            let Ok(guard) = self.bridge.cache.lock() else {
                self.toast("Cache lock failed");
                return;
            };
            guard
                .messages(&guid, ai_cfg.message_window as usize, None)
                .unwrap_or_default()
        };
        let title = self
            .bridge
            .cache
            .lock()
            .ok()
            .and_then(|guard| {
                guard.chats().ok().and_then(|chats| {
                    chats
                        .into_iter()
                        .find(|chat| chat.guid == guid)
                        .map(|chat| chat.name)
                })
            })
            .unwrap_or_else(|| guid.clone());
        tm_shell::ai::open_or_reseed(
            &mut self.state.ai.coach,
            &guid,
            &title,
            mode,
            &reading,
            &messages,
            ai_cfg.message_window,
        );
        self.state.overlay = Some(OverlayState::AiCoach);
    }

    fn spawn_coach_turn(&mut self) {
        let draft = self.state.ai.coach.draft.trim().to_string();
        if draft.is_empty() {
            self.toast("Type a coach question first");
            return;
        }
        let Some(ai_cfg) = self.config.ai.clone() else {
            self.state.ai.coach.error = Some("Enable [ai] in ~/.config/tm/config.toml".into());
            return;
        };
        if !ai_cfg.enabled || !ai_cfg.has_credentials() {
            self.state.ai.coach.error =
                Some("AI credentials missing ([ai] api_key / api_key_cmd)".into());
            return;
        }
        let Some(guid) = self.state.ai.coach.chat_guid.clone() else {
            self.state.ai.coach.error = Some("No coach chat open".into());
            return;
        };
        self.state.ai.coach.generation = self.state.ai.coach.generation.saturating_add(1);
        let generation = self.state.ai.coach.generation;
        self.state.ai.coach.loading = true;
        self.state.ai.coach.error = None;
        // Optimistic user turn for the UI while the request runs.
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        self.state.ai.coach.turns.push(tm_shell::ai::CoachTurn {
            role: "user".into(),
            content: draft.clone(),
            at_ms: ts,
        });
        self.state.ai.coach.draft.clear();
        if !matches!(self.state.overlay, Some(OverlayState::AiCoach)) {
            self.state.overlay = Some(OverlayState::AiCoach);
        }
        let mut session = self.state.ai.coach.clone();
        // send_coach_turn will push the user turn again — remove optimistic before call.
        if session.turns.last().is_some_and(|t| t.role == "user") {
            session.turns.pop();
        }
        let tx = self.inbox_tx.clone();
        self.rt.spawn(async move {
            let result = match tm_shell::ai::send_coach_turn(&ai_cfg, &mut session, &draft).await {
                Ok(()) => Ok(session.turns),
                Err(e) => Err(e),
            };
            let _ = tx.send(Inbox::Ai(AiResultMsg {
                kind: AiKind::Coach {
                    generation,
                    chat_guid: guid,
                    result,
                },
            }));
        });
    }

    fn clear_ai_coach(&mut self) {
        let Some(guid) =
            self.state
                .open_chat_guid
                .clone()
                .or(self.state.ai.coach.chat_guid.clone())
        else {
            self.toast("Open a chat first");
            return;
        };
        let _ = tm_shell::ai::clear_coach(&guid);
        self.state.ai.coach.clear();
        self.state.ai.coach.chat_guid = Some(guid);
        self.state.ai.coach.mode = self.state.ai.strip_mode;
        // Reseed so the next send has system + seed context.
        self.open_ai_coach();
        self.toast("Coach cleared");
    }

    fn save_coach_as_context(&mut self) {
        let Some(guid) = self
            .state
            .ai
            .coach
            .chat_guid
            .clone()
            .or(self.state.open_chat_guid.clone())
        else {
            self.toast("Open a chat first");
            return;
        };
        let Some(text) = self
            .state
            .ai
            .coach
            .last_assistant_text()
            .map(str::to_string)
        else {
            self.toast("No coach reply to save yet");
            return;
        };
        let when = Some(format!("coach · {}", self.state.ai.coach.mode.label()));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        match tm_shell::ai::add_context_note(&guid, &text, when, now) {
            Ok(_) => self.toast("Saved as context note"),
            Err(e) => self.toast(format!("Could not save note: {e}")),
        }
    }

    fn spawn_critique(&mut self) {
        self.state.overlay = Some(OverlayState::DraftReview);
        let draft = self.state.composer_text.trim().to_string();
        if draft.is_empty() {
            self.state.ai.draft_review.loading = false;
            self.state.ai.draft_review.error = Some("Composer is empty".into());
            return;
        }
        let Some(ai_cfg) = self.config.ai.clone() else {
            self.state.ai.draft_review.loading = false;
            self.state.ai.draft_review.error =
                Some("Enable [ai] in ~/.config/tm/config.toml".into());
            return;
        };
        if !ai_cfg.enabled || !ai_cfg.has_credentials() {
            self.state.ai.draft_review.loading = false;
            self.state.ai.draft_review.error =
                Some("AI credentials missing ([ai] api_key / api_key_cmd)".into());
            return;
        }
        self.state.ai.draft_review.model = ai_cfg.effective_draft_model();
        self.state.ai.draft_review.generation =
            self.state.ai.draft_review.generation.saturating_add(1);
        self.state.ai.draft_review.loading = true;
        self.state.ai.draft_review.error = None;
        self.state.ai.draft_review.clear_result();
        let generation = self.state.ai.draft_review.generation;
        let (messages, chat_guid, title) = if let Some(guid) = self.state.open_chat_guid.clone() {
            let messages = {
                let Ok(guard) = self.bridge.cache.lock() else {
                    self.state.ai.draft_review.loading = false;
                    self.state.ai.draft_review.error = Some("Cache lock failed".into());
                    return;
                };
                guard
                    .messages(&guid, ai_cfg.message_window.clamp(6, 20) as usize, None)
                    .unwrap_or_default()
            };
            let title = self
                .bridge
                .cache
                .lock()
                .ok()
                .and_then(|guard| {
                    guard.chats().ok().and_then(|chats| {
                        chats
                            .into_iter()
                            .find(|chat| chat.guid == guid)
                            .map(|chat| chat.name)
                    })
                })
                .unwrap_or_else(|| guid.clone());
            (messages, guid, title)
        } else {
            (
                Vec::new(),
                String::new(),
                self.state
                    .draft_to
                    .clone()
                    .unwrap_or_else(|| "Draft".into()),
            )
        };
        let tx = self.inbox_tx.clone();
        self.rt.spawn(async move {
            let result =
                tm_shell::ai::critique_draft(&ai_cfg, &messages, &chat_guid, &title, &draft).await;
            let _ = tx.send(Inbox::Ai(AiResultMsg {
                kind: AiKind::DraftCritique { generation, result },
            }));
        });
    }
}

impl GuiApp {
    fn spawn_agent_pending_fetch(&self) {
        let client = self.bridge.client.clone();
        let tx = self.inbox_tx.clone();
        self.rt.spawn(async move {
            let result = client.agent_pending().await.map_err(|e| e.to_string());
            let _ = tx.send(Inbox::AgentPending(result));
        });
    }

    fn spawn_put_mark(&mut self, handle: String, status: tm_proto::MarkStatus) {
        let client = self.bridge.client.clone();
        let cache = std::sync::Arc::clone(&self.bridge.cache);
        let tx = self.inbox_tx.clone();
        // Immediate feedback — put_mark can sit on a slow Tailscale hop.
        self.toast(match status {
            tm_proto::MarkStatus::Spam => "Marking as spam…",
            tm_proto::MarkStatus::Blocked => "Marking as blocked…",
            tm_proto::MarkStatus::Clear => "Clearing mark…",
        });
        self.rt.spawn(async move {
            let result = match client.put_mark(&handle, status).await {
                Ok(mark) => {
                    if let Ok(mut cache) = cache.lock() {
                        let _ = cache.apply_mark(&mark);
                    }
                    Ok(())
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(Inbox::MarkDone {
                handle,
                status,
                result,
            });
        });
    }
}

/// Apply an AI inbox message. Returns true when Brief/Feel succeeded (for auto min-interval).
fn apply_ai_result(state: &mut AppState, msg: AiResultMsg, chats: &[Chat]) -> bool {
    match msg.kind {
        AiKind::Analysis {
            generation,
            chat_guid,
            fingerprint,
            result,
        } => {
            if generation != state.ai.generation {
                return false;
            }
            // Clear spinner even if the user switched chats — otherwise a
            // timed-out/stale request leaves "Analyzing…" forever.
            state.ai.loading = false;
            state.ai.loading_started = None;
            if state.open_chat_guid.as_deref() != Some(chat_guid.as_str()) {
                return false;
            }
            match result {
                Ok(analysis) => {
                    let analysis = tm_shell::ai::normalize_analysis(analysis);
                    let summary = tm_shell::ai::format_brief_with_timing(&analysis);
                    state.ai.error = None;
                    state.ai.summary = summary.clone();
                    state.ai.suggested_replies = analysis.suggested_replies.clone();
                    state.ai.pin_summary_to_end();
                    state.ai.last_fingerprint = Some(fingerprint.clone());
                    let _ = tm_shell::ai::save_analysis(
                        &chat_guid,
                        &tm_shell::ai::CachedAnalysis {
                            fingerprint,
                            summary,
                            suggested_replies: analysis.suggested_replies.clone(),
                            updated_ms: now_ms(),
                        },
                    );
                    let _ =
                        tm_shell::ai::merge_and_save_facts(&chat_guid, &analysis.facts, now_ms());
                    let _ = tm_shell::ai::merge_ai_user_facts(&analysis.user_facts, now_ms());
                    if let Some(chat) = chats.iter().find(|c| c.guid == chat_guid) {
                        tm_shell::state::maybe_queue_ready_reply(
                            state,
                            chat,
                            &analysis.suggested_replies,
                            now_ms(),
                        );
                    }
                    true
                }
                Err(err) => {
                    state.ai.error = Some(err);
                    false
                }
            }
        }
        AiKind::Feel {
            generation,
            chat_guid,
            fingerprint,
            result,
        } => {
            if generation != state.ai.generation {
                return false;
            }
            state.ai.loading = false;
            state.ai.loading_started = None;
            if state.open_chat_guid.as_deref() != Some(chat_guid.as_str()) {
                return false;
            }
            match result {
                Ok(feel) => {
                    let feel = tm_shell::ai::normalize_feel(feel);
                    let formatted = tm_shell::ai::format_feel(&feel);
                    state.ai.error = None;
                    state.ai.feel_summary = formatted.clone();
                    state.ai.feel_replies = feel.suggested_replies.clone();
                    state.ai.pin_summary_to_end();
                    state.ai.feel_fingerprint = Some(fingerprint.clone());
                    let _ = tm_shell::ai::save_feel(
                        &chat_guid,
                        &tm_shell::ai::CachedFeel {
                            fingerprint,
                            summary: formatted,
                            suggested_replies: feel.suggested_replies.clone(),
                            updated_ms: now_ms(),
                        },
                    );
                    let _ = tm_shell::ai::merge_ai_user_facts(&feel.user_facts, now_ms());
                    true
                }
                Err(err) => {
                    state.ai.error = Some(err);
                    false
                }
            }
        }
        AiKind::DraftCritique { generation, result } => {
            if generation != state.ai.draft_review.generation {
                return false;
            }
            state.ai.draft_review.loading = false;
            match result {
                Ok(critique) => {
                    state.ai.draft_review.error = None;
                    state.ai.draft_review.score = Some(critique.score);
                    state.ai.draft_review.fit = critique.fit;
                    state.ai.draft_review.summary = critique.summary;
                    state.ai.draft_review.issues = critique.issues;
                    state.ai.draft_review.rewrite =
                        critique.rewrite.filter(|text| !text.trim().is_empty());
                }
                Err(err) => state.ai.draft_review.error = Some(err),
            }
            if !matches!(state.overlay, Some(OverlayState::DraftReview)) {
                state.overlay = Some(OverlayState::DraftReview);
            }
            false
        }
        AiKind::Coach {
            generation,
            chat_guid,
            result,
        } => {
            if generation != state.ai.coach.generation {
                return false;
            }
            if state.ai.coach.chat_guid.as_deref() != Some(chat_guid.as_str()) {
                return false;
            }
            state.ai.coach.loading = false;
            match result {
                Ok(turns) => {
                    state.ai.coach.error = None;
                    state.ai.coach.turns = turns;
                    state.ai.coach.draft.clear();
                    if !matches!(state.overlay, Some(OverlayState::AiCoach)) {
                        state.overlay = Some(OverlayState::AiCoach);
                    }
                }
                Err(err) => {
                    // Drop the optimistic user turn on failure so Send can retry.
                    if state
                        .ai
                        .coach
                        .turns
                        .last()
                        .is_some_and(|t| t.role == "user")
                    {
                        state.ai.coach.turns.pop();
                    }
                    state.ai.coach.error = Some(err);
                }
            }
            false
        }
    }
}

async fn download_decode(
    client: Client,
    id: &str,
    mime: Option<String>,
    message_guid: Option<String>,
) -> Result<DynamicImage, String> {
    match client
        .download_attachment(id, message_guid.as_deref())
        .await
    {
        Ok(path) => {
            match tokio::task::spawn_blocking(move || decode_image_path(&path, mime.as_deref()))
                .await
            {
                Ok(inner) => inner,
                Err(err) => Err(format!("image decode task: {err}")),
            }
        }
        Err(err) => Err(err.to_string()),
    }
}

fn color_image(img: &DynamicImage, max_edge: u32) -> egui::ColorImage {
    let prepared = if img.width().max(img.height()) > max_edge {
        img.thumbnail(max_edge, max_edge)
    } else {
        img.clone()
    };
    let rgba = prepared.to_rgba8();
    egui::ColorImage::from_rgba_unmultiplied(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.as_raw(),
    )
}

fn attach_err_text(err: &tm_client::ClientError) -> String {
    match err {
        tm_client::ClientError::Network(msg) => msg.clone(),
        tm_client::ClientError::Api(api) => api.error.message.clone(),
        other => other.user_message(),
    }
}

fn filtered_guids(state: &AppState, data: &DataSnapshot) -> Vec<String> {
    let mut rows: Vec<ChatRow> = data
        .chats
        .iter()
        .filter(|chat| {
            tm_shell::state::noise::chat_passes_filters(
                chat,
                &state.chat_filter,
                state.noise_filter,
                &state.noise_guids,
            ) && !tm_shell::state::marks::is_marked(chat, &data.marks)
        })
        .map(|chat| ChatRow {
            guid: chat.guid.clone(),
            title: chat.name.clone(),
            preview: String::new(),
            preview_from_me: false,
            last_activity_ms: chat.last_activity_ms,
            unread: 0,
            is_group: false,
            favorited: state.is_favorite(&chat.guid),
            noise_marked: state.is_noise_marked(&chat.guid),
            needs_you: None,
        })
        .collect();
    sort_chats_favorites_first(&mut rows);
    rows.into_iter().map(|row| row.guid).collect()
}

fn sync_list_selection(state: &mut AppState, guids: &[String]) {
    if guids.is_empty() {
        state.selected_chat_guid = None;
        return;
    }
    if let Some(guid) = state.selected_chat_guid.clone() {
        if let Some(idx) = guids.iter().position(|g| g == &guid) {
            state.list_cursor = idx;
        }
    }
    if state.list_cursor >= guids.len() {
        state.list_cursor = guids.len() - 1;
    }
    state.selected_chat_guid = Some(guids[state.list_cursor].clone());
}

fn nudge_list(state: &mut AppState, guids: &[String], delta: i32) {
    if guids.is_empty() {
        return;
    }
    if delta > 0 {
        state.list_cursor = (state.list_cursor + delta as usize).min(guids.len() - 1);
    } else {
        state.list_cursor = state.list_cursor.saturating_sub((-delta) as usize);
    }
    state.selected_chat_guid = Some(guids[state.list_cursor].clone());
    state.focus = Focus::ChatList;
}

fn ai_flags(config: &tm_client::Config) -> (Option<String>, bool) {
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

fn panel_frame(fill: egui::Color32) -> egui::Frame {
    egui::Frame::new()
        .fill(fill)
        .inner_margin(egui::Margin::symmetric(12, 10))
}

fn other_key_pressed(input: &egui::InputState) -> bool {
    input.events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key,
                pressed: true,
                ..
            } if *key != egui::Key::Q
        )
    })
}
