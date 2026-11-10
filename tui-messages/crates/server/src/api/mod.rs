//! HTTP API surface (API agent).

mod error;
mod handlers;
mod middleware;
mod router;
pub mod serve;
mod state;
mod util;

pub use router::router;
pub use state::ApiState;
