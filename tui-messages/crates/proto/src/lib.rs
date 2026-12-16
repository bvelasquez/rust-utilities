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
pub mod handle;
pub mod link;
pub mod model;
pub mod pair;

pub use api::{
    Capabilities, CapabilityLimits, ChatsPage, CliHint, FeatureFlags, Info, InfoIngest, InfoSend,
    MarksPage, MessagesPage, PutMarkRequest, SearchHit, SearchPage, SendRequest, SyncQuery,
    SyncResponse, DEFAULT_SYNC_LIMIT, MAX_ATTACHMENT_BYTES, MAX_SEARCH_LIMIT, MAX_SYNC_LIMIT,
    MAX_TEXT_BYTES, MAX_WAIT_SECS,
};
pub use error::{ApiError, ErrorBody, ErrorCode};
pub use events::{ContactMark, Event, EventData, MarkStatus, OutboxItem, OutboxState};
pub use handle::{normalize_handle, normalize_phone};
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

/// Capability strings reported in [`Info::capabilities`] and keys of
/// [`FeatureFlags`] on `GET /v1/capabilities`.
pub mod capabilities {
    /// Server can send text messages (`POST /v1/messages`).
    pub const SEND_TEXT: &str = "send.text";
    /// Server can send a staged file (`POST /v1/attachments` then `attachment_id`).
    pub const SEND_ATTACHMENT: &str = "send.attachment";
    /// `GET /v1/sync?wait=` long-polls.
    pub const SYNC_LONGPOLL: &str = "sync.longpoll";
    /// Device pairing (`POST /v1/pair`).
    pub const PAIRING: &str = "pairing";
    /// Attachment download and staging (`GET`/`POST /v1/attachments`).
    pub const ATTACHMENTS: &str = "attachments";
    /// Reactions appear on messages. Sending one is [`REACTIONS_SEND`], which is false.
    pub const REACTIONS: &str = "reactions";
    /// Sending a tapback. Not implemented.
    pub const REACTIONS_SEND: &str = "reactions.send";
    /// Cross-chat message search (`GET /v1/search`).
    pub const SEARCH: &str = "search";
    /// Mark a chat read. Not implemented (`POST /v1/chats/{guid}/read` is 501).
    pub const MARK_READ: &str = "mark_read";
    /// Queue a send for human approval (`require_approval`, then approve/reject).
    pub const AGENT_PENDING_SEND: &str = "agent.pending_send";
    /// Contact spam/blocked marks (`GET`/`PUT /v1/marks`).
    pub const MARKS: &str = "marks";

    /// Token scopes on an authenticated `GET /v1/capabilities` document.
    ///
    /// The auth store records scopes per device. A missing or empty list is
    /// full trust ([`FULL_TRUST_SCOPES`]), which is what devices paired before
    /// scoping received.
    pub mod scope {
        pub const READ: &str = "read";
        pub const SEARCH: &str = "search";
        pub const SEND: &str = "send";
        pub const SEND_ATTACHMENT: &str = "send_attachment";
        pub const DEVICE_ADMIN: &str = "device_admin";
        /// Queue a send that waits for human approval (`agent.pending_send`).
        pub const SEND_PENDING: &str = "send_pending";
        /// Write contact spam/blocked marks (`PUT /v1/marks`).
        pub const MARKS: &str = "marks";
    }

    /// Scopes for interactive human clients (tm / tm-gui).
    pub const FULL_TRUST_SCOPES: &[&str] = &[
        scope::READ,
        scope::SEARCH,
        scope::SEND,
        scope::SEND_ATTACHMENT,
        scope::DEVICE_ADMIN,
        scope::SEND_PENDING,
        scope::MARKS,
    ];

    /// Default scopes for agent-style pairing (queue-only send).
    pub const AGENT_SCOPES: &[&str] = &[scope::READ, scope::SEARCH, scope::SEND_PENDING];
}
