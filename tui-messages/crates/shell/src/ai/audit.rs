//! Append-only local audit log for agent sends / approvals.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub ts_ms: i64,
    pub kind: String,
    pub device_id: Option<String>,
    pub chat_guid: Option<String>,
    pub client_id: Option<String>,
    pub preview: String,
    pub decision: Option<String>,
}

fn audit_path() -> PathBuf {
    data_dir().join("ai_audit.jsonl")
}

pub fn append_audit(entry: &AuditEntry) -> std::io::Result<()> {
    if let Some(parent) = audit_path().parent() {
        std::fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(audit_path())?;
    let line = serde_json::to_string(entry).map_err(std::io::Error::other)?;
    writeln!(f, "{line}")
}

pub fn recent_audit(limit: usize) -> Vec<AuditEntry> {
    let Ok(raw) = std::fs::read_to_string(audit_path()) else {
        return Vec::new();
    };
    raw.lines()
        .rev()
        .filter_map(|l| serde_json::from_str(l).ok())
        .take(limit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}
