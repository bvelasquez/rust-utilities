//! Server `agent_pending` outbox items awaiting human approve.

use tm_proto::OutboxItem;

/// Cached pending agent send (lightweight; chat title resolved when building UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPendingEntry {
    pub client_id: String,
    pub chat_guid: Option<String>,
    pub to: Option<String>,
    pub text: String,
}

impl From<OutboxItem> for AgentPendingEntry {
    fn from(item: OutboxItem) -> Self {
        Self {
            client_id: item.client_id,
            chat_guid: item.chat_guid,
            to: item.to,
            text: item.text,
        }
    }
}

pub fn replace_agent_pending(state: &mut super::app_state::AppState, items: Vec<OutboxItem>) {
    state.agent_pending = items.into_iter().map(Into::into).collect();
}
