//! eframe + egui desktop Messages client.
//!
//! Session state, sync, and the view model live in `tm-shell` / `tm-client`.
//! This crate paints that view model and turns input into [`tm_shell::Action`]s.

mod app;
mod clipboard;
mod icon;
mod persist;
mod theme;
mod time;
mod ui;

pub use app::run;
pub use theme::Theme;
pub use time::{format_day, format_relative, now_ms};
