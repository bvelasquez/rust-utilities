//! Reply-to display and soft-quote composer helpers (no proto/outbox changes).

use tm_client::PendingMessage;
use tm_proto::model::Message;

use crate::viewmodel::{Bubble, ReplyPreview};

/// Active reply target while composing (client-local until send).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyComposerTarget {
    /// Bubble key / message guid being quoted.
    pub message_guid: String,
    pub author_label: String,
    pub snippet: String,
}

const SNIPPET_MAX: usize = 120;
const SOFT_QUOTE_MAX: usize = 100;

pub fn message_snippet(msg: &Message) -> String {
    let raw = if msg.retracted {
        "[message unsent]".to_string()
    } else {
        let t = msg.display_text();
        if t.trim().is_empty() {
            msg.attachments
                .first()
                .and_then(|a| a.name.clone())
                .map(|n| format!("Attachment: {n}"))
                .unwrap_or_else(|| "[attachment]".into())
        } else {
            t
        }
    };
    truncate_one_line(&raw, SNIPPET_MAX)
}

pub fn reply_preview_for_message(
    msg: &Message,
    by_guid: &std::collections::HashMap<&str, &Message>,
) -> Option<ReplyPreview> {
    let parent_guid = msg.reply_to_guid.as_ref()?;
    let parent = by_guid.get(parent_guid.as_str())?;
    Some(reply_preview_from_parent(parent, parent_guid))
}

pub fn reply_preview_from_parent(parent: &Message, parent_guid: &str) -> ReplyPreview {
    let author_label = if parent.is_from_me {
        "You".into()
    } else {
        parent
            .sender
            .as_ref()
            .map(|p| p.label().to_string())
            .unwrap_or_else(|| "Unknown".into())
    };
    ReplyPreview {
        parent_guid: parent_guid.to_string(),
        author_label,
        snippet: message_snippet(parent),
    }
}

pub fn reply_composer_target_from_bubble(b: &Bubble) -> ReplyComposerTarget {
    let body = if b.text.trim().is_empty() {
        b.attachment_label
            .as_deref()
            .unwrap_or("[attachment]")
            .to_string()
    } else if b.retracted {
        "[message unsent]".into()
    } else {
        b.text.clone()
    };
    ReplyComposerTarget {
        message_guid: b.key.clone(),
        author_label: if b.is_from_me {
            "You".into()
        } else {
            b.sender_label
                .clone()
                .unwrap_or_else(|| "Unknown".into())
        },
        snippet: truncate_one_line(&body, SNIPPET_MAX),
    }
}

pub fn reply_composer_target_from_message(msg: &Message) -> ReplyComposerTarget {
    ReplyComposerTarget {
        message_guid: msg
            .client_id
            .clone()
            .unwrap_or_else(|| msg.guid.clone()),
        author_label: if msg.is_from_me {
            "You".into()
        } else {
            msg.sender
                .as_ref()
                .map(|p| p.label().to_string())
                .unwrap_or_else(|| "Unknown".into())
        },
        snippet: message_snippet(msg),
    }
}

pub fn resolve_reply_composer_target(
    bubble_key: &str,
    messages: &[Message],
    pending: &[PendingMessage],
) -> Option<ReplyComposerTarget> {
    if let Some(m) = messages.iter().find(|m| {
        m.guid == bubble_key || m.client_id.as_deref() == Some(bubble_key)
    }) {
        return Some(reply_composer_target_from_message(m));
    }
    let p = pending.iter().find(|p| p.client_id == bubble_key)?;
    Some(ReplyComposerTarget {
        message_guid: bubble_key.to_string(),
        author_label: "You".into(),
        snippet: truncate_one_line(&p.text, SNIPPET_MAX),
    })
}

pub fn soft_quote_line(snippet: &str) -> String {
    let one = truncate_one_line(snippet, SOFT_QUOTE_MAX);
    format!("> {one}")
}

/// Prepend a markdown-style quote line; does not mutate composer state.
pub fn prepend_soft_quote(user_text: &str, target: &ReplyComposerTarget) -> String {
    let quote = soft_quote_line(&target.snippet);
    let body = user_text.trim();
    if body.is_empty() {
        quote
    } else {
        format!("{quote}\n{body}")
    }
}

fn truncate_one_line(s: &str, max_chars: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let mut out: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{DeliveryState, MessageKind};

    fn msg(text: &str, from_me: bool) -> Message {
        Message {
            guid: "g1".into(),
            chat_guid: "c".into(),
            is_from_me: from_me,
            sender: None,
            kind: MessageKind::Text,
            text: text.into(),
            sent_ms: 0,
            delivered_ms: None,
            read_ms: None,
            edited_ms: None,
            retracted: false,
            service: "iMessage".into(),
            state: Some(DeliveryState::Delivered),
            client_id: None,
            reply_to_guid: None,
            attachments: vec![],
            reactions: vec![],
        }
    }

    #[test]
    fn soft_quote_truncates() {
        let long = "a ".repeat(80);
        let line = soft_quote_line(&long);
        assert!(line.starts_with("> "));
        assert!(line.chars().count() <= SOFT_QUOTE_MAX + 3);
    }

    #[test]
    fn prepend_soft_quote_before_body() {
        let t = ReplyComposerTarget {
            message_guid: "g".into(),
            author_label: "Alex".into(),
            snippet: "hey".into(),
        };
        assert_eq!(prepend_soft_quote("ok", &t), "> hey\nok");
    }
}