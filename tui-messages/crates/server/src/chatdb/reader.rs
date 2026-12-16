//! Read-only access to Apple Messages `chat.db`.

use std::path::Path;

use anyhow::Context;
use rusqlite::{Connection, OpenFlags};

use super::decode::decode_attributed_body;
use super::schema::{ChatSchema, SchemaProfile};

pub const APPLE_EPOCH_UNIX_MS: i64 = 978_307_200_000;

/// Convert Apple ns since 2001-01-01 to Unix ms. `0` stays unset (`None`).
pub fn apple_ns_to_unix_ms(ns: i64) -> Option<i64> {
    (ns != 0).then(|| ns / 1_000_000 + APPLE_EPOCH_UNIX_MS)
}

#[derive(Debug, Clone)]
pub struct RawMessageRow {
    pub rowid: i64,
    pub guid: String,
    pub text: Option<String>,
    pub attributed_body: Option<Vec<u8>>,
    pub date: i64,
    pub date_read: i64,
    pub date_delivered: i64,
    pub date_edited: i64,
    pub date_retracted: i64,
    pub is_from_me: bool,
    pub service: String,
    pub associated_message_guid: Option<String>,
    pub associated_message_type: i64,
    /// Custom emoji tapback glyph (macOS 26+); `None` when column empty/absent.
    pub associated_message_emoji: Option<String>,
    pub item_type: i64,
    pub group_action_type: i64,
    pub cache_has_attachments: bool,
    pub thread_originator_guid: Option<String>,
    pub reply_to_guid: Option<String>,
    pub balloon_bundle_id: Option<String>,
    pub is_read: bool,
    pub is_sent: bool,
    pub is_delivered: bool,
    pub error: i64,
    pub handle_id: Option<String>,
    pub chat_guid: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageFingerprint {
    pub date_read: i64,
    pub date_delivered: i64,
    pub date_edited: i64,
    pub date_retracted: i64,
    pub is_read: bool,
    pub is_delivered: bool,
    pub is_sent: bool,
    pub error: i64,
}

impl MessageFingerprint {
    pub fn from_row(row: &RawMessageRow) -> Self {
        Self {
            date_read: row.date_read,
            date_delivered: row.date_delivered,
            date_edited: row.date_edited,
            date_retracted: row.date_retracted,
            is_read: row.is_read,
            is_delivered: row.is_delivered,
            is_sent: row.is_sent,
            error: row.error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlobalFingerprint {
    pub count: i64,
    pub max_edited: i64,
    pub max_retracted: i64,
    pub max_read: i64,
    pub max_delivered: i64,
    pub sum_is_read: i64,
}

#[derive(Debug, Clone)]
pub struct RawChatParticipantRow {
    pub chat_rowid: i64,
    pub guid: String,
    pub chat_identifier: String,
    pub display_name: Option<String>,
    pub service_name: String,
    pub style: i64,
    pub is_archived: bool,
    pub participant: Option<String>,
    pub participant_service: Option<String>,
    pub last_date: i64,
    pub account_login: Option<String>,
    pub last_addressed_handle: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFingerprint {
    pub display_name: Option<String>,
    pub participants_hash: u64,
    pub archived: bool,
}

#[derive(Debug, Clone)]
pub struct RawAttachmentRow {
    pub guid: String,
    pub filename: Option<String>,
    pub mime_type: Option<String>,
    pub transfer_name: Option<String>,
    pub total_bytes: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ChatSummaryRow {
    pub chat_rowid: i64,
    pub unread_count: u32,
    pub newest_message_rowid: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct MessageRef {
    pub rowid: i64,
    pub guid: String,
    pub chat_guid: String,
}

pub struct ChatDb {
    conn: Connection,
    schema: ChatSchema,
}

impl ChatDb {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            anyhow::bail!("chat.db missing at {}", path.display());
        }
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .with_context(|| format!("open chat.db at {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_millis(2_000))?;
        conn.execute_batch("PRAGMA query_only=1;")?;
        let schema = ChatSchema::probe(&conn).context("probe chat.db schema")?;
        if schema.profile == SchemaProfile::Unsupported {
            return Err(schema.unsupported_error());
        }
        Ok(Self { conn, schema })
    }

    pub fn schema_profile(&self) -> SchemaProfile {
        self.schema.profile
    }

    pub fn max_rowid(&self) -> anyhow::Result<i64> {
        self.conn
            .query_row("SELECT COALESCE(MAX(ROWID),0) FROM message", [], |r| {
                r.get(0)
            })
            .context("max_rowid")
    }

    pub fn new_messages(&self, after_rowid: i64, limit: i64) -> anyhow::Result<Vec<RawMessageRow>> {
        let sql = format!(
            "{}\nWHERE m.ROWID > ?1\nORDER BY m.ROWID\nLIMIT ?2",
            self.schema.message_select()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([after_rowid, limit], map_raw_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn all_messages(&self) -> anyhow::Result<Vec<RawMessageRow>> {
        let sql = format!("{}\nORDER BY m.ROWID", self.schema.message_select());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], map_raw_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn message_refs(&self) -> anyhow::Result<Vec<MessageRef>> {
        let sql = "\
SELECT m.ROWID, m.guid, c.guid AS chat_guid
FROM message m
JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
JOIN chat c ON c.ROWID = cmj.chat_id
ORDER BY m.ROWID";
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(MessageRef {
                    rowid: r.get(0)?,
                    guid: r.get(1)?,
                    chat_guid: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn messages_by_rowids(&self, rowids: &[i64]) -> anyhow::Result<Vec<RawMessageRow>> {
        if rowids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = rowids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "{}\nWHERE m.ROWID IN ({placeholders})\nORDER BY m.ROWID",
            self.schema.message_select()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(rowids), map_raw_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fingerprint_window(
        &self,
        min_rowid: i64,
    ) -> anyhow::Result<Vec<(i64, String, MessageFingerprint)>> {
        let sql = format!(
            "{} WHERE m.ROWID > ?1 ORDER BY m.ROWID",
            self.schema.fingerprint_select()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([min_rowid], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    MessageFingerprint {
                        date_read: r.get(2)?,
                        date_delivered: r.get(3)?,
                        date_edited: r.get(4)?,
                        date_retracted: r.get(5)?,
                        is_read: r.get::<_, i64>(6)? != 0,
                        is_delivered: r.get::<_, i64>(7)? != 0,
                        is_sent: r.get::<_, i64>(8)? != 0,
                        error: r.get(9)?,
                    },
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fingerprint_all(&self) -> anyhow::Result<Vec<(i64, String, MessageFingerprint)>> {
        let sql = format!("{} ORDER BY m.ROWID", self.schema.fingerprint_select());
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    MessageFingerprint {
                        date_read: r.get(2)?,
                        date_delivered: r.get(3)?,
                        date_edited: r.get(4)?,
                        date_retracted: r.get(5)?,
                        is_read: r.get::<_, i64>(6)? != 0,
                        is_delivered: r.get::<_, i64>(7)? != 0,
                        is_sent: r.get::<_, i64>(8)? != 0,
                        error: r.get(9)?,
                    },
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn fingerprint_global(&self) -> anyhow::Result<GlobalFingerprint> {
        let sql = self.schema.fingerprint_global_sql();
        self.conn
            .query_row(&sql, [], |r| {
                Ok(GlobalFingerprint {
                    count: r.get(0)?,
                    max_edited: r.get(1)?,
                    max_retracted: r.get(2)?,
                    max_read: r.get(3)?,
                    max_delivered: r.get(4)?,
                    sum_is_read: r.get(5)?,
                })
            })
            .context("fingerprint_global")
    }

    pub fn chats_with_participants(&self) -> anyhow::Result<Vec<RawChatParticipantRow>> {
        let sql = self.schema.chats_sql();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RawChatParticipantRow {
                    chat_rowid: r.get(0)?,
                    guid: r.get(1)?,
                    chat_identifier: r.get(2)?,
                    display_name: r.get(3)?,
                    service_name: r.get(4)?,
                    style: r.get(5)?,
                    is_archived: r.get::<_, i64>(6)? != 0,
                    participant: r.get(7)?,
                    participant_service: r.get(8)?,
                    last_date: r.get(9)?,
                    account_login: r.get(10)?,
                    last_addressed_handle: r.get(11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Unread counts and newest displayable message rowid per chat.
    pub fn chat_summaries(&self) -> anyhow::Result<Vec<ChatSummaryRow>> {
        let unread_sql = self.schema.unread_sql();
        let mut unread: std::collections::HashMap<i64, u32> = std::collections::HashMap::new();
        {
            let mut stmt = self.conn.prepare(&unread_sql)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows.flatten() {
                unread.insert(row.0, row.1 as u32);
            }
        }

        let newest_sql = self.schema.newest_sql();
        let mut newest: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
        {
            let mut stmt = self.conn.prepare(&newest_sql)?;
            let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
            for row in rows.flatten() {
                newest.insert(row.0, row.1);
            }
        }

        let chat_ids: std::collections::BTreeSet<i64> =
            unread.keys().chain(newest.keys()).copied().collect();
        Ok(chat_ids
            .into_iter()
            .map(|chat_rowid| ChatSummaryRow {
                chat_rowid,
                unread_count: unread.get(&chat_rowid).copied().unwrap_or(0),
                newest_message_rowid: newest.get(&chat_rowid).copied(),
            })
            .collect())
    }

    pub fn chat_fingerprints(&self) -> anyhow::Result<Vec<(String, ChatFingerprint)>> {
        let rows = self.chats_with_participants()?;
        let mut by_chat: std::collections::BTreeMap<
            i64,
            (String, Option<String>, bool, Vec<String>),
        > = std::collections::BTreeMap::new();
        for row in rows {
            let entry = by_chat.entry(row.chat_rowid).or_insert_with(|| {
                (
                    row.guid.clone(),
                    row.display_name.clone(),
                    row.is_archived,
                    Vec::new(),
                )
            });
            if let Some(p) = row.participant {
                entry.3.push(p);
            }
        }
        Ok(by_chat
            .into_values()
            .map(|(guid, display_name, archived, mut parts)| {
                parts.sort();
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                use std::hash::{Hash, Hasher as _};
                for p in &parts {
                    p.hash(&mut hasher);
                }
                (
                    guid,
                    ChatFingerprint {
                        display_name,
                        participants_hash: hasher.finish(),
                        archived,
                    },
                )
            })
            .collect())
    }

    /// All tapback add/remove rows, oldest first (for one-shot reaction backfill).
    pub fn tapback_rows(&self) -> anyhow::Result<Vec<RawMessageRow>> {
        let sql = format!(
            "{}\n{}\nORDER BY m.ROWID",
            self.schema.message_select(),
            self.schema.tapback_where()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([], map_raw_message)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Look up a single message by GUID (for folding tapbacks onto parents).
    pub fn message_by_guid(&self, guid: &str) -> anyhow::Result<Option<RawMessageRow>> {
        let sql = format!(
            "{}\nWHERE m.guid = ?1\nLIMIT 1",
            self.schema.message_select()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query_map([guid], map_raw_message)?;
        Ok(rows.next().transpose()?)
    }

    pub fn attachments_for_message(
        &self,
        message_rowid: i64,
    ) -> anyhow::Result<Vec<RawAttachmentRow>> {
        let Some(sql) = self.schema.attachments_for_message_sql() else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([message_rowid], |r| {
                Ok(RawAttachmentRow {
                    guid: r.get(0)?,
                    filename: r.get(1)?,
                    mime_type: r.get(2)?,
                    transfer_name: r.get(3)?,
                    total_bytes: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Resolve an attachment by Apple `attachment.guid`.
    pub fn attachment_by_guid(&self, guid: &str) -> anyhow::Result<Option<RawAttachmentRow>> {
        let Some(sql) = self.schema.attachment_by_guid_sql() else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let mut rows = stmt.query_map([guid], |r| {
            Ok(RawAttachmentRow {
                guid: r.get(0)?,
                filename: r.get(1)?,
                mime_type: r.get(2)?,
                transfer_name: r.get(3)?,
                total_bytes: r.get(4)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    /// Decode body: `text` column else `attributedBody`.
    pub fn body_text(row: &RawMessageRow) -> Option<String> {
        if let Some(t) = row.text.as_ref() {
            if !t.is_empty() {
                return Some(t.clone());
            }
        }
        row.attributed_body
            .as_deref()
            .and_then(decode_attributed_body)
    }
}

fn i64_or_zero(r: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<i64> {
    Ok(r.get::<_, Option<i64>>(idx)?.unwrap_or(0))
}

fn map_raw_message(r: &rusqlite::Row<'_>) -> rusqlite::Result<RawMessageRow> {
    Ok(RawMessageRow {
        rowid: r.get(0)?,
        guid: r.get(1)?,
        text: r.get(2)?,
        attributed_body: r.get(3)?,
        date: i64_or_zero(r, 4)?,
        date_read: i64_or_zero(r, 5)?,
        date_delivered: i64_or_zero(r, 6)?,
        date_edited: i64_or_zero(r, 7)?,
        date_retracted: i64_or_zero(r, 8)?,
        is_from_me: i64_or_zero(r, 9)? != 0,
        service: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
        associated_message_guid: r.get(11)?,
        associated_message_type: i64_or_zero(r, 12)?,
        associated_message_emoji: r.get(13)?,
        item_type: i64_or_zero(r, 14)?,
        group_action_type: i64_or_zero(r, 15)?,
        cache_has_attachments: i64_or_zero(r, 16)? != 0,
        thread_originator_guid: r.get(17)?,
        reply_to_guid: r.get(18)?,
        balloon_bundle_id: r.get(19)?,
        is_read: i64_or_zero(r, 20)? != 0,
        is_sent: i64_or_zero(r, 21)? != 0,
        is_delivered: i64_or_zero(r, 22)? != 0,
        error: i64_or_zero(r, 23)?,
        handle_id: r.get(24)?,
        chat_guid: r.get(25)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::chatdb_fixture::{seed_basic, FixtureDb, MsgSpec};

    #[test]
    fn read_only_rejects_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        seed_basic(&fixture);
        let db = ChatDb::open(&path).unwrap();
        assert!(db.conn.execute("DELETE FROM message", []).is_err());
    }

    #[test]
    fn queries_match_seed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        let db = ChatDb::open(&path).unwrap();
        assert_eq!(db.max_rowid().unwrap(), 25);
        let all = db.all_messages().unwrap();
        assert_eq!(all.len(), 25);
        let refs = db.message_refs().unwrap();
        assert_eq!(refs.len(), 25);
        let chats = db.chats_with_participants().unwrap();
        assert!(chats.iter().any(|c| c.guid == seed.dm_chat_guid));
        let globals = db.fingerprint_global().unwrap();
        assert_eq!(globals.count, 25);
    }

    #[test]
    fn incremental_after_watermark() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        let db = ChatDb::open(&path).unwrap();
        let new = db.new_messages(24, 100).unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].guid, seed.message_guids[24]);
    }

    #[test]
    fn adds_message_visible_to_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&path).unwrap();
        let seed = seed_basic(&fixture);
        let db = ChatDb::open(&path).unwrap();
        assert_eq!(db.max_rowid().unwrap(), 25);
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(seed.dm_chat_rowid)
                .text("late arrival")
                .is_from_me(false)
                .date_ms(seed.base_ms + 3_600_000),
        );
        let db2 = ChatDb::open(&path).unwrap();
        assert_eq!(db2.max_rowid().unwrap(), 26);
        let new = db2.new_messages(25, 10).unwrap();
        assert_eq!(new.len(), 1);
        assert_eq!(ChatDb::body_text(&new[0]).as_deref(), Some("late arrival"));
    }
}
