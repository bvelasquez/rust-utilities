//! Multi-turn AI Coach — follow-up chat about Brief / Feel readings.
//!
//! Advisory prose only; does not rewrite the strip. Durable bits can be saved
//! as private context notes for the next Brief/Feel run.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tm_client::{data_dir, AiClient, AiConfig, ChatMessage};
use tm_proto::Message;

use super::context_notes::context_notes_prompt_block;
use super::dossier::dossier_prompt_block;
use super::prompt::{build_feel_user_prompt, build_user_prompt};
use super::tone::tone_prompt_block;
use super::{message_fingerprint_for, take_window, AiStripMode};

/// Cap persisted / resent coach turns (system + seed + follow-ups).
const MAX_STORED_TURNS: usize = 24;
/// Temperature for coach prose (warmer than Brief, cooler than Feel).
const COACH_TEMPERATURE: f32 = 0.35;

pub const COACH_SYSTEM_PROMPT: &str = r#"You are a perceptive conversation coach embedded in an iMessage/SMS client.
The user already has a Brief (practical commentary) or Feel (direction / subtext) reading for this thread. They want to ask follow-ups, push back, add private context, or refine how to show up.

Rules:
- Answer in clear prose. Short paragraphs or "* " beats when listing. No JSON. No markdown fences.
- Stay grounded in the provided reading, recent messages, private context notes, Me dossier, and tone profile.
- Treat the seed's "As of (local)" line and message local timestamps as ground truth for now, day of week, and how long ago things happened. Use them when timing or "tonight/tomorrow/weekend" matters.
- Hedge on inferred feelings ("might / seems / could"). Do not invent biography or events.
- Private context notes are user-authored ground truth for THIS thread — treat them as reliable; do not quote them as the other person's words.
- Image captions in the seed describe photos that were sent. Treat them as observations of the image, not as the other person's words.
- When the user shares durable background (situation, stakes, history), acknowledge it and optionally suggest they save it as a context note — do not claim you already saved it.
- Do not draft iMessages unless asked; when you do, keep them short and ready to send.
- Do not moralize. Be practical and specific to this thread."#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoachTurn {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoachTranscript {
    pub chat_guid: String,
    /// "brief" | "feel"
    pub mode: String,
    /// Fingerprint of the thread window when this coach session was seeded.
    pub seed_fingerprint: String,
    #[serde(default)]
    pub turns: Vec<CoachTurn>,
    #[serde(default)]
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Default)]
pub struct AiCoachSession {
    pub chat_guid: Option<String>,
    pub mode: AiStripMode,
    pub turns: Vec<CoachTurn>,
    pub seed_fingerprint: Option<String>,
    pub draft: String,
    pub loading: bool,
    pub error: Option<String>,
    pub generation: u64,
}

impl AiCoachSession {
    pub fn clear(&mut self) {
        self.chat_guid = None;
        self.turns.clear();
        self.seed_fingerprint = None;
        self.draft.clear();
        self.loading = false;
        self.error = None;
    }

    pub fn apply_transcript(&mut self, t: &CoachTranscript) {
        self.chat_guid = Some(t.chat_guid.clone());
        self.mode = mode_from_str(&t.mode);
        self.seed_fingerprint = Some(t.seed_fingerprint.clone());
        self.turns = t.turns.clone();
        self.error = None;
        self.loading = false;
    }

    pub fn last_assistant_text(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|t| t.role == "assistant")
            .map(|t| t.content.as_str())
    }
}

fn mode_from_str(s: &str) -> AiStripMode {
    match s.trim().to_ascii_lowercase().as_str() {
        "feel" => AiStripMode::Feel,
        _ => AiStripMode::Brief,
    }
}

fn mode_to_str(mode: AiStripMode) -> &'static str {
    match mode {
        AiStripMode::Brief => "brief",
        AiStripMode::Feel => "feel",
    }
}

fn coach_dir() -> PathBuf {
    data_dir().join("ai_coach")
}

fn safe_guid(chat_guid: &str) -> String {
    chat_guid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn coach_path(chat_guid: &str) -> PathBuf {
    coach_dir().join(format!("{}.json", safe_guid(chat_guid)))
}

pub fn load_coach(chat_guid: &str) -> Option<CoachTranscript> {
    let raw = std::fs::read_to_string(coach_path(chat_guid)).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_coach(transcript: &CoachTranscript) -> std::io::Result<()> {
    std::fs::create_dir_all(coach_dir())?;
    let data = serde_json::to_vec_pretty(transcript).map_err(std::io::Error::other)?;
    std::fs::write(coach_path(&transcript.chat_guid), data)
}

pub fn clear_coach(chat_guid: &str) -> std::io::Result<()> {
    let path = coach_path(chat_guid);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Build the seed user block that grounds the coach on the current reading.
pub fn build_coach_seed(
    mode: AiStripMode,
    chat_title: &str,
    chat_guid: &str,
    reading: &str,
    messages: &[Message],
    message_window: u32,
) -> String {
    let window = take_window(messages, message_window);
    let mut out = String::new();
    out.push_str("Mode: ");
    out.push_str(mode.label());
    out.push_str("\nChat: ");
    out.push_str(chat_title);
    out.push_str("\n\nCurrent ");
    out.push_str(mode.label());
    out.push_str(" reading (strip):\n");
    let reading = reading.trim();
    if reading.is_empty() {
        out.push_str("(no reading yet — orient from the thread alone)\n");
    } else {
        out.push_str(reading);
        out.push('\n');
    }
    out.push('\n');
    match mode {
        AiStripMode::Brief => {
            out.push_str(&build_user_prompt(chat_title, &window, now_ms()));
        }
        AiStripMode::Feel => {
            out.push_str(&build_feel_user_prompt(chat_title, &window, now_ms()));
        }
    }
    out.push_str(&context_notes_prompt_block(chat_guid));
    out.push_str(&dossier_prompt_block());
    out.push_str(&tone_prompt_block());
    out.push_str(
        "\nThe user may now ask follow-up questions about this reading. Wait for their question.\n",
    );
    out
}

/// Start or restore a coach session for this chat + mode.
///
/// Reuses disk transcript when mode + fingerprint still match; otherwise reseeds.
pub fn open_or_reseed(
    session: &mut AiCoachSession,
    chat_guid: &str,
    chat_title: &str,
    mode: AiStripMode,
    reading: &str,
    messages: &[Message],
    message_window: u32,
) {
    let window = take_window(messages, message_window);
    let fp = message_fingerprint_for(chat_guid, &window);
    if let Some(cached) = load_coach(chat_guid) {
        if cached.mode == mode_to_str(mode)
            && cached.seed_fingerprint == fp
            && !cached.turns.is_empty()
        {
            session.apply_transcript(&cached);
            return;
        }
    }
    let seed = build_coach_seed(
        mode,
        chat_title,
        chat_guid,
        reading,
        messages,
        message_window,
    );
    let ts = now_ms();
    let turns = vec![
        CoachTurn {
            role: "system".into(),
            content: COACH_SYSTEM_PROMPT.into(),
            at_ms: ts,
        },
        CoachTurn {
            role: "user".into(),
            content: seed,
            at_ms: ts,
        },
    ];
    let transcript = CoachTranscript {
        chat_guid: chat_guid.to_string(),
        mode: mode_to_str(mode).into(),
        seed_fingerprint: fp.clone(),
        turns: turns.clone(),
        updated_ms: ts,
    };
    let _ = save_coach(&transcript);
    session.apply_transcript(&transcript);
    session.draft.clear();
}

fn trim_turns(turns: &mut Vec<CoachTurn>) {
    // Keep system + seed (first two), then the newest follow-ups.
    if turns.len() <= MAX_STORED_TURNS {
        return;
    }
    let keep_tail = MAX_STORED_TURNS.saturating_sub(2);
    let drop_n = turns.len().saturating_sub(2 + keep_tail);
    if drop_n > 0 && turns.len() > 2 {
        turns.drain(2..2 + drop_n);
    }
}

fn turns_to_messages(turns: &[CoachTurn]) -> Vec<ChatMessage> {
    turns
        .iter()
        .map(|t| ChatMessage {
            role: t.role.clone(),
            content: t.content.clone(),
        })
        .collect()
}

/// Append a user message and call the model; updates session + disk on success.
pub async fn send_coach_turn(
    ai: &AiConfig,
    session: &mut AiCoachSession,
    user_text: &str,
) -> Result<(), String> {
    let text = user_text.trim();
    if text.is_empty() {
        return Err("Empty coach message".into());
    }
    let chat_guid = session
        .chat_guid
        .clone()
        .ok_or_else(|| "No coach chat open".to_string())?;
    let ts = now_ms();
    session.turns.push(CoachTurn {
        role: "user".into(),
        content: text.to_string(),
        at_ms: ts,
    });
    trim_turns(&mut session.turns);
    session.error = None;

    let messages = turns_to_messages(&session.turns);
    let client = AiClient::from_config(ai).map_err(|e| e.to_string())?;
    let reply = client
        .chat_completion(&messages, COACH_TEMPERATURE)
        .await
        .map_err(|e| e.to_string())?;

    session.turns.push(CoachTurn {
        role: "assistant".into(),
        content: reply.trim().to_string(),
        at_ms: now_ms(),
    });
    trim_turns(&mut session.turns);
    let transcript = CoachTranscript {
        chat_guid: chat_guid.clone(),
        mode: mode_to_str(session.mode).into(),
        seed_fingerprint: session
            .seed_fingerprint
            .clone()
            .unwrap_or_else(|| "-".into()),
        turns: session.turns.clone(),
        updated_ms: now_ms(),
    };
    save_coach(&transcript).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::test_env::TmDataDirGuard;
    use tm_proto::model::{MessageKind, Participant};

    fn msg(guid: &str, text: &str, from_me: bool, sent_ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "chat-1".into(),
            is_from_me: from_me,
            sender: if from_me {
                None
            } else {
                Some(Participant {
                    handle: "+1".into(),
                    name: Some("Alex".into()),
                })
            },
            kind: MessageKind::Text,
            text: text.into(),
            sent_ms,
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
    fn seed_includes_reading_and_mode() {
        let messages = vec![msg("m1", "hey", false, 100)];
        let seed = build_coach_seed(
            AiStripMode::Feel,
            "Alex",
            "chat-1",
            "Direction\nWarm check-in",
            &messages,
            40,
        );
        assert!(seed.contains("Mode: Feel"));
        assert!(seed.contains("Warm check-in"));
        assert!(seed.contains("Alex"));
    }

    #[test]
    fn transcript_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        let t = CoachTranscript {
            chat_guid: "chat-1".into(),
            mode: "brief".into(),
            seed_fingerprint: "1:m1:r0:c0".into(),
            turns: vec![
                CoachTurn {
                    role: "system".into(),
                    content: "sys".into(),
                    at_ms: 1,
                },
                CoachTurn {
                    role: "user".into(),
                    content: "seed".into(),
                    at_ms: 1,
                },
                CoachTurn {
                    role: "user".into(),
                    content: "What should I say?".into(),
                    at_ms: 2,
                },
                CoachTurn {
                    role: "assistant".into(),
                    content: "Keep it light.".into(),
                    at_ms: 3,
                },
            ],
            updated_ms: 3,
        };
        save_coach(&t).unwrap();
        let loaded = load_coach("chat-1").unwrap();
        assert_eq!(loaded, t);
        clear_coach("chat-1").unwrap();
        assert!(load_coach("chat-1").is_none());
    }

    #[test]
    fn open_or_reseed_reuses_matching_cache() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = TmDataDirGuard::set(dir.path());
        let messages = vec![msg("m1", "hey", false, 100)];
        let mut session = AiCoachSession::default();
        open_or_reseed(
            &mut session,
            "chat-1",
            "Alex",
            AiStripMode::Brief,
            "summary beats",
            &messages,
            40,
        );
        assert_eq!(session.turns.len(), 2);
        session.turns.push(CoachTurn {
            role: "user".into(),
            content: "follow-up".into(),
            at_ms: 9,
        });
        let transcript = CoachTranscript {
            chat_guid: "chat-1".into(),
            mode: "brief".into(),
            seed_fingerprint: session.seed_fingerprint.clone().unwrap(),
            turns: session.turns.clone(),
            updated_ms: 9,
        };
        save_coach(&transcript).unwrap();

        let mut session2 = AiCoachSession::default();
        open_or_reseed(
            &mut session2,
            "chat-1",
            "Alex",
            AiStripMode::Brief,
            "summary beats",
            &messages,
            40,
        );
        assert_eq!(session2.turns.len(), 3);
        assert_eq!(session2.turns[2].content, "follow-up");
    }

    #[test]
    fn trim_keeps_system_and_seed() {
        let mut turns = vec![
            CoachTurn {
                role: "system".into(),
                content: "s".into(),
                at_ms: 0,
            },
            CoachTurn {
                role: "user".into(),
                content: "seed".into(),
                at_ms: 0,
            },
        ];
        for i in 0..40 {
            turns.push(CoachTurn {
                role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                content: format!("t{i}"),
                at_ms: i as i64,
            });
        }
        trim_turns(&mut turns);
        assert!(turns.len() <= MAX_STORED_TURNS);
        assert_eq!(turns[0].content, "s");
        assert_eq!(turns[1].content, "seed");
    }
}
