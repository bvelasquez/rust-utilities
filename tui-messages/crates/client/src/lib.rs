pub mod ai;
pub mod cache;
pub mod config;
pub mod connect;
pub mod error;
pub mod http;
pub mod outbox;
pub mod sync;

pub use ai::{
    scrub_json_leak, AiClient, AiFact, ChatMessage, DraftCritique, ThreadAnalysis, ThreadFeel,
};
pub use cache::{Cache, ImageAttachmentHit};
pub use config::{
    clamp_ui_scale, config_dir, data_dir, default_ui_scale, zoom_in_scale, zoom_out_scale,
    AiConfig, Config, NeedsYouConfig, NeedsYouDismissMode, NeedsYouDismissal, NeedsYouKindKey,
    NoiseFilterMode,
};
pub use error::{ClientError, Result};
pub use http::Client;
pub use outbox::{Outbox, PendingMessage, SendTarget};
pub use sync::{SyncEngine, SyncHandle, SyncOpts, SyncStatus, SyncUpdate};
