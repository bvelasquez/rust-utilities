//! SQLite cache implementing [`crate::store::Store`].

pub(crate) mod migrate;
mod store;

pub use store::SqliteStore;
