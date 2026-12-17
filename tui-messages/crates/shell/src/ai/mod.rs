//! Thread AI: prompts, analysis orchestration helpers, and facts persistence.

mod audit;
mod cache;
mod clock;
mod coach;
mod context_notes;
mod dedupe;
mod dossier;
mod facts;
mod filter;
mod images;
mod pace;
mod prompt;
mod refresh;
#[cfg(test)]
mod test_env;
mod tone;

pub use audit::{append_audit, recent_audit, AuditEntry};
pub use cache::{
    load_feel_if_fingerprint, load_if_fingerprint, save_analysis, save_feel, CachedAnalysis,
    CachedFeel,
};
pub use coach::{
    build_coach_seed, clear_coach, load_coach, open_or_reseed, save_coach, send_coach_turn,
    AiCoachSession, CoachTranscript, CoachTurn, COACH_SYSTEM_PROMPT,
};
pub use context_notes::{
    add_context_note, context_notes_prompt_block, delete_context_note_at, load_context_notes,
    save_context_notes, ContextNote,
};
pub use dossier::{
    add_manual_fact, compact_dossier_store, delete_fact_at, dossier_prompt_block, load_dossier,
    merge_ai_user_facts, save_dossier, DossierFact, DossierSource,
};
pub use facts::{compact_all_chat_facts, load_facts, merge_and_save_facts, FactRecord};
pub use filter::{fact_matches_query, filter_fact_indices};
pub use images::{ensure_image_captions, save_caption};
pub use pace::{compute_thread_pace, BallIn, CadenceRead, PaceHint, ThreadPace};
pub use prompt::{
    build_draft_user_prompt, build_feel_user_prompt, build_user_prompt, DRAFT_SYSTEM_PROMPT,
    FEEL_SYSTEM_PROMPT, SYSTEM_PROMPT,
};
pub use refresh::{
    AiRefreshKind, AiRefreshReady, AiRefreshScheduler, AI_LOADING_WATCHDOG,
    DEFAULT_AUTO_MIN_INTERVAL, DEFAULT_AUTO_SETTLE, MANUAL_DEBOUNCE,
};
pub use tone::{
    backfill_from_outgoing, clear_overrides, delete_samples, dimension_str, effective_dimensions,
    load_tone, override_str, record_outgoing, record_typed_send, reset_mined, save_tone,
    set_mining_paused, set_override, tone_prompt_block, BackfillResult, ToneDimensions,
    ToneOverrides, ToneProfile, ToneSample, ToneSampleSource, TONE_KEYS,
};

use tm_client::{
    scrub_json_leak, AiClient, AiConfig, AiFact, DraftCritique, ThreadAnalysis, ThreadFeel,
};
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
    /// When `loading` flipped true — UI watchdog clears a stuck spinner.
    pub loading_started: Option<std::time::Instant>,
    pub error: Option<String>,
    pub summary: String,
    pub suggested_replies: Vec<String>,
    /// Feel-mode formatted body (shown instead of summary when mode is Feel).
    pub feel_summary: String,
    /// Example replies for Feel mode (chips).
    pub feel_replies: Vec<String>,
    /// Lines scrolled into the wrapped summary (mouse wheel on the strip).
    pub summary_scroll: usize,
    /// Fingerprint of last analyzed message window (newest guid + count).
    pub last_fingerprint: Option<String>,
    pub feel_fingerprint: Option<String>,
    pub generation: u64,
    /// On-demand composer draft critique (Ctrl-G).
    pub draft_review: DraftReviewState,
    /// Multi-turn coach overlay (Ask about Brief / Feel).
    pub coach: AiCoachSession,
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
        self.feel_replies.clear();
        self.error = None;
        self.loading = false;
        self.loading_started = None;
        self.summary_scroll = 0;
        self.last_fingerprint = None;
        self.feel_fingerprint = None;
    }

    /// Mark Brief/Feel as in-flight (spinner + watchdog clock).
    pub fn begin_loading(&mut self) {
        self.loading = true;
        self.loading_started = Some(std::time::Instant::now());
        self.error = None;
    }

    /// Drop a stuck spinner if the HTTP layer never delivered a result.
    pub fn watchdog_loading(&mut self, limit: std::time::Duration) -> bool {
        let Some(started) = self.loading_started else {
            return false;
        };
        if !self.loading || started.elapsed() < limit {
            return false;
        }
        self.loading = false;
        self.loading_started = None;
        self.generation = self.generation.saturating_add(1);
        self.error = Some(format!(
            "AI timed out after {}s. Try again.",
            limit.as_secs()
        ));
        true
    }

    pub fn display_summary(&self) -> &str {
        match self.strip_mode {
            AiStripMode::Brief => self.summary.as_str(),
            AiStripMode::Feel => self.feel_summary.as_str(),
        }
    }

    pub fn display_replies(&self) -> &[String] {
        match self.strip_mode {
            AiStripMode::Brief => self.suggested_replies.as_slice(),
            AiStripMode::Feel => self.feel_replies.as_slice(),
        }
    }

    pub fn apply_cached(&mut self, cached: &CachedAnalysis) {
        // Scrub in case an older cache saved a model JSON leak inside summary.
        self.summary = scrub_json_leak(&normalize_model_text(&cached.summary));
        self.suggested_replies = cached
            .suggested_replies
            .iter()
            .map(|s| normalize_model_text(s))
            .collect();
        self.last_fingerprint = Some(cached.fingerprint.clone());
        self.error = None;
        self.loading = false;
        self.loading_started = None;
        // Latest beats are at the bottom (chronological); follow them on restore.
        self.pin_summary_to_end();
    }

    pub fn apply_cached_feel(&mut self, cached: &CachedFeel) {
        self.feel_summary = scrub_json_leak(&normalize_model_text(&cached.summary));
        self.feel_replies = cached
            .suggested_replies
            .iter()
            .map(|s| normalize_model_text(s))
            .collect();
        self.feel_fingerprint = Some(cached.fingerprint.clone());
        self.error = None;
        self.loading = false;
        self.loading_started = None;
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
    analysis.summary = scrub_json_leak(&normalize_model_text(&analysis.summary));
    analysis.timing_note = scrub_json_leak(&normalize_model_text(&analysis.timing_note));
    analysis.pace = analysis.pace.trim().to_ascii_lowercase();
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
    for fact in &mut analysis.user_facts {
        fact.text = normalize_model_text(&fact.text);
        if let Some(cat) = fact.category.as_mut() {
            *cat = normalize_model_text(cat);
        }
    }
    let (them, me) = separate_me_and_them_facts(analysis.facts, analysis.user_facts);
    analysis.facts = them;
    analysis.user_facts = me;
    analysis
}

/// Prefix brief summary with AI timing guidance when present.
pub fn format_brief_with_timing(analysis: &ThreadAnalysis) -> String {
    let summary = scrub_json_leak(&normalize_model_text(&analysis.summary));
    let note = scrub_json_leak(&normalize_model_text(&analysis.timing_note));
    let pace = analysis.pace.trim();
    let mut head = String::new();
    if !pace.is_empty() || analysis.needs_reply || !note.trim().is_empty() {
        head.push_str("Timing\n");
        if !pace.is_empty() {
            head.push_str(pace);
            if analysis.needs_reply {
                head.push_str(" · needs reply");
            }
            head.push('\n');
        } else if analysis.needs_reply {
            head.push_str("needs reply\n");
        }
        if !note.trim().is_empty() {
            head.push_str(note.trim());
            head.push('\n');
        }
        head.push('\n');
    }
    format!("{head}{}", summary.trim())
}

/// Rescue misfiled rows so Me never lands in Them storage (and vice versa).
pub fn separate_me_and_them_facts(
    facts: Vec<AiFact>,
    user_facts: Vec<AiFact>,
) -> (Vec<AiFact>, Vec<AiFact>) {
    let mut them = Vec::new();
    let mut me = Vec::new();
    for fact in facts {
        if looks_like_about_me(&fact.text) {
            me.push(fact);
        } else {
            them.push(fact);
        }
    }
    for fact in user_facts {
        if looks_like_about_them_only(&fact.text) {
            them.push(fact);
        } else {
            me.push(fact);
        }
    }
    (them, me)
}

fn looks_like_about_me(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    let head = t.starts_with("i ")
        || t.starts_with("i'")
        || t.starts_with("i’m")
        || t.starts_with("i’m ")
        || t.starts_with("i've ")
        || t.starts_with("ive ")
        || t.starts_with("me ")
        || t.starts_with("my ")
        || t.starts_with("user ")
        || t.starts_with("the user ")
        || t.starts_with("barry ")
        || t.starts_with("you ")
        || t.starts_with("you're ")
        || t.starts_with("you’re ")
        || t.starts_with("you've ")
        || t.starts_with("your ");
    if head {
        return true;
    }
    // Common third-person wording about the local user in older analyses.
    t.contains(" barry ")
        || t.starts_with("barry ")
        || t.contains(" the user ")
        || t.contains(" user prefers ")
        || t.contains(" user transferred ")
        || t.contains(" user confirmed ")
        || t.contains(" user ordered ")
        || t.contains(" user covers ")
        || t.contains(" user is ")
        || t.contains(" user keeps ")
        || t.contains(" user's ")
}

/// One-shot: move Me-shaped rows out of Them (per-chat) stores into the Me dossier.
///
/// Older analyses mixed Barry/user facts into chat files. Returns (moved, kept_in_them).
pub fn migrate_me_facts_from_them_stores(now_ms: i64) -> std::io::Result<(usize, usize)> {
    let files = facts::load_all_chat_fact_files();
    let mut moved_ai: Vec<AiFact> = Vec::new();
    let mut kept_total = 0usize;
    for (path, facts) in files {
        let mut kept: Vec<facts::FactRecord> = Vec::new();
        for fact in facts {
            let as_ai = AiFact {
                text: fact.text.clone(),
                category: fact.category.clone(),
            };
            if looks_like_about_me(&fact.text) {
                moved_ai.push(as_ai);
            } else {
                kept.push(fact);
            }
        }
        kept_total += kept.len();
        facts::save_facts_at(&path, &kept)?;
    }
    let moved = moved_ai.len();
    if !moved_ai.is_empty() {
        merge_ai_user_facts(&moved_ai, now_ms)?;
    }
    Ok((moved, kept_total))
}

/// Move *all* Them (per-chat) facts into the Me dossier and clear Them stores.
pub fn migrate_all_them_facts_into_dossier(now_ms: i64) -> std::io::Result<usize> {
    let files = facts::load_all_chat_fact_files();
    let mut all: Vec<AiFact> = Vec::new();
    for (path, facts) in files {
        for fact in facts {
            all.push(AiFact {
                text: fact.text,
                category: fact.category,
            });
        }
        facts::save_facts_at(&path, &[])?;
    }
    let n = all.len();
    if !all.is_empty() {
        merge_ai_user_facts(&all, now_ms)?;
    }
    Ok(n)
}

/// Re-run stronger dedupe across Me + all Them stores.
/// Returns `((me_before, me_after), (them_files, them_before, them_after))`.
pub type CompactDossierCounts = ((usize, usize), (usize, usize, usize));

pub fn compact_all_dossiers() -> std::io::Result<CompactDossierCounts> {
    let me = compact_dossier_store()?;
    let them = compact_all_chat_facts()?;
    Ok((me, them))
}

fn looks_like_about_them_only(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    // Only move when clearly third-person about the other party, not "my friend".
    (t.starts_with("they ")
        || t.starts_with("them ")
        || t.starts_with("their ")
        || t.starts_with("she ")
        || t.starts_with("he ")
        || t.starts_with("her ")
        || t.starts_with("his "))
        && !looks_like_about_me(text)
}

pub fn normalize_feel(mut feel: ThreadFeel) -> ThreadFeel {
    feel.direction = scrub_json_leak(&normalize_model_text(&feel.direction));
    feel.climate = scrub_json_leak(&normalize_model_text(&feel.climate));
    feel.their_read = scrub_json_leak(&normalize_model_text(&feel.their_read));
    feel.reply_posture = scrub_json_leak(&normalize_model_text(&feel.reply_posture));
    feel.timing_note = scrub_json_leak(&normalize_model_text(&feel.timing_note));
    feel.pace = feel.pace.trim().to_ascii_lowercase();
    feel.undercurrents = feel
        .undercurrents
        .into_iter()
        .map(|s| normalize_model_text(&s))
        .collect();
    feel.suggested_replies = feel
        .suggested_replies
        .into_iter()
        .map(|s| normalize_model_text(&s))
        .collect();
    for fact in &mut feel.user_facts {
        fact.text = normalize_model_text(&fact.text);
        if let Some(cat) = fact.category.as_mut() {
            *cat = normalize_model_text(cat);
        }
    }
    // Feel has no Them facts list — drop misfiled third-person rows from Me.
    let (_them, me) = separate_me_and_them_facts(Vec::new(), feel.user_facts);
    feel.user_facts = me;
    feel
}

pub fn message_fingerprint(messages: &[Message]) -> String {
    message_fingerprint_for("", messages)
}

/// Fingerprint for Brief/Feel cache — messages + private context notes for this chat.
pub fn message_fingerprint_for(chat_guid: &str, messages: &[Message]) -> String {
    let newest = messages
        .iter()
        .max_by_key(|m| (m.sent_ms, m.guid.as_str()))
        .map(|m| m.guid.as_str())
        .unwrap_or("-");
    // Include reaction activity so tapbacks invalidate Brief/Feel cache.
    let react_sig: u64 = messages
        .iter()
        .map(|m| {
            m.reactions
                .iter()
                .map(|r| (r.kind.len() as u64).wrapping_add(r.ms as u64))
                .sum::<u64>()
                .wrapping_add(m.reactions.len() as u64)
        })
        .sum();
    let notes_sig = if chat_guid.is_empty() {
        0u64
    } else {
        load_context_notes(chat_guid)
            .iter()
            .map(|n| {
                (n.text.len() as u64)
                    .wrapping_mul(131)
                    .wrapping_add(n.updated_ms as u64)
                    .wrapping_add(n.when.as_ref().map(|w| w.len() as u64).unwrap_or(0))
            })
            .fold(0u64, |a, b| a.wrapping_add(b).wrapping_mul(31))
    };
    let image_sig = images::caption_fingerprint_token(messages);
    format!(
        "{}:{}:r{react_sig}:c{notes_sig}:i{image_sig}",
        messages.len(),
        newest
    )
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Last N messages in chronological order (oldest → newest).
pub fn take_window(messages: &[Message], n: u32) -> Vec<Message> {
    let n = n.max(1) as usize;
    let mut sorted = messages.to_vec();
    sorted.sort_by(|a, b| a.sent_ms.cmp(&b.sent_ms).then_with(|| a.guid.cmp(&b.guid)));
    if sorted.len() <= n {
        sorted
    } else {
        sorted[sorted.len() - n..].to_vec()
    }
}

pub async fn analyze(
    ai: &AiConfig,
    messages: &[Message],
    chat_guid: &str,
    chat_title: &str,
    media: Option<&tm_client::Client>,
) -> Result<ThreadAnalysis, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    let window = take_window(messages, ai.message_window);
    if let Some(media) = media {
        let _ = images::ensure_image_captions(ai, media, &window).await;
    }
    let mut user = build_user_prompt(chat_title, &window, now_ms());
    user.push_str(&context_notes_prompt_block(chat_guid));
    user.push_str(&dossier_prompt_block());
    user.push_str(&tone_prompt_block());
    client
        .analyze_thread(SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| e.to_string())
}

pub async fn analyze_feel(
    ai: &AiConfig,
    messages: &[Message],
    chat_guid: &str,
    chat_title: &str,
    media: Option<&tm_client::Client>,
) -> Result<ThreadFeel, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    let window = take_window(messages, ai.message_window);
    if let Some(media) = media {
        let _ = images::ensure_image_captions(ai, media, &window).await;
    }
    let mut user = build_feel_user_prompt(chat_title, &window, now_ms());
    user.push_str(&context_notes_prompt_block(chat_guid));
    user.push_str(&dossier_prompt_block());
    user.push_str(&tone_prompt_block());
    client
        .analyze_feel(FEEL_SYSTEM_PROMPT, &user)
        .await
        .map_err(|e| e.to_string())
}

/// Render a feel reading as strip-friendly multi-section text.
pub fn format_feel(feel: &ThreadFeel) -> String {
    let mut parts: Vec<String> = Vec::new();
    let pace = feel.pace.trim();
    let note = normalize_model_text(&feel.timing_note);
    if !pace.is_empty() || feel.needs_reply || !note.trim().is_empty() {
        let mut timing = String::from("Timing\n");
        if !pace.is_empty() {
            timing.push_str(pace);
            if feel.needs_reply {
                timing.push_str(" · needs reply");
            }
            timing.push('\n');
        } else if feel.needs_reply {
            timing.push_str("needs reply\n");
        }
        if !note.trim().is_empty() {
            timing.push_str(note.trim());
        }
        parts.push(timing.trim_end().to_string());
    }
    let direction = scrub_json_leak(&normalize_model_text(&feel.direction));
    let climate = scrub_json_leak(&normalize_model_text(&feel.climate));
    let their_read = scrub_json_leak(&normalize_model_text(&feel.their_read));
    let posture = scrub_json_leak(&normalize_model_text(&feel.reply_posture));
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
    chat_guid: &str,
    chat_title: &str,
    draft: &str,
) -> Result<DraftCritique, String> {
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    // Smaller window than full strip analysis — draft critique should stay snappy.
    let window = take_window(messages, ai.message_window.clamp(6, 20));
    let mut user = build_draft_user_prompt(chat_title, &window, draft, now_ms());
    user.push_str(&context_notes_prompt_block(chat_guid));
    user.push_str(&dossier_prompt_block());
    user.push_str(&tone_prompt_block());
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
    fn fingerprint_changes_when_an_image_attachment_appears() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = test_env::TmDataDirGuard::set(dir.path());
        let plain = msg("a", 100);
        let before = message_fingerprint_for("c", &[plain.clone()]);
        let mut photo = plain;
        photo.kind = MessageKind::Attachment;
        photo.attachments.push(tm_proto::AttachmentMeta {
            id: "att-1".into(),
            name: Some("photo.jpg".into()),
            mime: Some("image/jpeg".into()),
            size: Some(8),
        });
        let after = message_fingerprint_for("c", &[photo.clone()]);
        assert_ne!(before, after);
        images::save_caption("att-1", "a dog on a porch", 2).unwrap();
        let captioned = message_fingerprint_for("c", &[photo]);
        assert_ne!(after, captioned);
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
    fn apply_cached_scrubs_json_leak_from_summary() {
        let mut s = AiSession::default();
        s.apply_cached(&CachedAnalysis {
            fingerprint: "fp".into(),
            summary: concat!(
                "* Good beat one\n* Good beat two\", \"suggested_replies\": [], ",
                "\"facts\": [{\"text\": \"leak\", \"category\": \"work\"}], ",
                "\"needs_reply\": false, \"pace\": \"their_move\", \"timing_note\":"
            )
            .into(),
            suggested_replies: vec![],
            updated_ms: 1,
        });
        assert!(s.summary.contains("Good beat one"));
        assert!(!s.summary.contains("suggested_replies"));
        assert!(!s.summary.contains("\"category\""));
    }

    #[test]
    fn separate_keeps_me_and_them_apart() {
        let them_in = [AiFact {
            text: "Loves hiking on weekends".into(),
            category: None,
        }];
        let me_in = [AiFact {
            text: "I work remotely".into(),
            category: Some("work".into()),
        }];
        // Misfiled: Me-shaped row in Them list, Them-shaped in Me list.
        let mixed_them = vec![
            them_in[0].clone(),
            AiFact {
                text: "My schedule is packed Tuesdays".into(),
                category: None,
            },
        ];
        let mixed_me = vec![
            me_in[0].clone(),
            AiFact {
                text: "They prefer short calls".into(),
                category: None,
            },
        ];
        let (them, me) = separate_me_and_them_facts(mixed_them, mixed_me);
        assert!(them.iter().any(|f| f.text.contains("hiking")));
        assert!(them.iter().any(|f| f.text.contains("short calls")));
        assert!(me.iter().any(|f| f.text.contains("remotely")));
        assert!(me.iter().any(|f| f.text.contains("packed Tuesdays")));
        assert!(!them.iter().any(|f| f.text.starts_with("My ")));
        assert!(!me.iter().any(|f| f.text.starts_with("They ")));
    }

    #[test]
    fn format_feel_includes_sections() {
        let feel = ThreadFeel {
            direction: "Opening up again.".into(),
            climate: "Tentative warmth.".into(),
            their_read: "* Soft bid for attention".into(),
            undercurrents: vec!["Might want reassurance".into()],
            reply_posture: "Stay gentle.".into(),
            suggested_replies: vec!["Thinking of you".into()],
            user_facts: vec![],
            needs_reply: true,
            pace: "reply_soon".into(),
            timing_note: "Continue — active cadence and an open bid.".into(),
        };
        let s = format_feel(&feel);
        assert!(s.contains("Timing"));
        assert!(s.contains("reply_soon"));
        assert!(s.contains("Direction"));
        assert!(s.contains("Climate"));
        assert!(s.contains("Their read"));
        assert!(s.contains("Undercurrents"));
        assert!(s.contains("If you reply"));
        assert!(s.contains("* Might want reassurance"));
    }
}
