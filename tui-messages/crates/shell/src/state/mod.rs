//! Engine-agnostic persistent and session state.

mod actions;
mod agent_pending;
mod app_state;
pub mod composer_edit;
mod ready_reply;
pub mod needs_you;
pub mod noise;
pub mod overlay;
mod snapshot;
mod view_model;

pub use actions::Action;
pub use agent_pending::{replace_agent_pending, AgentPendingEntry};
pub use app_state::{AlbumState, AppState, MessageSearchState, OverlayState, ReadyReply};
pub use ready_reply::maybe_queue_ready_reply;
pub use needs_you::{NeedsYouItem, NeedsYouKind};
pub use snapshot::DataSnapshot;
pub use view_model::{
    build_view_model, build_view_model_with_ai, selected_image_for_graphics,
    sort_chats_favorites_first,
};
