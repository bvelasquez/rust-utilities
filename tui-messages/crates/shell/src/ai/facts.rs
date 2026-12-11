//! Persist and merge per-chat AI facts under the client data dir.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::{data_dir, AiFact};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FactRecord {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct FactsFile {
    #[serde(default)]
    facts: Vec<FactRecord>,
}

fn facts_dir() -> PathBuf {
    data_dir().join("ai_facts")
}

fn facts_path(chat_guid: &str) -> PathBuf {
    // GUIDs can contain `;` etc. — sanitize for a filename.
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
    facts_dir().join(format!("{safe}.json"))
}

pub fn load_facts(chat_guid: &str) -> Vec<FactRecord> {
    let path = facts_path(chat_guid);
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str::<FactsFile>(&raw)
        .map(|f| f.facts)
        .unwrap_or_default()
}

pub fn merge_and_save_facts(
    chat_guid: &str,
    incoming: &[AiFact],
    now_ms: i64,
) -> std::io::Result<Vec<FactRecord>> {
    let mut existing = load_facts(chat_guid);
    for fact in incoming {
        let norm = normalize(&fact.text);
        if norm.is_empty() {
            continue;
        }
        if let Some(slot) = existing.iter_mut().find(|e| normalize(&e.text) == norm) {
            slot.updated_ms = now_ms;
            if fact.category.is_some() {
                slot.category = fact.category.clone();
            }
        } else {
            existing.push(FactRecord {
                text: fact.text.trim().to_string(),
                category: fact.category.clone(),
                updated_ms: now_ms,
            });
        }
    }
    existing.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.text.cmp(&b.text)));

    let dir = facts_dir();
    std::fs::create_dir_all(&dir)?;
    let file = FactsFile {
        facts: existing.clone(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(facts_path(chat_guid), data)?;
    Ok(existing)
}

fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_dedupes_normalized() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("TM_DATA_DIR", dir.path());
        let guid = "chat;test";
        let f1 = [AiFact {
            text: "Likes  pizza".into(),
            category: Some("pref".into()),
        }];
        let out = merge_and_save_facts(guid, &f1, 100).unwrap();
        assert_eq!(out.len(), 1);
        let f2 = [AiFact {
            text: "likes pizza".into(),
            category: None,
        }];
        let out = merge_and_save_facts(guid, &f2, 200).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].updated_ms, 200);
        std::env::remove_var("TM_DATA_DIR");
    }
}
