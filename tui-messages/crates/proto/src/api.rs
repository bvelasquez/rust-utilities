//! Request and response bodies for the `/v1` endpoints.

use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ErrorCode};
use crate::events::Event;
use crate::model::{Chat, Message};

/// Longest long-poll a client may request.
pub const MAX_WAIT_SECS: u32 = 60;
/// Events returned per `/v1/sync` call when `limit` is omitted.
pub const DEFAULT_SYNC_LIMIT: u32 = 500;
/// Upper bound for `limit`.
pub const MAX_SYNC_LIMIT: u32 = 1000;
/// Maximum UTF-8 size of a message sent through `POST /v1/messages`.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
/// Maximum upload size for `POST /v1/attachments` (25 MiB).
pub const MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;

/// `GET /v1/info`.
///
/// Without a token the server returns `name`, `server_id`, `version`,
/// `protocol`, `pairing_open`, and `ready` (so clients can discover and verify
/// a server before pairing). With a valid token it also fills `capabilities`,
/// `epoch` and `head`. `ready` is false while the initial chat.db scan is still
/// filling the cache; chats, messages, and sync then answer `503 unavailable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// Friendly server name (default: the Mac's hostname).
    pub name: String,
    /// Stable random id of this server installation.
    pub server_id: String,
    /// Server software version (semver).
    pub version: String,
    /// Protocol major version ([`crate::PROTOCOL_VERSION`]).
    pub protocol: u32,
    /// A pairing code is currently active.
    pub pairing_open: bool,
    /// False until the initial cache scan has finished. Always serialized.
    /// Clients retry chats, messages, and sync while this is false.
    #[serde(default)]
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    /// Current cache epoch; changes when the server rebuilds its cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// Highest event `seq` right now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<i64>,
}

/// `GET /v1/chats?limit=&before=`: chats ordered by `last_activity_ms` descending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatsPage {
    pub epoch: String,
    /// Event `seq` at the time this page was produced. After a full snapshot a
    /// client should continue syncing from the `cursor` of the FIRST page.
    pub cursor: i64,
    pub chats: Vec<Chat>,
    /// Pass as `before` to get the next (older) page; absent when exhausted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<i64>,
    /// Tie-break companion of `next_before`: pass as `before_guid` together with
    /// `before`. Chats sharing the same `last_activity_ms` are ordered by `guid`
    /// ascending, so the next page is `(last_activity_ms, guid) < (before,
    /// before_guid)` in that ordering. Absent when exhausted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before_guid: Option<String>,
}

/// `GET /v1/chats/{guid}/messages?limit=&before=`.
///
/// `messages` are in ascending chronological order; the page holds the newest
/// `limit` messages older than `before`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagesPage {
    pub chat_guid: String,
    pub messages: Vec<Message>,
    /// Opaque token; pass as `before` to get the next (older) page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_before: Option<String>,
}

/// One hit from `GET /v1/search?q=`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    pub chat_guid: String,
    pub message_guid: String,
    pub sent_ms: i64,
    /// Chat display name when known.
    #[serde(default)]
    pub chat_title: String,
    /// Short excerpt of the matching message body.
    pub snippet: String,
    /// Rank score (higher is better); clients may ignore.
    #[serde(default)]
    pub score: i64,
}

/// `GET /v1/search?q=&limit=` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchPage {
    pub query: String,
    pub hits: Vec<SearchHit>,
}

/// Query string of `GET /v1/sync`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncQuery {
    /// Last `seq` the client has applied (0 for a fresh client).
    #[serde(default)]
    pub cursor: i64,
    /// Epoch the client's cache belongs to (omit when fresh).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// Long-poll up to this many seconds when no events are pending (0..=60).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u32>,
    /// Max events to return (1..=1000, default 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl SyncQuery {
    pub fn effective_wait_secs(&self) -> u32 {
        self.wait.unwrap_or(0).min(MAX_WAIT_SECS)
    }

    pub fn effective_limit(&self) -> u32 {
        self.limit
            .unwrap_or(DEFAULT_SYNC_LIMIT)
            .clamp(1, MAX_SYNC_LIMIT)
    }
}

/// `GET /v1/sync` response.
///
/// If `reset` is true, the client's cursor/epoch is unusable (fresh client,
/// epoch changed, or cursor older than retention). `events` is empty and
/// `next_cursor` is the current head: the client must drop its cache, re-fetch
/// chats (and messages on demand), then continue syncing from `next_cursor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncResponse {
    pub epoch: String,
    pub events: Vec<Event>,
    /// Cursor to use for the next call (the `seq` of the last event returned, or
    /// unchanged/head when no events).
    pub next_cursor: i64,
    /// More events are immediately available beyond `limit`.
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub reset: bool,
}

/// `POST /v1/messages`. Exactly one of `chat_guid` or `to` must be set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendRequest {
    /// Idempotency key: re-posting the same `client_id` never sends twice, it
    /// returns the existing outbox item.
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_guid: Option<String>,
    /// Phone number or email for a new 1:1 conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Message body. May be empty when `attachment_id` is set.
    #[serde(default)]
    pub text: String,
    /// Staging id returned by `POST /v1/attachments` (file send).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
}

impl SendRequest {
    /// Shared validation used by the server (and by clients before sending).
    pub fn validate(&self) -> Result<(), ApiError> {
        let bad = |m: &str| Err(ApiError::new(ErrorCode::BadRequest, m));
        if self.client_id.contains('\0')
            || self.text.contains('\0')
            || self.chat_guid.as_ref().is_some_and(|s| s.contains('\0'))
            || self.to.as_ref().is_some_and(|s| s.contains('\0'))
            || self
                .attachment_id
                .as_ref()
                .is_some_and(|s| s.contains('\0'))
        {
            return bad("NUL bytes are not allowed");
        }
        if self.client_id.trim().is_empty() || self.client_id.len() > 128 {
            return bad("client_id must be 1..=128 characters");
        }
        match (&self.chat_guid, &self.to) {
            (Some(_), Some(_)) => return bad("set exactly one of chat_guid or to"),
            (None, None) => return bad("one of chat_guid or to is required"),
            (Some(g), None) if g.trim().is_empty() => return bad("chat_guid is empty"),
            (None, Some(t)) if t.trim().is_empty() => return bad("to is empty"),
            _ => {}
        }
        let has_att = self
            .attachment_id
            .as_ref()
            .is_some_and(|s| !s.trim().is_empty());
        if self.text.trim().is_empty() && !has_att {
            return bad("text is empty");
        }
        if self.text.len() > MAX_TEXT_BYTES {
            return bad("text too long");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> SendRequest {
        SendRequest {
            client_id: "c1".into(),
            chat_guid: Some("any;-;+1".into()),
            to: None,
            text: "hi".into(),
            attachment_id: None,
        }
    }

    #[test]
    fn send_validation() {
        assert!(req().validate().is_ok());
        let mut r = req();
        r.to = Some("+1".into());
        assert!(r.validate().is_err());
        let mut r = req();
        r.chat_guid = None;
        assert!(r.validate().is_err());
        let mut r = req();
        r.text = "   ".into();
        assert!(r.validate().is_err());
        let mut r = req();
        r.text = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(r.validate().is_err());
        let mut r = req();
        r.client_id = String::new();
        assert!(r.validate().is_err());
        let mut r = req();
        r.text = "hi\0there".into();
        let err = r.validate().unwrap_err();
        assert_eq!(err.code(), ErrorCode::BadRequest);
        assert!(err.error.message.contains("NUL"));
    }

    #[test]
    fn sync_query_clamps() {
        let q = SyncQuery {
            wait: Some(999),
            limit: Some(0),
            ..Default::default()
        };
        assert_eq!(q.effective_wait_secs(), MAX_WAIT_SECS);
        assert_eq!(q.effective_limit(), 1);
        assert_eq!(SyncQuery::default().effective_limit(), DEFAULT_SYNC_LIMIT);
        assert_eq!(SyncQuery::default().effective_wait_secs(), 0);
    }

    #[test]
    fn sync_response_defaults() {
        let json = r#"{"epoch":"e","events":[],"next_cursor":3}"#;
        let r: SyncResponse = serde_json::from_str(json).unwrap();
        assert!(!r.reset && !r.has_more);
    }

    #[test]
    fn info_minimal_omits_authed_fields() {
        let i = Info {
            name: "mac".into(),
            server_id: "s".into(),
            version: "0.1.0".into(),
            protocol: 1,
            pairing_open: true,
            ready: false,
            capabilities: vec![],
            epoch: None,
            head: None,
        };
        let v = serde_json::to_value(&i).unwrap();
        assert!(v.get("epoch").is_none() && v.get("capabilities").is_none());
        assert_eq!(v["ready"], false);
        let parsed: Info = serde_json::from_str(
            r#"{"name":"mac","server_id":"s","version":"0.1.0","protocol":1,"pairing_open":true}"#,
        )
        .unwrap();
        assert!(!parsed.ready);
    }
}
