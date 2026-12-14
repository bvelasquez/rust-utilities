//! The sync event log and the send outbox.

use serde::{Deserialize, Serialize};

use crate::model::{Chat, Message};

/// Spam or blocked status for a direct-chat contact.
///
/// `clear` removes the mark. Stored rows and `GET /v1/marks` only use `spam`
/// and `blocked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkStatus {
    Spam,
    Blocked,
    Clear,
}

impl MarkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spam => "spam",
            Self::Blocked => "blocked",
            Self::Clear => "clear",
        }
    }
}

/// One server-stored contact mark. `status` is `spam` or `blocked` on the list,
/// and may be `clear` on a `contact.mark` event or a `PUT` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactMark {
    pub handle: String,
    pub status: MarkStatus,
    pub updated_ms: i64,
}

/// State machine of a message submitted through `POST /v1/messages`.
///
/// `agent_pending` -> (approve) `queued` -> `sending` -> `sent` -> `confirmed`,
/// or -> `failed` at any point before `confirmed`. `agent_pending` waits for
/// human approval and is never handed to the send worker. `sent` means the
/// Messages app accepted the message; `confirmed` means the matching row
/// appeared in chat.db and `message_guid` is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxState {
    /// Queued by an agent; requires human Approve before send.
    AgentPending,
    Queued,
    Sending,
    Sent,
    Confirmed,
    Failed,
}

impl OutboxState {
    /// No further transitions will happen.
    pub fn is_terminal(self) -> bool {
        matches!(self, OutboxState::Confirmed | OutboxState::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxItem {
    /// Client-chosen idempotency key (UUID recommended).
    pub client_id: String,
    /// Target chat, if sent to an existing chat (or resolved from `to`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_guid: Option<String>,
    /// Target handle when sending to a new 1:1 conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub text: String,
    pub state: OutboxState,
    /// Real message GUID once `confirmed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_guid: Option<String>,
    /// Human-readable failure reason when `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Absolute path on the Mac for a staged outbound file (server-only; clients may omit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_path: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// Unix epoch ms; worker must not send until `now >= send_at_ms`. Omitted = send ASAP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_at_ms: Option<i64>,
}

/// Payload of one event. Clients MUST ignore variants they do not know
/// (they decode as [`EventData::Unknown`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EventData {
    /// Create or replace a chat (idempotent, last write wins).
    #[serde(rename = "chat.upsert")]
    ChatUpsert { chat: Chat },
    /// Create or replace a message (idempotent, last write wins).
    #[serde(rename = "message.upsert")]
    MessageUpsert { message: Message },
    /// Remove a message from the local view.
    #[serde(rename = "message.delete")]
    MessageDelete { guid: String, chat_guid: String },
    /// Outbox item changed state.
    #[serde(rename = "outbox.update")]
    OutboxUpdate { outbox: OutboxItem },
    /// Create, replace, or clear a contact spam/blocked mark.
    ///
    /// Last write wins. `status: clear` deletes the mark. Clients that do not
    /// know this type decode it as [`EventData::Unknown`].
    #[serde(rename = "contact.mark")]
    ContactMark {
        handle: String,
        status: MarkStatus,
        updated_ms: i64,
    },
    /// Any event type this client does not understand.
    #[serde(other)]
    Unknown,
}

/// One entry in the append-only event log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// Strictly increasing sequence number, unique per server epoch.
    pub seq: i64,
    /// Server wall-clock time the event was recorded.
    pub ts_ms: i64,
    #[serde(flatten)]
    pub data: EventData,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ChatKind, Participant};

    fn chat() -> Chat {
        Chat {
            guid: "any;-;+1".into(),
            kind: ChatKind::Direct,
            name: "Alex".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+1".into(),
                name: Some("Alex".into()),
            }],
            last_message: None,
            last_activity_ms: 0,
            unread_count: 0,
            archived: false,
        }
    }

    #[test]
    fn event_wire_format_is_flat_with_type_tag() {
        let e = Event {
            seq: 7,
            ts_ms: 123,
            data: EventData::ChatUpsert { chat: chat() },
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "chat.upsert");
        assert_eq!(v["seq"], 7);
        assert_eq!(v["chat"]["guid"], "any;-;+1");
        let back: Event = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn unknown_event_types_decode_as_unknown() {
        let json = r#"{"seq":9,"ts_ms":1,"type":"future.thing","foo":{"x":1}}"#;
        let e: Event = serde_json::from_str(json).unwrap();
        assert_eq!(e.seq, 9);
        assert_eq!(e.data, EventData::Unknown);
    }

    #[test]
    fn outbox_terminal_states() {
        assert!(OutboxState::Confirmed.is_terminal());
        assert!(OutboxState::Failed.is_terminal());
        assert!(!OutboxState::Sent.is_terminal());
    }

    #[test]
    fn contact_mark_roundtrip() {
        let e = Event {
            seq: 3,
            ts_ms: 4,
            data: EventData::ContactMark {
                handle: "+15551234567".into(),
                status: MarkStatus::Spam,
                updated_ms: 9,
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"type\":\"contact.mark\""));
        assert!(s.contains("\"status\":\"spam\""));
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
    }

    #[test]
    fn outbox_update_roundtrip() {
        let e = Event {
            seq: 1,
            ts_ms: 2,
            data: EventData::OutboxUpdate {
                outbox: OutboxItem {
                    client_id: "c1".into(),
                    chat_guid: Some("g".into()),
                    to: None,
                    text: "hi".into(),
                    state: OutboxState::Confirmed,
                    message_guid: Some("M".into()),
                    error: None,
                    attachment_path: None,
                    created_ms: 1,
                    updated_ms: 2,
                    send_at_ms: None,
                },
            },
        };
        let s = serde_json::to_string(&e).unwrap();
        assert!(s.contains("\"type\":\"outbox.update\""));
        assert_eq!(serde_json::from_str::<Event>(&s).unwrap(), e);
    }
}
