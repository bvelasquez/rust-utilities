use tm_client::{PendingMessage, SyncStatus};
use tm_proto::{Chat, ContactMark, Message};

/// Read-only cache/outbox view for one frame.
#[derive(Debug, Clone)]
pub struct DataSnapshot {
    pub chats: Vec<Chat>,
    /// Server-synced spam/blocked contacts (replica of `GET /v1/marks`).
    pub marks: Vec<ContactMark>,
    pub open_messages: Vec<Message>,
    pub pending: Vec<PendingMessage>,
    pub status: SyncStatus,
    pub has_older: bool,
    pub loading_older: bool,
}

impl Default for DataSnapshot {
    fn default() -> Self {
        Self {
            chats: Vec::new(),
            marks: Vec::new(),
            open_messages: Vec::new(),
            pending: Vec::new(),
            status: SyncStatus::Connecting,
            has_older: false,
            loading_older: false,
        }
    }
}

impl DataSnapshot {
    pub fn from_cache(
        cache: &tm_client::Cache,
        open_chat: Option<&str>,
        status: SyncStatus,
        loading_older: bool,
        min_messages_for_older: usize,
    ) -> Result<Self, tm_client::ClientError> {
        let chats = cache.chats()?;
        let marks = cache.marks()?;
        let mut open_messages = Vec::new();
        let mut pending = Vec::new();
        let mut has_older = false;

        if let Some(guid) = open_chat {
            open_messages = cache.messages(guid, 500, None)?;
            pending = cache
                .pending_for_chat(guid)?
                .into_iter()
                .map(|r| tm_client::PendingMessage {
                    client_id: r.client_id,
                    text: r.text,
                    created_ms: r.created_ms,
                    state: r.state,
                    error: r.error,
                })
                .collect();
            if open_messages.len() < min_messages_for_older {
                has_older = true;
            } else if let Some(oldest) = cache.oldest_message_key(guid)? {
                let more = cache.messages(guid, 1, Some(oldest))?;
                has_older = !more.is_empty();
            }
        }

        Ok(Self {
            chats,
            marks,
            open_messages,
            pending,
            status,
            has_older,
            loading_older,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_client::Cache;
    use tm_proto::model::{ChatKind, MessageKind};
    use tm_proto::{Chat, Message};

    fn sample_chat(guid: &str) -> Chat {
        Chat {
            guid: guid.into(),
            kind: ChatKind::Direct,
            name: "Alex".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![],
            last_message: None,
            last_activity_ms: 100,
            unread_count: 0,
            archived: false,
        }
    }

    fn sample_msg(guid: &str, chat: &str, ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: chat.into(),
            is_from_me: false,
            sender: None,
            kind: MessageKind::Text,
            text: format!("m-{guid}"),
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
    fn builds_from_in_memory_cache() {
        let mut cache = Cache::open_in_memory().unwrap();
        cache.store_chats(&[sample_chat("c1")]).unwrap();
        cache
            .store_messages(
                "c1",
                &[sample_msg("m1", "c1", 10), sample_msg("m2", "c1", 20)],
            )
            .unwrap();
        let snap = DataSnapshot::from_cache(&cache, Some("c1"), SyncStatus::Connecting, false, 40)
            .unwrap();
        assert_eq!(snap.chats.len(), 1);
        assert_eq!(snap.open_messages.len(), 2);
    }
}
