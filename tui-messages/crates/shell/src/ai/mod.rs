//! Thread AI: prompts, analysis orchestration helpers, and facts persistence.

mod cache;
mod facts;
mod prompt;

pub use cache::{
    load_feel_if_fingerprint, load_if_fingerprint, save_analysis, save_feel, CachedAnalysis,
    CachedFeel,
};
pub use facts::{load_facts, merge_and_save_facts, FactRecord};
pub use prompt::{
    build_draft_user_prompt, build_feel_user_prompt, build_user_prompt, DRAFT_SYSTEM_PROMPT,
    FEEL_SYSTEM_PROMPT, SYSTEM_PROMPT,
};

use tm_client::{AiClient, AiConfig, DraftCritique, ThreadAnalysis, ThreadFeel};
use tm_proto::Message;

/// Which reading the AI strip is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AiStripMode {
    /// Practical commentary + reply chips + facts merge.
    #[default]
    Brief,
    /// Feel / direction / possible meaning behind their messages.
    Feel,
}

impl AiStripMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brief => "Brief",
            Self::Feel => "Feel",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DraftReviewState {
    pub loading: bool,
    pub generation: u64,
    pub model: String,
    pub score: Option<u8>,
    pub fit: String,
    pub summary: String,
    pub issues: Vec<String>,
    pub rewrite: Option<String>,
    pub error: Option<String>,
}

impl DraftReviewState {
    pub fn clear_result(&mut self) {
        self.score = None;
        self.fit.clear();
        self.summary.clear();
        self.issues.clear();
        self.rewrite = None;
        self.error = None;
    }
}

#[derive(Debug, Clone, Default)]
pub struct AiSession {
    /// Sticky strip visible (collapsed when false).
    pub strip_visible: bool,
    /// Brief commentary vs feel/direction reading.
    pub strip_mode: AiStripMode,
    /// In-flight / last result for the open chat.
    pub chat_guid: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub summary: String,
    pub suggested_replies: Vec<String>,
    /// Feel-mode formatted body (shown instead of summary when mode is Feel).
    pub feel_summary: String,
    /// Lines scrolled into the wrapped summary (mouse wheel on the strip).
    pub summary_scroll: usize,
    /// Fingerprint of last analyzed message window (newest guid + count).
    pub last_fingerprint: Option<String>,
    pub feel_fingerprint: Option<String>,
    pub generation: u64,
    /// On-demand composer draft critique (Ctrl-G).
    pub draft_review: DraftReviewState,
}

impl AiSession {
    pub fn from_config(ai: Option<&AiConfig>) -> Self {
        Self {
            strip_visible: ai.map(|a| a.strip_visible).unwrap_or(true),
            ..Default::default()
        }
    }

    pub fn clear_display(&mut self) {
        self.summary.clear();
        self.suggested_replies.clear();
        self.feel_summary.clear();
        self.error = None;
        self.loading = false;
        self.summary_scroll = 0;
        self.last_fingerprint = None;
        self.feel_fingerprint = None;
    }

    pub fn display_summary(&self) -> &str {
        match self.strip_mode {
            AiStripMode::Brief => self.summary.as_str(),
            AiStripMode::Feel => self.feel_summary.as_str(),
        }
    }

    pub fn apply_cached(&mut self, cached: &CachedAnalysis) {
        self.summary = normalize_model_text(&cached.summary);
        self.suggested_replies = cached
            .suggested_replies
            .iter()
            .map(|s| normalize_model_text(s))
            .collect();
        self.last_fingerprint = Some(cached.fingerprint.clone());
        self.error = None;
        self.loading = false;
        // Latest beats are at the bottom (chronological); follow them on restore.
        self.pin_summary_to_end();
    }

    pub fn apply_cached_feel(&mut self, cached: &CachedFeel) {
        self.feel_summary = normalize_model_text(&cached.summary);
        self.feel_fingerprint = Some(cached.fingerprint.clone());
        self.error = None;
        self.loading = false;
        self.pin_summary_to_end();
    }

    /// Pin the strip viewport to the newest commentary (clamped at draw time).
    pub fn pin_summary_to_end(&mut self) {
        self.summary_scroll = usize::MAX;
    }

    pub fn scroll_summary(&mut self, delta: i32, max_scroll: usize) {
        let current = self.summary_scroll.min(max_scroll);
        if delta < 0 {
            self.summary_scroll = current.saturating_sub((-delta) as usize);
        } else {
            self.summary_scroll = (current + delta as usize).min(max_scroll);
        }
    }
}

/// Models sometimes embed literal `\n` sequences instead of real newlines.
/// Normalize those (and CR) so UI / TUI wrapping can split reliably.
pub fn normalize_model_text(s: &str) -> String {
    let mut out = s.replace("\r\n", "\n").replace('\r', "\n");
    // Only replace the two-char escape when it appears as text, repeatedly.
    while out.contains("\\n") {
        out = out.replace("\\n", "\n");
    }
    out = out.replace("\\t", "\t");
    out
}

pub fn normalize_analysis(mut analysis: ThreadAnalysis) -> ThreadAnalysis {
    analysis.summary = normalize_model_text(&analysis.summary);
    analysis.suggested_replies = analysis
        .suggested_replies
        .into_iter()
        .map(|s| normalize_model_text(&s))
        .collect();
    for fact in &mut analysis.facts {
        fact.text = normalize_model_text(&fact.text);
        if let Some(cat) = fact.category.as_mut() {
            *cat = normalize_model_text(cat);
        }
    }
    analysis
}

pub fn message_fingerprint(messages: &[Message]) -> String {
    let newest = messages
        .iter()
        .max_by_key(|m| (m.sent_ms, m.guid.as_str()))
        .map(|m| m.guid.as_str())
        .unwrap_or("-");
    format!("{}:{}", messages.len(), newest)
}

/// Last N messages in chronological order (oldest → newest).
pub fn take_window(messages: &[Message], n: u32) -> Vec<Message> {
    let n = n.max(1) as usize;
    let mut sorted = messages.to_vec();
    sorted.sort_by(|a, b| {
        a.sent_ms
            .cmp(&b.sent_ms)
            .then_with(|| a.guid.cmp(&b.guid))
    });
    if sorted.len() <= n {
        sorted
    } else {
        sorted[sorted.len() - n..].to_vec()
    }
}

pub async fn analyze(
    ai: &AiConfig,
    messages: &[Message],
    chat_title: &str,
) -> Result<ThreadAnalysis, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    let window = take_window(messages, ai.message_window);
    let user = build_user_prompt(chat_title, &window);
    client
        .analyze_thread(SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| e.to_string())
}

pub async fn analyze_feel(
    ai: &AiConfig,
    messages: &[Message],
    chat_title: &str,
) -> Result<ThreadFeel, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    let window = take_window(messages, ai.message_window);
    let user = build_feel_user_prompt(chat_title, &window);
    client
        .analyze_feel(FEEL_SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| e.to_string())
}

/// Render a feel reading as strip-friendly multi-section text.
pub fn format_feel(feel: &ThreadFeel) -> String {
    let mut parts: Vec<String> = Vec::new();
    let direction = normalize_model_text(&feel.direction);
    let climate = normalize_model_text(&feel.climate);
    let their_read = normalize_model_text(&feel.their_read);
    let posture = normalize_model_text(&feel.reply_posture);
    if !direction.trim().is_empty() {
        parts.push(format!("Direction\n{}", direction.trim()));
    }
    if !climate.trim().is_empty() {
        parts.push(format!("Climate\n{}", climate.trim()));
    }
    if !their_read.trim().is_empty() {
        parts.push(format!("Their read\n{}", their_read.trim()));
    }
    let under: Vec<String> = feel
        .undercurrents
        .iter()
        .map(|s| normalize_model_text(s))
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            if s.trim_start().starts_with('*') {
                s
            } else {
                format!("* {s}")
            }
        })
        .collect();
    if !under.is_empty() {
        parts.push(format!("Undercurrents\n{}", under.join("\n")));
    }
    if !posture.trim().is_empty() {
        parts.push(format!("If you reply\n{}", posture.trim()));
    }
    parts.join("\n\n")
}

pub async fn critique_draft(
    ai: &AiConfig,
    messages: &[Message],
    chat_title: &str,
    draft: &str,
) -> Result<DraftCritique, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    // Smaller window than full strip analysis — draft critique should stay snappy.
    let window = take_window(messages, ai.message_window.clamp(6, 20));
    let user = build_draft_user_prompt(chat_title, &window, draft);
    let model = ai.effective_draft_model();
    client
        .critique_draft(&model, DRAFT_SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::MessageKind;

    fn msg(guid: &str, ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c".into(),
            is_from_me: true,
            sender: None,
            kind: MessageKind::Text,
            text: guid.into(),
            sent_ms: ms,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: None,
            client_id: None,
            reply_to_guid: None,
            attachments: vec![],
            reactions: vec![],
        }
    }

    #[test]
    fn take_window_returns_oldest_to_newest() {
        let msgs = vec![msg("c", 300), msg("a", 100), msg("b", 200)];
        let w = take_window(&msgs, 2);
        assert_eq!(
            w.iter().map(|m| m.guid.as_str()).collect::<Vec<_>>(),
            vec!["b", "c"]
        );
    }

    #[test]
    fn scroll_from_pinned_end_steps_up() {
        let mut s = AiSession::default();
        s.pin_summary_to_end();
        assert_eq!(s.summary_scroll, usize::MAX);
        s.scroll_summary(-1, 5);
        assert_eq!(s.summary_scroll, 4);
        s.scroll_summary(1, 5);
        assert_eq!(s.summary_scroll, 5);
    }

    #[test]
    fn normalize_unescapes_literal_newlines() {
        let s = normalize_model_text("Intro.\\n* Beat one\\n* Beat two");
        assert!(s.contains('\n'));
        assert!(!s.contains("\\n"));
        assert_eq!(s.lines().count(), 3);
    }

    #[test]
    fn format_feel_includes_sections() {
        let feel = ThreadFeel {
            direction: "Opening up again.".into(),
            climate: "Tentative warmth.".into(),
            their_read: "* Soft bid for attention".into(),
            undercurrents: vec!["Might want reassurance".into()],
            reply_posture: "Stay gentle.".into(),
        };
        let s = format_feel(&feel);
        assert!(s.contains("Direction"));
        assert!(s.contains("Climate"));
        assert!(s.contains("Their read"));
        assert!(s.contains("Undercurrents"));
        assert!(s.contains("If you reply"));
        assert!(s.contains("* Might want reassurance"));
    }
}
