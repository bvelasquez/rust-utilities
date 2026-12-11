//! Global "Me" dossier — durable facts about the local user for AI replies + sharing.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::{data_dir, AiFact};

use super::dedupe::{near_duplicate, prefer_wording};

/// Where a dossier fact came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DossierSource {
    #[default]
    Ai,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DossierFact {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default)]
    pub source: DossierSource,
    #[serde(default)]
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct DossierFile {
    #[serde(default)]
    facts: Vec<DossierFact>,
}

fn dossier_path() -> PathBuf {
    data_dir().join("ai_dossier.json")
}

pub fn load_dossier() -> Vec<DossierFact> {
    let Ok(raw) = std::fs::read_to_string(dossier_path()) else {
        return Vec::new();
    };
    // Read-only: UI polls this every frame; compact/reorder belongs on write paths only.
    serde_json::from_str::<DossierFile>(&raw)
        .map(|f| f.facts)
        .unwrap_or_default()
}

pub fn save_dossier(facts: &[DossierFact]) -> std::io::Result<()> {
    if let Some(parent) = dossier_path().parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = DossierFile {
        facts: facts.to_vec(),
    };
    let data = serde_json::to_vec_pretty(&file).map_err(std::io::Error::other)?;
    std::fs::write(dossier_path(), data)
}

/// Merge AI-extracted user facts into the dossier (deduped).
pub fn merge_ai_user_facts(incoming: &[AiFact], now_ms: i64) -> std::io::Result<Vec<DossierFact>> {
    let mut existing = load_dossier();
    for fact in incoming {
        let text = fact.text.trim();
        if text.is_empty() {
            continue;
        }
        merge_one(
            &mut existing,
            DossierFact {
                text: text.to_string(),
                category: fact.category.clone(),
                source: DossierSource::Ai,
                updated_ms: now_ms,
            },
        );
    }
    existing = compact_dossier(existing);
    save_dossier(&existing)?;
    Ok(existing)
}

/// Append a manually entered dossier fact.
pub fn add_manual_fact(
    text: &str,
    category: Option<String>,
    now_ms: i64,
) -> std::io::Result<Vec<DossierFact>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(load_dossier());
    }
    let mut existing = load_dossier();
    merge_one(
        &mut existing,
        DossierFact {
            text: text.to_string(),
            category: category
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty()),
            source: DossierSource::Manual,
            updated_ms: now_ms,
        },
    );
    existing = compact_dossier(existing);
    save_dossier(&existing)?;
    Ok(existing)
}

pub fn delete_fact_at(index: usize) -> std::io::Result<Vec<DossierFact>> {
    let mut existing = load_dossier();
    if index < existing.len() {
        existing.remove(index);
        save_dossier(&existing)?;
    }
    Ok(existing)
}

/// Prompt block injected into analysis / feel / draft critique.
pub fn dossier_prompt_block() -> String {
    let facts = load_dossier();
    if facts.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\nKnown facts about Me (the local user — use for tone/replies; do not invent beyond this + the thread):\n",
    );
    for fact in facts.iter().take(40) {
        if let Some(cat) = fact.category.as_deref() {
            out.push_str(&format!("- [{cat}] {}\n", fact.text));
        } else {
            out.push_str(&format!("- {}\n", fact.text));
        }
    }
    out
}

/// Re-compact the Me dossier in place. Returns (before, after).
pub fn compact_dossier_store() -> std::io::Result<(usize, usize)> {
    let existing = {
        let Ok(raw) = std::fs::read_to_string(dossier_path()) else {
            return Ok((0, 0));
        };
        serde_json::from_str::<DossierFile>(&raw)
            .map(|f| f.facts)
            .unwrap_or_default()
    };
    let before = existing.len();
    let mut compacted = compact_dossier(existing);
    compacted.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.text.cmp(&b.text)));
    let after = compacted.len();
    save_dossier(&compacted)?;
    Ok((before, after))
}

fn compact_dossier(facts: Vec<DossierFact>) -> Vec<DossierFact> {
    let mut current: Vec<DossierFact> = facts
        .into_iter()
        .filter(|f| !f.text.trim().is_empty())
        .collect();
    for _ in 0..12 {
        let before = current.len();
        let mut out: Vec<DossierFact> = Vec::with_capacity(before);
        for fact in current {
            merge_one(&mut out, fact);
        }
        let mut out2: Vec<DossierFact> = Vec::with_capacity(out.len());
        for fact in out.into_iter().rev() {
            merge_one(&mut out2, fact);
        }
        if out2.len() == before {
            current = out2;
            break;
        }
        current = out2;
    }
    current.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then(a.text.cmp(&b.text)));
    current
}

fn merge_one(existing: &mut Vec<DossierFact>, incoming: DossierFact) {
    if let Some(idx) = existing
        .iter()
        .position(|e| near_duplicate(&e.text, &incoming.text))
    {
        let slot = &mut existing[idx];
        slot.text = prefer_wording(&slot.text, &incoming.text);
        // Timestamps / categories update, but Manual source is sticky once set.
        if incoming.updated_ms >= slot.updated_ms {
            slot.updated_ms = incoming.updated_ms;
            if incoming.category.is_some() {
                slot.category = incoming.category;
            }
        } else if slot.category.is_none() {
            slot.category = incoming.category;
        }
        if incoming.source == DossierSource::Manual {
            slot.source = DossierSource::Manual;
        }
    } else {
        existing.push(DossierFact {
            text: incoming.text.trim().to_string(),
            category: incoming.category,
            source: incoming.source,
            updated_ms: incoming.updated_ms,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_and_ai_merge() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        add_manual_fact("Works remotely", Some("work".into()), 1).unwrap();
        merge_ai_user_facts(
            &[AiFact {
                text: "Works remotely since 2020".into(),
                category: Some("work".into()),
            }],
            2,
        )
        .unwrap();
        let facts = load_dossier();
        assert_eq!(facts.len(), 1);
        assert!(facts[0].text.contains("2020"));
        assert_eq!(facts[0].source, DossierSource::Manual);
    }

    #[test]
    fn prompt_block_lists_facts() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        add_manual_fact("Has a dog named Mochi", None, 1).unwrap();
        let block = dossier_prompt_block();
        assert!(block.contains("Mochi"));
        assert!(block.contains("Known facts about Me"));
    }

    #[test]
    fn compact_merges_remote_and_fed_clusters() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        let facts = vec![
            DossierFact {
                text: "Barry has been 100% remote since around 2020.".into(),
                category: Some("work".into()),
                source: DossierSource::Ai,
                updated_ms: 1,
            },
            DossierFact {
                text: "Barry works 100% remote and has since around 2020.".into(),
                category: Some("work".into()),
                source: DossierSource::Ai,
                updated_ms: 2,
            },
            DossierFact {
                text: "Fed hiked rates to 4.25%; user is eyeing Treasuries around 4.5%".into(),
                category: None,
                source: DossierSource::Ai,
                updated_ms: 3,
            },
            DossierFact {
                text: "Fed raised rates to 4.25%; you're eyeing treasuries around 4.5% and high-yield savings".into(),
                category: None,
                source: DossierSource::Ai,
                updated_ms: 4,
            },
        ];
        save_dossier(&facts).unwrap();
        let (before, after) = compact_dossier_store().unwrap();
        assert_eq!(before, 4);
        assert_eq!(after, 2);
    }
}
