//! Engine-agnostic persistent and session state.

mod actions;
mod agent_pending;
mod app_state;
pub mod composer_edit;
pub mod marks;
pub mod message_local;
pub mod message_reminders;
pub mod message_saves;
pub mod message_todos;
pub mod needs_you;
pub mod noise;
pub mod overlay;
mod ready_reply;
pub mod reply;
mod snapshot;
mod view_model;

pub use actions::Action;
pub use agent_pending::{replace_agent_pending, AgentPendingEntry};
pub use app_state::{AlbumState, AppState, MessageSearchState, OverlayState, ReadyReply};
pub use message_local::tick_reminder_due;
pub use message_reminders::{
    dismiss_reminder, drain_due, load_reminders, new_reminder_id, preset_label,
    remind_at_for_preset, save_reminders, try_notify_send, Reminder, ReminderPreset,
};
pub use message_saves::{
    is_message_saved, load_saves, pin_status, save_saves, snippet_from_message, toggle_pin,
    toggle_save, SaveRecord,
};
pub use message_todos::{
    load_todos, new_todo_id, remove_todo, save_todos, toggle_todo, MessageTodo,
};
pub use needs_you::{filter_needs_you, index_needs_you, NeedsYouIndex, NeedsYouItem, NeedsYouKind};
pub use ready_reply::maybe_queue_ready_reply;
pub use reply::{
    prepend_soft_quote, reply_composer_target_from_bubble, reply_composer_target_from_message,
    reply_preview_for_message, resolve_reply_composer_target, soft_quote_line, ReplyComposerTarget,
};
pub use snapshot::DataSnapshot;
pub use view_model::{
    build_view_model, build_view_model_with_ai, selected_bubble_key, selected_image_for_graphics,
    sort_chats_favorites_first,
};
