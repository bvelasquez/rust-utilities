//! Read-only access to Apple Messages `chat.db`.

pub mod decode;
pub mod map;
pub mod reader;

pub use decode::{decode_attributed_body, is_placeholder_only};
pub use map::{
    compute_chat_from_messages, group_messages_by_chat, map_message, should_emit, ChatBuilder,
};
pub use reader::{
    apple_ns_to_unix_ms, ChatDb, GlobalFingerprint, MessageFingerprint, RawMessageRow,
};
