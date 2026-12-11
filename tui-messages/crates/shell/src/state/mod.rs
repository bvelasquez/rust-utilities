//! Engine-agnostic persistent and session state.

mod actions;
mod app_state;
pub mod composer_edit;
pub mod noise;
pub mod overlay;
mod snapshot;
mod view_model;

pub use actions::Action;
pub use app_state::{AlbumState, AppState, MessageSearchState, OverlayState};
pub use snapshot::DataSnapshot;
pub use view_model::{
    build_view_model, build_view_model_with_ai, selected_image_for_graphics,
    sort_chats_favorites_first,
};