use tm_client::SendTarget;

#[derive(Debug, Clone)]
pub enum Action {
    Quit,
    OpenChat(String),
    SendMessage { target: SendTarget, text: String },
    LoadOlder(String),
    RetrySend(String),
    MarkViewed(String),
    ShowToast(String),
}
