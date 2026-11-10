//! Core data model: chats, messages, participants.

use serde::{Deserialize, Serialize};

fn is_false(b: &bool) -> bool {
    !*b
}

/// A person (or address) in a chat.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Participant {
    /// Phone number (E.164) or email, exactly as the Messages handle table has it.
    pub handle: String,
    /// Contact name resolved on the server, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Participant {
    /// Name if resolved, otherwise the raw handle.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.handle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    /// 1:1 conversation.
    Direct,
    /// Group conversation.
    Group,
}

/// Short summary of the newest message in a chat, for list rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePreview {
    pub guid: String,
    /// Display text (message text, or a placeholder such as `[Attachment]`).
    pub text: String,
    pub is_from_me: bool,
    pub sent_ms: i64,
}

/// A conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    /// Stable chat GUID, verbatim from Messages (on macOS 26 e.g. `any;-;+1555…`
    /// or `any;+;chat123…`). Opaque to clients.
    pub guid: String,
    pub kind: ChatKind,
    /// Resolved title to show in lists: group name if set, else participant
    /// names joined, else the raw identifier.
    pub name: String,
    /// Explicit group name set by users, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    /// `iMessage`, `SMS`, `RCS`, ... from the chat's service.
    pub service: String,
    /// Everyone except the local user.
    pub participants: Vec<Participant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message: Option<MessagePreview>,
    /// Sort key for the chat list (newest message time, or 0 if empty).
    pub last_activity_ms: i64,
    /// Incoming messages not yet read according to Messages (read-only mirror).
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    /// Ordinary text.
    Text,
    /// Attachment(s) only; `text` is empty or a placeholder.
    Attachment,
    /// App / rich-link / balloon payload we cannot render; `text` is a placeholder.
    App,
    /// Group event ("Alice left"), `text` is a ready-to-display line.
    System,
}

/// Delivery state of a message sent by the local user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Sent,
    Delivered,
    Read,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentMeta {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// A tapback attached to a message (reserved: v1 servers may leave `reactions` empty).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reaction {
    /// `love`, `like`, `dislike`, `laugh`, `emphasis`, `question`, or `emoji`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<Participant>,
    pub is_from_me: bool,
    pub ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub guid: String,
    pub chat_guid: String,
    pub is_from_me: bool,
    /// Sender for incoming messages; `None` when `is_from_me`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<Participant>,
    pub kind: MessageKind,
    /// Decoded body. May be empty for attachment-only messages.
    pub text: String,
    pub sent_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub retracted: bool,
    pub service: String,
    /// Only for `is_from_me` messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<DeliveryState>,
    /// Set when this message was sent through the outbox by a client; lets that
    /// client replace its pending bubble.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to_guid: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
}

impl Message {
    /// Text suitable for a list preview or bubble: the body, or a placeholder
    /// when the body is empty.
    pub fn display_text(&self) -> String {
        if !self.text.trim().is_empty() {
            return self.text.clone();
        }
        match self.kind {
            MessageKind::Attachment => "[Attachment]".to_string(),
            MessageKind::App => "[App message]".to_string(),
            MessageKind::System => String::new(),
            MessageKind::Text => String::new(),
        }
    }

    pub fn preview(&self) -> MessagePreview {
        MessagePreview {
            guid: self.guid.clone(),
            text: self.display_text(),
            is_from_me: self.is_from_me,
            sent_ms: self.sent_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample_message() -> Message {
        Message {
            guid: "G1".into(),
            chat_guid: "any;-;+15551234567".into(),
            is_from_me: false,
            sender: Some(Participant {
                handle: "+15551234567".into(),
                name: Some("Alex".into()),
            }),
            kind: MessageKind::Text,
            text: "hello 👋".into(),
            sent_ms: 1_700_000_000_000,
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
    fn message_roundtrip_omits_empty_optionals() {
        let m = sample_message();
        let json = serde_json::to_value(&m).unwrap();
        let obj = json.as_object().unwrap();
        assert!(!obj.contains_key("delivered_ms"));
        assert!(!obj.contains_key("attachments"));
        assert!(!obj.contains_key("retracted"));
        let back: Message = serde_json::from_value(json).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn message_ignores_unknown_fields_and_defaults() {
        let json = r#"{"guid":"G","chat_guid":"C","is_from_me":true,"kind":"text","text":"x",
            "sent_ms":1,"service":"iMessage","future_field":42}"#;
        let m: Message = serde_json::from_str(json).unwrap();
        assert!(m.attachments.is_empty() && !m.retracted);
    }

    #[test]
    fn display_text_placeholders() {
        let mut m = sample_message();
        m.text.clear();
        m.kind = MessageKind::Attachment;
        assert_eq!(m.display_text(), "[Attachment]");
        m.kind = MessageKind::App;
        assert_eq!(m.display_text(), "[App message]");
    }

    #[test]
    fn participant_label_falls_back_to_handle() {
        let p = Participant {
            handle: "a@b.c".into(),
            name: None,
        };
        assert_eq!(p.label(), "a@b.c");
    }
}
