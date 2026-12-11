//! Persist per-chat AI analysis; reuse until the message window fingerprint changes.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedAnalysis {
    pub fingerprint: String,
    pub summary: String,
    #[serde(default)]
    pub suggested_replies: Vec<String>,
    #[serde(default)]
    pub updated_ms: i64,
}

fn analysis_dir() -> PathBuf {
    data_dir().join("ai_analysis")
}

fn analysis_path(chat_guid: &str) -> PathBuf {
    let safe: String = chat_guid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    analysis_dir().join(format!("{safe}.json"))
}

pub fn load_analysis(chat_guid: &str) -> Option<CachedAnalysis> {
    let raw = std::fs::read_to_string(analysis_path(chat_guid)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_analysis(chat_guid: &str, cached: &CachedAnalysis) -> std::io::Result<()> {
    std::fs::create_dir_all(analysis_dir())?;
    let data = serde_json::to_vec_pretty(cached).map_err(std::io::Error::other)?;
    std::fs::write(analysis_path(chat_guid), data)
}

pub fn load_if_fingerprint(chat_guid: &str, fingerprint: &str) -> Option<CachedAnalysis> {
    let cached = load_analysis(chat_guid)?;
    (cached.fingerprint == fingerprint).then_some(cached)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_fingerprint_gate() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("TM_DATA_DIR", dir.path());
        let guid = "chat;abc";
        let cached = CachedAnalysis {
            fingerprint: "2:newest".into(),
            summary: "Hello world".into(),
            suggested_replies: vec!["Hi".into()],
            updated_ms: 42,
        };
        save_analysis(guid, &cached).unwrap();
        assert_eq!(load_if_fingerprint(guid, "2:newest").unwrap().summary, "Hello world");
        assert!(load_if_fingerprint(guid, "3:other").is_none());
        std::env::remove_var("TM_DATA_DIR");
    }
}
