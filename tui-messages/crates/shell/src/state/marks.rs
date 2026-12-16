//! Server-synced spam and blocked contacts.
//!
//! A mark is a normalized handle. Direct chats with that participant are hidden
//! from the inbox. The Spam screen is the only place they are listed.

use tm_proto::{Chat, ChatKind, ContactMark, MarkStatus};

/// Normalized handle for a direct chat, when the participant can be marked.
pub fn mark_handle(chat: &Chat) -> Option<String> {
    if chat.kind != ChatKind::Direct {
        return None;
    }
    let handle = chat.participants.first()?.handle.as_str();
    tm_proto::normalize_handle(handle)
}

pub fn inbox_chats(chats: &[Chat], marks: &[ContactMark]) -> Vec<Chat> {
    chats
        .iter()
        .filter(|chat| !is_marked(chat, marks))
        .cloned()
        .collect()
}

pub fn is_marked(chat: &Chat, marks: &[ContactMark]) -> bool {
    let Some(handle) = mark_handle(chat) else {
        return false;
    };
    marks
        .iter()
        .any(|mark| mark.handle == handle && mark.status != MarkStatus::Clear)
}

/// One row in the Spam management screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamContact {
    pub handle: String,
    pub title: String,
    pub status: MarkStatus,
    pub chat_guid: Option<String>,
}

pub fn spam_contacts(chats: &[Chat], marks: &[ContactMark]) -> Vec<SpamContact> {
    let mut rows = Vec::new();
    for mark in marks {
        if mark.status == MarkStatus::Clear {
            continue;
        }
        let chat = chats
            .iter()
            .filter(|chat| mark_handle(chat).as_deref() == Some(mark.handle.as_str()))
            .max_by_key(|chat| chat.last_activity_ms);
        rows.push(SpamContact {
            handle: mark.handle.clone(),
            title: chat
                .map(|chat| chat.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| mark.handle.clone()),
            status: mark.status,
            chat_guid: chat.map(|chat| chat.guid.clone()),
        });
    }
    rows.sort_by(|left, right| {
        left.title
            .to_lowercase()
            .cmp(&right.title.to_lowercase())
            .then_with(|| left.handle.cmp(&right.handle))
    });
    rows
}

pub fn open_chat_handle(chats: &[Chat], open_guid: Option<&str>) -> Option<String> {
    let guid = open_guid?;
    chats
        .iter()
        .find(|chat| chat.guid == guid)
        .and_then(mark_handle)
}

pub fn mark_toast(status: MarkStatus) -> &'static str {
    match status {
        MarkStatus::Spam => "Marked as spam",
        MarkStatus::Blocked => "Marked as blocked",
        MarkStatus::Clear => "Cleared — back in the inbox",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::Participant;

    fn direct(guid: &str, handle: &str, name: &str) -> Chat {
        Chat {
            guid: guid.into(),
            kind: ChatKind::Direct,
            name: name.into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: handle.into(),
                name: Some(name.into()),
            }],
            last_message: None,
            last_activity_ms: 1,
            unread_count: 0,
            archived: false,
        }
    }

    #[test]
    fn marked_direct_chat_is_hidden_and_listed() {
        let chat = direct("any;-;+15551234567", "+1 (555) 123-4567", "Alex");
        let marks = vec![ContactMark {
            handle: "+15551234567".into(),
            status: MarkStatus::Spam,
            updated_ms: 1,
        }];
        assert!(is_marked(&chat, &marks));
        let rows = spam_contacts(std::slice::from_ref(&chat), &marks);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Alex");
        assert_eq!(rows[0].chat_guid.as_deref(), Some("any;-;+15551234567"));
        assert!(!is_marked(&chat, &[]));
    }
}
