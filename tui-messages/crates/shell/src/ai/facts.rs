//! Persist and merge per-chat AI facts under the client data dir.

use std::collections::HashSet;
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
    let facts = serde_json::from_str::<FactsFile>(&raw)
        .map(|f| f.facts)
        .unwrap_or_default();
    let compacted = compact_facts(facts.clone());
    if compacted != facts {
        let _ = save_facts(chat_guid, &compacted);
    }
    compacted
}

pub fn merge_and_save_facts(
    chat_guid: &str,
    incoming: &[AiFact],
    now_ms: i64,
) -> std::io::Result<Vec<FactRecord>> {
    let mut existing = load_facts(chat_guid);
    for fact in incoming {
        let text = fact.text.trim();
        if normalize(text).is_empty() {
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
    existing.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.text.cmp(&b.text)));
    save_facts(chat_guid, &existing)?;
    Ok(existing)
}

fn save_facts(chat_guid: &str, facts: &[FactRecord]) -> std::io::Result<()> {
    let dir = facts_dir();
    std::fs::create_dir_all(&dir)?;
    let file = FactsFile {
        facts: facts.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(facts_path(chat_guid), data)?;
    Ok(())
}

/// Collapse near-duplicates (punctuation / light rephrase / containment).
fn compact_facts(facts: Vec<FactRecord>) -> Vec<FactRecord> {
    let mut out: Vec<FactRecord> = Vec::with_capacity(facts.len());
    for fact in facts {
        if normalize(&fact.text).is_empty() {
            continue;
        }
        merge_one(&mut out, fact);
    }
    out
}

fn merge_one(existing: &mut Vec<FactRecord>, incoming: FactRecord) {
    if let Some(idx) = existing
        .iter()
        .position(|e| near_duplicate(&e.text, &incoming.text))
    {
        let slot = &mut existing[idx];
        // Prefer the longer wording; keep newest timestamp / category when present.
        if incoming.text.trim().chars().count() > slot.text.trim().chars().count() {
            slot.text = incoming.text.trim().to_string();
        }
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

fn near_duplicate(a: &str, b: &str) -> bool {
    let na = normalize(a);
    let nb = normalize(b);
    if na.is_empty() || nb.is_empty() {
        return false;
    }
    if na == nb {
        return true;
    }
    // One fact is a strict elaboration of the other.
    let shorter = if na.len() <= nb.len() { &na } else { &nb };
    let longer = if na.len() <= nb.len() { &nb } else { &na };
    if shorter.len() >= 12 && longer.contains(shorter) {
        return true;
    }
    token_jaccard(&na, &nb) >= 0.82
}

fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{0060}' | '\u{00B4}' => '\'',
            '\u{201C}' | '\u{201D}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            other => other,
        };
        if c.is_alphanumeric() || c == '\'' || c == '"' || c == '$' || c == '%' || c == '/' {
            out.push(c.to_ascii_lowercase());
        } else if c.is_whitespace() || c == '-' || c == '_' {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        }
        // Drop other punctuation (periods, commas, etc.) so "foo." == "foo".
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn token_jaccard(a: &str, b: &str) -> f32 {
    let ta: HashSet<&str> = a
        .split_whitespace()
        .filter(|t| t.len() > 1)
        .collect();
    let tb: HashSet<&str> = b
        .split_whitespace()
        .filter(|t| t.len() > 1)
        .collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f32;
    let union = ta.union(&tb).count() as f32;
    if union == 0.0 {
        0.0
    } else {
        inter / union
    }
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
}
