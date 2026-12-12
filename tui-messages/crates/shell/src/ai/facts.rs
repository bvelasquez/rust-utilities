//! Persist and merge per-chat AI facts (Them) under the client data dir.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::{data_dir, AiFact};

use super::dedupe::{near_duplicate, prefer_wording};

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

pub(crate) fn facts_dir() -> PathBuf {
    data_dir().join("ai_facts")
}

/// Every per-chat Them facts file on disk (path + records).
pub fn load_all_chat_fact_files() -> Vec<(PathBuf, Vec<FactRecord>)> {
    let dir = facts_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("chat_test") || n.starts_with('_'))
        {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let facts = serde_json::from_str::<FactsFile>(&raw)
            .map(|f| f.facts)
            .unwrap_or_default();
        out.push((path, facts));
    }
    out
}

pub(crate) fn save_facts_at(path: &std::path::Path, facts: &[FactRecord]) -> std::io::Result<()> {
    let file = FactsFile {
        facts: facts.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(path, data)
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
    // Read-only: never compact/rewrite here. The GUI/TUI call this every frame;
    // mutating on load flipped list order (reverse compact pass) and shook the Them UI.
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
        let text = fact.text.trim();
        if text.is_empty() {
            continue;
        }
        merge_one(
            &mut existing,
            FactRecord {
                text: text.to_string(),
                category: fact.category.clone(),
                updated_ms: now_ms,
            },
        );
    }
    existing = compact_facts(existing);
    save_facts(chat_guid, &existing)?;
    Ok(existing)
}

fn save_facts(chat_guid: &str, facts: &[FactRecord]) -> std::io::Result<()> {
    let dir = facts_dir();
    std::fs::create_dir_all(&dir)?;
    save_facts_at(&facts_path(chat_guid), facts)
}

/// Collapse near-duplicates (punctuation / paraphrase / shared numbers).
/// Re-runs until stable so transitive clusters (A≈B≈C) fully merge.
/// Order is always normalized (newest first, then text) so repeated compact is idempotent.
pub fn compact_facts(facts: Vec<FactRecord>) -> Vec<FactRecord> {
    let mut current: Vec<FactRecord> = facts
        .into_iter()
        .filter(|f| !f.text.trim().is_empty())
        .collect();
    for _ in 0..12 {
        let before = current.len();
        let mut out: Vec<FactRecord> = Vec::with_capacity(before);
        for fact in current {
            merge_one(&mut out, fact);
        }
        // Reverse pass catches pairs the forward greedy scan missed.
        let mut out2: Vec<FactRecord> = Vec::with_capacity(out.len());
        for fact in out.into_iter().rev() {
            merge_one(&mut out2, fact);
        }
        if out2.len() == before {
            current = out2;
            break;
        }
        current = out2;
    }
    sort_facts(&mut current);
    current
}

fn sort_facts(facts: &mut [FactRecord]) {
    facts.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.text.cmp(&b.text)));
}

fn merge_one(existing: &mut Vec<FactRecord>, incoming: FactRecord) {
    if let Some(idx) = existing
        .iter()
        .position(|e| near_duplicate(&e.text, &incoming.text))
    {
        let slot = &mut existing[idx];
        slot.text = prefer_wording(&slot.text, &incoming.text);
        if incoming.updated_ms >= slot.updated_ms {
            slot.updated_ms = incoming.updated_ms;
            if incoming.category.is_some() {
                slot.category = incoming.category;
            }
        } else if slot.category.is_none() {
            slot.category = incoming.category;
        }
    } else {
        existing.push(FactRecord {
            text: incoming.text.trim().to_string(),
            category: incoming.category,
            updated_ms: incoming.updated_ms,
        });
    }
}

/// Re-compact every Them chat file; returns (files_touched, facts_before, facts_after).
pub fn compact_all_chat_facts() -> std::io::Result<(usize, usize, usize)> {
    let files = load_all_chat_fact_files();
    let mut touched = 0usize;
    let mut before = 0usize;
    let mut after = 0usize;
    for (path, facts) in files {
        before += facts.len();
        let compacted = compact_facts(facts);
        after += compacted.len();
        if save_facts_at(&path, &compacted).is_ok() {
            touched += 1;
        }
    }
    Ok((touched, before, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_dedupes_normalized() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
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
    }

    #[test]
    fn merge_dedupes_trailing_punct_and_apostrophes() {
        assert!(near_duplicate(
            "User transferred $350 to Jacob's checking for food.",
            "User transferred $350 to Jacob’s checking for food"
        ));
        assert!(near_duplicate(
            "Barry works 100% remote and has since around 2020",
            "Barry works 100% remote and has since around 2020."
        ));
    }

    #[test]
    fn merge_dedupes_containment_and_light_rephrase() {
        assert!(near_duplicate(
            "User transferred $350 to Jacob's checking for food",
            "User transferred $350 to Jacob's checking for food after he said savings were running low"
        ));
        assert!(near_duplicate(
            "Jacob asked for a few hundred dollars for food; user transferred $350 to his checking.",
            "Jacob asked for a few hundred dollars for food; you transferred $350 to his checking."
        ));
        assert!(!near_duplicate(
            "Marcus drives a 2023 Tesla",
            "Marcus bought tequila for a friend"
        ));
    }

    #[test]
    fn compact_collapses_existing_near_dups() {
        let facts = vec![
            FactRecord {
                text: "Barry works 100% remote and has since around 2020".into(),
                category: None,
                updated_ms: 1,
            },
            FactRecord {
                text: "Barry works 100% remote and has since around 2020.".into(),
                category: Some("work".into()),
                updated_ms: 2,
            },
            FactRecord {
                text: "Unrelated plan for Friday dinner".into(),
                category: None,
                updated_ms: 3,
            },
        ];
        let out = compact_facts(facts);
        assert_eq!(out.len(), 2);
        assert!(out.iter().any(|f| f.text.contains("remote")));
        assert!(out.iter().any(|f| f.text.contains("Friday")));
    }

    #[test]
    fn compact_wifi_cluster_to_one() {
        let facts = vec![
            FactRecord {
                text: "Jacob got his PC set up as a Wi-Fi extender using DeepSeek as a guide, ~100 Mbps in his bedroom".into(),
                category: None,
                updated_ms: 1,
            },
            FactRecord {
                text: "Jacob used DeepSeek to turn his PC into a Wi‑Fi extender and now gets 100 Mbps download speeds on his phone in his bedroom.".into(),
                category: Some("tech".into()),
                updated_ms: 2,
            },
            FactRecord {
                text: "Jacob used Deepseek to turn his PC into a Wi-Fi extender and gets ~100 Mbps download in his bedroom.".into(),
                category: None,
                updated_ms: 3,
            },
        ];
        let out = compact_facts(facts);
        assert_eq!(out.len(), 1, "got {:?}", out);
    }

    #[test]
    fn compact_is_order_idempotent() {
        let facts = vec![
            FactRecord {
                text: "Likes pizza".into(),
                category: None,
                updated_ms: 1,
            },
            FactRecord {
                text: "Owns a Tesla".into(),
                category: None,
                updated_ms: 2,
            },
            FactRecord {
                text: "Has a dog".into(),
                category: None,
                updated_ms: 3,
            },
        ];
        let once = compact_facts(facts);
        let twice = compact_facts(once.clone());
        assert_eq!(once, twice);
    }

    #[test]
    fn load_facts_does_not_rewrite_file() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        let guid = "chat;noshake";
        let facts = vec![
            FactRecord {
                text: "Beta fact".into(),
                category: None,
                updated_ms: 1,
            },
            FactRecord {
                text: "Alpha fact".into(),
                category: None,
                updated_ms: 1,
            },
        ];
        save_facts(guid, &facts).unwrap();
        let path = facts_path(guid);
        let before = std::fs::read(&path).unwrap();
        let _ = load_facts(guid);
        let after = std::fs::read(&path).unwrap();
        assert_eq!(
            before, after,
            "load must not rewrite Them facts on every UI frame"
        );
    }
}
