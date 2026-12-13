//! Engine-agnostic persistent and session state.

mod actions;
mod agent_pending;
mod app_state;
pub mod composer_edit;
pub mod marks;
pub mod needs_you;
pub mod noise;
pub mod overlay;
mod ready_reply;
mod snapshot;
mod view_model;

pub use actions::Action;
pub use agent_pending::{replace_agent_pending, AgentPendingEntry};
pub use app_state::{AlbumState, AppState, MessageSearchState, OverlayState, ReadyReply};
pub use needs_you::{filter_needs_you, index_needs_you, NeedsYouIndex, NeedsYouItem, NeedsYouKind};
pub use ready_reply::maybe_queue_ready_reply;
pub use snapshot::DataSnapshot;
pub use view_model::{
    build_view_model, build_view_model_with_ai, selected_image_for_graphics,
    sort_chats_favorites_first,
};
