//! HTTP API surface (API agent).

mod error;
mod handlers;
mod help;
mod middleware;
mod router;
mod search;
pub mod serve;
mod state;
mod util;

pub use router::router;
pub use state::ApiState;
