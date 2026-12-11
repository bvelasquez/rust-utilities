//! Agent-first CLI subcommands. Each `run` talks to tmd over HTTP.

mod common;

pub mod capabilities;
pub mod chats;
pub mod config_cmd;
pub mod facts;
pub mod history;
pub mod send;

#[cfg(test)]
mod tests;
