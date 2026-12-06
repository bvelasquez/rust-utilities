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
    /// Copy the newest message text (or attachment label) to the system clipboard.
    CopyNewestMessage,
    /// Paste system clipboard into the composer (focuses composer if needed).
    PasteClipboard,
}
