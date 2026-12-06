//! Paths and defaults shared by all server modules.

use std::path::PathBuf;

use tm_proto::DEFAULT_PORT;

/// Default port, re-exported for convenience.
pub const DEFAULT_SERVER_PORT: u16 = DEFAULT_PORT;

/// Directory holding `tmd.db` (cache + event log), `auth.db` (devices) and logs.
/// macOS: `~/Library/Application Support/tmd`. Override with `TMD_DATA_DIR`.
pub fn default_data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("TMD_DATA_DIR") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("tmd")
}

/// Path of the Messages database: `~/Library/Messages/chat.db`.
/// Override with `TMD_CHAT_DB` (used by end-to-end tests with a synthetic db).
pub fn default_chat_db_path() -> PathBuf {
    if let Ok(p) = std::env::var("TMD_CHAT_DB") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Messages/chat.db")
}

/// Root directory for Messages attachment files (path jail for downloads).
/// Override with `TMD_ATTACHMENTS_ROOT` (tests).
pub fn default_attachments_root() -> PathBuf {
    if let Ok(p) = std::env::var("TMD_ATTACHMENTS_ROOT") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Messages/Attachments")
}

/// Log file written by the LaunchAgent: `<data_dir>/tmd.log`.
pub fn log_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("tmd.log")
}

/// Name of the LaunchAgent label.
pub const LAUNCH_AGENT_LABEL: &str = "com.tui-messages.tmd";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_env_override() {
        // Serial-safe: only reads the var we set in this process.
        std::env::set_var("TMD_DATA_DIR", "/tmp/tmd-test-dir");
        assert_eq!(default_data_dir(), PathBuf::from("/tmp/tmd-test-dir"));
        std::env::remove_var("TMD_DATA_DIR");
    }

    #[test]
    fn chat_db_path_ends_correctly() {
        assert!(default_chat_db_path().ends_with("Library/Messages/chat.db"));
    }
}
