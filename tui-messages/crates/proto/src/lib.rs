//! `tm-proto`: wire types for the tui-messages HTTP/JSON protocol (v1).
//!
//! This crate is the single source of truth shared by the server (`tmd`) and
//! every first-party client. It has no OS-specific or async dependencies, so a
//! third-party Rust client can depend on it directly. The normative
//! description of the protocol lives in `docs/PROTOCOL.md`; this crate must
//! match it exactly.
//!
//! Conventions:
//! * All timestamps are `i64` Unix epoch **milliseconds** and fields end in `_ms`.
//! * All identifiers are opaque strings (message/chat GUIDs). Clients never see
//!   SQLite `ROWID`s.
//! * Optional fields are omitted when `None`; unknown fields must be ignored.

pub mod api;
pub mod error;
pub mod events;
pub mod link;
pub mod model;
pub mod pair;

pub use api::{
    ChatsPage, Info, MessagesPage, SearchHit, SearchPage, SendRequest, SyncQuery, SyncResponse,
    DEFAULT_SYNC_LIMIT, MAX_ATTACHMENT_BYTES, MAX_SYNC_LIMIT, MAX_TEXT_BYTES, MAX_WAIT_SECS,
};
pub use error::{ApiError, ErrorBody, ErrorCode};
pub use events::{Event, EventData, OutboxItem, OutboxState};
pub use link::{LinkError, TmLink};
pub use model::{
    AttachmentMeta, Chat, ChatKind, DeliveryState, Message, MessageKind, MessagePreview,
    Participant, Reaction,
};
pub use pair::{Device, DevicesResponse, PairRequest, PairResponse};

/// Major protocol version. Bumped only for breaking changes; servers advertise
/// it in `GET /v1/info` and clients refuse to talk to a different major.
pub const PROTOCOL_VERSION: u32 = 1;

/// Default TCP port for `tmd`.
pub const DEFAULT_PORT: u16 = 7878;

/// mDNS / Bonjour service type advertised by the server on the LAN.
pub const MDNS_SERVICE_TYPE: &str = "_tmd._tcp.local.";

/// Prefix of device bearer tokens (`tm_` + base64url of 32 random bytes).
pub const TOKEN_PREFIX: &str = "tm_";

/// Capability strings reported in [`Info::capabilities`].
pub mod capabilities {
    /// Server can send text messages (`POST /v1/messages`).
    pub const SEND_TEXT: &str = "send.text";
    /// `GET /v1/sync?wait=` long-polls.
    pub const SYNC_LONGPOLL: &str = "sync.longpoll";
    /// Device pairing (`POST /v1/pair`).
    pub const PAIRING: &str = "pairing";
    /// Reserved, not implemented in v1.
    pub const ATTACHMENTS: &str = "attachments";
    /// Reserved, not implemented in v1.
    pub const REACTIONS: &str = "reactions";
    /// Cross-chat message search (`GET /v1/search`).
    pub const SEARCH: &str = "search";
    /// Reserved, not implemented in v1.
    pub const MARK_READ: &str = "mark_read";
}
