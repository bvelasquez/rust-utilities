//! OpenAI-compatible chat completions client for thread analysis.

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::Client as HttpClient;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::AiConfig;
use crate::error::{ClientError, Result};

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Feel + brief can run long on reasoning models once max_tokens is uncapped.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiFact {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThreadAnalysis {
    pub summary: String,
    #[serde(default)]
    pub suggested_replies: Vec<String>,
    /// Durable facts about the chat / other person.
    #[serde(default)]
    pub facts: Vec<AiFact>,
    /// Durable facts about Me (the local user) for the personal dossier.
    #[serde(default)]
    pub user_facts: Vec<AiFact>,
    /// Whether the latest open loop likely expects a reply.
    #[serde(default)]
    pub needs_reply: bool,
    /// reply_soon | can_wait | let_settle | their_move | ok
    #[serde(default)]
    pub pace: String,
    /// One-line continue vs settle guidance.
    #[serde(default)]
    pub timing_note: String,
}

/// Interpretive reading of a thread: feel, direction, possible motives.
/// Speculative by design — hedges belong in the prose, not as hard facts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ThreadFeel {
    /// Where the conversation seems headed (arc / open loop).
    pub direction: String,
    /// Current emotional / relational temperature.
    pub climate: String,
    /// Beats about the other person's possible meaning, emotion, motivation.
    pub their_read: String,
    /// Short hedged undercurrents (optional).
    #[serde(default)]
    pub undercurrents: Vec<String>,
    /// How to show up if replying — posture, not a scripted reply.
    pub reply_posture: String,
    /// Example replies matching the feel (ready to send).
    #[serde(default)]
    pub suggested_replies: Vec<String>,
    /// Durable facts about Me revealed or reinforced in this window.
    #[serde(default)]
    pub user_facts: Vec<AiFact>,
    /// Whether their last move expects a response.
    #[serde(default)]
    pub needs_reply: bool,
    /// reply_soon | can_wait | let_settle | their_move | ok
    #[serde(default)]
    pub pace: String,
    /// Continue vs settle given cadence + reactions.
    #[serde(default)]
    pub timing_note: String,
}

/// Pre-send critique of the composer's draft against the recent thread.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct DraftCritique {
    /// 1–10 overall send-worthiness.
    pub score: u8,
    /// short label: good / ok / risky / bad
    pub fit: String,
    /// One-line overall take.
    pub summary: String,
    /// Spelling, grammar, tone, factual/context issues.
    #[serde(default)]
    pub issues: Vec<String>,
    /// Improved draft the user may apply; empty if the original is fine.
    #[serde(default)]
    pub rewrite: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Debug, Deserialize)]
struct CompletionsResponse {
    choices: Vec<Choice>,
}

#[derive(Debug, Deserialize)]
struct Choice {
    message: ChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChoiceMessage {
    content: Option<String>,
}

#[derive(Clone)]
pub struct AiClient {
    http: HttpClient,
    base_url: String,
    api_key: String,
    model: String,
}

impl AiClient {
    pub fn from_config(ai: &AiConfig) -> Result<Self> {
        let api_key = ai.resolve_api_key()?;
        let base_url = ai.effective_base_url().trim_end_matches('/').to_string();
        let model = ai.effective_model();
        let http = HttpClient::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| ClientError::Network(e.to_string()))?;
        Ok(Self {
            http,
            base_url,
            api_key,
            model,
        })
    }

    pub async fn analyze_thread(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<ThreadAnalysis> {
        let content = self
            .chat_completion_json(
                &self.model,
                system_prompt,
                user_prompt,
                CompletionOpts {
                    max_tokens: None,
                    temperature: 0.2,
                    reasoning_effort: None,
                },
            )
            .await?;
        parse_analysis_json(&content)
    }

    /// Interpretive feel/direction reading (slightly warmer sampling).
    ///
    /// No `max_tokens` cap — reasoning models burn budget on thinking and were
    /// truncating the JSON mid-object (`EOF while parsing`).
    pub async fn analyze_feel(
        &self,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<ThreadFeel> {
        let content = self
            .chat_completion_json(
                &self.model,
                system_prompt,
                user_prompt,
                CompletionOpts {
                    max_tokens: None,
                    temperature: 0.45,
                    reasoning_effort: None,
                },
            )
            .await?;
        parse_feel_json(&content)
    }

    /// Critique a draft reply. Uses `model` (typically the faster draft_model).
    pub async fn critique_draft(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
    ) -> Result<DraftCritique> {
        let content = self
            .chat_completion_json(
                model,
                system_prompt,
                user_prompt,
                CompletionOpts {
                    max_tokens: Some(220),
                    temperature: 0.2,
                    reasoning_effort: Some("low"),
                },
            )
            .await?;
        parse_draft_critique_json(&content)
    }

    async fn chat_completion_json(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
        opts: CompletionOpts,
    ) -> Result<String> {
        let url = format!("{}/chat/completions", self.base_url);
        let mut body = json!({
            "model": model,
            "temperature": opts.temperature,
            "response_format": { "type": "json_object" },
            "messages": [
                ChatMessage { role: "system".into(), content: system_prompt.into() },
                ChatMessage { role: "user".into(), content: user_prompt.into() },
            ],
        });
        if let Some(max) = opts.max_tokens {
            body["max_tokens"] = json!(max);
        }
        if let Some(effort) = opts.reasoning_effort {
            // Hint for reasoning models on short draft critiques (ignored when unsupported).
            body["reasoning_effort"] = json!(effort);
        }

        let resp = self
            .http
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", self.api_key))
            .json(&body)
            .send()
            .await
            .map_err(map_reqwest)?;

        let status = resp.status();
        let bytes = resp.bytes().await.map_err(map_reqwest)?;
        if !status.is_success() {
            let preview = String::from_utf8_lossy(&bytes);
            let short = preview.chars().take(160).collect::<String>();
            return Err(ClientError::Network(format!(
                "AI HTTP {}: {short}",
                status.as_u16()
            )));
        }

        let parsed: CompletionsResponse =
            serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))?;
        let content = parsed
            .choices
            .first()
            .and_then(|c| c.message.content.clone())
            .ok_or_else(|| ClientError::Decode("AI response missing content".into()))?;
        if content.trim().is_empty() {
            return Err(ClientError::Decode("AI response empty content".into()));
        }
        Ok(content)
    }
}

pub fn parse_analysis_json(raw: &str) -> Result<ThreadAnalysis> {
    // Parse via Value first so duplicate keys (models often repeat "summary")
    // keep the last value instead of failing struct Deserialize.
    let value: serde_json::Value = serde_json::from_str(strip_json_fences(raw))
        .map_err(|e| ClientError::Decode(format!("AI JSON: {e}")))?;

    let summary = extract_summary(&value);
    let suggested_replies = extract_string_list(value.get("suggested_replies"))
        .into_iter()
        .take(3)
        .collect();
    let facts = extract_facts(value.get("facts"));
    let user_facts = extract_facts(value.get("user_facts"));

    Ok(ThreadAnalysis {
        summary,
        suggested_replies,
        facts,
        user_facts,
        needs_reply: extract_bool(&value, "needs_reply"),
        pace: normalize_pace(&extract_field_text(&value, "pace")),
        timing_note: extract_field_text(&value, "timing_note"),
    })
}

struct CompletionOpts {
    max_tokens: Option<u32>,
    temperature: f32,
    reasoning_effort: Option<&'static str>,
}

pub fn parse_feel_json(raw: &str) -> Result<ThreadFeel> {
    let stripped = strip_json_fences(raw);
    let value: serde_json::Value = serde_json::from_str(stripped).map_err(|e| {
        let preview: String = stripped.chars().rev().take(80).collect::<String>().chars().rev().collect();
        ClientError::Decode(format!(
            "AI feel JSON: {e} (ends with …{preview})"
        ))
    })?;

    Ok(ThreadFeel {
        direction: extract_field_text(&value, "direction"),
        climate: extract_field_text(&value, "climate"),
        their_read: extract_field_text(&value, "their_read"),
        undercurrents: extract_string_list(value.get("undercurrents"))
            .into_iter()
            .take(6)
            .collect(),
        reply_posture: extract_field_text(&value, "reply_posture"),
        suggested_replies: extract_string_list(value.get("suggested_replies"))
            .into_iter()
            .take(3)
            .collect(),
        user_facts: extract_facts(value.get("user_facts")),
        needs_reply: extract_bool(&value, "needs_reply"),
        pace: normalize_pace(&extract_field_text(&value, "pace")),
        timing_note: extract_field_text(&value, "timing_note"),
    })
}

fn extract_bool(value: &serde_json::Value, key: &str) -> bool {
    match value.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "1")
        }
        Some(serde_json::Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    }
}

fn normalize_pace(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase().replace('-', "_").replace(' ', "_");
    match s.as_str() {
        "reply_soon" | "replysoon" => "reply_soon".into(),
        "can_wait" | "canwait" => "can_wait".into(),
        "let_settle" | "letsettle" | "settle" => "let_settle".into(),
        "their_move" | "theirmove" | "waiting" => "their_move".into(),
        "ok" | "okay" | "fine" => "ok".into(),
        other if other.is_empty() => String::new(),
        other => other.to_string(),
    }
}

fn extract_field_text(value: &serde_json::Value, key: &str) -> String {
    match value.get(key) {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn extract_summary(value: &serde_json::Value) -> String {
    match value.get("summary") {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn extract_string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(serde_json::Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn extract_facts(value: Option<&serde_json::Value>) -> Vec<AiFact> {
    let Some(serde_json::Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| {
            let text = v
                .get("text")
                .and_then(|t| t.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let category = v
                .get("category")
                .and_then(|c| c.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            Some(AiFact {
                text: text.to_string(),
                category,
            })
        })
        .collect()
}

fn strip_json_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .map(|s| s.strip_suffix("```").unwrap_or(s).trim())
        .unwrap_or(trimmed)
}

pub fn parse_draft_critique_json(raw: &str) -> Result<DraftCritique> {
    let value: serde_json::Value = serde_json::from_str(strip_json_fences(raw))
        .map_err(|e| ClientError::Decode(format!("AI draft JSON: {e}")))?;

    let score = value
        .get("score")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_f64().map(|f| f.round() as u64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        })
        .unwrap_or(5)
        .clamp(1, 10) as u8;

    let fit = value
        .get("fit")
        .and_then(|v| v.as_str())
        .unwrap_or("ok")
        .trim()
        .to_ascii_lowercase();
    let fit = match fit.as_str() {
        "good" | "ok" | "risky" | "bad" => fit,
        other if other.contains("good") => "good".into(),
        other if other.contains("risk") => "risky".into(),
        other if other.contains("bad") => "bad".into(),
        _ => "ok".into(),
    };

    let summary = value
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let issues = extract_string_list(value.get("issues"));

    let rewrite = value
        .get("rewrite")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    Ok(DraftCritique {
        score,
        fit,
        summary,
        issues,
        rewrite,
    })
}

fn map_reqwest(err: reqwest::Error) -> ClientError {
    if err.is_timeout() {
        ClientError::Timeout
    } else {
        ClientError::Network(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_analysis_happy_path() {
        let raw = r#"{
            "summary": "Planning dinner Friday.",
            "suggested_replies": ["Sounds good!", "What time?", ""],
            "facts": [
                {"text": "Friday dinner", "category": "plan"},
                {"text": "  "}
            ]
        }"#;
        let a = parse_analysis_json(raw).unwrap();
        assert_eq!(a.summary, "Planning dinner Friday.");
        assert_eq!(a.suggested_replies, vec!["Sounds good!", "What time?"]);
        assert_eq!(a.facts.len(), 1);
        assert_eq!(a.facts[0].text, "Friday dinner");
    }

    #[test]
    fn parse_analysis_strips_fences() {
        let raw = "```json\n{\"summary\":\"Hi\",\"suggested_replies\":[],\"facts\":[]}\n```";
        let a = parse_analysis_json(raw).unwrap();
        assert_eq!(a.summary, "Hi");
    }

    #[test]
    fn parse_analysis_duplicate_summary_keeps_last() {
        let raw = r#"{
            "summary": "first draft",
            "suggested_replies": ["Ok"],
            "facts": [],
            "summary": "* final beat one\n* final beat two"
        }"#;
        let a = parse_analysis_json(raw).unwrap();
        assert!(a.summary.contains("final beat"), "got {:?}", a.summary);
        assert!(!a.summary.contains("first draft"));
        assert_eq!(a.suggested_replies, vec!["Ok"]);
    }

    #[test]
    fn parse_analysis_summary_array() {
        let raw = r#"{"summary":["* one","* two"],"suggested_replies":[],"facts":[]}"#;
        let a = parse_analysis_json(raw).unwrap();
        assert_eq!(a.summary, "* one\n* two");
    }

    #[test]
    fn parse_draft_critique_happy() {
        let raw = r#"{
            "score": 8,
            "fit": "good",
            "summary": "Clear and on-topic.",
            "issues": ["Minor: 'teh' → 'the'"],
            "rewrite": "Looks good, thanks!"
        }"#;
        let d = parse_draft_critique_json(raw).unwrap();
        assert_eq!(d.score, 8);
        assert_eq!(d.fit, "good");
        assert_eq!(d.issues.len(), 1);
        assert_eq!(d.rewrite.as_deref(), Some("Looks good, thanks!"));
    }

    #[test]
    fn parse_feel_happy() {
        let raw = r#"{
            "direction": "Seeking closeness after a quiet stretch.",
            "climate": "Warm but a little guarded.",
            "their_read": "* Likely testing whether you still care\\n* Soft bid for attention",
            "undercurrents": ["Might be lonely without saying so"],
            "reply_posture": "Match warmth; avoid interrogating.",
            "suggested_replies": ["Been thinking about you too", "How's your week going?"],
            "user_facts": [{"text": "Prefers short check-ins", "category": "style"}]
        }"#;
        let f = parse_feel_json(raw).unwrap();
        assert!(f.direction.contains("closeness"));
        assert!(f.climate.contains("Warm"));
        assert_eq!(f.undercurrents.len(), 1);
        assert!(f.reply_posture.contains("warmth"));
        assert_eq!(f.suggested_replies.len(), 2);
        assert_eq!(f.user_facts.len(), 1);
    }
}
