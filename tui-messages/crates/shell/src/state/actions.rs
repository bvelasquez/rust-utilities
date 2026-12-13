use tm_client::SendTarget;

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
    /// Mark a Needs You row as handled/snoozed for this session.
    MarkNeedsYouHandled(String),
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
}
