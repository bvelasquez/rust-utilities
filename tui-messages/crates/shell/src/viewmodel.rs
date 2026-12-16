//! View models: the contract between `state`/`app` (which build them from the
//! client cache and user input) and `ui` (which only renders them).
//!
//! Rules:
//! * `ui` never touches `tm_client` or the network; it takes `&ViewModel`.
//! * `state` never uses ratatui types; it only produces `ViewModel`s.
//! * Everything here is plain data (`Clone + Debug + PartialEq`) so it can be
//!   snapshot-tested with ratatui's `TestBackend`.
//! * Relative times (`3m`, `Yesterday`) are computed by `ui` from `now_ms` so
//!   rendering stays deterministic in tests.

/// Everything the UI needs for one frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewModel {
    pub connection: ConnectionStatus,
    /// Chat list rows, already filtered and sorted (newest first).
    pub chats: Vec<ChatRow>,
    /// Index into `chats` of the highlighted row.
    pub selected_chat: Option<usize>,
    /// The open conversation, if any.
    pub thread: Option<ThreadView>,
    pub composer: ComposerView,
    pub focus: Focus,
    pub overlay: Option<Overlay>,
    /// Current time (Unix ms) used for relative labels.
    pub now_ms: i64,
    /// One-line transient message ("Message failed to send", "Copied").
    pub toast: Option<String>,
    /// Terminal can show unicode box/emoji glyphs; false = ASCII fallbacks.
    pub unicode: bool,
    /// When set, status bar shows the active noise filter (e.g. `Noise:hide`).
    pub noise_filter_label: Option<String>,
    /// How many leading `chats` rows are favorites (for section headers).
    pub favorite_count: usize,
    /// Sticky AI strip above the composer (None / collapsed → not drawn).
    pub ai_strip: Option<AiStripView>,
    /// True when AI is configured enough to show `a AI` in the status bar.
    pub ai_configured: bool,
    /// Operate strip: Ready Replies badge + agent pending approve hint (one row).
    pub operate_banner: Option<OperateBannerView>,
    /// How many contacts are marked spam or blocked.
    pub spam_count: usize,
}

/// One-line Operate mode summary above the status bar.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OperateBannerView {
    pub ready_count: usize,
    pub ready_index: usize,
    pub ready_chat_title: String,
    pub agent_pending_count: usize,
    /// First pending send preview (inline Approve/Reject targets this).
    pub agent_preview: Option<AgentPendingBannerView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPendingBannerView {
    pub client_id: String,
    pub chat_label: String,
    pub preview: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum ConnectionStatus {
    /// Showing cached data, first sync not finished yet.
    #[default]
    Connecting,
    Online {
        /// Unix ms of the last successful sync round-trip.
        last_sync_ms: i64,
    },
    Reconnecting {
        attempt: u32,
        retry_in_secs: u32,
        error: Option<String>,
    },
    /// Cannot reach / not authorized; user action needed (run `tm doctor`).
    Offline { error: String },
    /// Cache is usable, but live ingest on the Mac is down.
    Degraded { error: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    ChatList,
    Thread,
    Composer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub guid: String,
    pub title: String,
    /// Single-line preview text (already placeholder-substituted).
    pub preview: String,
    /// Last message was sent by the local user (UI may prefix "You: ").
    pub preview_from_me: bool,
    pub last_activity_ms: i64,
    pub unread: u32,
    pub is_group: bool,
    pub favorited: bool,
    /// Manually marked as noise (distinct from heuristic OTP noise).
    pub noise_marked: bool,
    /// Needs You list glyph status (`!` waiting, `…` promised, `~` cold).
    pub needs_you: Option<NeedsYouListStatus>,
}

/// Compact Needs You status for chat-list glyphs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouListStatus {
    pub kind_label: String,
    pub glyph: String,
    pub age_label: String,
}

/// Sticky AI commentary strip above the composer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AiStripView {
    pub loading: bool,
    /// "Brief" or "Feel" — which reading is active.
    pub mode_label: String,
    pub summary: String,
    pub suggested_replies: Vec<String>,
    pub error: Option<String>,
    /// Shown when AI is enabled but credentials are missing.
    pub setup_hint: Option<String>,
    /// Lines scrolled down into the wrapped summary viewport.
    pub summary_scroll: usize,
    /// Local pacing alert (cadence / ball / continue vs settle) — always fresh.
    pub pace_alert: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FactRow {
    pub text: String,
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FactsView {
    pub chat_title: String,
    pub facts: Vec<FactRow>,
    pub selected: usize,
    pub filter: String,
    /// Total facts before filter (for "showing x of y").
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DossierView {
    pub facts: Vec<FactRow>,
    pub selected: usize,
    pub draft: String,
    pub category: String,
    pub filter: String,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextNotesView {
    pub chat_title: String,
    pub notes: Vec<FactRow>,
    pub selected: usize,
    pub draft: String,
    pub when: String,
    pub filter: String,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DraftReviewView {
    pub loading: bool,
    pub score: Option<u8>,
    pub fit: String,
    pub summary: String,
    pub issues: Vec<String>,
    pub rewrite: Option<String>,
    pub error: Option<String>,
    pub model: String,
}

/// Multi-turn coach about Brief / Feel (GUI primary).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AiCoachView {
    pub mode_label: String,
    pub chat_title: String,
    pub turns: Vec<AiCoachTurnView>,
    pub draft: String,
    pub loading: bool,
    pub error: Option<String>,
    /// True when the seed fingerprint may be stale vs the live thread.
    pub stale_hint: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiCoachTurnView {
    pub is_user: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThreadView {
    pub chat_guid: String,
    pub title: String,
    /// E.g. participant names for groups, or the handle for 1:1.
    pub subtitle: String,
    pub is_group: bool,
    /// Oldest first.
    pub items: Vec<ThreadItem>,
    /// Lines scrolled up from the bottom (0 = pinned to newest).
    pub scroll_from_bottom: usize,
    pub has_older: bool,
    pub loading_older: bool,
    /// Index into `items` of the selected bubble (for yank / highlight).
    pub selected_item_index: Option<usize>,
    /// Pinned saved snippets for this chat (newest first).
    pub pinned_strip: Vec<PinnedStripItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedStripItem {
    pub message_guid: String,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)] // Bubble carries many display fields by design.
pub enum ThreadItem {
    DaySeparator {
        ms: i64,
    },
    Bubble(Bubble),
    /// Centered system line ("Alex left the conversation").
    System {
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    /// Message guid, or `client_id` for a pending outgoing message. Stable
    /// across the pending -> confirmed transition so scroll doesn't jump.
    pub key: String,
    pub is_from_me: bool,
    /// Sender label to show above the bubble (group chats, incoming only).
    pub sender_label: Option<String>,
    pub text: String,
    pub sent_ms: i64,
    pub status: BubbleStatus,
    pub edited: bool,
    pub retracted: bool,
    /// Aggregated tapbacks under the bubble (display-only).
    pub reactions: Vec<ReactionChip>,
    /// Attachment ids for open (`o`); empty when none.
    pub attachment_ids: Vec<String>,
    /// First attachment label for display (`Image: foo.jpg`), if any.
    pub attachment_label: Option<String>,
    /// MIME of the first attachment (used for image detection).
    pub attachment_mime: Option<String>,
    /// Original filename of the first attachment, if any.
    pub attachment_name: Option<String>,
    /// True when the first attachment looks like an image.
    pub attachment_is_image: bool,
    /// Halfblock/braille thumbnail when decoded; none while loading / non-image.
    pub image_thumb: Option<ImageThumbView>,
    /// True while a thumbnail download/decode is in flight.
    pub image_loading: bool,
    /// When true, image rows are layout placeholders — pixel protocol paints over them.
    pub image_pixel_slot: bool,
    /// Parent message guid when the chat DB has a thread reply link.
    pub reply_to_guid: Option<String>,
    /// Resolved quote header for display (parent in the loaded window).
    pub reply_preview: Option<ReplyPreview>,
    /// Client-local saved message (★ in meta).
    pub saved: bool,
    pub pinned_in_chat: bool,
}

/// Quoted parent shown atop a bubble or in the reply composer banner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyPreview {
    pub parent_guid: String,
    pub author_label: String,
    pub snippet: String,
}

/// One Unicode halfblock cell (terminal-agnostic image preview).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageCellView {
    pub ch: char,
    pub fg: [u8; 3],
    pub bg: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageThumbView {
    /// Row-major halfblock cells.
    pub rows: Vec<Vec<ImageCellView>>,
}

/// One reaction kind with a count (e.g. thumbs-up × 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReactionChip {
    pub kind: String,
    pub glyph: String,
    pub count: u32,
}

/// Delivery status shown under/inside an outgoing bubble.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BubbleStatus {
    /// Incoming messages, or nothing to show.
    #[default]
    None,
    /// Queued/sending (outbox not yet `sent`).
    Pending,
    Sent,
    Delivered,
    Read,
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ComposerView {
    pub text: String,
    /// Cursor position as a char index into `text`.
    pub cursor: usize,
    /// Greyed hint when empty ("Message Alex...").
    pub placeholder: String,
    pub enabled: bool,
    /// Soft-quote reply target above the composer (display-only send prep).
    pub reply_banner: Option<ReplyPreview>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    QuickSwitcher(PickerView),
    NewMessage(NewMessageView),
    Help,
    Facts(FactsView),
    Dossier(DossierView),
    ContextNotes(ContextNotesView),
    DraftReview(DraftReviewView),
    AiCoach(AiCoachView),
    NeedsYou(NeedsYouView),
    AgentPending(AgentPendingView),
    Tone(ToneView),
    Spam(SpamView),
    SavedMessages(SavedMessagesView),
    Todos(TodosView),
    Reminders(RemindersView),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SavedMessagesView {
    pub filter: String,
    pub items: Vec<SavedMessageRow>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedMessageRow {
    pub message_guid: String,
    pub chat_guid: String,
    pub chat_title: String,
    pub snippet: String,
    pub pinned_in_chat: bool,
    pub saved_label: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TodosView {
    pub filter: String,
    pub items: Vec<TodoRow>,
    pub selected: usize,
    pub open_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoRow {
    pub id: String,
    pub chat_guid: String,
    pub chat_title: String,
    pub text: String,
    pub done: bool,
    pub message_guid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RemindersView {
    pub filter: String,
    pub items: Vec<ReminderRow>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderRow {
    pub id: String,
    pub chat_guid: String,
    pub chat_title: String,
    pub text: String,
    pub when_label: String,
    pub status: String,
    pub message_guid: Option<String>,
}

/// Spam and blocked contacts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpamView {
    pub rows: Vec<SpamRow>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamRow {
    pub handle: String,
    pub title: String,
    pub status_label: String,
    pub chat_guid: Option<String>,
}

/// Human approval queue for agent-submitted sends.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentPendingView {
    pub items: Vec<AgentPendingRowView>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPendingRowView {
    pub client_id: String,
    pub chat_label: String,
    pub preview: String,
}

/// Cross-inbox Needs You radar.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NeedsYouView {
    pub filter: String,
    pub items: Vec<NeedsYouRow>,
    pub selected: usize,
    pub age_label: String,
    pub chips: Vec<NeedsYouChip>,
    pub hint: Option<String>,
    pub show_ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouChip {
    pub key: String,
    pub label: String,
    pub count: usize,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsYouRow {
    pub kind_label: String,
    pub chat_guid: String,
    pub title: String,
    pub beat: String,
    pub age_label: String,
    /// True when this row is an Ignore dismissal shown via "show ignored".
    pub ignored: bool,
}

/// Tone profile summary for the editor overlay.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToneView {
    pub mining_paused: bool,
    pub sample_count: u32,
    pub summary_lines: Vec<String>,
    pub selected: usize,
}

/// Fuzzy picker (Ctrl-K).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PickerView {
    pub query: String,
    pub results: Vec<PickerItem>,
    pub selected: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PickerItem {
    pub title: String,
    pub subtitle: String,
    /// Existing chat to open, or...
    pub chat_guid: Option<String>,
    /// ...a bare handle for a new conversation.
    pub handle: Option<String>,
}

/// "New message" dialog (`n`): choose a recipient, then compose.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewMessageView {
    /// Text typed into the "To:" field (name, phone or email).
    pub to_input: String,
    pub suggestions: Vec<PickerItem>,
    pub selected: usize,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_view_model_is_empty_and_connecting() {
        let vm = ViewModel::default();
        assert!(vm.chats.is_empty() && vm.thread.is_none() && vm.overlay.is_none());
        assert_eq!(vm.connection, ConnectionStatus::Connecting);
        assert_eq!(vm.focus, Focus::ChatList);
    }
}
