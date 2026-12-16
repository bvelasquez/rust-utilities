//! Probe Apple `chat.db` and build SQL that survives optional-column drift.
//!
//! Core tables/columns must exist. Optional columns are selected as `NULL` /
//! `0` when absent so `prepare` cannot fail on a dropped macOS 26 field.

use std::collections::HashSet;

use anyhow::{anyhow, Context};
use rusqlite::Connection;

/// Classified Messages schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaProfile {
    /// Current macOS 26 fixture shape, including `associated_message_emoji`.
    Macos26,
    /// Core columns present, emoji tapback column absent.
    Legacy,
    /// Core present, some other optionals missing.
    Compatible,
    /// Required table or column missing.
    Unsupported,
}

impl SchemaProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Macos26 => "macos26",
            Self::Legacy => "legacy",
            Self::Compatible => "compatible",
            Self::Unsupported => "unsupported",
        }
    }
}

/// Live column sets and the SQL fragments derived from them.
#[derive(Debug, Clone)]
pub struct ChatSchema {
    pub profile: SchemaProfile,
    pub missing: Vec<String>,
    message_cols: HashSet<String>,
    chat_cols: HashSet<String>,
    handle_cols: HashSet<String>,
    join_cols: HashSet<String>,
    attachment_cols: HashSet<String>,
    has_attachment: bool,
    has_message_attachment_join: bool,
}

impl ChatSchema {
    pub fn probe(conn: &Connection) -> anyhow::Result<Self> {
        let tables = table_names(conn)?;
        let mut missing = Vec::new();
        for table in [
            "message",
            "chat",
            "handle",
            "chat_message_join",
            "chat_handle_join",
        ] {
            if !tables.contains(table) {
                missing.push(format!("table {table}"));
            }
        }

        let message_cols = if tables.contains("message") {
            column_names(conn, "message")?
        } else {
            HashSet::new()
        };
        let chat_cols = if tables.contains("chat") {
            column_names(conn, "chat")?
        } else {
            HashSet::new()
        };
        let handle_cols = if tables.contains("handle") {
            column_names(conn, "handle")?
        } else {
            HashSet::new()
        };
        let has_attachment = tables.contains("attachment");
        let has_message_attachment_join = tables.contains("message_attachment_join");
        let attachment_cols = if has_attachment {
            column_names(conn, "attachment")?
        } else {
            HashSet::new()
        };

        require_col(&message_cols, "message", "guid", &mut missing);
        require_col(&message_cols, "message", "date", &mut missing);
        require_col(&message_cols, "message", "is_from_me", &mut missing);
        require_col(&chat_cols, "chat", "guid", &mut missing);
        require_col(&handle_cols, "handle", "id", &mut missing);
        let join_cols = if tables.contains("chat_message_join") {
            let join = column_names(conn, "chat_message_join")?;
            require_col(&join, "chat_message_join", "chat_id", &mut missing);
            require_col(&join, "chat_message_join", "message_id", &mut missing);
            join
        } else {
            HashSet::new()
        };
        if tables.contains("chat_handle_join") {
            let join = column_names(conn, "chat_handle_join")?;
            require_col(&join, "chat_handle_join", "chat_id", &mut missing);
            require_col(&join, "chat_handle_join", "handle_id", &mut missing);
        }
        if !message_cols.contains("text") && !message_cols.contains("attributedBody") {
            missing.push("message.text or message.attributedBody".into());
        }

        let profile = if !missing.is_empty() {
            SchemaProfile::Unsupported
        } else if message_cols.contains("associated_message_emoji")
            && message_cols.contains("reply_to_guid")
            && message_cols.contains("thread_originator_guid")
            && message_cols.contains("balloon_bundle_id")
        {
            SchemaProfile::Macos26
        } else if !message_cols.contains("associated_message_emoji") {
            SchemaProfile::Legacy
        } else {
            SchemaProfile::Compatible
        };

        Ok(Self {
            profile,
            missing,
            message_cols,
            chat_cols,
            handle_cols,
            join_cols,
            attachment_cols,
            has_attachment,
            has_message_attachment_join,
        })
    }

    pub fn unsupported_error(&self) -> anyhow::Error {
        anyhow!(
            "unsupported chat.db schema (missing {})",
            self.missing.join(", ")
        )
    }

    fn mcol(&self, name: &str, fallback: &str) -> String {
        if self.message_cols.contains(name) {
            format!("m.{name}")
        } else {
            fallback.to_string()
        }
    }

    fn ccol(&self, name: &str, fallback: &str) -> String {
        if self.chat_cols.contains(name) {
            format!("c.{name}")
        } else {
            fallback.to_string()
        }
    }

    fn hcol(&self, name: &str, fallback: &str) -> String {
        if self.handle_cols.contains(name) {
            format!("h.{name}")
        } else {
            fallback.to_string()
        }
    }

    /// SELECT list matching [`super::reader::RawMessageRow`] field order.
    pub fn message_select(&self) -> String {
        let handle_join = if self.message_cols.contains("handle_id") {
            "LEFT JOIN handle h ON h.ROWID = m.handle_id"
        } else {
            ""
        };
        let handle_id = if self.message_cols.contains("handle_id") {
            self.hcol("id", "NULL")
        } else {
            "NULL".into()
        };
        format!(
            "SELECT m.ROWID, m.guid, {text}, {body}, m.date, {date_read}, {date_delivered},
       {date_edited}, {date_retracted}, m.is_from_me, {service}, {assoc_guid},
       {assoc_type}, {assoc_emoji}, {item_type}, {group_action},
       {cache_att}, {thread_orig}, {reply_to}, {balloon},
       {is_read}, {is_sent}, {is_delivered}, {error}, {handle_id} AS handle_id, c.guid AS chat_guid
FROM message m
JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
JOIN chat c ON c.ROWID = cmj.chat_id
{handle_join}",
            text = self.mcol("text", "NULL"),
            body = self.mcol("attributedBody", "NULL"),
            date_read = self.mcol("date_read", "0"),
            date_delivered = self.mcol("date_delivered", "0"),
            date_edited = self.mcol("date_edited", "0"),
            date_retracted = self.mcol("date_retracted", "0"),
            service = self.mcol("service", "''"),
            assoc_guid = self.mcol("associated_message_guid", "NULL"),
            assoc_type = self.mcol("associated_message_type", "0"),
            assoc_emoji = self.mcol("associated_message_emoji", "NULL"),
            item_type = self.mcol("item_type", "0"),
            group_action = self.mcol("group_action_type", "0"),
            cache_att = self.mcol("cache_has_attachments", "0"),
            thread_orig = self.mcol("thread_originator_guid", "NULL"),
            reply_to = self.mcol("reply_to_guid", "NULL"),
            balloon = self.mcol("balloon_bundle_id", "NULL"),
            is_read = self.mcol("is_read", "0"),
            is_sent = self.mcol("is_sent", "0"),
            is_delivered = self.mcol("is_delivered", "0"),
            error = self.mcol("error", "0"),
        )
    }

    pub fn fingerprint_select(&self) -> String {
        format!(
            "SELECT m.ROWID, m.guid, {date_read}, {date_delivered}, {date_edited}, {date_retracted},
       {is_read}, {is_delivered}, {is_sent}, {error}
FROM message m",
            date_read = self.mcol("date_read", "0"),
            date_delivered = self.mcol("date_delivered", "0"),
            date_edited = self.mcol("date_edited", "0"),
            date_retracted = self.mcol("date_retracted", "0"),
            is_read = self.mcol("is_read", "0"),
            is_delivered = self.mcol("is_delivered", "0"),
            is_sent = self.mcol("is_sent", "0"),
            error = self.mcol("error", "0"),
        )
    }

    pub fn fingerprint_global_sql(&self) -> String {
        format!(
            "SELECT COUNT(*), COALESCE(MAX({edited}),0), COALESCE(MAX({retracted}),0),
       COALESCE(MAX({read}),0), COALESCE(MAX({delivered}),0), COALESCE(SUM({is_read}),0)
FROM message",
            edited = if self.message_cols.contains("date_edited") {
                "date_edited"
            } else {
                "0"
            },
            retracted = if self.message_cols.contains("date_retracted") {
                "date_retracted"
            } else {
                "0"
            },
            read = if self.message_cols.contains("date_read") {
                "date_read"
            } else {
                "0"
            },
            delivered = if self.message_cols.contains("date_delivered") {
                "date_delivered"
            } else {
                "0"
            },
            is_read = if self.message_cols.contains("is_read") {
                "is_read"
            } else {
                "0"
            },
        )
    }

    pub fn chats_sql(&self) -> String {
        let last_date = if self.join_cols.contains("message_date") {
            "COALESCE((SELECT MAX(message_date) FROM chat_message_join WHERE chat_id = c.ROWID), 0)"
                .to_string()
        } else if self.message_cols.contains("date") {
            "COALESCE((SELECT MAX(m.date) FROM chat_message_join cmj JOIN message m ON m.ROWID = cmj.message_id WHERE cmj.chat_id = c.ROWID), 0)".to_string()
        } else {
            "0".to_string()
        };
        format!(
            "SELECT c.ROWID, c.guid, {ident}, {display}, {service}, {style},
       {archived}, {part} AS participant, {part_svc} AS participant_service,
       {last_date},
       {login}, {last_addr}
FROM chat c
LEFT JOIN chat_handle_join chj ON chj.chat_id = c.ROWID
LEFT JOIN handle h ON h.ROWID = chj.handle_id
ORDER BY c.ROWID",
            ident = self.ccol("chat_identifier", "c.guid"),
            display = self.ccol("display_name", "NULL"),
            service = self.ccol("service_name", "''"),
            style = self.ccol("style", "45"),
            archived = self.ccol("is_archived", "0"),
            part = self.hcol("id", "NULL"),
            part_svc = self.hcol("service", "NULL"),
            login = self.ccol("account_login", "NULL"),
            last_addr = self.ccol("last_addressed_handle", "NULL"),
        )
    }

    pub fn attachments_for_message_sql(&self) -> Option<String> {
        if !self.has_attachment || !self.has_message_attachment_join {
            return None;
        }
        Some(format!(
            "SELECT a.guid, {filename}, {mime}, {transfer}, {total}
FROM message_attachment_join maj JOIN attachment a ON a.ROWID = maj.attachment_id
WHERE maj.message_id = ?1 ORDER BY a.ROWID",
            filename = acol(&self.attachment_cols, "filename"),
            mime = acol(&self.attachment_cols, "mime_type"),
            transfer = acol(&self.attachment_cols, "transfer_name"),
            total = if self.attachment_cols.contains("total_bytes") {
                "a.total_bytes"
            } else {
                "NULL"
            },
        ))
    }

    pub fn attachment_by_guid_sql(&self) -> Option<String> {
        if !self.has_attachment || !self.attachment_cols.contains("guid") {
            return None;
        }
        Some(format!(
            "SELECT a.guid, {filename}, {mime}, {transfer}, {total}
FROM attachment a WHERE a.guid = ?1 LIMIT 1",
            filename = acol(&self.attachment_cols, "filename"),
            mime = acol(&self.attachment_cols, "mime_type"),
            transfer = acol(&self.attachment_cols, "transfer_name"),
            total = if self.attachment_cols.contains("total_bytes") {
                "a.total_bytes"
            } else {
                "NULL"
            },
        ))
    }

    pub fn unread_sql(&self) -> String {
        let is_read = if self.message_cols.contains("is_read") {
            "m.is_read"
        } else {
            "0"
        };
        let item_type = if self.message_cols.contains("item_type") {
            "m.item_type"
        } else {
            "0"
        };
        let assoc = if self.message_cols.contains("associated_message_type") {
            "m.associated_message_type"
        } else {
            "0"
        };
        format!(
            "SELECT cmj.chat_id, COUNT(*) AS unread
FROM message m
JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
WHERE m.is_from_me = 0 AND COALESCE({is_read}, 0) = 0 AND COALESCE({item_type}, 0) = 0
  AND COALESCE({assoc}, 0) = 0
GROUP BY cmj.chat_id"
        )
    }

    pub fn newest_sql(&self) -> String {
        let item_type = if self.message_cols.contains("item_type") {
            "m.item_type"
        } else {
            "0"
        };
        let assoc = if self.message_cols.contains("associated_message_type") {
            "m.associated_message_type"
        } else {
            "0"
        };
        format!(
            "SELECT cmj.chat_id, MAX(m.ROWID)
FROM message m
JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
WHERE COALESCE({item_type}, 0) = 0
  AND NOT (COALESCE({assoc}, 0) BETWEEN 2000 AND 3007)
  AND COALESCE({assoc}, 0) != 1000
GROUP BY cmj.chat_id"
        )
    }

    pub fn tapback_where(&self) -> &'static str {
        if self.message_cols.contains("associated_message_type") {
            "WHERE (m.associated_message_type BETWEEN 2000 AND 2007
    OR m.associated_message_type BETWEEN 3000 AND 3007)"
        } else {
            "WHERE 0"
        }
    }
}

fn acol(cols: &HashSet<String>, name: &str) -> String {
    if cols.contains(name) {
        format!("a.{name}")
    } else {
        "NULL".into()
    }
}

fn require_col(cols: &HashSet<String>, table: &str, col: &str, missing: &mut Vec<String>) {
    if !cols.contains(col) {
        missing.push(format!("{table}.{col}"));
    }
}

fn table_names(conn: &Connection) -> anyhow::Result<HashSet<String>> {
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .context("sqlite_master")?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for row in rows {
        out.insert(row?);
    }
    Ok(out)
}

fn column_names(conn: &Connection, table: &str) -> anyhow::Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
    let mut out = HashSet::new();
    for row in rows {
        out.insert(row?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::chatdb_fixture::FixtureDb;

    #[test]
    fn macos26_fixture_is_macos26() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let _fx = FixtureDb::create(&path).unwrap();
        let conn = rusqlite::Connection::open(&path).unwrap();
        let schema = ChatSchema::probe(&conn).unwrap();
        assert_eq!(schema.profile, SchemaProfile::Macos26);
        assert!(schema.missing.is_empty());
        conn.prepare(&schema.message_select()).unwrap();
        conn.prepare(&schema.chats_sql()).unwrap();
        conn.prepare(&schema.fingerprint_select()).unwrap();
    }

    #[test]
    fn legacy_fixture_reads_without_emoji_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fx = FixtureDb::create_legacy(&path).unwrap();
        crate::testutil::chatdb_fixture::seed_basic(&fx);
        let db = crate::chatdb::ChatDb::open(&path).unwrap();
        assert_eq!(db.schema_profile(), SchemaProfile::Legacy);
        let all = db.all_messages().unwrap();
        assert!(!all.is_empty());
        assert!(all.iter().all(|r| r.associated_message_emoji.is_none()));
    }

    #[test]
    fn compatible_fixture_reads_without_reply_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fx = FixtureDb::create_compatible(&path).unwrap();
        crate::testutil::chatdb_fixture::seed_basic(&fx);
        let db = crate::chatdb::ChatDb::open(&path).unwrap();
        assert_eq!(db.schema_profile(), SchemaProfile::Compatible);
        assert!(!db.all_messages().unwrap().is_empty());
    }

    #[test]
    fn unsupported_fixture_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let _fx = FixtureDb::create_unsupported(&path).unwrap();
        let err = match crate::chatdb::ChatDb::open(&path) {
            Ok(_) => panic!("unsupported schema must fail open"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("unsupported chat.db schema"), "{err}");
        assert!(err.contains("handle"), "{err}");
    }
}
