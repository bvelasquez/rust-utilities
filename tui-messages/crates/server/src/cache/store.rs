//! SQLite-backed [`Store`](crate::store::Store).

use std::path::Path;
use std::sync::Mutex;

use anyhow::{anyhow, Context};
use rusqlite::{params, Connection, OptionalExtension};
use tm_proto::{Chat, ChatKind, Event, EventData, Message, OutboxItem, OutboxState};
use tokio::sync::watch;

use crate::events::{event_to_json, now_ms, wire_event};
use crate::store::{OutboxCreate, Store, StoreResult};

const SCHEMA_VERSION: &str = "1";
const META_SCHEMA: &str = "schema_version";
const META_EPOCH: &str = "epoch";

pub struct SqliteStore {
    conn: Mutex<Connection>,
    epoch: Mutex<String>,
    watch_tx: watch::Sender<i64>,
}

impl SqliteStore {
    pub fn open(data_dir: &Path) -> StoreResult<Self> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join("tmd.db");
        let conn = Connection::open(&path)?;
        conn.busy_timeout(std::time::Duration::from_millis(2_000))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        Self::init_schema(&conn)?;
        let epoch = Self::load_or_create_epoch(&conn)?;
        let (watch_tx, watch_rx) = watch::channel(0);
        drop(watch_rx);
        Ok(Self {
            conn: Mutex::new(conn),
            epoch: Mutex::new(epoch),
            watch_tx,
        })
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA synchronous=NORMAL;")?;
        Self::init_schema(&conn)?;
        let epoch = Self::load_or_create_epoch(&conn)?;
        let (watch_tx, watch_rx) = watch::channel(0);
        drop(watch_rx);
        Ok(Self {
            conn: Mutex::new(conn),
            epoch: Mutex::new(epoch),
            watch_tx,
        })
    }

    fn init_schema(conn: &Connection) -> StoreResult<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (
                k TEXT PRIMARY KEY,
                v TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS chats (
                guid TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                last_activity_ms INTEGER NOT NULL,
                kind TEXT NOT NULL,
                direct_handle TEXT
            );
            CREATE TABLE IF NOT EXISTS messages (
                guid TEXT PRIMARY KEY,
                chat_guid TEXT NOT NULL,
                sent_ms INTEGER NOT NULL,
                json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_messages_chat ON messages(chat_guid, sent_ms, guid);
            CREATE TABLE IF NOT EXISTS events (
                seq INTEGER PRIMARY KEY,
                ts_ms INTEGER NOT NULL,
                json TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS outbox (
                client_id TEXT PRIMARY KEY,
                json TEXT NOT NULL,
                state TEXT NOT NULL,
                created_ms INTEGER NOT NULL
            );
            ;",
        )?;
        if let Some(v) = conn
            .query_row(
                "SELECT v FROM meta WHERE k = ?1",
                params![META_SCHEMA],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .context("read schema_version")?
        {
            if v != SCHEMA_VERSION {
                return Err(anyhow!(
                    "tmd.db schema version {v} is newer than this binary ({SCHEMA_VERSION}); upgrade tmd"
                ));
            }
        } else {
            conn.execute(
                "INSERT INTO meta (k, v) VALUES (?1, ?2)",
                params![META_SCHEMA, SCHEMA_VERSION],
            )?;
        }
        if conn
            .query_row(
                "SELECT v FROM meta WHERE k = ?1",
                params![META_EPOCH],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .is_none()
        {
            let epoch = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "INSERT INTO meta (k, v) VALUES (?1, ?2)",
                params![META_EPOCH, epoch],
            )?;
        }
        Ok(())
    }

    fn load_or_create_epoch(conn: &Connection) -> StoreResult<String> {
        conn.query_row(
            "SELECT v FROM meta WHERE k = ?1",
            params![META_EPOCH],
            |r| r.get(0),
        )
        .context("load epoch")
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> StoreResult<T>) -> StoreResult<T> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| anyhow!("store lock poisoned"))?;
        f(&guard)
    }

    fn chat_kind_str(kind: ChatKind) -> &'static str {
        match kind {
            ChatKind::Direct => "direct",
            ChatKind::Group => "group",
        }
    }

    fn direct_handle(chat: &Chat) -> Option<String> {
        if chat.kind != ChatKind::Direct {
            return None;
        }
        let p = chat.participants.first()?;
        crate::contacts::normalize_handle(&p.handle).or_else(|| Some(p.handle.clone()))
    }

    fn apply_one(conn: &Connection, data: &EventData) -> StoreResult<()> {
        match data {
            EventData::ChatUpsert { chat } => {
                let json = serde_json::to_string(chat)?;
                let dh = Self::direct_handle(chat);
                conn.execute(
                    "INSERT INTO chats (guid, json, last_activity_ms, kind, direct_handle)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(guid) DO UPDATE SET
                       json=excluded.json,
                       last_activity_ms=excluded.last_activity_ms,
                       kind=excluded.kind,
                       direct_handle=excluded.direct_handle",
                    params![
                        chat.guid,
                        json,
                        chat.last_activity_ms,
                        Self::chat_kind_str(chat.kind),
                        dh,
                    ],
                )?;
            }
            EventData::MessageUpsert { message } => {
                let json = serde_json::to_string(message)?;
                conn.execute(
                    "INSERT INTO messages (guid, chat_guid, sent_ms, json)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(guid) DO UPDATE SET
                       chat_guid=excluded.chat_guid,
                       sent_ms=excluded.sent_ms,
                       json=excluded.json",
                    params![message.guid, message.chat_guid, message.sent_ms, json],
                )?;
            }
            EventData::MessageDelete { guid, .. } => {
                conn.execute("DELETE FROM messages WHERE guid = ?1", params![guid])?;
            }
            EventData::OutboxUpdate { outbox } => {
                let json = serde_json::to_string(outbox)?;
                let state = serde_json::to_string(&outbox.state)?
                    .trim_matches('"')
                    .to_string();
                conn.execute(
                    "INSERT INTO outbox (client_id, json, state, created_ms)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(client_id) DO UPDATE SET
                       json=excluded.json,
                       state=excluded.state,
                       created_ms=excluded.created_ms",
                    params![outbox.client_id, json, state, outbox.created_ms],
                )?;
            }
            EventData::Unknown => {}
        }
        Ok(())
    }

    fn outbox_state_str(state: OutboxState) -> &'static str {
        match state {
            OutboxState::Queued => "queued",
            OutboxState::Sending => "sending",
            OutboxState::Sent => "sent",
            OutboxState::Confirmed => "confirmed",
            OutboxState::Failed => "failed",
        }
    }

    fn outbox_rank(state: OutboxState) -> u8 {
        match state {
            OutboxState::Queued => 0,
            OutboxState::Sending => 1,
            OutboxState::Sent => 2,
            OutboxState::Confirmed => 3,
            OutboxState::Failed => 3,
        }
    }

    fn prune_events(conn: &Connection, head: i64) -> StoreResult<()> {
        if head == 0 {
            return Ok(());
        }
        let now = now_ms();
        if head <= crate::events::RETENTION_MIN_EVENTS {
            return Ok(());
        }
        let seq_floor = head - crate::events::RETENTION_MIN_EVENTS;
        let ts_cutoff = now - crate::events::RETENTION_DAYS * crate::events::MS_PER_DAY;
        conn.execute(
            "DELETE FROM events WHERE seq <= ?1 AND ts_ms < ?2",
            params![seq_floor, ts_cutoff],
        )?;
        Ok(())
    }
}

impl Store for SqliteStore {
    fn epoch(&self) -> String {
        self.epoch
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    fn head_seq(&self) -> StoreResult<i64> {
        self.with_conn(|conn| {
            conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))
                .context("head_seq")
        })
    }

    fn oldest_seq(&self) -> StoreResult<i64> {
        self.with_conn(|conn| {
            let head: i64 = conn
                .query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))
                .context("head for oldest")?;
            if head == 0 {
                return Ok(1);
            }
            let min: Option<i64> = conn
                .query_row("SELECT MIN(seq) FROM events", [], |r| r.get(0))
                .optional()
                .context("oldest seq")?;
            Ok(min.unwrap_or(head + 1))
        })
    }

    fn subscribe(&self) -> watch::Receiver<i64> {
        self.watch_tx.subscribe()
    }

    fn events_after(&self, cursor: i64, limit: usize) -> StoreResult<Vec<Event>> {
        self.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT json FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2")?;
            let rows = stmt.query_map(params![cursor, limit as i64], |r| {
                let json: String = r.get(0)?;
                Ok(json)
            })?;
            let mut out = Vec::new();
            for row in rows {
                let json = row?;
                out.push(serde_json::from_str(&json)?);
            }
            Ok(out)
        })
    }

    fn list_chats(
        &self,
        before_ms: Option<i64>,
        limit: usize,
    ) -> StoreResult<(Vec<Chat>, Option<i64>)> {
        self.with_conn(|conn| {
            let (sql, pms): (&str, Vec<i64>) = match before_ms {
                Some(b) => (
                    "SELECT json FROM chats WHERE last_activity_ms < ?1
                     ORDER BY last_activity_ms DESC, guid ASC LIMIT ?2",
                    vec![b, limit as i64 + 1],
                ),
                None => (
                    "SELECT json FROM chats ORDER BY last_activity_ms DESC, guid ASC LIMIT ?1",
                    vec![limit as i64 + 1],
                ),
            };
            let mut stmt = conn.prepare(sql)?;
            let rows: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(pms), |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            let chats: Vec<Chat> = rows
                .iter()
                .take(limit)
                .map(|j| serde_json::from_str(j))
                .collect::<Result<_, _>>()?;
            let next = if rows.len() > limit {
                chats.last().map(|c| c.last_activity_ms)
            } else {
                None
            };
            Ok((chats, next))
        })
    }

    fn get_chat(&self, guid: &str) -> StoreResult<Option<Chat>> {
        self.with_conn(|conn| {
            let json: Option<String> = conn
                .query_row(
                    "SELECT json FROM chats WHERE guid = ?1",
                    params![guid],
                    |r| r.get(0),
                )
                .optional()
                .context("get_chat")?;
            json.map(|j| serde_json::from_str(&j))
                .transpose()
                .map_err(Into::into)
        })
    }

    fn get_message(&self, guid: &str) -> StoreResult<Option<Message>> {
        self.with_conn(|conn| {
            let json: Option<String> = conn
                .query_row(
                    "SELECT json FROM messages WHERE guid = ?1",
                    params![guid],
                    |r| r.get(0),
                )
                .optional()
                .context("get_message")?;
            json.map(|j| serde_json::from_str(&j))
                .transpose()
                .map_err(Into::into)
        })
    }

    fn list_messages(
        &self,
        chat_guid: &str,
        before: Option<&str>,
        limit: usize,
    ) -> StoreResult<(Vec<Message>, Option<String>)> {
        self.with_conn(|conn| {
            let fetch = limit + 1;
            let rows: Vec<(String, i64, String)> = if let Some(token) = before {
                let (sent_ms, guid) = parse_before_token(token)?;
                let mut stmt = conn.prepare(
                    "SELECT guid, sent_ms, json FROM messages
                     WHERE chat_guid = ?1 AND (sent_ms < ?2 OR (sent_ms = ?2 AND guid < ?3))
                     ORDER BY sent_ms DESC, guid DESC LIMIT ?4",
                )?;
                let mapped = stmt
                    .query_map(params![chat_guid, sent_ms, guid, fetch as i64], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?;
                mapped.collect::<Result<Vec<_>, _>>()?
            } else {
                let mut stmt = conn.prepare(
                    "SELECT guid, sent_ms, json FROM messages
                     WHERE chat_guid = ?1
                     ORDER BY sent_ms DESC, guid DESC LIMIT ?2",
                )?;
                let mapped = stmt.query_map(params![chat_guid, fetch as i64], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
                mapped.collect::<Result<Vec<_>, _>>()?
            };
            let has_more = rows.len() > limit;
            let page: Vec<Message> = rows
                .into_iter()
                .take(limit)
                .map(|(_, _, j)| serde_json::from_str(&j))
                .collect::<Result<_, _>>()?;
            let mut ordered = page;
            ordered.reverse();
            let next_before = if has_more {
                ordered.first().map(|m| format!("{}:{}", m.sent_ms, m.guid))
            } else {
                None
            };
            Ok((ordered, next_before))
        })
    }

    fn find_direct_chat(&self, handle: &str) -> StoreResult<Option<String>> {
        let key =
            crate::contacts::normalize_handle(handle).unwrap_or_else(|| handle.to_lowercase());
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT guid FROM chats WHERE kind = 'direct' AND direct_handle = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .context("find_direct_chat")
        })
    }

    fn append(&self, changes: Vec<EventData>) -> StoreResult<i64> {
        if changes.is_empty() {
            return self.head_seq();
        }
        let ts = now_ms();
        self.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let head: i64 =
                conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
            let mut new_head = head;
            let mut logged = 0_i64;
            for data in &changes {
                if let EventData::MessageDelete { guid, .. } = data {
                    let exists: bool = conn
                        .query_row(
                            "SELECT 1 FROM messages WHERE guid = ?1",
                            params![guid],
                            |_| Ok(()),
                        )
                        .optional()?
                        .is_some();
                    if !exists {
                        continue;
                    }
                }
                new_head += 1;
                let event = wire_event(new_head, ts, data.clone());
                let json = event_to_json(&event)?;
                Self::apply_one(conn, data)?;
                conn.execute(
                    "INSERT INTO events (seq, ts_ms, json) VALUES (?1, ?2, ?3)",
                    params![new_head, ts, json],
                )?;
                logged += 1;
            }
            if logged == 0 {
                conn.execute_batch("ROLLBACK")?;
                return Ok(head);
            }
            Self::prune_events(conn, new_head)?;
            conn.execute_batch("COMMIT")?;
            let _ = self.watch_tx.send_replace(new_head);
            Ok(new_head)
        })
    }

    fn rebuild(&self) -> StoreResult<()> {
        self.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            conn.execute_batch("DELETE FROM chats; DELETE FROM messages; DELETE FROM events;")?;
            let epoch = uuid::Uuid::new_v4().to_string();
            conn.execute(
                "UPDATE meta SET v = ?1 WHERE k = ?2",
                params![epoch, META_EPOCH],
            )?;
            conn.execute_batch("COMMIT")?;
            if let Ok(mut g) = self.epoch.lock() {
                *g = epoch;
            }
            let _ = self.watch_tx.send_replace(0);
            Ok(())
        })
    }

    fn bulk_load(&self, changes: Vec<EventData>) -> StoreResult<()> {
        let head = self.head_seq()?;
        debug_assert_eq!(head, 0, "bulk_load only allowed when head is 0");
        self.with_conn(|conn| {
            conn.execute_batch("BEGIN IMMEDIATE")?;
            for data in &changes {
                Self::apply_one(conn, data)?;
            }
            conn.execute_batch("COMMIT")?;
            Ok(())
        })
    }

    fn outbox_get(&self, client_id: &str) -> StoreResult<Option<OutboxItem>> {
        self.with_conn(|conn| {
            let json: Option<String> = conn
                .query_row(
                    "SELECT json FROM outbox WHERE client_id = ?1",
                    params![client_id],
                    |r| r.get(0),
                )
                .optional()
                .context("outbox_get")?;
            json.map(|j| serde_json::from_str(&j))
                .transpose()
                .map_err(Into::into)
        })
    }

    fn outbox_create(&self, item: OutboxItem) -> StoreResult<OutboxCreate> {
        self.with_conn(|conn| {
            if let Some(existing) = conn
                .query_row(
                    "SELECT json FROM outbox WHERE client_id = ?1",
                    params![item.client_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .map(|j| serde_json::from_str::<OutboxItem>(&j))
                .transpose()?
            {
                return Ok(OutboxCreate::Existing(existing));
            }
            conn.execute_batch("BEGIN IMMEDIATE")?;
            let json = serde_json::to_string(&item)?;
            let state = Self::outbox_state_str(item.state);
            conn.execute(
                "INSERT INTO outbox (client_id, json, state, created_ms) VALUES (?1, ?2, ?3, ?4)",
                params![item.client_id, json, state, item.created_ms],
            )?;
            let mut head: i64 =
                conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
            head += 1;
            let ts = now_ms();
            let data = EventData::OutboxUpdate {
                outbox: item.clone(),
            };
            let event = wire_event(head, ts, data.clone());
            let ej = event_to_json(&event)?;
            Self::apply_one(conn, &data)?;
            conn.execute(
                "INSERT INTO events (seq, ts_ms, json) VALUES (?1, ?2, ?3)",
                params![head, ts, ej],
            )?;
            Self::prune_events(conn, head)?;
            conn.execute_batch("COMMIT")?;
            let _ = self.watch_tx.send_replace(head);
            Ok(OutboxCreate::Created(item))
        })
    }

    fn outbox_set_state(
        &self,
        client_id: &str,
        state: OutboxState,
        message_guid: Option<&str>,
        error: Option<&str>,
    ) -> StoreResult<Option<OutboxItem>> {
        self.with_conn(|conn| {
            let json: Option<String> = conn
                .query_row(
                    "SELECT json FROM outbox WHERE client_id = ?1",
                    params![client_id],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(mut item) = json
                .map(|j| serde_json::from_str::<OutboxItem>(&j))
                .transpose()?
            else {
                return Ok(None);
            };
            if item.state.is_terminal() || state == item.state {
                return Ok(Some(item));
            }
            if Self::outbox_rank(state) < Self::outbox_rank(item.state) {
                return Ok(Some(item));
            }
            item.state = state;
            item.updated_ms = now_ms();
            item.message_guid = message_guid.map(str::to_owned);
            item.error = error.map(str::to_owned);

            conn.execute_batch("BEGIN IMMEDIATE")?;
            let json = serde_json::to_string(&item)?;
            let st = Self::outbox_state_str(item.state);
            conn.execute(
                "UPDATE outbox SET json = ?1, state = ?2 WHERE client_id = ?3",
                params![json, st, client_id],
            )?;
            let mut head: i64 =
                conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
            head += 1;
            let ts = now_ms();
            let data = EventData::OutboxUpdate {
                outbox: item.clone(),
            };
            let event = wire_event(head, ts, data.clone());
            let ej = event_to_json(&event)?;
            Self::apply_one(conn, &data)?;
            conn.execute(
                "INSERT INTO events (seq, ts_ms, json) VALUES (?1, ?2, ?3)",
                params![head, ts, ej],
            )?;
            Self::prune_events(conn, head)?;
            conn.execute_batch("COMMIT")?;
            let _ = self.watch_tx.send_replace(head);
            Ok(Some(item))
        })
    }

    fn outbox_pending(&self) -> StoreResult<Vec<OutboxItem>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT json FROM outbox
                 WHERE state IN ('queued', 'sending', 'sent')
                 ORDER BY created_ms ASC, client_id ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                let j = row?;
                out.push(serde_json::from_str(&j)?);
            }
            Ok(out)
        })
    }

    fn meta_get(&self, key: &str) -> StoreResult<Option<String>> {
        self.with_conn(|conn| {
            conn.query_row("SELECT v FROM meta WHERE k = ?1", params![key], |r| {
                r.get(0)
            })
            .optional()
            .context("meta_get")
        })
    }

    fn meta_set(&self, key: &str, value: &str) -> StoreResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO meta (k, v) VALUES (?1, ?2)
                 ON CONFLICT(k) DO UPDATE SET v = excluded.v",
                params![key, value],
            )?;
            Ok(())
        })
    }
}

fn parse_before_token(token: &str) -> StoreResult<(i64, String)> {
    let (sent, guid) = token
        .split_once(':')
        .ok_or_else(|| anyhow!("invalid before token"))?;
    let sent_ms: i64 = sent.parse().context("before sent_ms")?;
    Ok((sent_ms, guid.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::{ChatKind, MessageKind, Participant};

    fn chat(guid: &str, activity: i64) -> Chat {
        Chat {
            guid: guid.into(),
            kind: ChatKind::Direct,
            name: "n".into(),
            group_name: None,
            service: "iMessage".into(),
            participants: vec![Participant {
                handle: "+15551234567".into(),
                name: None,
            }],
            last_message: None,
            last_activity_ms: activity,
            unread_count: 0,
            archived: false,
        }
    }

    fn msg(guid: &str, chat_guid: &str, sent: i64) -> Message {
        Message {
            guid: guid.into(),
            chat_guid: chat_guid.into(),
            is_from_me: false,
            sender: None,
            kind: MessageKind::Text,
            text: "t".into(),
            sent_ms: sent,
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
    fn append_increments_seq_and_notifies() {
        let store = SqliteStore::open_in_memory().unwrap();
        let mut rx = store.subscribe();
        assert_eq!(store.head_seq().unwrap(), 0);
        let h = store
            .append(vec![EventData::ChatUpsert {
                chat: chat("c1", 100),
            }])
            .unwrap();
        assert_eq!(h, 1);
        assert_eq!(*rx.borrow_and_update(), 1);
        assert_eq!(store.get_chat("c1").unwrap().unwrap().guid, "c1");
    }

    #[test]
    fn bulk_load_no_events() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .bulk_load(vec![
                EventData::ChatUpsert {
                    chat: chat("c1", 1),
                },
                EventData::MessageUpsert {
                    message: msg("m1", "c1", 1),
                },
            ])
            .unwrap();
        assert_eq!(store.head_seq().unwrap(), 0);
        assert!(store.get_message("m1").unwrap().is_some());
    }

    #[test]
    fn list_messages_pagination_token() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .bulk_load(vec![
                EventData::ChatUpsert {
                    chat: chat("c1", 3),
                },
                EventData::MessageUpsert {
                    message: msg("m1", "c1", 1),
                },
                EventData::MessageUpsert {
                    message: msg("m2", "c1", 2),
                },
                EventData::MessageUpsert {
                    message: msg("m3", "c1", 3),
                },
            ])
            .unwrap();
        let (page, next) = store.list_messages("c1", None, 2).unwrap();
        assert_eq!(page.len(), 2);
        assert_eq!(page[0].guid, "m2");
        assert_eq!(page[1].guid, "m3");
        assert!(next.is_some());
        let (older, next2) = store.list_messages("c1", next.as_deref(), 2).unwrap();
        assert_eq!(older.len(), 1);
        assert_eq!(older[0].guid, "m1");
        assert!(next2.is_none());
    }

    #[test]
    fn find_direct_chat_normalized() {
        let store = SqliteStore::open_in_memory().unwrap();
        store
            .bulk_load(vec![EventData::ChatUpsert {
                chat: chat("any;-;+15551234567", 1),
            }])
            .unwrap();
        assert_eq!(
            store.find_direct_chat("5551234567").unwrap().as_deref(),
            Some("any;-;+15551234567")
        );
    }

    #[test]
    fn rebuild_new_epoch() {
        let store = SqliteStore::open_in_memory().unwrap();
        let e0 = store.epoch();
        store
            .append(vec![EventData::ChatUpsert {
                chat: chat("c1", 1),
            }])
            .unwrap();
        store.rebuild().unwrap();
        let e1 = store.epoch();
        assert_ne!(e0, e1);
        assert_eq!(store.head_seq().unwrap(), 0);
        assert!(store.get_chat("c1").unwrap().is_none());
    }

    #[test]
    fn conformance_suite() {
        crate::testutil::conformance::run_all(&|| Box::new(SqliteStore::open_in_memory().unwrap()));
    }

    #[test]
    fn delete_unknown_message_no_event() {
        let store = SqliteStore::open_in_memory().unwrap();
        let h = store
            .append(vec![EventData::MessageDelete {
                guid: "missing".into(),
                chat_guid: "c".into(),
            }])
            .unwrap();
        assert_eq!(h, 0);
    }
}
