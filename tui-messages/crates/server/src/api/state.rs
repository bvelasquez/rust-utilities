//! Shared API state.

use std::sync::Arc;

use crate::auth::AuthStore;
use crate::ingest::SharedHealth;
use crate::sender::SendHandle;
use crate::store::Store;

#[derive(Clone)]
pub struct ApiState {
    pub store: Arc<dyn Store>,
    pub auth: AuthStore,
    pub send: SendHandle,
    pub health: Option<SharedHealth>,
    pub version: &'static str,
}
