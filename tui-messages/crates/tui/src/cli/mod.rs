//! Agent-first CLI subcommands. Each `run` talks to tmd over HTTP.

mod common;

pub mod audit;
pub mod capabilities;
pub mod chats;
pub mod config_cmd;
pub mod facts;
pub mod help;
pub mod history;
pub mod marks;
pub mod noise;
pub mod search;
pub mod send;
pub mod tone;

#[cfg(test)]
mod tests;
