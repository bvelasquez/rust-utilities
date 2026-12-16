//! Read-only access to Apple Messages `chat.db`.

pub mod decode;
pub mod map;
pub mod reader;
pub mod schema;
pub mod tapback;

pub use decode::{decode_attributed_body, is_placeholder_only};
pub use map::{
    compute_chat_from_messages, group_messages_by_chat, map_attachments, map_message, should_emit,
    ChatBuilder,
};
pub use reader::{
    apple_ns_to_unix_ms, ChatDb, GlobalFingerprint, MessageFingerprint, RawMessageRow,
};
pub use schema::{ChatSchema, SchemaProfile};
pub use tapback::{apply_tapback_row, is_tapback, parse_target_guid, tapback_target};
