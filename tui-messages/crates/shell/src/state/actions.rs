use tm_client::SendTarget;

use super::message_reminders::ReminderPreset;

#[derive(Debug, Clone)]
pub enum Action {
    Quit,
    ZoomIn,
    ZoomOut,
    Refresh,
    OpenChat(String),
    SendMessage {
        target: SendTarget,
        text: String,
        /// Server-side send-later (`send_at_ms` on POST /v1/messages).
        send_at_ms: Option<i64>,
    },
    LoadOlder(String),
    RetrySend(String),
    MarkViewed(String),
    ShowToast(String),
    /// Persist `AppState.noise_filter` into config.toml.
    PersistNoiseFilter,
    /// Persist `AppState.favorite_guids` into config.toml.
    PersistFavorites,
    /// Persist `AppState.noise_guids` into config.toml.
    PersistNoiseGuids,
    /// Persist AI strip visibility into config.toml `[ai].strip_visible`.
    PersistAiStripVisible,
    /// Download + open the newest attachment in the open thread.
    OpenAttachment,
    /// Download the selected (or newest) attachment into ~/Downloads.
    SaveAttachment,
    /// Download an attachment and open it with the OS default app.
    OpenAttachmentFile {
        attachment_id: String,
        message_guid: Option<String>,
    },
    /// Download an attachment and reveal it in the file manager.
    RevealAttachmentFile {
        attachment_id: String,
        message_guid: Option<String>,
    },
    /// Download an attachment and save a durable copy (GUI: Save As; TUI: ~/Downloads).
    SaveAttachmentFile {
        attachment_id: String,
        message_guid: Option<String>,
        suggested_name: Option<String>,
    },
    /// Attach a local file path and send it (Phase 3).
    AttachFile(String),
    /// Copy the selected (or newest) message; prefers a 2FA/OTP code when present.
    CopySelectedMessage,
    /// Copy the selected message's full text (no OTP extraction).
    CopySelectedMessageFull,
    /// Move thread message selection (`delta` +1 = older, -1 = newer).
    NudgeThreadSelection {
        delta: i32,
    },
    /// Paste system clipboard into the composer (focuses composer if needed).
    PasteClipboard,
    /// Replace composer text with a suggested reply (and focus composer).
    FillComposer(String),
    /// Request AI analysis for the open chat (debounced externally).
    RequestAiAnalysis,
    /// Request feel/direction reading for the open chat (debounced externally).
    RequestAiFeel,
    /// Open the AI Coach overlay for the current Brief/Feel reading.
    OpenAiCoach,
    /// Send the coach draft as a follow-up turn.
    SendAiCoach,
    /// Clear the coach transcript for the open chat.
    ClearAiCoach,
    /// Save the selected (or last) coach assistant reply as a private context note.
    SaveCoachAsContext,
    /// Critique the current composer draft against the open thread.
    RequestDraftCritique,
    /// Apply the AI rewrite into the composer (from DraftReview overlay).
    ApplyDraftRewrite,
    /// Copy the selected fact from the Facts overlay.
    CopySelectedFact,
    /// Copy the selected Me-dossier fact.
    CopySelectedDossierFact,
    /// Persist a manually entered Me-dossier fact (draft lives on overlay).
    AddDossierFact,
    /// Delete the selected Me-dossier fact.
    DeleteDossierFact,
    /// Copy the selected private chat context note.
    CopySelectedContextNote,
    /// Persist a private chat context note (draft lives on overlay).
    AddContextNote,
    /// Delete the selected private chat context note.
    DeleteContextNote,
    /// Open a message-search hit (chat + select message guid).
    OpenSearchHit {
        chat_guid: String,
        message_guid: String,
    },
    /// Load / reload the shared-image album from the local sync cache.
    OpenAlbum,
    /// Jump from the album to a chat + message (and optionally download/open).
    OpenAlbumHit {
        chat_guid: String,
        message_guid: String,
        attachment_id: String,
    },
    /// Snooze a Needs You chat until new activity (persisted).
    SnoozeNeedsYou(String),
    /// Ignore a chat on the Needs You radar until cleared (persisted).
    IgnoreNeedsYou(String),
    /// Clear a Needs You dismissal.
    ClearNeedsYouDismiss(String),
    /// Toggle a Needs You kind chip.
    ToggleNeedsYouKind(tm_client::NeedsYouKindKey),
    /// Cycle Needs You age preset (`forward` = next).
    CycleNeedsYouAge {
        forward: bool,
    },
    /// Persist `AppState.needs_you` into config.toml.
    PersistNeedsYou,
    /// Approve a pending agent send by client_id.
    ApproveAgentPending(String),
    /// Reject a pending agent send by client_id.
    RejectAgentPending(String),
    /// Send the current Ready Reply draft (or fill composer).
    SendReadyReply,
    /// Discard the current Ready Reply.
    DiscardReadyReply,
    /// Mine tone samples from recent outbound texts in the local sync cache.
    BackfillTone {
        limit: usize,
    },
    /// Set or clear a contact mark. `handle` is already normalized.
    SetMark {
        handle: String,
        status: tm_proto::MarkStatus,
    },
    /// Mark the open direct chat.
    SetOpenChatMark(tm_proto::MarkStatus),
    /// Save or unsave the selected thread message.
    ToggleSaveSelectedMessage,
    /// Pin/unpin the selected message (must be saved).
    TogglePinSelectedMessage,
    /// Open the global saved-messages overlay.
    OpenSavedMessages,
    /// Jump to a saved message in its chat.
    OpenSavedHit {
        chat_guid: String,
        message_guid: String,
    },
    /// Add a todo from the selected message (or chat-only if none selected).
    AddTodoFromSelected,
    /// Toggle done on a todo by id.
    ToggleTodo(String),
    /// Open the todos overlay.
    OpenTodos,
    /// Jump to a todo's message when linked.
    OpenTodoHit {
        chat_guid: String,
        #[allow(clippy::option_option)]
        message_guid: Option<String>,
    },
    /// Schedule a reminder on the selected message.
    SetReminderOnSelected {
        preset: ReminderPreset,
    },
    /// Dismiss a reminder by id.
    DismissReminder(String),
    /// Open the reminders overlay.
    OpenReminders,
    /// Write `message_saves.json`.
    PersistMessageSaves,
    /// Write `message_todos.json`.
    PersistMessageTodos,
    /// Write `message_reminders.json`.
    PersistMessageReminders,
    /// Quote-reply to a thread message (composer soft-quote banner).
    SetReplyTarget {
        message_guid: String,
    },
    /// Dismiss the in-progress quote reply.
    ClearReplyTarget,
}
