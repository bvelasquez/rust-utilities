//! Fold Messages tapback rows onto their parent [`Message::reactions`].

use tm_proto::{Message, Participant, Reaction};

use crate::contacts::ContactsMap;

use super::reader::{apple_ns_to_unix_ms, RawMessageRow};

/// True for add/remove tapback associated types (not stickers).
pub fn is_tapback(associated_message_type: i64) -> bool {
    (2000..=2007).contains(&associated_message_type)
        || (3000..=3007).contains(&associated_message_type)
}

pub fn is_tapback_removal(associated_message_type: i64) -> bool {
    (3000..=3007).contains(&associated_message_type)
}

/// Strip `p:N/` or `bp:` prefixes; pass through bare GUIDs.
pub fn parse_target_guid(associated_message_guid: &str) -> &str {
    let s = associated_message_guid.trim();
    if let Some(rest) = s.strip_prefix("bp:") {
        return rest;
    }
    if let Some(rest) = s.strip_prefix("p:") {
        if let Some((_, guid)) = rest.split_once('/') {
            return guid;
        }
    }
    s
}

/// Map associated_message_type → (kind, is_removal).
pub fn tapback_kind(associated_message_type: i64) -> Option<(&'static str, bool)> {
    let removal = is_tapback_removal(associated_message_type);
    let base = if removal {
        associated_message_type - 1000
    } else {
        associated_message_type
    };
    let kind = match base {
        2000 => "love",
        2001 => "like",
        2002 => "dislike",
        2003 => "laugh",
        2004 => "emphasis",
        2005 => "question",
        2006 | 2007 => "emoji",
        _ => return None,
    };
    Some((kind, removal))
}

pub fn row_to_reaction(row: &RawMessageRow, contacts: &ContactsMap) -> Option<Reaction> {
    let (kind, _) = tapback_kind(row.associated_message_type)?;
    let ms = apple_ns_to_unix_ms(row.date).unwrap_or(0);
    let emoji = row
        .associated_message_emoji
        .clone()
        .filter(|s| !s.is_empty());
    let sender = if row.is_from_me {
        None
    } else {
        row.handle_id.as_ref().map(|handle| Participant {
            handle: handle.clone(),
            name: contacts.name_for(handle),
        })
    };
    Some(Reaction {
        kind: kind.to_string(),
        emoji,
        sender,
        is_from_me: row.is_from_me,
        ms,
    })
}

fn same_reactor(a: &Reaction, b: &Reaction) -> bool {
    if a.is_from_me != b.is_from_me || a.kind != b.kind {
        return false;
    }
    if a.kind == "emoji" && a.emoji != b.emoji {
        return false;
    }
    match (&a.sender, &b.sender) {
        (None, None) => true,
        (Some(x), Some(y)) => x.handle == y.handle,
        _ => a.is_from_me && b.is_from_me,
    }
}

/// Apply a tapback add/remove onto `parent`.
pub fn apply_tapback_row(
    parent: &mut Message,
    row: &RawMessageRow,
    contacts: &ContactsMap,
) -> bool {
    let Some(reaction) = row_to_reaction(row, contacts) else {
        return false;
    };
    let removal = is_tapback_removal(row.associated_message_type);
    if removal {
        let before = parent.reactions.len();
        parent.reactions.retain(|r| !same_reactor(r, &reaction));
        parent.reactions.len() != before
    } else {
        parent.reactions.retain(|r| !same_reactor(r, &reaction));
        parent.reactions.push(reaction);
        true
    }
}

/// Target message GUID for this tapback row, if any.
pub fn tapback_target(row: &RawMessageRow) -> Option<String> {
    if !is_tapback(row.associated_message_type) {
        return None;
    }
    row.associated_message_guid
        .as_deref()
        .map(parse_target_guid)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_prefixed_and_bare_guids() {
        assert_eq!(
            parse_target_guid("p:0/ABC-123"),
            "ABC-123"
        );
        assert_eq!(parse_target_guid("bp:XYZ"), "XYZ");
        assert_eq!(parse_target_guid("ABC-123"), "ABC-123");
    }

    #[test]
    fn kind_mapping() {
        assert_eq!(tapback_kind(2001), Some(("like", false)));
        assert_eq!(tapback_kind(3001), Some(("like", true)));
        assert_eq!(tapback_kind(2006), Some(("emoji", false)));
        assert_eq!(tapback_kind(1000), None);
    }
}
