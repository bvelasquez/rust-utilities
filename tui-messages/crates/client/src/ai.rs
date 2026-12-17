//! OpenAI-compatible chat completions client for thread analysis.

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::Client as HttpClient;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::AiConfig;
use crate::error::{ClientError, Result};

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// Brief / Feel hard deadline. Captioning a few photos happens first, so the
/// shell `AI_LOADING_WATCHDOG` is longer than this single-request timeout.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);
/// One vision caption call. Failures fall back to attachment metadata.
const CAPTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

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

/// One turn in an OpenAI-compatible chat/completions request.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".into(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".into(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".into(),
            content: content.into(),
        }
    }
}

/// OpenAI content part. Text-only calls keep a plain string; vision uses parts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageUrl {
    pub url: String,
}

/// User content is either a string or multimodal parts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ChatContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// Build the chat/completions body for one image caption request.
pub fn vision_caption_request(model: &str, data_url: &str) -> serde_json::Value {
    json!({
        "model": model,
        "temperature": 0.2,
        "max_tokens": 220,
        "messages": [
            {
                "role": "system",
                "content": "Describe this image for a text-message assistant. In 1–3 short sentences, say what is visible: people, objects, setting, and any readable text. Do not invent details that are not in the image."
            },
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": "Caption this photo from a conversation." },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }
        ]
    })
}

/// `data:image/jpeg;base64,...` for a vision request.
pub fn jpeg_data_url(jpeg: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(jpeg);
    format!("data:image/jpeg;base64,{b64}")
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
                    // Keep thinking short — uncapped reasoning was hanging the strip.
                    reasoning_effort: Some("low"),
                    json_object: true,
                },
            )
            .await?;
        parse_analysis_json(&content)
    }

    /// Interpretive feel/direction reading (slightly warmer sampling).
    ///
    /// No `max_tokens` cap — reasoning models burn budget on thinking and were
    /// truncating the JSON mid-object (`EOF while parsing`). `reasoning_effort`
    /// low keeps wall-clock time bounded without starving the JSON body.
    pub async fn analyze_feel(&self, system_prompt: &str, user_prompt: &str) -> Result<ThreadFeel> {
        let content = self
            .chat_completion_json(
                &self.model,
                system_prompt,
                user_prompt,
                CompletionOpts {
                    max_tokens: None,
                    temperature: 0.45,
                    reasoning_effort: Some("low"),
                    json_object: true,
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
                    json_object: true,
                },
            )
            .await?;
        parse_draft_critique_json(&content)
    }

    /// Caption one JPEG via a vision chat completion. Returns plain prose.
    pub async fn caption_image(&self, jpeg: &[u8]) -> Result<String> {
        if jpeg.is_empty() {
            return Err(ClientError::Decode("caption image empty".into()));
        }
        let data_url = jpeg_data_url(jpeg);
        let body = vision_caption_request(&self.model, &data_url);
        let url = format!("{}/chat/completions", self.base_url);
        let resp = self
            .http
            .post(&url)
            .timeout(CAPTION_TIMEOUT)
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
            .ok_or_else(|| ClientError::Decode("AI caption missing content".into()))?;
        let caption = content.trim().to_string();
        if caption.is_empty() {
            return Err(ClientError::Decode("AI caption empty".into()));
        }
        Ok(caption)
    }

    /// Multi-turn prose completion (no JSON schema). Used by AI Coach follow-ups.
    pub async fn chat_completion(
        &self,
        messages: &[ChatMessage],
        temperature: f32,
    ) -> Result<String> {
        self.chat_completion_messages(
            &self.model,
            messages,
            CompletionOpts {
                max_tokens: None,
                temperature,
                reasoning_effort: None,
                json_object: false,
            },
        )
        .await
    }

    async fn chat_completion_json(
        &self,
        model: &str,
        system_prompt: &str,
        user_prompt: &str,
        opts: CompletionOpts,
    ) -> Result<String> {
        let messages = [
            ChatMessage::system(system_prompt),
            ChatMessage::user(user_prompt),
        ];
        self.chat_completion_messages(
            model,
            &messages,
            CompletionOpts {
                json_object: true,
                ..opts
            },
        )
        .await
    }

    async fn chat_completion_messages(
        &self,
        model: &str,
        messages: &[ChatMessage],
        opts: CompletionOpts,
    ) -> Result<String> {
        if messages.is_empty() {
            return Err(ClientError::Decode("AI messages empty".into()));
        }
        let url = format!("{}/chat/completions", self.base_url);
        let mut body = json!({
            "model": model,
            "temperature": opts.temperature,
            "messages": messages,
        });
        if opts.json_object {
            body["response_format"] = json!({ "type": "json_object" });
        }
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

    let (summary, leaked) = split_prose_json_leak(&extract_summary(&value));
    let mut suggested_replies: Vec<String> = extract_string_list(value.get("suggested_replies"))
        .into_iter()
        .take(3)
        .collect();
    let mut facts = extract_facts(value.get("facts"));
    let mut user_facts = extract_facts(value.get("user_facts"));
    let mut needs_reply = extract_bool(&value, "needs_reply");
    let mut pace = normalize_pace(&extract_field_text(&value, "pace"));
    let mut timing_note = extract_field_text(&value, "timing_note");

    // Models often forget to close the summary string and keep writing sibling
    // keys inside it. Recover those fields when top-level ones were left empty.
    if let Some(extra) = leaked.as_ref().and_then(|body| parse_leaked_object(body)) {
        if suggested_replies.is_empty() {
            suggested_replies = extract_string_list(extra.get("suggested_replies"))
                .into_iter()
                .take(3)
                .collect();
        }
        if facts.is_empty() {
            facts = extract_facts(extra.get("facts"));
        }
        if user_facts.is_empty() {
            user_facts = extract_facts(extra.get("user_facts"));
        }
        if pace.is_empty() {
            pace = normalize_pace(&extract_field_text(&extra, "pace"));
        }
        if timing_note.is_empty() {
            timing_note = extract_field_text(&extra, "timing_note");
        }
        if !needs_reply && extra.get("needs_reply").is_some() {
            needs_reply = extract_bool(&extra, "needs_reply");
        }
    }

    let summary = if looks_like_schema_dump(&summary) {
        String::new()
    } else {
        summary
    };

    Ok(ThreadAnalysis {
        summary,
        suggested_replies,
        facts,
        user_facts,
        needs_reply,
        pace,
        timing_note,
    })
}

struct CompletionOpts {
    max_tokens: Option<u32>,
    temperature: f32,
    reasoning_effort: Option<&'static str>,
    json_object: bool,
}

pub fn parse_feel_json(raw: &str) -> Result<ThreadFeel> {
    let stripped = strip_json_fences(raw);
    let value: serde_json::Value = serde_json::from_str(stripped).map_err(|e| {
        let preview: String = stripped
            .chars()
            .rev()
            .take(80)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        ClientError::Decode(format!("AI feel JSON: {e} (ends with …{preview})"))
    })?;

    let (direction, leak_a) = split_prose_json_leak(&extract_field_text(&value, "direction"));
    let (climate, leak_b) = split_prose_json_leak(&extract_field_text(&value, "climate"));
    let (their_read, leak_c) = split_prose_json_leak(&extract_field_text(&value, "their_read"));
    let (reply_posture, leak_d) =
        split_prose_json_leak(&extract_field_text(&value, "reply_posture"));
    let leaked = leak_a.or(leak_b).or(leak_c).or(leak_d);

    let mut undercurrents = extract_string_list(value.get("undercurrents"))
        .into_iter()
        .take(6)
        .collect::<Vec<_>>();
    let mut suggested_replies = extract_string_list(value.get("suggested_replies"))
        .into_iter()
        .take(3)
        .collect::<Vec<_>>();
    let mut user_facts = extract_facts(value.get("user_facts"));
    let mut needs_reply = extract_bool(&value, "needs_reply");
    let mut pace = normalize_pace(&extract_field_text(&value, "pace"));
    let mut timing_note = extract_field_text(&value, "timing_note");

    if let Some(extra) = leaked.as_ref().and_then(|body| parse_leaked_object(body)) {
        if undercurrents.is_empty() {
            undercurrents = extract_string_list(extra.get("undercurrents"))
                .into_iter()
                .take(6)
                .collect();
        }
        if suggested_replies.is_empty() {
            suggested_replies = extract_string_list(extra.get("suggested_replies"))
                .into_iter()
                .take(3)
                .collect();
        }
        if user_facts.is_empty() {
            user_facts = extract_facts(extra.get("user_facts"));
        }
        if pace.is_empty() {
            pace = normalize_pace(&extract_field_text(&extra, "pace"));
        }
        if timing_note.is_empty() {
            timing_note = extract_field_text(&extra, "timing_note");
        }
        if !needs_reply && extra.get("needs_reply").is_some() {
            needs_reply = extract_bool(&extra, "needs_reply");
        }
    }

    Ok(ThreadFeel {
        direction: scrub_if_schema_dump(direction),
        climate: scrub_if_schema_dump(climate),
        their_read: scrub_if_schema_dump(their_read),
        undercurrents,
        reply_posture: scrub_if_schema_dump(reply_posture),
        suggested_replies,
        user_facts,
        needs_reply,
        pace,
        timing_note,
    })
}

/// Strip sibling JSON keys that models sometimes append inside a prose field.
/// Safe to run on cached briefs that were saved before this guard existed.
pub fn scrub_json_leak(prose: &str) -> String {
    let (clean, _) = split_prose_json_leak(prose);
    scrub_if_schema_dump(clean)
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
    let s = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match s.as_str() {
        "reply_soon" | "replysoon" => "reply_soon".into(),
        "can_wait" | "canwait" => "can_wait".into(),
        "let_settle" | "letsettle" | "settle" => "let_settle".into(),
        "their_move" | "theirmove" | "waiting" => "their_move".into(),
        "ok" | "okay" | "fine" => "ok".into(),
        "" => String::new(),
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

/// Markers that mean the model kept writing the JSON object inside a string field.
/// Each entry is (needle_in_prose, recovery_key_prefix_to_keep).
const JSON_LEAK_MARKERS: &[(&str, &str)] = &[
    ("\", \"suggested_replies\"", "\"suggested_replies\""),
    ("\",\"suggested_replies\"", "\"suggested_replies\""),
    ("\", \"facts\"", "\"facts\""),
    ("\",\"facts\"", "\"facts\""),
    ("\", \"user_facts\"", "\"user_facts\""),
    ("\",\"user_facts\"", "\"user_facts\""),
    ("\"], \"user_facts\"", "\"user_facts\""),
    ("\"],\"user_facts\"", "\"user_facts\""),
    ("\", \"needs_reply\"", "\"needs_reply\""),
    ("\",\"needs_reply\"", "\"needs_reply\""),
    ("\", \"pace\"", "\"pace\""),
    ("\",\"pace\"", "\"pace\""),
    ("\", \"timing_note\"", "\"timing_note\""),
    ("\",\"timing_note\"", "\"timing_note\""),
    ("\", \"undercurrents\"", "\"undercurrents\""),
    ("\",\"undercurrents\"", "\"undercurrents\""),
    ("\", \"direction\"", "\"direction\""),
    ("\", \"climate\"", "\"climate\""),
    ("\", \"their_read\"", "\"their_read\""),
    ("\", \"reply_posture\"", "\"reply_posture\""),
    ("\", \"summary\"", "\"summary\""),
];

fn split_prose_json_leak(text: &str) -> (String, Option<String>) {
    let mut best: Option<(usize, &'static str)> = None;
    for &(needle, key) in JSON_LEAK_MARKERS {
        if let Some(i) = text.find(needle) {
            if best.map(|(bi, _)| i < bi).unwrap_or(true) {
                best = Some((i, key));
            }
        }
    }

    let Some((i, key)) = best else {
        return (text.to_string(), None);
    };

    let prose = text[..i]
        .trim_end()
        .trim_end_matches('\\')
        .trim_end()
        .to_string();
    let region = &text[i..];
    let leak = match region.find(key) {
        Some(at) => Some(region[at..].to_string()),
        None => Some(format!("{key}{region}")),
    };
    (prose, leak)
}

fn scrub_if_schema_dump(text: String) -> String {
    if looks_like_schema_dump(&text) {
        String::new()
    } else {
        text
    }
}

fn looks_like_schema_dump(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    // Raw object/array dumped into the strip.
    if (t.starts_with('{') || t.starts_with('['))
        && (t.contains("\"category\"")
            || t.contains("\"suggested_replies\"")
            || t.contains("\"user_facts\"")
            || t.contains("\"needs_reply\""))
    {
        return true;
    }
    // Sibling keys / fact rows visible as plain text.
    let has_category = t.contains("\"category\":") || t.contains("\"category\" :");
    let has_schema_key = t.contains("\"suggested_replies\"")
        || t.contains("\"user_facts\"")
        || t.contains("\"needs_reply\"")
        || t.contains("\"timing_note\"")
        || (t.contains("\"text\":") && t.contains("\"category\""));
    has_category && has_schema_key
}

fn parse_leaked_object(body: &str) -> Option<serde_json::Value> {
    let repaired = repair_truncated_json_object(body);
    serde_json::from_str(&repaired).ok()
}

/// Wrap a truncated `{ "key": ...` fragment and close open strings / brackets.
fn repair_truncated_json_object(body: &str) -> String {
    let mut out = String::from("{");
    out.push_str(body.trim_start());

    let trimmed = out.trim_end();
    if trimmed.ends_with(':') {
        out.push_str("null");
    }

    let mut in_string = false;
    let mut escape = false;
    let mut stack: Vec<char> = Vec::new();
    for c in out.chars() {
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => stack.push(c),
            '}' if stack.last() == Some(&'{') => {
                stack.pop();
            }
            ']' if stack.last() == Some(&'[') => {
                stack.pop();
            }
            _ => {}
        }
    }
    if in_string {
        out.push('"');
    }
    while let Some(open) = stack.pop() {
        out.push(if open == '{' { '}' } else { ']' });
    }
    out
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
    fn chat_message_roles() {
        assert_eq!(ChatMessage::system("s").role, "system");
        assert_eq!(ChatMessage::user("u").role, "user");
        assert_eq!(ChatMessage::assistant("a").role, "assistant");
    }

    #[test]
    fn vision_caption_request_uses_image_parts() {
        let body = vision_caption_request("vision-model", "data:image/jpeg;base64,abc");
        assert_eq!(body["model"], "vision-model");
        let content = &body["messages"][1]["content"];
        assert!(content.is_array());
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(content[1]["image_url"]["url"], "data:image/jpeg;base64,abc");
        let parts: ChatContent = serde_json::from_value(content.clone()).unwrap();
        match parts {
            ChatContent::Parts(parts) => {
                assert!(matches!(parts[1], ContentPart::ImageUrl { .. }));
            }
            ChatContent::Text(_) => panic!("expected content parts"),
        }
    }

    #[test]
    fn jpeg_data_url_prefixes_base64() {
        let url = jpeg_data_url(b"hi");
        assert!(url.starts_with("data:image/jpeg;base64,"));
        assert!(url.ends_with("aGk="));
    }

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

    #[test]
    fn parse_analysis_strips_json_leak_inside_summary() {
        // Model closed the prose with an escaped quote then kept writing sibling keys
        // inside the summary string (and truncated mid timing_note).
        let raw = r#"{
            "summary": "* Ball is in her court.\", \"suggested_replies\": [], \"facts\": [{\"text\": \"Works a job with an office; in December goes in 8am to noon\", \"category\": \"work\"}, {\"text\": \"Toured UC Davis\", \"category\": \"interest\"}], \"user_facts\": [{\"text\": \"Lives in California\", \"category\": \"location\"}], \"needs_reply\": false, \"pace\": \"their_move\", \"timing_note\":"
        }"#;
        let a = parse_analysis_json(raw).unwrap();
        assert_eq!(a.summary, "* Ball is in her court.");
        assert!(!a.summary.contains("suggested_replies"));
        assert!(!a.summary.contains("\"category\""));
        assert_eq!(a.facts.len(), 2);
        assert!(a.facts[0].text.contains("office"));
        assert_eq!(a.user_facts.len(), 1);
        assert_eq!(a.pace, "their_move");
        assert!(!a.needs_reply);
    }

    #[test]
    fn scrub_json_leak_cleans_cached_contaminated_brief() {
        let contaminated = concat!(
            "* She toured UC Davis and loved it.\n",
            "* Ball's in her court, nothing to answer yet.",
            "\", \"suggested_replies\": [], \"facts\": [{\"text\": \"Toured UC Davis\", \"category\": \"interest\"}], ",
            "\"user_facts\": [], \"needs_reply\": false, \"pace\": \"their_move\", \"timing_note\":"
        );
        let clean = scrub_json_leak(contaminated);
        assert!(clean.contains("UC Davis"));
        assert!(clean.contains("Ball's in her court"));
        assert!(!clean.contains("suggested_replies"));
        assert!(!clean.contains("\"category\""));
        assert!(!clean.contains("timing_note"));
    }
}
