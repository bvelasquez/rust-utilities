//! Prompts for thread analysis (commentary + replies + facts) and draft critique.

use tm_proto::Message;

pub const SYSTEM_PROMPT: &str = r#"You are a helpful assistant embedded in a terminal iMessage/SMS client.
You read a short recent slice of one conversation and produce useful running commentary for the user who is about to reply.

Respond with a single JSON object only (no markdown). Each key exactly once — never repeat "summary", "suggested_replies", or "facts". Shape:
{
  "summary": "* beat one\\n* beat two\\n* beat three",
  "suggested_replies": ["up to 3 short reply suggestions the user could send"],
  "facts": [{"text": "durable useful fact", "category": "optional short label"}]
}

What "summary" should be:
- Not a dry recap. Briefly orient on what was said, then elaborate a little on the topics — context, implications, and practical info the user may want while answering.
- When a topic is concrete (product, place, tech issue, plan, medical/finance/travel term, etc.), add a short helpful note from general knowledge (what it is, typical gotchas, sensible next step). Mark uncertain bits as likely/possible — do not invent personal details about the people in the chat.
- Prefer 4–8 short beats. Each beat on its own line, starting with "* " (asterisk + space). One idea per beat — never glue sentences into one paragraph.
- Chronological: earlier topics first, most recent last.
- End with the current open question / what a reply might need to address.

Other rules:
- Messages are oldest → newest with relative timestamps — keep that order in the commentary.
- suggested_replies: natural, short, ready to send (no quotes), matching the newest open thread.
- facts: durable details worth remembering (names, dates, plans, prefs, numbers). Skip small talk.
- Do not invent facts about the participants that are not in the messages.
- If the thread is empty or useless, return empty summary/replies/facts."#;

pub const FEEL_SYSTEM_PROMPT: &str = r#"You are a perceptive relationship-and-conversation coach embedded in an iMessage/SMS client.
You read a short recent slice of one conversation and interpret the *feel* and *direction* of the thread — especially what the other person may mean, feel, or want underneath the literal words.

This is interpretive, not forensic. Hedge. Prefer "might / seems / could read as" over certainty. Do not invent biography, diagnoses, or events that are not grounded in the messages. Do not moralize. Do not write reply scripts.

Respond with a single JSON object only (no markdown). Each key exactly once. Shape:
{
  "direction": "1–2 sentences: where the conversation seems headed / what loop is open",
  "climate": "1 short sentence: emotional/relational temperature right now",
  "their_read": "* beat one\\n* beat two\\n* beat three",
  "undercurrents": ["optional short hedged observations; empty array if none"],
  "reply_posture": "1–2 sentences on how to show up if replying (tone/stance), not what to type"
}

What "their_read" should be:
- Focus on the other person (not "Me"), unless the user's messages are the main signal.
- Possible meaning, emotion, motivation, or social bid behind recent messages.
- Prefer 3–6 short beats. Each beat on its own line, starting with "* " (asterisk + space).
- Chronological when useful; most recent beats last.
- Call out ambiguity: competing readings are fine ("could be X, or just Y").

Other rules:
- Messages are oldest → newest with relative timestamps.
- undercurrents: 0–4 items; only subtle patterns worth noticing.
- If the thread is empty or pure logistics with no interpersonal signal, say so briefly and keep fields short."#;

pub const DRAFT_SYSTEM_PROMPT: &str = r#"You review a user's unsent reply in a terminal iMessage/SMS client.
Judge the draft against the recent thread: fit, clarity, spelling, grammar, tone, and whether it answers the open question.

Respond with a single JSON object only (no markdown). Each key exactly once. Shape:
{
  "score": 8,
  "fit": "good",
  "summary": "one short overall line",
  "issues": ["short bullet issues; empty array if none"],
  "rewrite": "improved draft ready to send, or empty string if original is fine"
}

Rules:
- score: integer 1–10 (send-worthiness).
- fit: exactly one of good | ok | risky | bad.
- Be concise. Prefer 0–4 issues. Mention spelling/grammar only when real.
- rewrite: keep the user's intent and voice; fix problems; empty string if no change needed.
- Do not invent personal facts. Do not refuse casual/slang tone unless it misfires for the thread."#;

pub fn build_feel_user_prompt(chat_title: &str, messages: &[Message]) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push_str(
        "\n\nMessages in chronological order (oldest → newest). Read for feel, direction, and possible meaning behind their words:\n",
    );
    append_ordered_messages(&mut out, messages);
    out
}

pub fn build_user_prompt(chat_title: &str, messages: &[Message]) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push_str(
        "\n\nMessages in chronological order (oldest → newest). Comment in this same order; elaborate briefly on topics:\n",
    );
    append_ordered_messages(&mut out, messages);
    out
}

pub fn build_draft_user_prompt(chat_title: &str, messages: &[Message], draft: &str) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push_str("\n\nRecent thread (oldest → newest):\n");
    append_ordered_messages(&mut out, messages);
    out.push_str("\nDraft reply to review:\n");
    out.push_str(draft.trim());
    out.push('\n');
    out
}

fn append_ordered_messages(out: &mut String, messages: &[Message]) {
    if messages.is_empty() {
        out.push_str("(no messages)\n");
        return;
    }
    // Defensive: ensure chronological even if a caller passes DESC.
    let mut ordered: Vec<&Message> = messages.iter().collect();
    ordered.sort_by(|a, b| {
        a.sent_ms
            .cmp(&b.sent_ms)
            .then_with(|| a.guid.cmp(&b.guid))
    });

    let newest_ms = ordered.last().map(|m| m.sent_ms).unwrap_or(0);
    for m in ordered {
        let who = if m.is_from_me {
            "Me".to_string()
        } else {
            m.sender
                .as_ref()
                .map(|p| p.label().to_string())
                .unwrap_or_else(|| "Them".into())
        };
        let text = m.display_text().replace('\n', " ");
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let when = relative_age_label(m.sent_ms, newest_ms);
        out.push_str(&format!("- [{when}] {who}: {trimmed}\n"));
    }
}

/// Compact age relative to the newest message in the window (not wall clock).
fn relative_age_label(sent_ms: i64, newest_ms: i64) -> String {
    if newest_ms <= 0 || sent_ms <= 0 {
        return "?".into();
    }
    let delta = (newest_ms - sent_ms).max(0) / 1000;
    match delta {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m earlier", delta / 60),
        3600..=86_399 => format!("{}h earlier", delta / 3600),
        _ => format!("{}d earlier", delta / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{MessageKind, Participant};

    fn msg(guid: &str, from_me: bool, ms: i64, text: &str) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: "c".into(),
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
    fn prompt_includes_senders() {
        let msgs = vec![msg("1", false, 1, "Hello")];
        let p = build_user_prompt("Alex", &msgs);
        assert!(p.contains("Alex: Hello"));
        assert!(p.contains("Chat: Alex"));
    }

    #[test]
    fn prompt_orders_by_sent_ms_even_if_input_reversed() {
        let msgs = vec![
            msg("2", false, 2_000, "wifi works"),
            msg("1", true, 1_000, "did you plug it in?"),
            msg("3", false, 3_000, "thanks"),
        ];
        let p = build_user_prompt("Alex", &msgs);
        let a = p.find("did you plug").expect("older");
        let b = p.find("wifi works").expect("mid");
        let c = p.find("thanks").expect("newest");
        assert!(a < b && b < c, "expected chrono order in prompt:\n{p}");
        assert!(p.contains("earlier") || p.contains("[now]"));
    }
}
