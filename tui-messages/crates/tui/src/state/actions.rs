use tm_client::SendTarget;

#[derive(Debug, Clone)]
pub enum Action {
    Quit,
    ZoomIn,
    ZoomOut,
    Refresh,
    OpenChat(String),
    SendMessage { target: SendTarget, text: String },
    LoadOlder(String),
    RetrySend(String),
    MarkViewed(String),
    ShowToast(String),
    /// Persist `AppState.noise_filter` into config.toml.
    PersistNoiseFilter,
    /// Download + open the newest attachment in the open thread.
    OpenAttachment,
    /// Attach a local file path and send it (Phase 3).
    AttachFile(String),
    /// Copy the selected (or newest) message; prefers a 2FA/OTP code when present.
    CopySelectedMessage,
    /// Copy the selected message's full text (no OTP extraction).
    CopySelectedMessageFull,
    /// Move thread message selection (`delta` +1 = older, -1 = newer).
    NudgeThreadSelection { delta: i32 },
    /// Paste system clipboard into the composer (focuses composer if needed).
    PasteClipboard,
}
