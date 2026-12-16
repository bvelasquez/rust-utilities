use std::collections::HashMap;

use tm_client::{ImageAttachmentHit, NeedsYouConfig, NoiseFilterMode, SyncStatus};
use tm_proto::SearchHit;

use crate::ai::AiSession;
use crate::media::ImageCache;
use crate::viewmodel::Focus;

use super::reply::ReplyComposerTarget;

use super::message_reminders::Reminder;
use super::message_saves::SaveRecord;
use super::message_todos::MessageTodo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayState {
    QuickSwitcher {
        query: String,
        selected: usize,
    },
    NewMessage {
        to_input: String,
        selected: usize,
    },
    Help,
    Facts {
        selected: usize,
        /// Filter query (matches text + category).
        filter: String,
    },
    /// Global "Me" dossier — AI + manually curated user facts.
    Dossier {
        selected: usize,
        /// Draft line for adding a fact.
        draft: String,
        /// Optional category for the draft.
        category: String,
        /// Filter query (matches text + category).
        filter: String,
    },
    /// Per-chat private context notes for AI Brief / Feel (GUI primary).
    ContextNotes {
        selected: usize,
        /// Draft note body.
        draft: String,
        /// Optional "when / about" anchor for the draft.
        when: String,
        /// Filter query.
        filter: String,
    },
    /// Pre-send draft critique (Ctrl-G); content lives on `AppState.ai.draft_review`.
    DraftReview,
    /// Multi-turn AI Coach about Brief / Feel (GUI primary).
    AiCoach,
    /// Server-backed message search (Ctrl-F); hits live on `AppState.message_search`.
    MessageSearch,
    /// Shared-image album / library (Shift+P).
    Album,
    /// Cross-inbox open-loop radar (Needs You).
    NeedsYou {
        filter: String,
        selected: usize,
        /// When true, ignored chats appear so they can be cleared.
        show_ignored: bool,
    },
    /// Agent sends waiting for human Approve (Shift+A).
    AgentPending {
        selected: usize,
    },
    /// Tone profile editor (GUI primary).
    Tone,
    /// Spam and blocked contacts.
    Spam {
        selected: usize,
    },
    /// Saved / pinned messages (global).
    SavedMessages {
        filter: String,
        selected: usize,
    },
    /// Message-linked todos.
    Todos {
        filter: String,
        selected: usize,
    },
    /// Scheduled reminders.
    Reminders {
        filter: String,
        selected: usize,
    },
}

#[derive(Debug, Clone, Default)]
pub struct MessageSearchState {
    pub query: String,
    pub selected: usize,
    pub results: Vec<SearchHit>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped on each request so stale responses are ignored.
    pub generation: u64,
}

/// Per-chat (default) or all-chats image library built from the local sync cache.
#[derive(Debug, Clone)]
pub struct AlbumState {
    pub entries: Vec<ImageAttachmentHit>,
    pub filter: String,
    pub selected: usize,
    /// When set, show a large preview of this filtered index.
    pub lightbox: Option<usize>,
    /// If true, only images from the open chat (default). Toggle to browse all.
    pub chat_only: bool,
    /// Chat guid captured when chat_only was enabled (so toggling All still works).
    pub chat_guid: Option<String>,
}

impl Default for AlbumState {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            filter: String::new(),
            selected: 0,
            lightbox: None,
            chat_only: true,
            chat_guid: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub focus: Focus,
    pub selected_chat_guid: Option<String>,
    pub list_cursor: usize,
    pub chat_filter: String,
    pub filter_active: bool,
    /// Hide / only-show short-code OTP & bank chats in the list.
    pub noise_filter: NoiseFilterMode,
    /// Client-local favorite chat GUIDs (mirrors config; mutated then persisted).
    pub favorite_guids: Vec<String>,
    /// Manual noise marks (client-local GUID list).
    pub noise_guids: Vec<String>,
    pub open_chat_guid: Option<String>,
    pub scroll_from_bottom: usize,
    /// Selected bubble in the open thread: 0 = newest message, 1 = one older, …
    pub thread_sel_from_bottom: usize,
    pub composer_text: String,
    pub composer_cursor: usize,
    /// Where the current composer text came from. Only `Typed` is mined into the tone profile.
    pub composer_source: crate::ai::ToneSampleSource,
    pub overlay: Option<OverlayState>,
    pub toast: Option<(String, i64)>,
    pub sync_status: SyncStatus,
    pub loading_older: bool,
    pub quit_armed: bool,
    pub draft_to: Option<String>,
    /// For double-click → copy on a thread bubble.
    pub last_click_ms: i64,
    pub last_click_item: Option<usize>,
    pub ai: AiSession,
    /// Set by actions; main loop drains into a debounced AI analysis spawn.
    pub ai_request_pending: bool,
    /// Decoded attachment images + braille/pixel previews.
    pub images: ImageCache,
    /// Client-local "I've seen this chat through activity X". Server `mark_read`
    /// is not implemented; unread badges clear here until newer activity arrives.
    pub viewed_activity_ms: HashMap<String, i64>,
    /// Ctrl-F message search overlay state.
    pub message_search: MessageSearchState,
    /// Shift+P shared-image album.
    pub album: AlbumState,
    /// After opening a search hit, keep loading older until this guid is selected.
    pub pending_select_message_guid: Option<String>,
    /// Needs You triage prefs + dismissals (mirrors config; persisted on change).
    pub needs_you: NeedsYouConfig,
    /// Ready-reply drafts waiting for one-key send (chat_guid → draft).
    pub ready_replies: Vec<ReadyReply>,
    /// Index into `ready_replies` when cycling (`[` / `]`).
    pub ready_reply_cursor: usize,
    /// Outbox items in `agent_pending` (refreshed from server).
    pub agent_pending: Vec<super::agent_pending::AgentPendingEntry>,
    /// Saved messages (client-local JSON).
    pub message_saves: Vec<SaveRecord>,
    /// Todos (client-local JSON).
    pub message_todos: Vec<MessageTodo>,
    /// Reminders (client-local JSON).
    pub message_reminders: Vec<Reminder>,
    /// Soft-quote reply target while composing (not sent as `reply_to_guid`).
    pub reply_target: Option<ReplyComposerTarget>,
}

/// One staged AI draft for Ready Replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyReply {
    pub chat_guid: String,
    pub chat_title: String,
    pub draft: String,
    pub created_ms: i64,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            focus: Focus::ChatList,
            selected_chat_guid: None,
            list_cursor: 0,
            chat_filter: String::new(),
            filter_active: false,
            noise_filter: NoiseFilterMode::default(),
            favorite_guids: Vec::new(),
            noise_guids: Vec::new(),
            open_chat_guid: None,
            scroll_from_bottom: 0,
            thread_sel_from_bottom: 0,
            composer_text: String::new(),
            composer_cursor: 0,
            composer_source: crate::ai::ToneSampleSource::Typed,
            overlay: None,
            toast: None,
            sync_status: SyncStatus::Connecting,
            loading_older: false,
            quit_armed: false,
            draft_to: None,
            last_click_ms: 0,
            last_click_item: None,
            ai: AiSession::default(),
            ai_request_pending: false,
            images: ImageCache::default(),
            viewed_activity_ms: HashMap::new(),
            message_search: MessageSearchState::default(),
            album: AlbumState::default(),
            pending_select_message_guid: None,
            needs_you: NeedsYouConfig::default(),
            ready_replies: Vec::new(),
            ready_reply_cursor: 0,
            agent_pending: Vec::new(),
            message_saves: Vec::new(),
            message_todos: Vec::new(),
            message_reminders: Vec::new(),
            reply_target: None,
        }
    }
}

impl AlbumState {
    pub fn filtered_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                if q.is_empty() {
                    return true;
                }
                e.chat_title.to_ascii_lowercase().contains(&q)
                    || e.name
                        .as_deref()
                        .map(|n| n.to_ascii_lowercase().contains(&q))
                        .unwrap_or(false)
                    || e.attachment_id.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }
}

impl AppState {
    pub fn clear_toast_if_expired(&mut self, now_ms: i64) {
        if let Some((_, exp)) = self.toast {
            if now_ms >= exp {
                self.toast = None;
            }
        }
    }

    /// Tag the composer so the next successful send is mined only when `source` is typed.
    pub fn tag_composer(&mut self, source: crate::ai::ToneSampleSource) {
        self.composer_source = source;
    }

    /// A cleared composer starts a fresh typed sample.
    pub fn note_composer_if_blank(&mut self) {
        if self.composer_text.trim().is_empty() {
            self.composer_source = crate::ai::ToneSampleSource::Typed;
        }
    }

    pub fn is_favorite(&self, guid: &str) -> bool {
        self.favorite_guids.iter().any(|g| g == guid)
    }

    pub fn toggle_favorite(&mut self, guid: &str) -> bool {
        if let Some(pos) = self.favorite_guids.iter().position(|g| g == guid) {
            self.favorite_guids.remove(pos);
            false
        } else {
            self.favorite_guids.push(guid.to_string());
            true
        }
    }

    pub fn snooze_needs_you(&mut self, guid: &str, activity_ms: i64) {
        self.needs_you
            .upsert_dismissal(tm_client::NeedsYouDismissal {
                guid: guid.to_string(),
                mode: tm_client::NeedsYouDismissMode::Snooze,
                activity_ms,
            });
    }

    pub fn ignore_needs_you(&mut self, guid: &str, activity_ms: i64) {
        self.needs_you
            .upsert_dismissal(tm_client::NeedsYouDismissal {
                guid: guid.to_string(),
                mode: tm_client::NeedsYouDismissMode::Ignore,
                activity_ms,
            });
    }

    pub fn is_noise_marked(&self, guid: &str) -> bool {
        self.noise_guids.iter().any(|g| g == guid)
    }

    /// Returns true if the chat is now marked as noise.
    pub fn toggle_noise(&mut self, guid: &str) -> bool {
        if let Some(pos) = self.noise_guids.iter().position(|g| g == guid) {
            self.noise_guids.remove(pos);
            false
        } else {
            self.noise_guids.push(guid.to_string());
            true
        }
    }

    /// Record that the user has viewed this chat through `last_activity_ms`.
    pub fn mark_chat_viewed(&mut self, guid: &str, last_activity_ms: i64) {
        let entry = self
            .viewed_activity_ms
            .entry(guid.to_string())
            .or_insert(last_activity_ms);
        if last_activity_ms > *entry {
            *entry = last_activity_ms;
        }
    }

    /// Unread to show in the list: 0 while open or after viewing through current activity.
    pub fn effective_unread(&self, guid: &str, last_activity_ms: i64, unread_count: u32) -> u32 {
        if self.open_chat_guid.as_deref() == Some(guid) {
            return 0;
        }
        if self
            .viewed_activity_ms
            .get(guid)
            .is_some_and(|&seen| seen >= last_activity_ms)
        {
            return 0;
        }
        unread_count
    }
}
