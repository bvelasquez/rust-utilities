//! Prompts for thread analysis (commentary + replies + facts) and draft critique.

use tm_proto::Message;

use super::clock::{analysis_clock_block, message_time_label};
use super::images::{attachment_prompt_bit, load_caption};
use super::pace::{compute_thread_pace, format_reactions};

pub const SYSTEM_PROMPT: &str = r#"You are a helpful assistant embedded in a terminal iMessage/SMS client.
You read a short recent slice of one conversation and produce useful running commentary for the user who is about to reply.

Respond with a single JSON object only (no markdown). Each key exactly once — never repeat keys. Shape:
{
  "summary": "* beat one\\n* beat two\\n* beat three",
  "suggested_replies": ["up to 3 short reply suggestions the user could send"],
  "facts": [{"text": "durable fact about Them (the other person) only", "category": "optional short label"}],
  "user_facts": [{"text": "durable fact about Me (the local user) only", "category": "optional"}],
  "needs_reply": true,
  "pace": "reply_soon",
  "timing_note": "one short line on continue vs settle given cadence + open loop"
}

What "summary" should be:
- Not a dry recap. Briefly orient on what was said, then elaborate a little on the topics — context, implications, and practical info the user may want while answering.
- When a topic is concrete (product, place, tech issue, plan, medical/finance/travel term, etc.), add a short helpful note from general knowledge (what it is, typical gotchas, sensible next step). Mark uncertain bits as likely/possible — do not invent personal details about the people in the chat.
- Prefer 4–8 short beats. Each beat on its own line, starting with "* " (asterisk + space). One idea per beat — never glue sentences into one paragraph.
- Chronological: earlier topics first, most recent last.
- End with the current open question / what a reply might need to address (or that letting it settle is fine).

Timing / cadence (use As of + message local times + Thread pacing block):
- The "As of (local)" line is wall clock for this analysis — treat it as ground truth for "now", day of week, and time of day.
- Message stamps are local absolute times plus age vs that instant (e.g. "Tue 9:40 AM · 15m ago"). Use them for tonight/morning/weekend judgment.
- needs_reply: true if the latest open loop from Them expects a response (question, ask, plan, soft bid). False for soft closes, tapbacks-only, or pure FYI.
- pace: exactly one of reply_soon | can_wait | let_settle | their_move | ok
- Weight prior message cadence: normal pause (OK) vs dropped thread vs growing distance. Do not treat every silence as urgent.
- Reactions are soft social signals — include them when judging warmth / ack / pushback.
- timing_note: one practical line (continue the conversation vs let it settle).

Other rules:
- Messages are oldest → newest with local wall-clock timestamps — keep that order in the commentary.
- suggested_replies: natural, short, ready to send (no quotes), matching the newest open thread. Use known Me-facts when they help voice/fit. When a Tone profile block is present, match that voice (length, formality, emoji, slang, warmth) and do not mention the profile. Empty if pace is let_settle/ok and no reply is needed.
- facts: durable details about *Them only* (the other person): names, dates, prefs, numbers. Never put Me/user details here. Skip small talk. Shared plans may go here only if framed about them or the relationship from their side.
- user_facts: durable details about *Me only* (local user / "Me:" lines): prefs, constraints, standing plans, identity. Never put their details here. Empty array if none.
- Keep the two lists strictly separate — no mixing, no duplicates across lists.
- Do not invent facts that are not in the messages, private chat context notes, image captions, or the provided Me dossier.
- Lines may include [image: name] and a caption of what the photo shows. Treat captions as observations of the image, not as the other person's words. If a photo has no caption, note that an image was sent and do not invent its contents.
- When Private chat context notes are present, treat them as reliable background for THIS thread (situation, stakes, what a moment meant). Do not quote them as if the other person said them.
- If the thread is empty or useless, return empty summary/replies/facts/user_facts."#;

pub const FEEL_SYSTEM_PROMPT: &str = r#"You are a perceptive relationship-and-conversation coach embedded in an iMessage/SMS client.
You read a short recent slice of one conversation and interpret the *feel* and *direction* of the thread — especially what the other person may mean, feel, or want underneath the literal words.

This is interpretive, not forensic. Hedge. Prefer "might / seems / could read as" over certainty. Do not invent biography, diagnoses, or events that are not grounded in the messages. Do not moralize.

Respond with a single JSON object only (no markdown). Each key exactly once. Shape:
{
  "direction": "1–2 sentences: where the conversation seems headed / what loop is open",
  "climate": "1 short sentence: emotional/relational temperature right now",
  "their_read": "* beat one\\n* beat two\\n* beat three",
  "undercurrents": ["optional short hedged observations; empty array if none"],
  "reply_posture": "1–2 sentences on how to show up if replying (tone/stance)",
  "suggested_replies": ["up to 3 example replies ready to send — match the feel"],
  "user_facts": [{"text": "durable fact about Me only if revealed", "category": "optional"}],
  "needs_reply": true,
  "pace": "reply_soon",
  "timing_note": "one short line: continue vs let settle, given cadence + reactions"
}

What "their_read" should be:
- Focus on the other person (not "Me"), unless the user's messages are the main signal.
- Possible meaning, emotion, motivation, or social bid behind recent messages.
- Prefer 3–6 short beats. Each beat on its own line, starting with "* " (asterisk + space).
- Chronological when useful; most recent beats last.
- Call out ambiguity: competing readings are fine ("could be X, or just Y").
- Weight tapbacks/reactions as soft signals (warmth, ack, emphasis, distance).

What "suggested_replies" should be:
- 1–3 natural messages the user could send now.
- Match reply_posture and the emotional climate (not generic logistics unless that is the feel).
- Short, ready to send, no quotes. Use Me-dossier voice when helpful. When a Tone profile block is present, match that voice.
- If pace is let_settle or ok and no reply is owed, return an empty array (or one optional light reopen only if clearly useful).

Timing / cadence (use As of + message local times + Thread pacing block):
- The "As of (local)" line is wall clock for this analysis — day of week and time of day matter for feel (late-night texting, weekend plans, work hours).
- Message stamps are local absolute times plus age vs that instant.
- needs_reply: whether their last move expects a response.
- pace: exactly one of reply_soon | can_wait | let_settle | their_move | ok
- Compare current silence to this thread's typical gaps: normal pause (OK) vs dropped thread vs growing distance.
- timing_note: action guidance — continue the conversation, wait their move, or let it settle.

Other rules:
- Messages are oldest → newest with local wall-clock timestamps.
- undercurrents: 0–4 items; only subtle patterns worth noticing.
- user_facts: only about Me (never about Them); empty if none.
- When Private chat context notes are present, treat them as reliable background for THIS thread. Hedge less on those points; still hedge on inferred feelings. Do not quote the notes as their words.
- Lines may include [image: name] and a caption of what the photo shows. Treat captions as observations of the image, not as the other person's words. If a photo has no caption, do not invent its contents.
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
- rewrite: keep the user's intent and voice; fix problems; empty string if no change needed. When a Tone profile block is present, keep the rewrite in that voice and mention a mismatch in issues.
- Do not invent personal facts. Do not refuse casual/slang tone unless it misfires for the thread.
- When Private chat context notes are present, treat them as reliable background for THIS thread.
- Use As of / pacing: if the local read says let settle / ok and the draft reopens without need, mention it gently."#;

pub fn build_feel_user_prompt(chat_title: &str, messages: &[Message], now_ms: i64) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push('\n');
    out.push_str(&analysis_clock_block(now_ms));
    out.push_str(
        "\nMessages in chronological order (oldest → newest). Each stamp is local wall clock + age vs As of. Read for feel, direction, cadence, and possible meaning behind their words:\n",
    );
    append_ordered_messages(&mut out, messages, now_ms);
    out.push_str(&compute_thread_pace(messages, now_ms).prompt_block);
    out
}

pub fn build_user_prompt(chat_title: &str, messages: &[Message], now_ms: i64) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push('\n');
    out.push_str(&analysis_clock_block(now_ms));
    out.push_str(
        "\nMessages in chronological order (oldest → newest). Each stamp is local wall clock + age vs As of. Comment in this same order; elaborate briefly on topics:\n",
    );
    append_ordered_messages(&mut out, messages, now_ms);
    out.push_str(&compute_thread_pace(messages, now_ms).prompt_block);
    out
}

pub fn build_draft_user_prompt(
    chat_title: &str,
    messages: &[Message],
    draft: &str,
    now_ms: i64,
) -> String {
    let mut out = String::new();
    out.push_str("Chat: ");
    out.push_str(chat_title);
    out.push('\n');
    out.push_str(&analysis_clock_block(now_ms));
    out.push_str("\nRecent thread (oldest → newest; local times + age vs As of):\n");
    append_ordered_messages(&mut out, messages, now_ms);
    out.push_str(&compute_thread_pace(messages, now_ms).prompt_block);
    out.push_str("\nDraft reply to review:\n");
    out.push_str(draft.trim());
    out.push('\n');
    out
}

fn append_ordered_messages(out: &mut String, messages: &[Message], now_ms: i64) {
    if messages.is_empty() {
        out.push_str("(no messages)\n");
        return;
    }
    // Defensive: ensure chronological even if a caller passes DESC.
    let mut ordered: Vec<&Message> = messages.iter().collect();
    ordered.sort_by(|a, b| a.sent_ms.cmp(&b.sent_ms).then_with(|| a.guid.cmp(&b.guid)));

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
        if trimmed.is_empty() && m.reactions.is_empty() && m.attachments.is_empty() {
            continue;
        }
        let when = message_time_label(m.sent_ms, now_ms);
        let mut body = if trimmed.is_empty() {
            String::new()
        } else if trimmed == "[Attachment]" && !m.attachments.is_empty() {
            // Prefer the attachment line over the generic placeholder.
            String::new()
        } else {
            trimmed.to_string()
        };
        for att in &m.attachments {
            if !body.is_empty() {
                body.push(' ');
            }
            let caption = load_caption(&att.id);
            body.push_str(&attachment_prompt_bit(att, caption.as_deref()));
        }
        if body.is_empty() {
            body = "(attachment/no text)".to_string();
        }
        let reacts = format_reactions(m);
        if reacts.is_empty() {
            out.push_str(&format!("- [{when}] {who}: {body}\n"));
        } else {
            out.push_str(&format!(
                "- [{when}] {who}: {body}  [reactions: {reacts}]\n"
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{MessageKind, Participant, Reaction};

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
        let msgs = vec![msg("1", false, 100, "hi"), msg("2", true, 200, "hey")];
        let p = build_user_prompt("Alex", &msgs, 250);
        assert!(p.contains("Alex:"));
        assert!(p.contains("Me:"));
        assert!(p.contains("Thread pacing"));
        assert!(p.contains("As of (local):"));
        assert!(p.contains("ago") || p.contains("just now"));
    }

    #[test]
    fn prompt_orders_by_sent_ms_even_if_input_reversed() {
        let msgs = vec![msg("2", true, 200, "second"), msg("1", false, 100, "first")];
        let p = build_feel_user_prompt("Alex", &msgs, 250);
        let i_first = p.find("first").unwrap();
        let i_second = p.find("second").unwrap();
        assert!(i_first < i_second);
    }

    #[test]
    fn prompt_includes_image_caption_and_keeps_photo_only() {
        let dir = tempfile::tempdir().unwrap();
        let _guard = crate::ai::test_env::TmDataDirGuard::set(dir.path());
        crate::ai::save_caption("att-photo", "a handwritten note that says call mom", 1).unwrap();
        let mut photo = msg("p", false, 100, "");
        photo.kind = MessageKind::Attachment;
        photo.attachments.push(tm_proto::AttachmentMeta {
            id: "att-photo".into(),
            name: Some("note.jpg".into()),
            mime: Some("image/jpeg".into()),
            size: Some(20),
        });
        let p = build_user_prompt("Alex", &[photo], 200);
        assert!(p.contains("[image: note.jpg]"), "{p}");
        assert!(p.contains("call mom"), "{p}");
        assert!(!p.contains("[Attachment]"), "{p}");
    }

    #[test]
    fn prompt_includes_reactions() {
        let mut m = msg("1", true, 100, "good night");
        m.reactions.push(Reaction {
            kind: "love".into(),
            emoji: None,
            sender: Some(Participant {
                handle: "+1".into(),
                name: Some("Alex".into()),
            }),
            is_from_me: false,
            ms: 150,
        });
        let p = build_feel_user_prompt("Alex", &[m], 200);
        assert!(p.contains("reactions:"));
        assert!(p.contains("❤️") || p.contains("love"));
    }
}
