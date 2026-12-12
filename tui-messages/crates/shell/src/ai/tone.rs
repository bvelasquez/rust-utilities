//! Local user tone profile — mined from sent messages + manual overrides for AI prompts.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::data_dir;

const EXAMPLES_CAP: usize = 40;
const MIN_MINE_CHARS: usize = 6;

/// Per-dimension hints (all strings; empty = unset).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToneDimensions {
    #[serde(default)]
    pub formality: String,
    #[serde(default)]
    pub length: String,
    #[serde(default)]
    pub emoji: String,
    #[serde(default)]
    pub slang: String,
    #[serde(default)]
    pub warmth: String,
    #[serde(default)]
    pub directness: String,
    #[serde(default)]
    pub openers: String,
    #[serde(default)]
    pub closers: String,
    /// Phrases to lean on. JSON key is `do`.
    #[serde(default, rename = "do", alias = "do_phrases")]
    pub do_say: String,
    /// Phrases to avoid. JSON key is `dont`.
    #[serde(default, rename = "dont", alias = "dont_phrases")]
    pub dont: String,
}

/// Optional manual overrides. Empty / missing fields fall through to mined dimensions.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToneOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warmth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openers: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closers: Option<String>,
    #[serde(
        default,
        rename = "do",
        alias = "do_phrases",
        skip_serializing_if = "Option::is_none"
    )]
    pub do_say: Option<String>,
    #[serde(
        default,
        rename = "dont",
        alias = "dont_phrases",
        skip_serializing_if = "Option::is_none"
    )]
    pub dont: Option<String>,
}

/// Where a composer send came from. Only [`ToneSampleSource::Typed`] is mined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToneSampleSource {
    #[default]
    Typed,
    Chip,
    Ready,
    Agent,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToneSample {
    pub text: String,
    pub chat_guid: String,
    pub sent_ms: i64,
    pub source: ToneSampleSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToneProfile {
    /// Heuristic voice learned from typed sends. Never written from overrides.
    #[serde(default, alias = "mined")]
    pub dimensions: ToneDimensions,
    /// Manual edits. Non-empty fields win over `dimensions` in prompts.
    #[serde(default, alias = "overrides")]
    pub manual_overrides: ToneOverrides,
    #[serde(default)]
    pub examples: Vec<ToneSample>,
    #[serde(default)]
    pub mining_paused: bool,
    #[serde(default)]
    pub sample_count: u32,
    #[serde(default)]
    pub updated_ms: i64,
}

fn tone_path() -> PathBuf {
    data_dir().join("ai_tone.json")
}

pub fn load_tone() -> ToneProfile {
    let Ok(raw) = std::fs::read_to_string(tone_path()) else {
        return ToneProfile::default();
    };
    let mut profile: ToneProfile = serde_json::from_str(&raw).unwrap_or_default();
    scrub_blank_overrides(&mut profile.manual_overrides);
    profile
}

pub fn save_tone(profile: &ToneProfile) -> std::io::Result<()> {
    if let Some(parent) = tone_path().parent() {
        std::fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(profile).map_err(std::io::Error::other)?;
    std::fs::write(tone_path(), data)
}

/// Stable CLI / overlay keys. `do` and `dont` also accept the older `do_phrases` names.
pub const TONE_KEYS: &[&str] = &[
    "formality",
    "length",
    "emoji",
    "slang",
    "warmth",
    "directness",
    "openers",
    "closers",
    "do",
    "dont",
];

pub fn set_override(key: &str, value: &str) -> Result<ToneProfile, String> {
    let Some(key) = canonical_key(key.trim()) else {
        return Err(format!(
            "unknown tone key {:?}; expected one of: {}",
            key.trim(),
            TONE_KEYS.join(", ")
        ));
    };
    let mut profile = load_tone();
    apply_override_field(&mut profile.manual_overrides, key, value.trim());
    profile.updated_ms = now_ms();
    save_tone(&profile).map_err(|e| e.to_string())?;
    Ok(profile)
}

pub fn clear_overrides() -> std::io::Result<ToneProfile> {
    let mut profile = load_tone();
    profile.manual_overrides = ToneOverrides::default();
    profile.updated_ms = now_ms();
    save_tone(&profile)?;
    Ok(profile)
}

pub fn set_mining_paused(paused: bool) -> std::io::Result<ToneProfile> {
    let mut profile = load_tone();
    profile.mining_paused = paused;
    profile.updated_ms = now_ms();
    save_tone(&profile)?;
    Ok(profile)
}

/// Clear learned dimension strings. Samples and manual overrides stay.
/// The next typed send rebuilds dimensions from the remaining samples.
pub fn reset_mined() -> std::io::Result<ToneProfile> {
    let mut profile = load_tone();
    profile.dimensions = ToneDimensions::default();
    profile.updated_ms = now_ms();
    save_tone(&profile)?;
    Ok(profile)
}

/// Drop stored samples and the dimensions derived from them. Overrides stay.
pub fn delete_samples() -> std::io::Result<ToneProfile> {
    let mut profile = load_tone();
    profile.examples.clear();
    profile.sample_count = 0;
    profile.dimensions = ToneDimensions::default();
    profile.updated_ms = now_ms();
    save_tone(&profile)?;
    Ok(profile)
}

fn canonical_key(key: &str) -> Option<&'static str> {
    match key {
        "formality" => Some("formality"),
        "length" => Some("length"),
        "emoji" => Some("emoji"),
        "slang" => Some("slang"),
        "warmth" => Some("warmth"),
        "directness" => Some("directness"),
        "openers" => Some("openers"),
        "closers" => Some("closers"),
        "do" | "do_phrases" => Some("do"),
        "dont" | "dont_phrases" => Some("dont"),
        _ => None,
    }
}

fn apply_override_field(over: &mut ToneOverrides, key: &str, value: &str) {
    let slot = match key {
        "formality" => &mut over.formality,
        "length" => &mut over.length,
        "emoji" => &mut over.emoji,
        "slang" => &mut over.slang,
        "warmth" => &mut over.warmth,
        "directness" => &mut over.directness,
        "openers" => &mut over.openers,
        "closers" => &mut over.closers,
        "do" => &mut over.do_say,
        "dont" => &mut over.dont,
        _ => return,
    };
    if value.is_empty() {
        *slot = None;
    } else {
        *slot = Some(value.to_string());
    }
}

pub fn dimension_str<'a>(dims: &'a ToneDimensions, key: &str) -> &'a str {
    match canonical_key(key) {
        Some("formality") => dims.formality.as_str(),
        Some("length") => dims.length.as_str(),
        Some("emoji") => dims.emoji.as_str(),
        Some("slang") => dims.slang.as_str(),
        Some("warmth") => dims.warmth.as_str(),
        Some("directness") => dims.directness.as_str(),
        Some("openers") => dims.openers.as_str(),
        Some("closers") => dims.closers.as_str(),
        Some("do") => dims.do_say.as_str(),
        Some("dont") => dims.dont.as_str(),
        _ => "",
    }
}

pub fn override_str<'a>(over: &'a ToneOverrides, key: &str) -> &'a str {
    let slot = match canonical_key(key) {
        Some("formality") => over.formality.as_deref(),
        Some("length") => over.length.as_deref(),
        Some("emoji") => over.emoji.as_deref(),
        Some("slang") => over.slang.as_deref(),
        Some("warmth") => over.warmth.as_deref(),
        Some("directness") => over.directness.as_deref(),
        Some("openers") => over.openers.as_deref(),
        Some("closers") => over.closers.as_deref(),
        Some("do") => over.do_say.as_deref(),
        Some("dont") => over.dont.as_deref(),
        _ => None,
    };
    slot.unwrap_or("")
}

fn scrub_blank_overrides(over: &mut ToneOverrides) {
    for key in TONE_KEYS {
        if override_str(over, key).trim().is_empty() {
            apply_override_field(over, key, "");
        }
    }
}

pub fn effective_dimensions(profile: &ToneProfile) -> ToneDimensions {
    merge_dims(&profile.dimensions, &profile.manual_overrides)
}

fn merge_dims(mined: &ToneDimensions, overrides: &ToneOverrides) -> ToneDimensions {
    ToneDimensions {
        formality: pick(overrides.formality.as_deref(), &mined.formality),
        length: pick(overrides.length.as_deref(), &mined.length),
        emoji: pick(overrides.emoji.as_deref(), &mined.emoji),
        slang: pick(overrides.slang.as_deref(), &mined.slang),
        warmth: pick(overrides.warmth.as_deref(), &mined.warmth),
        directness: pick(overrides.directness.as_deref(), &mined.directness),
        openers: pick(overrides.openers.as_deref(), &mined.openers),
        closers: pick(overrides.closers.as_deref(), &mined.closers),
        do_say: pick(overrides.do_say.as_deref(), &mined.do_say),
        dont: pick(overrides.dont.as_deref(), &mined.dont),
    }
}

/// Prefer a non-empty override. Mined text is only the fallback.
fn pick(over: Option<&str>, mined: &str) -> String {
    match over.map(str::trim).filter(|s| !s.is_empty()) {
        Some(over) => over.to_string(),
        None => mined.to_string(),
    }
}

/// Fill blanks immediately. Replace an existing mined field only once a few samples agree.
/// Never reads or writes manual overrides.
fn light_merge_dims(prev: &ToneDimensions, computed: &ToneDimensions, n: usize) -> ToneDimensions {
    let pick_field = |previous: &str, computed: &str| -> String {
        if computed.trim().is_empty() {
            return previous.to_string();
        }
        if previous.trim().is_empty() || n >= 4 {
            computed.to_string()
        } else {
            previous.to_string()
        }
    };
    ToneDimensions {
        formality: pick_field(&prev.formality, &computed.formality),
        length: pick_field(&prev.length, &computed.length),
        emoji: pick_field(&prev.emoji, &computed.emoji),
        slang: pick_field(&prev.slang, &computed.slang),
        warmth: pick_field(&prev.warmth, &computed.warmth),
        directness: pick_field(&prev.directness, &computed.directness),
        openers: pick_field(&prev.openers, &computed.openers),
        closers: pick_field(&prev.closers, &computed.closers),
        do_say: pick_field(&prev.do_say, &computed.do_say),
        dont: pick_field(&prev.dont, &computed.dont),
    }
}

/// Prompt block for analysis / feel / draft critique.
pub fn tone_prompt_block() -> String {
    let profile = load_tone();
    let dims = effective_dimensions(&profile);
    if dims_is_empty(&dims) && profile.examples.is_empty() {
        return String::new();
    }

    let mut out = String::from(
        "\nLocal user's messaging voice (mirror in suggested replies; do not caricature):\n",
    );
    push_dim_line(&mut out, "formality", &dims.formality);
    push_dim_line(&mut out, "length", &dims.length);
    push_dim_line(&mut out, "emoji", &dims.emoji);
    push_dim_line(&mut out, "slang", &dims.slang);
    push_dim_line(&mut out, "warmth", &dims.warmth);
    push_dim_line(&mut out, "directness", &dims.directness);
    push_dim_line(&mut out, "openers", &dims.openers);
    push_dim_line(&mut out, "closers", &dims.closers);
    push_dim_line(&mut out, "do", &dims.do_say);
    push_dim_line(&mut out, "dont", &dims.dont);

    let recent: Vec<_> = profile.examples.iter().rev().take(6).collect();
    if !recent.is_empty() {
        out.push_str("\nRecent examples of how they write:\n");
        for ex in recent {
            let line = ex.text.lines().next().unwrap_or(&ex.text);
            let short = if line.chars().count() > 120 {
                format!("{}…", line.chars().take(117).collect::<String>())
            } else {
                line.to_string()
            };
            if !short.trim().is_empty() {
                out.push_str(&format!("- {short}\n"));
            }
        }
    }
    out
}

fn push_dim_line(out: &mut String, label: &str, value: &str) {
    let v = value.trim();
    if !v.is_empty() {
        out.push_str(&format!("- {label}: {v}\n"));
    }
}

fn dims_is_empty(d: &ToneDimensions) -> bool {
    d.formality.is_empty()
        && d.length.is_empty()
        && d.emoji.is_empty()
        && d.slang.is_empty()
        && d.warmth.is_empty()
        && d.directness.is_empty()
        && d.openers.is_empty()
        && d.closers.is_empty()
        && d.do_say.is_empty()
        && d.dont.is_empty()
}

/// Result of mining historical outbound texts into the tone profile.
#[derive(Debug, Clone)]
pub struct BackfillResult {
    pub added: usize,
    pub considered: usize,
    pub profile: ToneProfile,
}

/// Seed / top-up the tone profile from cached outbound messages.
///
/// Skips short lines, OTP-looking digit runs, and duplicates already stored.
/// Does **not** wipe manual overrides. Runs even when mining is paused (explicit).
pub fn backfill_from_outgoing<'a>(
    messages: impl IntoIterator<Item = (&'a str, &'a str, i64)>,
    max_add: usize,
) -> std::io::Result<BackfillResult> {
    let max_add = max_add.max(1).min(EXAMPLES_CAP);
    let mut profile = load_tone();
    let mut considered = 0usize;
    let mut added = 0usize;
    let mut batch: Vec<ToneSample> = Vec::new();

    for (chat_guid, text, sent_ms) in messages {
        considered += 1;
        if added + batch.len() >= max_add {
            break;
        }
        let trimmed = text.trim();
        if trimmed.chars().count() < MIN_MINE_CHARS {
            continue;
        }
        if looks_like_otp_blast(trimmed) {
            continue;
        }
        let stored = redact_digit_otps(trimmed);
        if profile.examples.iter().any(|e| {
            (e.sent_ms == sent_ms && e.chat_guid == chat_guid)
                || (e.text == stored && e.sent_ms == sent_ms)
        }) {
            continue;
        }
        if batch
            .iter()
            .any(|e| e.sent_ms == sent_ms && e.chat_guid == chat_guid)
        {
            continue;
        }
        batch.push(ToneSample {
            text: stored,
            chat_guid: chat_guid.to_string(),
            sent_ms,
            source: ToneSampleSource::Typed,
        });
    }

    // Newest-first input → store chronological (oldest first) like live mining.
    batch.reverse();
    added = batch.len();
    for sample in batch {
        profile.examples.push(sample);
    }
    if profile.examples.len() > EXAMPLES_CAP {
        let drop = profile.examples.len() - EXAMPLES_CAP;
        profile.examples.drain(0..drop);
    }
    profile.sample_count = profile.sample_count.saturating_add(added as u32);
    let computed = compute_mined_from_examples(&profile.examples);
    profile.dimensions = if profile.examples.len() >= 4 {
        computed
    } else {
        light_merge_dims(&profile.dimensions, &computed, profile.examples.len())
    };
    profile.updated_ms = now_ms();
    save_tone(&profile)?;
    Ok(BackfillResult {
        added,
        considered,
        profile,
    })
}

fn looks_like_otp_blast(text: &str) -> bool {
    let digits = text.chars().filter(|c| c.is_ascii_digit()).count();
    let chars = text.chars().count().max(1);
    // Mostly digits, or classic "code is 123456" style short alerts.
    digits * 100 / chars >= 40 && digits >= 5
}

/// Record a composer send. Chip, ready-reply, and agent text is ignored.
pub fn record_outgoing(
    text: &str,
    chat_guid: &str,
    source: ToneSampleSource,
    sent_ms: i64,
) -> std::io::Result<()> {
    if source != ToneSampleSource::Typed {
        return Ok(());
    }
    record_typed_send(text, chat_guid, sent_ms)
}

/// Record a user-typed send for tone mining (no-op when paused or text too short).
pub fn record_typed_send(text: &str, chat_guid: &str, sent_ms: i64) -> std::io::Result<()> {
    let trimmed = text.trim();
    if trimmed.chars().count() < MIN_MINE_CHARS {
        return Ok(());
    }
    let mut profile = load_tone();
    if profile.mining_paused {
        return Ok(());
    }

    let stored = redact_digit_otps(trimmed);
    profile.examples.push(ToneSample {
        text: stored,
        chat_guid: chat_guid.to_string(),
        sent_ms,
        source: ToneSampleSource::Typed,
    });
    if profile.examples.len() > EXAMPLES_CAP {
        let drop = profile.examples.len() - EXAMPLES_CAP;
        profile.examples.drain(0..drop);
    }
    profile.sample_count = profile.sample_count.saturating_add(1);
    let computed = compute_mined_from_examples(&profile.examples);
    profile.dimensions = light_merge_dims(&profile.dimensions, &computed, profile.examples.len());
    profile.updated_ms = now_ms();
    save_tone(&profile)
}

fn redact_digit_otps(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let run = i - start;
            if (5..=8).contains(&run) {
                out.push_str("[code]");
            } else {
                for j in start..i {
                    out.push(chars[j]);
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

const SLANG_TOKENS: &[&str] = &[
    "gonna", "wanna", "gotta", "kinda", "sorta", "lol", "lmao", "omg", "imo", "tbh", "ngl", "fr",
    "btw", "idk", "rn", "ya", "yep", "nah", "tho", "bc", "cuz", "pls", "plz", "thx", "ty", "sup",
    "heya", "heyaa",
];

fn compute_mined_from_examples(examples: &[ToneSample]) -> ToneDimensions {
    let texts: Vec<&str> = examples
        .iter()
        .map(|e| e.text.as_str())
        .filter(|t| !t.trim().is_empty())
        .collect();
    if texts.is_empty() {
        return ToneDimensions::default();
    }

    let n = texts.len() as f64;
    let avg_len: f64 = texts.iter().map(|t| t.chars().count() as f64).sum::<f64>() / n;

    let length = if avg_len < 40.0 {
        "terse (often under ~40 chars)".into()
    } else if avg_len < 120.0 {
        "medium (~40–120 chars)".into()
    } else {
        "long-form (often 120+ chars)".into()
    };

    let mut emoji_msgs = 0u32;
    let mut bang_msgs = 0u32;
    let mut q_msgs = 0u32;
    let mut slang_hits = 0u32;
    let mut word_count = 0u32;
    let mut formal_hits = 0u32;
    let mut informal_hits = 0u32;

    for text in &texts {
        let lower = text.to_lowercase();
        let em = count_emoji(text);
        if em > 0 {
            emoji_msgs += 1;
        }
        if text.contains("!!") {
            bang_msgs += 1;
        }
        if text.contains("??") {
            q_msgs += 1;
        }
        for token in lower.split(|c: char| !c.is_alphanumeric()) {
            if token.is_empty() {
                continue;
            }
            word_count += 1;
            if SLANG_TOKENS.iter().any(|s| *s == token) {
                slang_hits += 1;
            }
        }
        if lower.contains("please") || lower.contains("thanks") || lower.contains("thank you") {
            formal_hits += 1;
        }
        if lower.starts_with("dear ") {
            formal_hits += 2;
        }
        if SLANG_TOKENS.iter().any(|s| lower.contains(s)) {
            informal_hits += 1;
        }
    }

    let emoji_rate = emoji_msgs as f64 / n;
    let emoji = if emoji_rate < 0.08 {
        "rare emoji".into()
    } else if emoji_rate < 0.35 {
        "occasional emoji".into()
    } else {
        format!("frequent emoji (~{:.0}% of messages)", emoji_rate * 100.0)
    };

    let slang_ratio = if word_count > 0 {
        slang_hits as f64 / word_count as f64
    } else {
        0.0
    };
    let slang = if slang_ratio < 0.02 {
        "little slang".into()
    } else if slang_ratio < 0.08 {
        "some casual slang".into()
    } else {
        "heavy slang / internet shortenings".into()
    };

    let formality = if formal_hits > informal_hits * 2 {
        "more formal (please/thanks, full words)".into()
    } else if informal_hits > formal_hits * 2 {
        "casual / informal".into()
    } else {
        "mixed formality".into()
    };

    let warmth = if bang_msgs as f64 / n > 0.2 || emoji_rate > 0.25 {
        "warm / enthusiastic (emoji or !!)".into()
    } else if q_msgs as f64 / n > 0.15 {
        "curious / question-heavy".into()
    } else {
        "neutral warmth".into()
    };

    let directness = if avg_len < 55.0 {
        "direct and short".into()
    } else if avg_len > 140.0 {
        "indirect / explanatory".into()
    } else {
        "balanced directness".into()
    };

    let openers = mine_edge_phrases(&texts, true);
    let closers = mine_edge_phrases(&texts, false);

    ToneDimensions {
        formality,
        length,
        emoji,
        slang,
        warmth,
        directness,
        openers,
        closers,
        ..Default::default()
    }
}

fn mine_edge_phrases(texts: &[&str], start: bool) -> String {
    use std::collections::HashMap;
    let mut counts: HashMap<String, u32> = HashMap::new();
    for text in texts {
        let phrase = if start {
            first_phrase(text)
        } else {
            last_phrase(text)
        };
        if phrase.len() >= 2 {
            *counts.entry(phrase).or_default() += 1;
        }
    }
    let threshold = (texts.len() as u32).max(1) / 3;
    let mut hits: Vec<(String, u32)> = counts
        .into_iter()
        .filter(|(_, c)| *c >= threshold.max(2))
        .collect();
    hits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    hits.into_iter()
        .take(3)
        .map(|(p, _)| p)
        .collect::<Vec<_>>()
        .join("; ")
}

fn first_phrase(text: &str) -> String {
    let line = text.lines().next().unwrap_or(text).trim();
    line.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn last_phrase(text: &str) -> String {
    let line = text.lines().last().unwrap_or(text).trim();
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.len() <= 3 {
        words.join(" ")
    } else {
        words[words.len() - 3..].join(" ")
    }
}

fn count_emoji(text: &str) -> u32 {
    text.chars()
        .filter(|c| {
            let u = *c as u32;
            (0x1F300..=0x1FAFF).contains(&u)
                || (0x2600..=0x26FF).contains(&u)
                || (0x2700..=0x27BF).contains(&u)
        })
        .count() as u32
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::test_env::TmDataDirGuard;
    use tempfile::tempdir;

    #[test]
    fn redact_otp_runs() {
        assert_eq!(
            redact_digit_otps("Your code is 483920 thanks"),
            "Your code is [code] thanks"
        );
        assert_eq!(redact_digit_otps("year 2024 ok"), "year 2024 ok");
    }

    #[test]
    fn override_wins_in_prompt() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        let mut profile = ToneProfile::default();
        profile.dimensions.formality = "casual".into();
        profile.manual_overrides.formality = Some("formal".into());
        profile.examples.push(ToneSample {
            text: "Hello there friend".into(),
            chat_guid: "c".into(),
            sent_ms: 1,
            source: ToneSampleSource::Typed,
        });
        save_tone(&profile).unwrap();
        let block = tone_prompt_block();
        assert!(block.contains("formality: formal"));
        assert!(!block.contains("formality: casual"));
    }

    #[test]
    fn record_respects_pause_and_min_len() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        record_typed_send("hi", "c", 1).unwrap();
        assert!(load_tone().examples.is_empty());

        set_mining_paused(true).unwrap();
        record_typed_send("hello there friend", "c", 2).unwrap();
        assert!(load_tone().examples.is_empty());

        set_mining_paused(false).unwrap();
        record_typed_send("hello there friend", "c", 3).unwrap();
        assert_eq!(load_tone().examples.len(), 1);
        assert!(load_tone().examples[0].text.contains("friend"));
    }

    #[test]
    fn non_typed_sources_are_not_mined() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        for source in [
            ToneSampleSource::Chip,
            ToneSampleSource::Ready,
            ToneSampleSource::Agent,
        ] {
            record_outgoing("hello there friend", "c", source, 1).unwrap();
        }
        assert!(load_tone().examples.is_empty());
        record_outgoing("hello there friend", "c", ToneSampleSource::Typed, 2).unwrap();
        let profile = load_tone();
        assert_eq!(profile.examples.len(), 1);
        assert_eq!(profile.examples[0].source, ToneSampleSource::Typed);
        assert!(!profile.dimensions.length.is_empty());
    }

    #[test]
    fn mining_does_not_overwrite_overrides() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        set_override("formality", "formal").unwrap();
        set_override("do", "use contractions").unwrap();
        for i in 0..4 {
            record_typed_send("lol gonna wanna grab that later ok", "c", i).unwrap();
        }
        let profile = load_tone();
        assert_eq!(
            profile.manual_overrides.formality.as_deref(),
            Some("formal")
        );
        assert_eq!(
            profile.manual_overrides.do_say.as_deref(),
            Some("use contractions")
        );
        let block = tone_prompt_block();
        assert!(block.contains("formality: formal"));
        assert!(block.contains("do: use contractions"));
        assert!(!profile.dimensions.formality.is_empty());
    }

    #[test]
    fn legacy_json_aliases_load() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        let raw = r#"{
            "mined": {"formality": "casual", "do_phrases": "hey"},
            "overrides": {"formality": "formal", "dont_phrases": ""}
        }"#;
        std::fs::write(tone_path(), raw).unwrap();
        let profile = load_tone();
        assert_eq!(profile.dimensions.formality, "casual");
        assert_eq!(profile.dimensions.do_say, "hey");
        assert_eq!(
            profile.manual_overrides.formality.as_deref(),
            Some("formal")
        );
        assert!(profile.manual_overrides.dont.is_none());
    }

    #[test]
    fn delete_samples_keeps_overrides() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        set_override("warmth", "warm").unwrap();
        record_typed_send("hello there friend", "c", 1).unwrap();
        let profile = delete_samples().unwrap();
        assert!(profile.examples.is_empty());
        assert_eq!(profile.sample_count, 0);
        assert!(profile.dimensions.formality.is_empty());
        assert_eq!(profile.manual_overrides.warmth.as_deref(), Some("warm"));
    }

    #[test]
    fn backfill_adds_samples_and_keeps_overrides() {
        let dir = tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        set_override("formality", "formal").unwrap();
        let msgs = [
            ("c1", "hey what’s up tonight", 10_i64),
            ("c1", "sounds good, see you then", 11),
            ("c2", "running a few mins late sorry", 12),
            ("c2", "on my way now", 13),
            ("c3", "123456", 14), // OTP-ish skip
        ];
        let r = backfill_from_outgoing(
            msgs.iter().map(|(c, t, s)| (*c, *t, *s)),
            40,
        )
        .unwrap();
        assert_eq!(r.added, 4);
        assert_eq!(r.profile.examples.len(), 4);
        assert_eq!(
            r.profile.manual_overrides.formality.as_deref(),
            Some("formal")
        );
        assert!(!r.profile.dimensions.length.is_empty());
    }
}
