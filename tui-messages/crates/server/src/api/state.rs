//! Shared API state.

use std::path::PathBuf;
use std::sync::Arc;

use crate::auth::AuthStore;
use crate::config::{default_attachments_root, default_chat_db_path};
use crate::ingest::SharedHealth;
use crate::sender::SendHandle;
use crate::store::Store;

#[derive(Clone)]
pub struct ApiState {
    pub store: Arc<dyn Store>,
    pub auth: AuthStore,
    pub send: SendHandle,
    pub health: Option<SharedHealth>,
    /// Latest Messages automation probe. Absent in tests that skip the writer.
    pub automation: Option<crate::checks::SharedAutomation>,
    pub version: &'static str,
    /// Messages `chat.db` (for attachment GUID → path lookups).
    pub chat_db_path: PathBuf,
    /// Allowed root for attachment file paths (path jail).
    pub attachments_root: PathBuf,
}

impl ApiState {
    /// Fill path fields from env/defaults (for tests that only care about store/auth).
    pub fn with_default_paths(mut self) -> Self {
        self.chat_db_path = default_chat_db_path();
        self.attachments_root = default_attachments_root();
        self
    }
}
