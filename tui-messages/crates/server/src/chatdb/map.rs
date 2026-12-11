//! Map raw `chat.db` rows to `tm_proto` types.

use std::collections::{BTreeMap, HashMap, HashSet};

use tm_proto::{
    AttachmentMeta, Chat, ChatKind, DeliveryState, Message, MessageKind, MessagePreview,
    Participant,
};

use crate::contacts::ContactsMap;

use super::decode::is_placeholder_only;
use super::reader::{
    apple_ns_to_unix_ms, ChatDb, RawAttachmentRow, RawChatParticipantRow, RawMessageRow,
};

pub fn is_skipped_associated_type(t: i64) -> bool {
    t == 1000 || (2000..=3007).contains(&t)
}

/// Returns `None` when the row should not be emitted (tapbacks / stickers).
pub fn should_emit(row: &RawMessageRow) -> bool {
    !is_skipped_associated_type(row.associated_message_type)
}

pub fn system_line(row: &RawMessageRow, contacts: &ContactsMap) -> Option<String> {
    let body = ChatDb::body_text(row).filter(|s| !s.trim().is_empty());
    if let Some(b) = body {
        return Some(b);
    }
    let name = row
        .handle_id
        .as_deref()
        .and_then(|h| contacts.name_for(h))
        .or_else(|| row.handle_id.clone());
    match (row.item_type, row.group_action_type) {
        (1, 0) => name.map(|n| format!("{n} joined the conversation")),
        (1, 1) => name.map(|n| format!("{n} left the conversation")),
        (2, _) => Some("Group renamed".into()),
        (3, _) => name.map(|n| format!("{n} left the conversation")),
        (4, _) => Some("Location shared".into()),
        (5, _) => Some("Call".into()),
        (6, _) => Some("Audio message".into()),
        (it, _) if it != 0 => Some("Group update".into()),
        _ => None,
    }
}

pub fn classify_message(row: &RawMessageRow) -> Option<(MessageKind, String)> {
    if !should_emit(row) {
        return None;
    }
    if row.item_type != 0 {
        let line = system_line(row, &ContactsMap::empty())?;
        return Some((MessageKind::System, line));
    }
    if row.balloon_bundle_id.is_some() {
        let text = ChatDb::body_text(row).unwrap_or_default();
        return Some((MessageKind::App, text));
    }
    let body = ChatDb::body_text(row).unwrap_or_default();
    if is_placeholder_only(&body) || (body.trim().is_empty() && row.cache_has_attachments) {
        return Some((MessageKind::Attachment, String::new()));
    }
    Some((MessageKind::Text, body))
}

fn delivery_state(row: &RawMessageRow) -> Option<DeliveryState> {
    if !row.is_from_me {
        return None;
    }
    if row.error != 0 {
        return Some(DeliveryState::Failed);
    }
    if row.date_read > 0 {
        return Some(DeliveryState::Read);
    }
    if row.date_delivered > 0 || row.is_delivered {
        return Some(DeliveryState::Delivered);
    }
    Some(DeliveryState::Sent)
}

pub fn map_attachments(rows: &[RawAttachmentRow]) -> Vec<AttachmentMeta> {
    rows.iter()
        .map(|a| AttachmentMeta {
            id: a.guid.clone(),
            name: a.transfer_name.clone().or(a.filename.clone()),
            mime: a.mime_type.clone(),
            size: a.total_bytes.and_then(|n| u64::try_from(n).ok()),
        })
        .collect()
}

pub fn map_message(
    row: &RawMessageRow,
    attachments: &[RawAttachmentRow],
    contacts: &ContactsMap,
) -> Option<Message> {
    if !should_emit(row) {
        return None;
    }
    let sent_ms = apple_ns_to_unix_ms(row.date)?;
    let (kind, text) = if row.item_type != 0 {
        let line = system_line(row, contacts)?;
        (MessageKind::System, line)
    } else if row.balloon_bundle_id.is_some() {
        (MessageKind::App, ChatDb::body_text(row).unwrap_or_default())
    } else {
        let body = ChatDb::body_text(row).unwrap_or_default();
        if is_placeholder_only(&body)
            || (body.trim().is_empty() && (row.cache_has_attachments || !attachments.is_empty()))
        {
            (MessageKind::Attachment, String::new())
        } else {
            (MessageKind::Text, body)
        }
    };

    if row.item_type != 0 && text.is_empty() {
        return None;
    }

    let sender = if row.is_from_me {
        None
    } else {
        row.handle_id.as_ref().map(|handle| Participant {
            handle: handle.clone(),
            name: contacts.name_for(handle),
        })
    };

    let reply_to_guid = row
        .thread_originator_guid
        .clone()
        .or_else(|| row.reply_to_guid.clone());

    Some(Message {
        guid: row.guid.clone(),
        chat_guid: row.chat_guid.clone(),
        is_from_me: row.is_from_me,
        sender,
        kind,
        text,
        sent_ms,
        delivered_ms: apple_ns_to_unix_ms(row.date_delivered),
        read_ms: apple_ns_to_unix_ms(row.date_read),
        edited_ms: apple_ns_to_unix_ms(row.date_edited),
        retracted: row.date_retracted > 0,
        service: row.service.clone(),
        state: delivery_state(row),
        client_id: None,
        reply_to_guid,
        attachments: map_attachments(attachments),
        reactions: vec![],
    })
}

fn chat_title(
    style: i64,
    display_name: &Option<String>,
    participants: &[Participant],
    chat_identifier: &str,
) -> (Option<String>, String) {
    let group_name = display_name
        .as_ref()
        .filter(|s| !s.trim().is_empty())
        .cloned();
    let name = if style == 43 {
        if let Some(ref gn) = group_name {
            gn.clone()
        } else {
            format_participant_labels(participants, chat_identifier)
        }
    } else {
        participants
            .first()
            .map(|p| p.label().to_owned())
            .unwrap_or_else(|| chat_identifier.to_owned())
    };
    (group_name, name)
}

fn format_participant_labels(participants: &[Participant], fallback: &str) -> String {
    if participants.is_empty() {
        return fallback.to_owned();
    }
    let labels: Vec<&str> = participants.iter().map(|p| p.label()).collect();
    if labels.len() <= 3 {
        labels.join(", ")
    } else {
        format!(
            "{}, +{}",
            labels[..3].join(", "),
            labels.len().saturating_sub(3)
        )
    }
}

pub struct ChatBuilder {
    pub guid: String,
    pub chat_identifier: String,
    pub display_name: Option<String>,
    pub service_name: String,
    pub style: i64,
    pub archived: bool,
    pub participants: Vec<Participant>,
    pub local_handles: HashSet<String>,
}

impl ChatBuilder {
    pub fn from_rows(rows: &[RawChatParticipantRow], contacts: &ContactsMap) -> Vec<Self> {
        let mut map: BTreeMap<i64, ChatBuilder> = BTreeMap::new();
        for row in rows {
            let entry = map.entry(row.chat_rowid).or_insert_with(|| {
                let local = [
                    row.account_login.as_deref(),
                    row.last_addressed_handle.as_deref(),
                ]
                .into_iter()
                .flatten()
                .map(str::to_owned)
                .collect::<HashSet<_>>();
                ChatBuilder {
                    guid: row.guid.clone(),
                    chat_identifier: row.chat_identifier.clone(),
                    display_name: row.display_name.clone(),
                    service_name: row.service_name.clone(),
                    style: row.style,
                    archived: row.is_archived,
                    participants: Vec::new(),
                    local_handles: local,
                }
            });
            if let Some(handle) = row.participant.clone() {
                if !entry.local_handles.contains(&handle) {
                    entry.participants.push(Participant {
                        handle: handle.clone(),
                        name: contacts.name_for(&handle),
                    });
                }
            }
        }
        map.into_values().collect()
    }

    pub fn to_chat(
        &self,
        last_message: Option<MessagePreview>,
        last_activity_ms: i64,
        unread_count: u32,
    ) -> Chat {
        let kind = if self.style == 43 {
            ChatKind::Group
        } else {
            ChatKind::Direct
        };
        let (group_name, name) = chat_title(
            self.style,
            &self.display_name,
            &self.participants,
            &self.chat_identifier,
        );
        Chat {
            guid: self.guid.clone(),
            kind,
            name,
            group_name,
            service: self.service_name.clone(),
            participants: self.participants.clone(),
            last_message,
            last_activity_ms,
            unread_count,
            archived: self.archived,
        }
    }

    pub fn direct_handle_normalized(&self) -> Option<String> {
        if self.style != 45 {
            return None;
        }
        let p = self.participants.first()?;
        Some(crate::contacts::normalize_handle(&p.handle).unwrap_or_else(|| p.handle.clone()))
    }
}

pub fn preview_from_message(msg: &Message) -> MessagePreview {
    msg.preview()
}

pub fn compute_chat_from_messages(
    builder: &ChatBuilder,
    messages: &[Message],
    unread_count: u32,
) -> Chat {
    let displayable: Vec<&Message> = messages
        .iter()
        .filter(|m| should_emit_raw_kind(m))
        .collect();
    let last = displayable
        .iter()
        .max_by_key(|m| (m.sent_ms, &m.guid))
        .map(|m| preview_from_message(m));
    let last_activity_ms = last.as_ref().map(|p| p.sent_ms).unwrap_or(0);
    builder.to_chat(last, last_activity_ms, unread_count)
}

fn should_emit_raw_kind(m: &Message) -> bool {
    m.kind != MessageKind::System || !m.text.is_empty()
}

pub fn unread_for_chat(rows: &[&RawMessageRow]) -> u32 {
    rows.iter()
        .filter(|r| {
            !r.is_from_me
                && !r.is_read
                && r.item_type == 0
                && r.associated_message_type == 0
                && should_emit(r)
        })
        .count() as u32
}

pub fn group_messages_by_chat(rows: Vec<RawMessageRow>) -> HashMap<String, Vec<RawMessageRow>> {
    let mut out: HashMap<String, Vec<RawMessageRow>> = HashMap::new();
    for row in rows {
        out.entry(row.chat_guid.clone()).or_default().push(row);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::ContactsMap;
    use crate::testutil::chatdb_fixture::{seed_basic, FixtureDb};
    use tm_proto::DeliveryState;

    fn map_all(path: &std::path::Path) -> Vec<Message> {
        let db = ChatDb::open(path).unwrap();
        let contacts = ContactsMap::empty();
        let rows = db.all_messages().unwrap();
        rows.iter()
            .filter_map(|r| {
                let atts = db.attachments_for_message(r.rowid).unwrap();
                map_message(r, &atts, &contacts)
            })
            .collect()
    }

    #[test]
    fn skips_tapbacks_and_maps_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        let msgs = map_all(&path);
        assert!(!msgs.iter().any(|m| m.guid == seed.tapback_guid));
        let attach_idx = seed
            .message_rowids
            .iter()
            .position(|r| *r == seed.attachment_message_rowid)
            .unwrap();
        let attach = msgs
            .iter()
            .find(|m| m.guid == seed.message_guids[attach_idx])
            .expect("attachment message");
        assert_eq!(attach.kind, MessageKind::Attachment);
        assert!(attach.text.is_empty());
        let idx = seed
            .message_rowids
            .iter()
            .position(|&r| r == seed.group_event_rowid)
            .unwrap();
        let system = msgs
            .iter()
            .find(|m| m.guid == seed.message_guids[idx])
            .unwrap();
        assert_eq!(system.kind, MessageKind::System);
    }

    #[test]
    fn outgoing_state_derivation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        fixture.set_error(seed.text_column_rowid, 5);
        let row = ChatDb::open(&path)
            .unwrap()
            .messages_by_rowids(&[seed.text_column_rowid])
            .unwrap()
            .pop()
            .unwrap();
        let msg = map_message(&row, &[], &ContactsMap::empty()).unwrap();
        assert_eq!(msg.state, Some(DeliveryState::Failed));
    }

    #[test]
    fn group_name_and_direct_title() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        let db = ChatDb::open(&path).unwrap();
        let rows = db.chats_with_participants().unwrap();
        let builders = ChatBuilder::from_rows(&rows, &ContactsMap::empty());
        let dm = builders
            .iter()
            .find(|b| b.guid == seed.dm_chat_guid)
            .unwrap();
        let chat = dm.to_chat(None, 0, 0);
        assert_eq!(chat.name, "+15551230001");
        let group = builders
            .iter()
            .find(|b| b.guid == seed.group_chat_guid)
            .unwrap();
        let gchat = group.to_chat(None, 0, 0);
        assert_eq!(gchat.group_name.as_deref(), Some("Ski Trip"));
        assert_eq!(gchat.name, "Ski Trip");
    }
}
