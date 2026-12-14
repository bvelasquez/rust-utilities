//! Local SQLite cache for chats, messages, and pending outbox rows.

use rusqlite::{params, Connection, OptionalExtension};
use tm_proto::events::{Event, EventData, OutboxState};
use tm_proto::{Chat, ContactMark, MarkStatus, Message};

use crate::error::{ClientError, Result};

const META_EPOCH: &str = "epoch";
const META_CURSOR: &str = "cursor";

/// One image attachment discovered in the local message cache (album library).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageAttachmentHit {
    pub attachment_id: String,
    pub message_guid: String,
    pub chat_guid: String,
    pub chat_title: String,
    pub sent_ms: i64,
    pub is_from_me: bool,
    pub name: Option<String>,
    pub mime: Option<String>,
}

pub struct Cache {
    conn: Connection,
    /// When set, the next `apply_events` fails without writing. Test-only.
    #[cfg(test)]
    fail_applies: bool,
}

fn parse_mark_status(status: &str) -> Option<MarkStatus> {
    match status {
        "spam" => Some(MarkStatus::Spam),
        "blocked" => Some(MarkStatus::Blocked),
        "clear" => Some(MarkStatus::Clear),
        _ => None,
    }
}

fn apply_mark_sql(
    conn: &Connection,
    handle: &str,
    status: MarkStatus,
    updated_ms: i64,
) -> Result<()> {
    match status {
        MarkStatus::Clear => {
            conn.execute("DELETE FROM contact_marks WHERE handle=?1", params![handle])
                .map_err(|e| ClientError::Cache(e.to_string()))?;
        }
        MarkStatus::Spam | MarkStatus::Blocked => {
            conn.execute(
                "INSERT INTO contact_marks(handle,status,updated_ms) VALUES(?1,?2,?3)
                 ON CONFLICT(handle) DO UPDATE SET status=excluded.status, updated_ms=excluded.updated_ms",
                params![handle, status.as_str(), updated_ms],
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        }
    }
    Ok(())
}

impl Cache {
    pub fn open(path: &std::path::Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ClientError::Cache(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(|e| ClientError::Cache(e.to_string()))?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let cache = Self {
            conn,
            #[cfg(test)]
            fail_applies: false,
        };
        cache.init_schema()?;
        Ok(cache)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|e| ClientError::Cache(e.to_string()))?;
        let cache = Self {
            conn,
            #[cfg(test)]
            fail_applies: false,
        };
        cache.init_schema()?;
        Ok(cache)
    }

    /// Force the next event apply to fail. The error text may contain a body
    /// so callers can prove status strings do not echo it.
    #[cfg(test)]
    pub fn fail_next_apply(&mut self) {
        self.fail_applies = true;
    }

    fn init_schema(&self) -> Result<()> {
        self.conn
            .execute_batch(
                r"
            CREATE TABLE IF NOT EXISTS chats (
                guid TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                last_activity_ms INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS messages (
                guid TEXT PRIMARY KEY,
                chat_guid TEXT NOT NULL,
                sent_ms INTEGER NOT NULL,
                json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_chat ON messages(chat_guid, sent_ms, guid);
            CREATE TABLE IF NOT EXISTS pending (
                client_id TEXT PRIMARY KEY,
                chat_guid TEXT,
                to_handle TEXT,
                text TEXT NOT NULL,
                created_ms INTEGER NOT NULL,
                state TEXT NOT NULL,
                error TEXT,
                next_attempt_ms INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS meta (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS contact_marks (
                handle TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                updated_ms INTEGER NOT NULL
            );
            ",
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn epoch(&self) -> Option<String> {
        self.meta_get(META_EPOCH)
    }

    pub fn cursor(&self) -> i64 {
        self.meta_get(META_CURSOR)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    pub fn apply_events(&mut self, epoch: &str, events: &[Event], next_cursor: i64) -> Result<()> {
        #[cfg(test)]
        if self.fail_applies {
            self.fail_applies = false;
            return Err(ClientError::Cache(
                "failed to store message body: hello secret".into(),
            ));
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        for event in events {
            Self::apply_one(&tx, event)?;
        }
        tx.execute(
            "INSERT INTO meta(k,v) VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![META_EPOCH, epoch],
        )
        .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute(
            "INSERT INTO meta(k,v) VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![META_CURSOR, next_cursor.to_string()],
        )
        .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    fn apply_one(tx: &rusqlite::Transaction<'_>, event: &Event) -> Result<()> {
        match &event.data {
            EventData::ChatUpsert { chat } => {
                let json =
                    serde_json::to_string(chat).map_err(|e| ClientError::Cache(e.to_string()))?;
                tx.execute(
                    "INSERT INTO chats(guid,json,last_activity_ms) VALUES(?1,?2,?3)
                     ON CONFLICT(guid) DO UPDATE SET json=excluded.json, last_activity_ms=excluded.last_activity_ms",
                    params![chat.guid, json, chat.last_activity_ms],
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?;
            }
            EventData::MessageUpsert { message } => {
                let json = serde_json::to_string(message)
                    .map_err(|e| ClientError::Cache(e.to_string()))?;
                tx.execute(
                    "INSERT INTO messages(guid,chat_guid,sent_ms,json) VALUES(?1,?2,?3,?4)
                     ON CONFLICT(guid) DO UPDATE SET chat_guid=excluded.chat_guid, sent_ms=excluded.sent_ms, json=excluded.json",
                    params![message.guid, message.chat_guid, message.sent_ms, json],
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?;
                if let Some(ref cid) = message.client_id {
                    tx.execute("DELETE FROM pending WHERE client_id=?1", params![cid])
                        .map_err(|e| ClientError::Cache(e.to_string()))?;
                }
            }
            EventData::MessageDelete { guid, chat_guid: _ } => {
                tx.execute("DELETE FROM messages WHERE guid=?1", params![guid])
                    .map_err(|e| ClientError::Cache(e.to_string()))?;
            }
            EventData::OutboxUpdate { outbox } => {
                Self::apply_outbox_update(tx, outbox)?;
            }
            EventData::ContactMark {
                handle,
                status,
                updated_ms,
            } => {
                apply_mark_sql(tx, handle, *status, *updated_ms)?;
            }
            EventData::Unknown => {}
        }
        Ok(())
    }

    pub fn marks(&self) -> Result<Vec<ContactMark>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT handle, status, updated_ms FROM contact_marks
                 ORDER BY updated_ms DESC, handle ASC",
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let mut marks = Vec::new();
        for row in rows {
            let (handle, status, updated_ms) =
                row.map_err(|e| ClientError::Cache(e.to_string()))?;
            let Some(status) = parse_mark_status(&status) else {
                continue;
            };
            marks.push(ContactMark {
                handle,
                status,
                updated_ms,
            });
        }
        Ok(marks)
    }

    pub fn apply_mark(&mut self, mark: &ContactMark) -> Result<()> {
        apply_mark_sql(&self.conn, &mark.handle, mark.status, mark.updated_ms)
    }

    pub fn replace_marks(&mut self, marks: &[ContactMark]) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute("DELETE FROM contact_marks", [])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        for mark in marks {
            if mark.status == MarkStatus::Clear {
                continue;
            }
            apply_mark_sql(&tx, &mark.handle, mark.status, mark.updated_ms)?;
        }
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    fn apply_outbox_update(
        tx: &rusqlite::Transaction<'_>,
        outbox: &tm_proto::OutboxItem,
    ) -> Result<()> {
        let exists: bool = tx
            .query_row(
                "SELECT 1 FROM pending WHERE client_id=?1",
                params![outbox.client_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| ClientError::Cache(e.to_string()))?
            .is_some();
        if !exists {
            return Ok(());
        }
        match outbox.state {
            OutboxState::Failed => {
                let err = outbox.error.as_deref().unwrap_or("send failed");
                tx.execute(
                    "UPDATE pending SET state='failed', error=?1 WHERE client_id=?2",
                    params![err, outbox.client_id],
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?;
            }
            OutboxState::Confirmed => {
                tx.execute(
                    "DELETE FROM pending WHERE client_id=?1",
                    params![outbox.client_id],
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?;
            }
            OutboxState::Queued
            | OutboxState::Sending
            | OutboxState::Sent
            | OutboxState::AgentPending => {
                tx.execute(
                    "UPDATE pending SET state='sending' WHERE client_id=?1",
                    params![outbox.client_id],
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?;
            }
        }
        Ok(())
    }

    pub fn reset(&mut self, epoch: &str, cursor: i64) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute("DELETE FROM chats", [])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute("DELETE FROM messages", [])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute("DELETE FROM contact_marks", [])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute(
            "INSERT INTO meta(k,v) VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![META_EPOCH, epoch],
        )
        .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute(
            "INSERT INTO meta(k,v) VALUES(?1,?2) ON CONFLICT(k) DO UPDATE SET v=excluded.v",
            params![META_CURSOR, cursor.to_string()],
        )
        .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn store_chats(&mut self, chats: &[Chat]) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        for chat in chats {
            let json =
                serde_json::to_string(chat).map_err(|e| ClientError::Cache(e.to_string()))?;
            tx.execute(
                "INSERT INTO chats(guid,json,last_activity_ms) VALUES(?1,?2,?3)
                 ON CONFLICT(guid) DO UPDATE SET json=excluded.json, last_activity_ms=excluded.last_activity_ms",
                params![chat.guid, json, chat.last_activity_ms],
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        }
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn store_messages(&mut self, chat_guid: &str, messages: &[Message]) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        for message in messages {
            if message.chat_guid != chat_guid {
                return Err(ClientError::Cache(format!(
                    "message {} chat_guid mismatch",
                    message.guid
                )));
            }
            let json =
                serde_json::to_string(message).map_err(|e| ClientError::Cache(e.to_string()))?;
            tx.execute(
                "INSERT INTO messages(guid,chat_guid,sent_ms,json) VALUES(?1,?2,?3,?4)
                 ON CONFLICT(guid) DO UPDATE SET chat_guid=excluded.chat_guid, sent_ms=excluded.sent_ms, json=excluded.json",
                params![message.guid, message.chat_guid, message.sent_ms, json],
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        }
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        let mut stmt = self
            .conn
            .prepare("SELECT json FROM chats ORDER BY last_activity_ms DESC")
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            let json: String = row.map_err(|e| ClientError::Cache(e.to_string()))?;
            let chat: Chat =
                serde_json::from_str(&json).map_err(|e| ClientError::Cache(e.to_string()))?;
            out.push(chat);
        }
        Ok(out)
    }

    pub fn chat(&self, guid: &str) -> Result<Option<Chat>> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT json FROM chats WHERE guid=?1",
                params![guid],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        match json {
            Some(j) => {
                let chat: Chat =
                    serde_json::from_str(&j).map_err(|e| ClientError::Cache(e.to_string()))?;
                Ok(Some(chat))
            }
            None => Ok(None),
        }
    }

    /// Scan cached messages for image attachments (newest first).
    /// Optional `chat_guid` limits to one conversation. `limit` caps results.
    pub fn list_image_attachments(
        &self,
        limit: usize,
        chat_guid: Option<&str>,
    ) -> Result<Vec<ImageAttachmentHit>> {
        let limit_i = i64::try_from(limit.max(1))
            .map_err(|_| ClientError::Cache("limit too large".into()))?;
        // Cheap prefilter — only rows whose JSON mentions attachments arrays.
        let mut stmt = match chat_guid {
            Some(_) => self
                .conn
                .prepare(
                    "SELECT json FROM messages
                     WHERE chat_guid=?1 AND json LIKE '%\"attachments\":[{%'
                     ORDER BY sent_ms DESC, guid DESC
                     LIMIT ?2",
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?,
            None => self
                .conn
                .prepare(
                    "SELECT json FROM messages
                     WHERE json LIKE '%\"attachments\":[{%'
                     ORDER BY sent_ms DESC, guid DESC
                     LIMIT ?1",
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?,
        };

        let chat_titles: std::collections::HashMap<String, String> = self
            .chats()
            .unwrap_or_default()
            .into_iter()
            .map(|c| (c.guid.clone(), c.name.clone()))
            .collect();

        let mut out = Vec::new();
        let mut rows = match chat_guid {
            Some(g) => stmt
                .query(params![g, limit_i.saturating_mul(4)])
                .map_err(|e| ClientError::Cache(e.to_string()))?,
            None => stmt
                .query(params![limit_i.saturating_mul(4)])
                .map_err(|e| ClientError::Cache(e.to_string()))?,
        };
        while let Some(row) = rows.next().map_err(|e| ClientError::Cache(e.to_string()))? {
            let json: String = row.get(0).map_err(|e| ClientError::Cache(e.to_string()))?;
            let msg: Message =
                serde_json::from_str(&json).map_err(|e| ClientError::Cache(e.to_string()))?;
            let title = chat_titles
                .get(&msg.chat_guid)
                .cloned()
                .unwrap_or_else(|| "Chat".into());
            for att in &msg.attachments {
                if !attachment_looks_like_image(att.mime.as_deref(), att.name.as_deref()) {
                    continue;
                }
                out.push(ImageAttachmentHit {
                    attachment_id: att.id.clone(),
                    message_guid: msg.guid.clone(),
                    chat_guid: msg.chat_guid.clone(),
                    chat_title: title.clone(),
                    sent_ms: msg.sent_ms,
                    is_from_me: msg.is_from_me,
                    name: att.name.clone(),
                    mime: att.mime.clone(),
                });
                if out.len() >= limit {
                    return Ok(out);
                }
            }
        }
        Ok(out)
    }
}

fn attachment_looks_like_image(mime: Option<&str>, name: Option<&str>) -> bool {
    if let Some(m) = mime {
        let m = m.to_ascii_lowercase();
        if m.starts_with("image/") {
            return true;
        }
    }
    if let Some(n) = name {
        let lower = n.to_ascii_lowercase();
        return lower.ends_with(".jpg")
            || lower.ends_with(".jpeg")
            || lower.ends_with(".png")
            || lower.ends_with(".gif")
            || lower.ends_with(".webp")
            || lower.ends_with(".heic")
            || lower.ends_with(".heif")
            || lower.ends_with(".tif")
            || lower.ends_with(".tiff")
            || lower.ends_with(".bmp");
    }
    false
}

impl Cache {
    /// Recent outbound text messages for tone backfill (newest first).
    ///
    /// Scans newest rows and keeps `is_from_me` text (skips attachments / system).
    pub fn recent_from_me(&self, limit: usize) -> Result<Vec<Message>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let scan = limit.saturating_mul(8).max(limit).min(2_000);
        let scan_i =
            i64::try_from(scan).map_err(|_| ClientError::Cache("limit too large".into()))?;
        // Prefer json_extract when available; fall back to a plain newest scan.
        let mut out = Vec::with_capacity(limit);
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT json FROM messages
             WHERE json_extract(json, '$.is_from_me') = 1
             ORDER BY sent_ms DESC, guid DESC
             LIMIT ?1",
        ) {
            let mut rows = stmt
                .query(params![scan_i])
                .map_err(|e| ClientError::Cache(e.to_string()))?;
            while let Some(row) = rows.next().map_err(|e| ClientError::Cache(e.to_string()))? {
                let json: String = row.get(0).map_err(|e| ClientError::Cache(e.to_string()))?;
                let msg: Message =
                    serde_json::from_str(&json).map_err(|e| ClientError::Cache(e.to_string()))?;
                if !msg.is_from_me || msg.kind != tm_proto::MessageKind::Text {
                    continue;
                }
                if msg.text.trim().is_empty() {
                    continue;
                }
                out.push(msg);
                if out.len() >= limit {
                    break;
                }
            }
            return Ok(out);
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT json FROM messages
                 ORDER BY sent_ms DESC, guid DESC
                 LIMIT ?1",
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let mut rows = stmt
            .query(params![scan_i])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        while let Some(row) = rows.next().map_err(|e| ClientError::Cache(e.to_string()))? {
            let json: String = row.get(0).map_err(|e| ClientError::Cache(e.to_string()))?;
            let msg: Message =
                serde_json::from_str(&json).map_err(|e| ClientError::Cache(e.to_string()))?;
            if !msg.is_from_me || msg.kind != tm_proto::MessageKind::Text {
                continue;
            }
            if msg.text.trim().is_empty() {
                continue;
            }
            out.push(msg);
            if out.len() >= limit {
                break;
            }
        }
        Ok(out)
    }

    pub fn messages(
        &self,
        chat_guid: &str,
        limit: usize,
        before: Option<(i64, String)>,
    ) -> Result<Vec<Message>> {
        let limit_i =
            i64::try_from(limit).map_err(|_| ClientError::Cache("limit too large".into()))?;
        let mut stmt = match &before {
            Some((_sent_ms, _guid)) => self
                .conn
                .prepare(
                    "SELECT json FROM messages WHERE chat_guid=?1
                     AND (sent_ms < ?2 OR (sent_ms = ?2 AND guid < ?3))
                     ORDER BY sent_ms DESC, guid DESC LIMIT ?4",
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?,
            None => self
                .conn
                .prepare(
                    "SELECT json FROM messages WHERE chat_guid=?1
                     ORDER BY sent_ms DESC, guid DESC LIMIT ?2",
                )
                .map_err(|e| ClientError::Cache(e.to_string()))?,
        };

        let mut out = Vec::new();
        match before {
            Some((sent_ms, guid)) => {
                let mut rows = stmt
                    .query(params![chat_guid, sent_ms, guid, limit_i])
                    .map_err(|e| ClientError::Cache(e.to_string()))?;
                while let Some(row) = rows.next().map_err(|e| ClientError::Cache(e.to_string()))? {
                    let json: String = row.get(0).map_err(|e| ClientError::Cache(e.to_string()))?;
                    let msg: Message = serde_json::from_str(&json)
                        .map_err(|e| ClientError::Cache(e.to_string()))?;
                    out.push(msg);
                }
            }
            None => {
                let mut rows = stmt
                    .query(params![chat_guid, limit_i])
                    .map_err(|e| ClientError::Cache(e.to_string()))?;
                while let Some(row) = rows.next().map_err(|e| ClientError::Cache(e.to_string()))? {
                    let json: String = row.get(0).map_err(|e| ClientError::Cache(e.to_string()))?;
                    let msg: Message = serde_json::from_str(&json)
                        .map_err(|e| ClientError::Cache(e.to_string()))?;
                    out.push(msg);
                }
            }
        }
        out.reverse();
        Ok(out)
    }

    pub fn oldest_message_key(&self, chat_guid: &str) -> Result<Option<(i64, String)>> {
        let row: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT sent_ms, guid FROM messages WHERE chat_guid=?1 ORDER BY sent_ms ASC, guid ASC LIMIT 1",
                params![chat_guid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(row)
    }

    pub fn add_pending(
        &mut self,
        client_id: &str,
        chat_guid: Option<&str>,
        to_handle: Option<&str>,
        text: &str,
        created_ms: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO pending(client_id,chat_guid,to_handle,text,created_ms,state,error,next_attempt_ms)
                 VALUES(?1,?2,?3,?4,?5,'pending',NULL,0)",
                params![client_id, chat_guid, to_handle, text, created_ms],
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn pending(&self) -> Result<Vec<PendingRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT client_id, chat_guid, to_handle, text, created_ms, state, error, next_attempt_ms
                 FROM pending ORDER BY created_ms ASC",
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(PendingRow {
                    client_id: row.get(0)?,
                    chat_guid: row.get(1)?,
                    to_handle: row.get(2)?,
                    text: row.get(3)?,
                    created_ms: row.get(4)?,
                    state: row.get(5)?,
                    error: row.get(6)?,
                    next_attempt_ms: row.get(7)?,
                })
            })
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| ClientError::Cache(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn pending_for_chat(&self, chat_guid: &str) -> Result<Vec<PendingRow>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT client_id, chat_guid, to_handle, text, created_ms, state, error, next_attempt_ms
                 FROM pending WHERE chat_guid=?1 ORDER BY created_ms ASC",
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let rows = stmt
            .query_map(params![chat_guid], |row| {
                Ok(PendingRow {
                    client_id: row.get(0)?,
                    chat_guid: row.get(1)?,
                    to_handle: row.get(2)?,
                    text: row.get(3)?,
                    created_ms: row.get(4)?,
                    state: row.get(5)?,
                    error: row.get(6)?,
                    next_attempt_ms: row.get(7)?,
                })
            })
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| ClientError::Cache(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn update_pending(
        &mut self,
        client_id: &str,
        state: &str,
        error: Option<&str>,
        next_attempt_ms: i64,
    ) -> Result<()> {
        self.conn
            .execute(
                "UPDATE pending SET state=?1, error=?2, next_attempt_ms=?3 WHERE client_id=?4",
                params![state, error, next_attempt_ms, client_id],
            )
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    pub fn remove_pending(&mut self, client_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM pending WHERE client_id=?1", params![client_id])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    /// Drop `old_id` and insert `new_id` with the same thread position (`created_ms`).
    pub fn replace_pending(&mut self, old_id: &str, new_id: &str, row: &PendingRow) -> Result<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute("DELETE FROM pending WHERE client_id=?1", params![old_id])
            .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.execute(
            "INSERT INTO pending(client_id,chat_guid,to_handle,text,created_ms,state,error,next_attempt_ms)
             VALUES(?1,?2,?3,?4,?5,'pending',NULL,0)",
            params![
                new_id,
                row.chat_guid,
                row.to_handle,
                row.text,
                row.created_ms
            ],
        )
        .map_err(|e| ClientError::Cache(e.to_string()))?;
        tx.commit().map_err(|e| ClientError::Cache(e.to_string()))?;
        Ok(())
    }

    fn meta_get(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT v FROM meta WHERE k=?1", params![key], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRow {
    pub client_id: String,
    pub chat_guid: Option<String>,
    pub to_handle: Option<String>,
    pub text: String,
    pub created_ms: i64,
    pub state: String,
    pub error: Option<String>,
    pub next_attempt_ms: i64,
}

impl PendingRow {
    pub fn is_terminal(&self) -> bool {
        self.state == "failed" || self.state == "confirmed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::model::{ChatKind, MessageKind, Participant};
    use tm_proto::{EventData, OutboxItem, OutboxState};

    fn sample_chat(guid: &str, activity: i64) -> Chat {
        Chat {
            guid: guid.into(),
            kind: ChatKind::Direct,
            name: "Alex".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+1".into(),
                name: None,
            }],
            last_message: None,
            last_activity_ms: activity,
            unread_count: 0,
            archived: false,
        }
    }

    fn sample_message(guid: &str, chat: &str, sent_ms: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: chat.into(),
            is_from_me: false,
            sender: None,
            kind: MessageKind::Text,
            text: format!("msg-{guid}"),
            sent_ms,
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
    fn apply_events_atomic_and_idempotent() {
        let mut cache = Cache::open_in_memory().unwrap();
        let chat = sample_chat("c1", 100);
        let e1 = Event {
            seq: 1,
            ts_ms: 1,
            data: EventData::ChatUpsert { chat: chat.clone() },
        };
        cache
            .apply_events("ep1", std::slice::from_ref(&e1), 1)
            .unwrap();
        assert_eq!(cache.epoch(), Some("ep1".into()));
        assert_eq!(cache.cursor(), 1);
        assert_eq!(cache.chats().unwrap().len(), 1);

        let chat2 = sample_chat("c1", 200);
        let e1b = Event {
            seq: 1,
            ts_ms: 2,
            data: EventData::ChatUpsert { chat: chat2 },
        };
        cache.apply_events("ep1", &[e1b], 1).unwrap();
        assert_eq!(cache.chats().unwrap()[0].last_activity_ms, 200);
    }

    #[test]
    fn message_upsert_removes_pending() {
        let mut cache = Cache::open_in_memory().unwrap();
        cache.add_pending("cid", Some("c1"), None, "hi", 1).unwrap();
        let mut msg = sample_message("m1", "c1", 10);
        msg.client_id = Some("cid".into());
        let ev = Event {
            seq: 2,
            ts_ms: 1,
            data: EventData::MessageUpsert { message: msg },
        };
        cache.apply_events("ep", &[ev], 2).unwrap();
        assert!(cache.pending().unwrap().is_empty());
    }

    #[test]
    fn reset_keeps_pending() {
        let mut cache = Cache::open_in_memory().unwrap();
        cache.store_chats(&[sample_chat("c1", 1)]).unwrap();
        cache.add_pending("cid", Some("c1"), None, "x", 1).unwrap();
        cache.reset("ep2", 99).unwrap();
        assert!(cache.chats().unwrap().is_empty());
        assert_eq!(cache.pending().unwrap().len(), 1);
        assert_eq!(cache.epoch(), Some("ep2".into()));
        assert_eq!(cache.cursor(), 99);
    }

    #[test]
    fn message_ordering_and_paging() {
        let mut cache = Cache::open_in_memory().unwrap();
        let chat = "any;-;+1";
        let msgs: Vec<Message> = (0..5)
            .map(|i| sample_message(&format!("m{i}"), chat, i as i64 * 10))
            .collect();
        cache.store_messages(chat, &msgs).unwrap();
        let page = cache.messages(chat, 3, None).unwrap();
        assert_eq!(page.len(), 3);
        assert_eq!(page[0].guid, "m2");
        assert_eq!(page[2].guid, "m4");
        let key = cache.oldest_message_key(chat).unwrap();
        assert_eq!(key, Some((0, "m0".into())));
        let older = cache.messages(chat, 10, key).unwrap();
        assert!(older.is_empty());
        let older = cache.messages(chat, 2, Some((30, "m3".into()))).unwrap();
        assert_eq!(older.len(), 2);
        assert_eq!(older[0].guid, "m1");
    }

    #[test]
    fn outbox_update_marks_failed() {
        let mut cache = Cache::open_in_memory().unwrap();
        cache.add_pending("cid", Some("c"), None, "t", 1).unwrap();
        let ev = Event {
            seq: 1,
            ts_ms: 1,
            data: EventData::OutboxUpdate {
                outbox: OutboxItem {
                    client_id: "cid".into(),
                    chat_guid: Some("c".into()),
                    to: None,
                    text: "t".into(),
                    state: OutboxState::Failed,
                    message_guid: None,
                    error: Some("nope".into()),
                    attachment_path: None,
                    created_ms: 1,
                    updated_ms: 2,
                    send_at_ms: None,
                },
            },
        };
        cache.apply_events("e", &[ev], 1).unwrap();
        let p = &cache.pending().unwrap()[0];
        assert_eq!(p.state, "failed");
        assert_eq!(p.error.as_deref(), Some("nope"));
    }

    #[test]
    fn contact_mark_apply_and_reset() {
        let mut cache = Cache::open_in_memory().unwrap();
        let ev = Event {
            seq: 1,
            ts_ms: 1,
            data: EventData::ContactMark {
                handle: "+15551234567".into(),
                status: MarkStatus::Spam,
                updated_ms: 10,
            },
        };
        cache.apply_events("ep", &[ev], 1).unwrap();
        assert_eq!(cache.marks().unwrap()[0].status, MarkStatus::Spam);
        cache
            .apply_mark(&ContactMark {
                handle: "+15551234567".into(),
                status: MarkStatus::Blocked,
                updated_ms: 11,
            })
            .unwrap();
        assert_eq!(cache.marks().unwrap()[0].status, MarkStatus::Blocked);
        cache.reset("ep2", 9).unwrap();
        assert!(cache.marks().unwrap().is_empty());
        cache
            .replace_marks(&[ContactMark {
                handle: "a@b.co".into(),
                status: MarkStatus::Spam,
                updated_ms: 3,
            }])
            .unwrap();
        assert_eq!(cache.marks().unwrap().len(), 1);
        assert_eq!(cache.cursor(), 9);
    }
}
