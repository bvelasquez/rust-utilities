//! Synthetic Apple Messages `chat.db` for ingestor tests.
//!
//! Schema, Apple epoch, and `attributedBody` layout follow the macOS 26 spike
//! (`spike/findings.md`, `spike/src/decode.rs`). Dates crossing this API are Unix
//! milliseconds; the database stores nanoseconds since 2001-01-01 UTC, and `0`
//! stays `0` (unset).

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

/// Unix milliseconds of 2001-01-01 00:00:00 UTC (Apple's epoch).
pub const APPLE_EPOCH_UNIX_MS: i64 = 978_307_200_000;

/// `chat.style` for a group chat. macOS 26 guids look like `any;+;chat…`.
pub const CHAT_STYLE_GROUP: i64 = 43;

/// `chat.style` for a 1:1 chat. macOS 26 guids look like `any;-;<handle>`.
pub const CHAT_STYLE_DIRECT: i64 = 45;

const DAY_MS: i64 = 86_400_000;
const MIN_MS: i64 = 60_000;

const STREAMTYPED_HEADER: &[u8] = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01@\x84\x84\x84";

/// Suffix copied from the spike's hand-built fixtures (`NSDictionary` tail).
const AFTER_TEXT: &[u8] =
    b"\x86\x84\x02iI\x01\x05\x92\x84\x84\x84\x0cNSDictionary\x00\x94\x84\x01i\x00\x86\x86\x86";

const SCHEMA: &str = "
CREATE TABLE message (
    ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
    guid TEXT UNIQUE,
    text TEXT,
    attributedBody BLOB,
    handle_id INTEGER DEFAULT 0,
    service TEXT,
    date INTEGER,
    date_read INTEGER DEFAULT 0,
    date_delivered INTEGER DEFAULT 0,
    date_edited INTEGER DEFAULT 0,
    date_retracted INTEGER DEFAULT 0,
    is_from_me INTEGER DEFAULT 0,
    is_read INTEGER DEFAULT 0,
    is_sent INTEGER DEFAULT 0,
    is_delivered INTEGER DEFAULT 0,
    error INTEGER DEFAULT 0,
    associated_message_guid TEXT,
    associated_message_type INTEGER DEFAULT 0,
    associated_message_emoji TEXT,
    item_type INTEGER DEFAULT 0,
    group_action_type INTEGER DEFAULT 0,
    cache_has_attachments INTEGER DEFAULT 0,
    thread_originator_guid TEXT,
    reply_to_guid TEXT,
    balloon_bundle_id TEXT,
    message_summary_info BLOB,
    destination_caller_id TEXT,
    was_downgraded INTEGER DEFAULT 0
);
CREATE TABLE chat (
    ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
    guid TEXT UNIQUE,
    style INTEGER,
    chat_identifier TEXT,
    display_name TEXT,
    service_name TEXT,
    is_archived INTEGER DEFAULT 0,
    account_login TEXT,
    last_addressed_handle TEXT
);
CREATE TABLE handle (
    ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT,
    service TEXT
);
CREATE TABLE chat_message_join (
    chat_id INTEGER,
    message_id INTEGER,
    message_date INTEGER,
    PRIMARY KEY (chat_id, message_id)
);
CREATE TABLE chat_handle_join (
    chat_id INTEGER,
    handle_id INTEGER,
    PRIMARY KEY (chat_id, handle_id)
);
CREATE TABLE attachment (
    ROWID INTEGER PRIMARY KEY AUTOINCREMENT,
    guid TEXT UNIQUE,
    filename TEXT,
    mime_type TEXT,
    uti TEXT,
    transfer_name TEXT,
    total_bytes INTEGER,
    is_sticker INTEGER DEFAULT 0,
    transfer_state INTEGER DEFAULT 0
);
CREATE TABLE message_attachment_join (
    message_id INTEGER,
    attachment_id INTEGER,
    PRIMARY KEY (message_id, attachment_id)
);
";

/// Convert Unix milliseconds to Apple nanoseconds. `0` (unset) stays `0`.
pub fn unix_ms_to_apple_ns(ms: i64) -> i64 {
    if ms == 0 {
        0
    } else {
        (ms - APPLE_EPOCH_UNIX_MS) * 1_000_000
    }
}

/// Convert Apple nanoseconds to Unix milliseconds. `0` (unset) stays `0`.
///
/// `unix_ms = ns / 1_000_000 + 978_307_200_000`.
pub fn apple_ns_to_unix_ms(ns: i64) -> i64 {
    if ns == 0 {
        0
    } else {
        ns / 1_000_000 + APPLE_EPOCH_UNIX_MS
    }
}

/// Encode `text` as a macOS 26 `streamtyped` / `NSMutableAttributedString` blob.
///
/// Lengths use the typedstream integer encoding the spike decoder reads:
/// one byte when `< 0x80`, `0x81` + u16 LE when `< 65536`, otherwise `0x82` + u32 LE.
pub fn encode_attributed_body(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(STREAMTYPED_HEADER.len() + text.len() + 160);
    out.extend_from_slice(STREAMTYPED_HEADER);
    push_class(&mut out, "NSMutableAttributedString", &[0x00, 0x84, 0x84]);
    push_class(&mut out, "NSAttributedString", &[0x00, 0x84, 0x84]);
    push_class(&mut out, "NSObject", &[0x00, 0x85]);
    out.extend_from_slice(&[0x92, 0x84, 0x84, 0x84]);
    // `0x2B` ('+') is the C-string tag. It must sit within 16 bytes of `NSString`.
    push_class(&mut out, "NSString", &[0x01, 0x94, 0x84, 0x01, 0x2b]);
    let bytes = text.as_bytes();
    push_typed_len(&mut out, bytes.len());
    out.extend_from_slice(bytes);
    out.extend_from_slice(AFTER_TEXT);
    out
}

fn push_class(out: &mut Vec<u8>, name: &str, trailer: &[u8]) {
    push_typed_len(out, name.len());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(trailer);
}

fn push_typed_len(out: &mut Vec<u8>, len: usize) {
    if let Ok(small) = u8::try_from(len) {
        if small < 0x80 {
            out.push(small);
            return;
        }
    }
    if let Ok(medium) = u16::try_from(len) {
        out.push(0x81);
        out.extend_from_slice(&medium.to_le_bytes());
        return;
    }
    let Ok(wide) = u32::try_from(len) else {
        panic!("chatdb fixture: attributedBody length {len} exceeds u32");
    };
    out.push(0x82);
    out.extend_from_slice(&wide.to_le_bytes());
}

fn new_guid() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

fn bit(value: bool) -> i64 {
    i64::from(value)
}

fn file_tail(filename: &str) -> &str {
    let trimmed = filename.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => filename,
    }
}

fn uti_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "public.jpeg",
        "image/png" => "public.png",
        "image/heic" => "public.heic",
        "image/gif" => "com.compuserve.gif",
        "video/mp4" | "video/quicktime" => "public.mpeg-4",
        "audio/mpeg" => "public.mp3",
        "application/pdf" => "com.adobe.pdf",
        _ => "public.data",
    }
}

fn die<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("chatdb fixture {what}: {err}"),
    }
}

/// `Connection::transaction` needs `&mut self`. The fixture API is `&self`, so
/// multi-statement writes use a SQL transaction instead.
struct SqlTx<'a> {
    conn: &'a Connection,
    open: bool,
}

impl SqlTx<'_> {
    fn commit(mut self) {
        die(self.conn.execute_batch("COMMIT"), "commit");
        self.open = false;
    }
}

impl Drop for SqlTx<'_> {
    fn drop(&mut self) {
        if self.open {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

/// One `message` row. Dates are Unix milliseconds (`0` = unset).
///
/// Defaults match macOS 26: `body_in_attributed_only` is true, so `text` is NULL
/// and the body lives in `attributedBody`. `guid` is a fresh uppercase UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct MsgSpec {
    pub chat_rowid: i64,
    /// `None` for an outgoing row (`handle_id` stored as 0).
    pub handle_rowid: Option<i64>,
    pub guid: String,
    pub text: String,
    pub is_from_me: bool,
    pub date_ms: i64,
    pub body_in_attributed_only: bool,
    pub service: String,
    pub associated_message_type: i64,
    pub associated_message_guid: Option<String>,
    pub item_type: i64,
    pub group_action_type: i64,
    pub balloon_bundle_id: Option<String>,
    pub thread_originator_guid: Option<String>,
    pub has_attachments: bool,
    pub is_read: bool,
    pub is_delivered: bool,
    pub is_sent: bool,
    pub date_read_ms: i64,
    pub date_delivered_ms: i64,
    pub error: i64,
}

impl Default for MsgSpec {
    fn default() -> Self {
        Self {
            chat_rowid: 0,
            handle_rowid: None,
            guid: new_guid(),
            text: String::new(),
            is_from_me: false,
            date_ms: 0,
            body_in_attributed_only: true,
            service: "iMessage".to_owned(),
            associated_message_type: 0,
            associated_message_guid: None,
            item_type: 0,
            group_action_type: 0,
            balloon_bundle_id: None,
            thread_originator_guid: None,
            has_attachments: false,
            is_read: false,
            is_delivered: false,
            is_sent: false,
            date_read_ms: 0,
            date_delivered_ms: 0,
            error: 0,
        }
    }
}

impl MsgSpec {
    #[must_use]
    pub fn chat_rowid(mut self, chat_rowid: i64) -> Self {
        self.chat_rowid = chat_rowid;
        self
    }

    #[must_use]
    pub fn handle_rowid(mut self, handle_rowid: Option<i64>) -> Self {
        self.handle_rowid = handle_rowid;
        self
    }

    #[must_use]
    pub fn guid(mut self, guid: impl Into<String>) -> Self {
        self.guid = guid.into();
        self
    }

    #[must_use]
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = text.into();
        self
    }

    #[must_use]
    pub fn is_from_me(mut self, is_from_me: bool) -> Self {
        self.is_from_me = is_from_me;
        self
    }

    #[must_use]
    pub fn date_ms(mut self, date_ms: i64) -> Self {
        self.date_ms = date_ms;
        self
    }

    #[must_use]
    pub fn body_in_attributed_only(mut self, body_in_attributed_only: bool) -> Self {
        self.body_in_attributed_only = body_in_attributed_only;
        self
    }

    #[must_use]
    pub fn service(mut self, service: impl Into<String>) -> Self {
        self.service = service.into();
        self
    }

    #[must_use]
    pub fn associated_message_type(mut self, associated_message_type: i64) -> Self {
        self.associated_message_type = associated_message_type;
        self
    }

    #[must_use]
    pub fn associated_message_guid(mut self, associated_message_guid: Option<&str>) -> Self {
        self.associated_message_guid = associated_message_guid.map(str::to_owned);
        self
    }

    #[must_use]
    pub fn item_type(mut self, item_type: i64) -> Self {
        self.item_type = item_type;
        self
    }

    #[must_use]
    pub fn group_action_type(mut self, group_action_type: i64) -> Self {
        self.group_action_type = group_action_type;
        self
    }

    #[must_use]
    pub fn balloon_bundle_id(mut self, balloon_bundle_id: Option<&str>) -> Self {
        self.balloon_bundle_id = balloon_bundle_id.map(str::to_owned);
        self
    }

    #[must_use]
    pub fn thread_originator_guid(mut self, thread_originator_guid: Option<&str>) -> Self {
        self.thread_originator_guid = thread_originator_guid.map(str::to_owned);
        self
    }

    #[must_use]
    pub fn has_attachments(mut self, has_attachments: bool) -> Self {
        self.has_attachments = has_attachments;
        self
    }

    #[must_use]
    pub fn is_read(mut self, is_read: bool) -> Self {
        self.is_read = is_read;
        self
    }

    #[must_use]
    pub fn is_delivered(mut self, is_delivered: bool) -> Self {
        self.is_delivered = is_delivered;
        self
    }

    #[must_use]
    pub fn is_sent(mut self, is_sent: bool) -> Self {
        self.is_sent = is_sent;
        self
    }

    #[must_use]
    pub fn date_read_ms(mut self, date_read_ms: i64) -> Self {
        self.date_read_ms = date_read_ms;
        self
    }

    #[must_use]
    pub fn date_delivered_ms(mut self, date_delivered_ms: i64) -> Self {
        self.date_delivered_ms = date_delivered_ms;
        self
    }

    #[must_use]
    pub fn error(mut self, error: i64) -> Self {
        self.error = error;
        self
    }
}

/// A handle or participant row created by [`seed_basic`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Participant {
    pub rowid: i64,
    pub id: String,
    pub service: String,
}

/// Rowids and guids from [`seed_basic`], for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed {
    /// 2026-11-07 15:00:00 UTC. Message times are offsets from this instant.
    pub base_ms: i64,
    pub own: Participant,
    pub alex: Participant,
    pub casey: Participant,
    /// Join order: Sam (`+15551230002`), Jordan (`+15551230003`), Riley (`+15551230004`).
    pub group_participants: Vec<Participant>,
    pub dm_chat_rowid: i64,
    pub dm_chat_guid: String,
    pub dm_display_name: String,
    pub group_chat_rowid: i64,
    pub group_chat_guid: String,
    pub group_display_name: String,
    pub email_chat_rowid: i64,
    pub email_chat_guid: String,
    /// Insertion order (also chronological). Parallel to [`Self::message_guids`].
    pub message_rowids: Vec<i64>,
    pub message_guids: Vec<String>,
    pub tapback_rowid: i64,
    pub tapback_guid: String,
    pub tapback_target_rowid: i64,
    pub tapback_target_guid: String,
    pub tapback_target_date_ms: i64,
    pub attachment_message_rowid: i64,
    pub attachment_rowid: i64,
    pub group_event_rowid: i64,
    pub emoji_message_rowid: i64,
    pub newline_message_rowid: i64,
    /// The one row whose `text` column is populated (everything else is attributedBody-only).
    pub text_column_rowid: i64,
}

/// Open a writable `chat.db` (WAL) and create the macOS 26 schema subset.
pub struct FixtureDb {
    conn: Connection,
    path: PathBuf,
}

impl std::fmt::Debug for FixtureDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixtureDb")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl FixtureDb {
    /// Create `path` (parent directories included) and apply the schema.
    ///
    /// `journal_mode` is WAL so a second `SQLITE_OPEN_READ_ONLY` connection can
    /// read while this writer stays open.
    pub fn create(path: &Path) -> anyhow::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_millis(2_000))?;
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            anyhow::bail!("expected WAL journal mode, got {mode}");
        }
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Same as [`Self::create`], then apply extra DDL (drop optional columns, etc.).
    pub fn create_with_sql(path: &Path, extra_sql: &str) -> anyhow::Result<Self> {
        let db = Self::create(path)?;
        db.conn.execute_batch(extra_sql)?;
        Ok(db)
    }

    /// Pre-emoji schema: drop `associated_message_emoji` after the macOS 26 create.
    pub fn create_legacy(path: &Path) -> anyhow::Result<Self> {
        Self::create_with_sql(
            path,
            "ALTER TABLE message DROP COLUMN associated_message_emoji;",
        )
    }

    /// Core tables present, `reply_to_guid` absent (compatible profile).
    pub fn create_compatible(path: &Path) -> anyhow::Result<Self> {
        Self::create_with_sql(path, "ALTER TABLE message DROP COLUMN reply_to_guid;")
    }

    /// Missing a required table so probe classifies the file as unsupported.
    pub fn create_unsupported(path: &Path) -> anyhow::Result<Self> {
        Self::create_with_sql(path, "DROP TABLE handle;")
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Burn `n` `message` AUTOINCREMENT values so later ROWIDs are non-dense.
    ///
    /// Real `chat.db` files are not dense (`MAX(ROWID)` exceeds `COUNT(*)`).
    /// `n <= 0` is a no-op. No message rows are left behind.
    pub fn bump_rowids(&self, n: i64) {
        if n <= 0 {
            return;
        }
        let updated = die(
            self.conn.execute(
                "UPDATE sqlite_sequence SET seq = seq + ?1 WHERE name = 'message'",
                params![n],
            ),
            "bump_rowids update",
        );
        if updated == 0 {
            die(
                self.conn.execute(
                    "INSERT INTO sqlite_sequence (name, seq) VALUES ('message', ?1)",
                    params![n],
                ),
                "bump_rowids insert",
            );
        }
    }

    pub fn add_handle(&self, id: &str, service: &str) -> i64 {
        die(
            self.conn.execute(
                "INSERT INTO handle (id, service) VALUES (?1, ?2)",
                params![id, service],
            ),
            "add_handle",
        );
        self.conn.last_insert_rowid()
    }

    /// Insert a chat and its `chat_handle_join` rows. Returns the chat ROWID.
    ///
    /// `style` is [`CHAT_STYLE_DIRECT`] (45) or [`CHAT_STYLE_GROUP`] (43).
    pub fn add_chat(
        &self,
        guid: &str,
        style: i64,
        chat_identifier: &str,
        display_name: Option<&str>,
        service: &str,
        handle_rowids: &[i64],
    ) -> i64 {
        let tx = self.begin();
        die(
            self.conn.execute(
                "INSERT INTO chat (guid, style, chat_identifier, display_name, service_name)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![guid, style, chat_identifier, display_name, service],
            ),
            "add_chat",
        );
        let rowid = self.conn.last_insert_rowid();
        for handle_rowid in handle_rowids {
            die(
                self.conn.execute(
                    "INSERT INTO chat_handle_join (chat_id, handle_id) VALUES (?1, ?2)",
                    params![rowid, handle_rowid],
                ),
                "chat_handle_join",
            );
        }
        tx.commit();
        rowid
    }

    /// Insert a message and its `chat_message_join` row (`message_date` = `date`).
    pub fn add_message(&self, spec: &MsgSpec) -> i64 {
        let date_ns = unix_ms_to_apple_ns(spec.date_ms);
        let body = encode_attributed_body(&spec.text);
        let text_col: Option<&str> = if spec.body_in_attributed_only {
            None
        } else {
            Some(spec.text.as_str())
        };
        let handle_id = spec.handle_rowid.unwrap_or_default();
        let tx = self.begin();
        die(
            self.conn.execute(
                "INSERT INTO message (
                    guid, text, attributedBody, handle_id, service, date,
                    date_read, date_delivered, is_from_me, is_read, is_sent, is_delivered, error,
                    associated_message_guid, associated_message_type,
                    item_type, group_action_type, cache_has_attachments,
                    thread_originator_guid, balloon_bundle_id
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15,
                    ?16, ?17, ?18,
                    ?19, ?20
                 )",
                params![
                    spec.guid,
                    text_col,
                    body,
                    handle_id,
                    spec.service,
                    date_ns,
                    unix_ms_to_apple_ns(spec.date_read_ms),
                    unix_ms_to_apple_ns(spec.date_delivered_ms),
                    bit(spec.is_from_me),
                    bit(spec.is_read),
                    bit(spec.is_sent),
                    bit(spec.is_delivered),
                    spec.error,
                    spec.associated_message_guid,
                    spec.associated_message_type,
                    spec.item_type,
                    spec.group_action_type,
                    bit(spec.has_attachments),
                    spec.thread_originator_guid,
                    spec.balloon_bundle_id,
                ],
            ),
            "add_message",
        );
        let rowid = self.conn.last_insert_rowid();
        die(
            self.conn.execute(
                "INSERT INTO chat_message_join (chat_id, message_id, message_date)
                 VALUES (?1, ?2, ?3)",
                params![spec.chat_rowid, rowid, date_ns],
            ),
            "chat_message_join",
        );
        tx.commit();
        rowid
    }

    pub fn mark_read(&self, rowid: i64, ms: i64) {
        self.exec_one(
            "UPDATE message SET is_read = 1, date_read = ?1 WHERE ROWID = ?2",
            params![unix_ms_to_apple_ns(ms), rowid],
            "mark_read",
        );
    }

    pub fn mark_delivered(&self, rowid: i64, ms: i64) {
        self.exec_one(
            "UPDATE message SET is_delivered = 1, date_delivered = ?1 WHERE ROWID = ?2",
            params![unix_ms_to_apple_ns(ms), rowid],
            "mark_delivered",
        );
    }

    /// Replace `attributedBody` with `new_text` and set `date_edited`.
    ///
    /// A NULL `text` column stays NULL. A populated `text` column is updated too,
    /// so the row does not keep a stale plain-text copy.
    pub fn edit_message(&self, rowid: i64, new_text: &str, ms: i64) {
        let body = encode_attributed_body(new_text);
        self.exec_one(
            "UPDATE message
             SET attributedBody = ?1,
                 date_edited = ?2,
                 text = CASE WHEN text IS NULL THEN NULL ELSE ?3 END
             WHERE ROWID = ?4",
            params![body, unix_ms_to_apple_ns(ms), new_text, rowid],
            "edit_message",
        );
    }

    pub fn retract(&self, rowid: i64, ms: i64) {
        self.exec_one(
            "UPDATE message SET date_retracted = ?1 WHERE ROWID = ?2",
            params![unix_ms_to_apple_ns(ms), rowid],
            "retract",
        );
    }

    pub fn set_error(&self, rowid: i64, code: i64) {
        self.exec_one(
            "UPDATE message SET error = ?1 WHERE ROWID = ?2",
            params![code, rowid],
            "set_error",
        );
    }

    /// Remove the message, its chat join, and its attachment joins.
    pub fn delete_message(&self, rowid: i64) {
        let tx = self.begin();
        die(
            self.conn.execute(
                "DELETE FROM message_attachment_join WHERE message_id = ?1",
                params![rowid],
            ),
            "delete attachment join",
        );
        die(
            self.conn.execute(
                "DELETE FROM chat_message_join WHERE message_id = ?1",
                params![rowid],
            ),
            "delete chat join",
        );
        let changed = die(
            self.conn
                .execute("DELETE FROM message WHERE ROWID = ?1", params![rowid]),
            "delete message",
        );
        if changed != 1 {
            panic!("chatdb fixture delete_message: no message rowid {rowid}");
        }
        tx.commit();
    }

    /// Attach a file to a message, set `cache_has_attachments`, and return the attachment ROWID.
    pub fn add_attachment(
        &self,
        message_rowid: i64,
        filename: &str,
        mime: &str,
        total_bytes: i64,
    ) -> i64 {
        let guid = new_guid();
        let transfer_name = file_tail(filename);
        let uti = uti_for_mime(mime);
        let tx = self.begin();
        die(
            self.conn.execute(
                "INSERT INTO attachment (
                    guid, filename, mime_type, uti, transfer_name, total_bytes
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![guid, filename, mime, uti, transfer_name, total_bytes],
            ),
            "add_attachment",
        );
        let rowid = self.conn.last_insert_rowid();
        die(
            self.conn.execute(
                "INSERT INTO message_attachment_join (message_id, attachment_id)
                 VALUES (?1, ?2)",
                params![message_rowid, rowid],
            ),
            "message_attachment_join",
        );
        let changed = die(
            self.conn.execute(
                "UPDATE message SET cache_has_attachments = 1 WHERE ROWID = ?1",
                params![message_rowid],
            ),
            "cache_has_attachments",
        );
        if changed != 1 {
            panic!("chatdb fixture add_attachment: no message rowid {message_rowid}");
        }
        tx.commit();
        rowid
    }

    pub fn rename_chat(&self, chat_rowid: i64, name: &str) {
        self.exec_one(
            "UPDATE chat SET display_name = ?1 WHERE ROWID = ?2",
            params![name, chat_rowid],
            "rename_chat",
        );
    }

    fn begin(&self) -> SqlTx<'_> {
        die(self.conn.execute_batch("BEGIN IMMEDIATE"), "begin");
        SqlTx {
            conn: &self.conn,
            open: true,
        }
    }

    fn exec_one(&self, sql: &str, params: impl rusqlite::Params, what: &str) {
        let changed = die(self.conn.execute(sql, params), what);
        if changed != 1 {
            panic!("chatdb fixture {what}: changed {changed} rows, expected 1");
        }
    }
}

fn seed_base_ms() -> i64 {
    let Some(date) = chrono::NaiveDate::from_ymd_opt(2026, 11, 7) else {
        panic!("chatdb fixture: seed date");
    };
    let Some(naive) = date.and_hms_opt(15, 0, 0) else {
        panic!("chatdb fixture: seed time");
    };
    naive.and_utc().timestamp_millis()
}

fn participant(rowid: i64, id: &str, service: &str) -> Participant {
    Participant {
        rowid,
        id: id.to_owned(),
        service: service.to_owned(),
    }
}

/// Outgoing rows are sent, delivered, and read. Incoming rows are read only when `is_read`.
fn seed_spec(
    chat_rowid: i64,
    handle_rowid: Option<i64>,
    text: &str,
    is_from_me: bool,
    date_ms: i64,
    is_read: bool,
) -> MsgSpec {
    let mut spec = MsgSpec::default()
        .chat_rowid(chat_rowid)
        .handle_rowid(handle_rowid)
        .text(text)
        .is_from_me(is_from_me)
        .date_ms(date_ms)
        .is_sent(is_from_me)
        .is_delivered(is_from_me)
        .is_read(is_from_me || is_read);
    if is_from_me {
        spec = spec
            .date_delivered_ms(date_ms.saturating_add(2_000))
            .date_read_ms(date_ms);
    } else if is_read {
        spec = spec.date_read_ms(date_ms.saturating_add(60_000));
    }
    spec
}

struct Seeded {
    rowids: Vec<i64>,
    guids: Vec<String>,
}

impl Seeded {
    fn push(&mut self, db: &FixtureDb, spec: MsgSpec) -> (i64, String) {
        let guid = spec.guid.clone();
        let rowid = db.add_message(&spec);
        self.rowids.push(rowid);
        self.guids.push(guid.clone());
        (rowid, guid)
    }
}

/// A small multi-day corpus: own number, Alex 1:1, "Ski Trip" group, Casey email.
///
/// 25 messages. All but one keep `text` NULL and store the body in `attributedBody`.
/// Includes an emoji, a newline, a like-tapback (`associated_message_type` 2001,
/// `p:0/<target guid>`), an attachment-only U+FFFC row, and an `item_type = 1`
/// group event. Every chat's `account_login` / `last_addressed_handle` and every
/// message's `destination_caller_id` is the own handle.
pub fn seed_basic(db: &FixtureDb) -> Seed {
    const SERVICE: &str = "iMessage";
    const OWN: &str = "+15551230000";
    const ALEX: &str = "+15551230001";
    const SAM: &str = "+15551230002";
    const JORDAN: &str = "+15551230003";
    const RILEY: &str = "+15551230004";
    const CASEY: &str = "casey@example.com";

    let base_ms = seed_base_ms();
    let at = |day: i64, minute: i64| base_ms + day * DAY_MS + minute * MIN_MS;

    let own = participant(db.add_handle(OWN, SERVICE), OWN, SERVICE);
    let alex = participant(db.add_handle(ALEX, SERVICE), ALEX, SERVICE);
    let sam = participant(db.add_handle(SAM, SERVICE), SAM, SERVICE);
    let jordan = participant(db.add_handle(JORDAN, SERVICE), JORDAN, SERVICE);
    let riley = participant(db.add_handle(RILEY, SERVICE), RILEY, SERVICE);
    let casey = participant(db.add_handle(CASEY, SERVICE), CASEY, SERVICE);

    let dm_chat_guid = format!("any;-;{ALEX}");
    let group_chat_guid = "any;+;chat100200300".to_owned();
    let email_chat_guid = format!("any;-;{CASEY}");
    let dm_display_name = "Alex".to_owned();
    let group_display_name = "Ski Trip".to_owned();

    let dm_chat_rowid = db.add_chat(
        &dm_chat_guid,
        CHAT_STYLE_DIRECT,
        ALEX,
        Some(&dm_display_name),
        SERVICE,
        &[alex.rowid],
    );
    let group_chat_rowid = db.add_chat(
        &group_chat_guid,
        CHAT_STYLE_GROUP,
        "chat100200300",
        Some(&group_display_name),
        SERVICE,
        &[sam.rowid, jordan.rowid, riley.rowid],
    );
    let email_chat_rowid = db.add_chat(
        &email_chat_guid,
        CHAT_STYLE_DIRECT,
        CASEY,
        None,
        SERVICE,
        &[casey.rowid],
    );

    let mut seeded = Seeded {
        rowids: Vec::new(),
        guids: Vec::new(),
    };
    let dm = dm_chat_rowid;
    let group = group_chat_rowid;
    let email = email_chat_rowid;

    seeded.push(
        db,
        seed_spec(
            dm,
            Some(alex.rowid),
            "Hey, you around?",
            false,
            at(0, 0),
            true,
        ),
    );
    seeded.push(
        db,
        seed_spec(dm, None, "Yeah what's up", true, at(0, 2), true),
    );
    seeded.push(
        db,
        seed_spec(
            dm,
            Some(alex.rowid),
            "Ski this weekend?",
            false,
            at(0, 5),
            true,
        ),
    );
    let target_ms = at(0, 8);
    let (tapback_target_rowid, tapback_target_guid) =
        seeded.push(db, seed_spec(dm, None, "I'm in", true, target_ms, true));
    let (emoji_message_rowid, _) = seeded.push(
        db,
        seed_spec(dm, Some(alex.rowid), "🎿", false, at(0, 10), true),
    );
    let (newline_message_rowid, _) = seeded.push(
        db,
        seed_spec(
            dm,
            None,
            "Cabin is booked.\nKeys are at the office.",
            true,
            at(0, 12),
            true,
        ),
    );
    seeded.push(
        db,
        seed_spec(dm, Some(alex.rowid), "Perfect", false, at(0, 20), true),
    );

    let (group_event_rowid, _) = seeded.push(
        db,
        seed_spec(
            group,
            Some(jordan.rowid),
            "Jordan added Riley to the conversation",
            false,
            at(1, 0),
            true,
        )
        .item_type(1),
    );
    seeded.push(
        db,
        seed_spec(
            group,
            Some(sam.rowid),
            "Who's driving?",
            false,
            at(1, 1),
            true,
        ),
    );
    seeded.push(db, seed_spec(group, None, "I can", true, at(1, 4), true));
    seeded.push(
        db,
        seed_spec(group, Some(jordan.rowid), "Shotgun", false, at(1, 6), true),
    );
    seeded.push(
        db,
        seed_spec(
            group,
            Some(riley.rowid),
            "I'll bring snacks",
            false,
            at(1, 9),
            true,
        ),
    );
    seeded.push(db, seed_spec(group, None, "Cool", true, at(1, 15), true));
    seeded.push(
        db,
        seed_spec(
            group,
            Some(jordan.rowid),
            "Weather looks good",
            false,
            at(1, 40),
            true,
        ),
    );

    seeded.push(
        db,
        seed_spec(dm, None, "Leaving Friday morning", true, at(2, 0), true),
    );
    seeded.push(
        db,
        seed_spec(
            dm,
            Some(alex.rowid),
            "See you at the café",
            false,
            at(2, 10),
            true,
        ),
    );
    let tapback_assoc = format!("p:0/{tapback_target_guid}");
    let (tapback_rowid, tapback_guid) = seeded.push(
        db,
        seed_spec(dm, Some(alex.rowid), "Like", false, at(2, 12), true)
            .associated_message_type(2001)
            .associated_message_guid(Some(&tapback_assoc)),
    );
    let (attachment_message_rowid, _) = seeded.push(
        db,
        seed_spec(dm, None, "\u{FFFC}", true, at(2, 20), true).has_attachments(true),
    );
    let attachment_filename = "/Users/test/Library/Messages/Attachments/ab/cd/IMG_0001.jpeg";
    let attachment_rowid = db.add_attachment(
        attachment_message_rowid,
        attachment_filename,
        "image/jpeg",
        245_760,
    );
    seeded.push(
        db,
        seed_spec(dm, None, "Sent the map", true, at(2, 21), true),
    );
    seeded.push(
        db,
        seed_spec(
            group,
            Some(sam.rowid),
            "See you at 7",
            false,
            at(2, 30),
            true,
        ),
    );
    seeded.push(
        db,
        seed_spec(group, None, "Confirmed", true, at(2, 35), true),
    );
    seeded.push(
        db,
        seed_spec(group, Some(riley.rowid), "Thanks!", false, at(2, 40), true),
    );
    seeded.push(
        db,
        seed_spec(
            email,
            Some(casey.rowid),
            "Did you get the invoice?",
            false,
            at(2, 60),
            true,
        ),
    );
    let (text_column_rowid, _) = seeded.push(
        db,
        seed_spec(email, None, "Yes, paying tonight", true, at(2, 70), true)
            .body_in_attributed_only(false),
    );
    seeded.push(
        db,
        seed_spec(
            email,
            Some(casey.rowid),
            "Appreciate it",
            false,
            at(2, 90),
            false,
        ),
    );

    let message_count = seeded.rowids.len();
    let chats_updated = die(
        db.conn.execute(
            "UPDATE chat SET account_login = ?1, last_addressed_handle = ?1",
            params![OWN],
        ),
        "seed own chat address",
    );
    if chats_updated != 3 {
        panic!("chatdb fixture seed: updated {chats_updated} chats, expected 3");
    }
    let messages_updated = die(
        db.conn.execute(
            "UPDATE message SET destination_caller_id = ?1",
            params![OWN],
        ),
        "seed destination_caller_id",
    );
    if messages_updated != message_count {
        panic!(
            "chatdb fixture seed: updated {messages_updated} messages, expected {message_count}"
        );
    }

    Seed {
        base_ms,
        own,
        alex,
        casey,
        group_participants: vec![sam, jordan, riley],
        dm_chat_rowid,
        dm_chat_guid,
        dm_display_name,
        group_chat_rowid,
        group_chat_guid,
        group_display_name,
        email_chat_rowid,
        email_chat_guid,
        message_rowids: seeded.rowids,
        message_guids: seeded.guids,
        tapback_rowid,
        tapback_guid,
        tapback_target_rowid,
        tapback_target_guid,
        tapback_target_date_ms: target_ms,
        attachment_message_rowid,
        attachment_rowid,
        group_event_rowid,
        emoji_message_rowid,
        newline_message_rowid,
        text_column_rowid,
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, OpenFlags};

    use super::*;

    // Private copy of spike/src/decode.rs. Independent of `encode_attributed_body`
    // so a shared bug cannot make the round-trip look green.

    const MARKER: &[u8] = b"NSString";
    const TAG_SEARCH_WINDOW: usize = 16;

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len())
            .position(|window| window == needle)
    }

    fn read_len(bytes: &[u8]) -> Option<(usize, usize)> {
        match *bytes.first()? {
            0x81 => Some((
                u16::from_le_bytes(bytes.get(1..3)?.try_into().ok()?) as usize,
                3,
            )),
            0x82 => Some((
                u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize,
                5,
            )),
            n if n < 0x80 => Some((n as usize, 1)),
            _ => None,
        }
    }

    fn decode_attributed_body(blob: &[u8]) -> Option<String> {
        let mut start = 0;
        while let Some(off) = find(&blob[start..], MARKER) {
            let after = start + off + MARKER.len();
            let window = &blob[after..blob.len().min(after + TAG_SEARCH_WINDOW)];
            if let Some(tag) = window.iter().position(|&byte| byte == 0x2B) {
                let p = after + tag + 1;
                if let Some((len, used)) = read_len(&blob[p..]) {
                    if let Some(bytes) = blob.get(p + used..p + used + len) {
                        return Some(match std::str::from_utf8(bytes) {
                            Ok(text) => text.to_owned(),
                            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
                        });
                    }
                }
            }
            start = after;
        }
        None
    }

    fn is_placeholder_only(text: &str) -> bool {
        text.chars().all(|c| c == '\u{FFFC}' || c.is_whitespace())
    }

    fn fresh() -> (tempfile::TempDir, FixtureDb) {
        let dir = tempfile::tempdir().unwrap();
        let db = FixtureDb::create(&dir.path().join("chat.db")).unwrap();
        (dir, db)
    }

    fn count(db: &FixtureDb, sql: &str) -> i64 {
        db.connection()
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn column_names(db: &FixtureDb, table: &str) -> Vec<String> {
        let mut stmt = db
            .connection()
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .map(|name| name.unwrap())
            .collect()
    }

    fn assert_columns(db: &FixtureDb, table: &str, expected: &[&str]) {
        let names = column_names(db, table);
        for column in expected {
            assert!(
                names.iter().any(|name| name == column),
                "{table}.{column} missing in {names:?}"
            );
        }
    }

    /// Bytes of the typedstream length that sits immediately after the `+` tag.
    fn length_prefix(blob: &[u8]) -> Vec<u8> {
        let at = find(blob, MARKER).unwrap() + MARKER.len();
        let rel = blob[at..at + TAG_SEARCH_WINDOW]
            .iter()
            .position(|byte| *byte == 0x2B)
            .unwrap();
        let p = at + rel + 1;
        match blob[p] {
            0x81 => blob[p..p + 3].to_vec(),
            0x82 => blob[p..p + 5].to_vec(),
            n if n < 0x80 => vec![n],
            n => panic!("bad length tag {n:#x}"),
        }
    }

    fn round_trip(text: &str) {
        let blob = encode_attributed_body(text);
        assert!(blob.starts_with(STREAMTYPED_HEADER));
        let class = b"NSMutableAttributedString";
        assert!(blob.windows(class.len()).any(|window| window == class));
        assert_eq!(decode_attributed_body(&blob).as_deref(), Some(text));
    }

    #[test]
    fn dates_keep_zero_and_roundtrip() {
        assert_eq!(unix_ms_to_apple_ns(0), 0);
        assert_eq!(apple_ns_to_unix_ms(0), 0);
        let ms = chrono::DateTime::parse_from_rfc3339("2026-11-07T15:00:00Z")
            .unwrap()
            .timestamp_millis();
        let ns = unix_ms_to_apple_ns(ms);
        assert_ne!(ns, 0);
        assert_ne!(ns, ms);
        assert_eq!(apple_ns_to_unix_ms(ns), ns / 1_000_000 + 978_307_200_000);
        assert_eq!(apple_ns_to_unix_ms(ns), ms);
        assert_eq!(unix_ms_to_apple_ns(ms), (ms - 978_307_200_000) * 1_000_000);
    }

    #[test]
    fn attributed_body_roundtrip() {
        round_trip("hello");
        assert_eq!(length_prefix(&encode_attributed_body("hello")), vec![5]);

        round_trip("🎿");
        assert_eq!(length_prefix(&encode_attributed_body("🎿")), vec![4]);

        round_trip("héllo");
        round_trip("héllo 👋🏽");
        assert_eq!(length_prefix(&encode_attributed_body("héllo")), vec![6]);

        let two_hundred = "x".repeat(200);
        round_trip(&two_hundred);
        assert_eq!(
            length_prefix(&encode_attributed_body(&two_hundred)),
            vec![0x81, 0xc8, 0x00]
        );

        let wide = "y".repeat(70_000);
        round_trip(&wide);
        assert_eq!(
            length_prefix(&encode_attributed_body(&wide)),
            vec![0x82, 0x70, 0x11, 0x01, 0x00]
        );

        for emptyish in ["", " ", "\n", "\u{FFFC}"] {
            round_trip(emptyish);
        }
        assert_eq!(length_prefix(&encode_attributed_body("")), vec![0]);
        assert!(is_placeholder_only("\u{FFFC}"));
        assert!(!is_placeholder_only("\u{FFFC} hi"));

        assert_eq!(decode_attributed_body(b""), None);
        assert_eq!(decode_attributed_body(b"streamtyped"), None);
        let mut truncated = encode_attributed_body("hello");
        truncated.truncate(truncated.len() - AFTER_TEXT.len() - 1);
        assert_eq!(decode_attributed_body(&truncated), None);
    }

    #[test]
    fn schema_opens_and_queries() {
        let (_dir, db) = fresh();
        let mode: String = db
            .connection()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert!(mode.eq_ignore_ascii_case("wal"));

        assert_columns(
            &db,
            "message",
            &[
                "ROWID",
                "guid",
                "text",
                "attributedBody",
                "handle_id",
                "service",
                "date",
                "date_read",
                "date_delivered",
                "date_edited",
                "date_retracted",
                "is_from_me",
                "is_read",
                "is_sent",
                "is_delivered",
                "error",
                "associated_message_guid",
                "associated_message_type",
                "associated_message_emoji",
                "item_type",
                "group_action_type",
                "cache_has_attachments",
                "thread_originator_guid",
                "reply_to_guid",
                "balloon_bundle_id",
                "message_summary_info",
                "destination_caller_id",
                "was_downgraded",
            ],
        );
        assert_columns(
            &db,
            "chat",
            &[
                "ROWID",
                "guid",
                "style",
                "chat_identifier",
                "display_name",
                "service_name",
                "is_archived",
                "account_login",
                "last_addressed_handle",
            ],
        );
        assert_columns(&db, "handle", &["ROWID", "id", "service"]);
        assert_columns(
            &db,
            "chat_message_join",
            &["chat_id", "message_id", "message_date"],
        );
        assert_columns(&db, "chat_handle_join", &["chat_id", "handle_id"]);
        assert_columns(
            &db,
            "attachment",
            &[
                "ROWID",
                "guid",
                "filename",
                "mime_type",
                "uti",
                "transfer_name",
                "total_bytes",
                "is_sticker",
                "transfer_state",
            ],
        );
        assert_columns(
            &db,
            "message_attachment_join",
            &["message_id", "attachment_id"],
        );

        let handle = db.add_handle("+15551230001", "iMessage");
        let chat = db.add_chat(
            "any;-;+15551230001",
            CHAT_STYLE_DIRECT,
            "+15551230001",
            Some("Alex"),
            "iMessage",
            &[handle],
        );
        let when = 1_794_063_600_000;
        let spec = MsgSpec::default()
            .chat_rowid(chat)
            .handle_rowid(Some(handle))
            .text("schema probe")
            .date_ms(when)
            .service("iMessage");
        let rowid = db.add_message(&spec);
        let (guid, text, body, date, handle_id, chat_guid): (
            String,
            Option<String>,
            Vec<u8>,
            i64,
            i64,
            String,
        ) = db
            .connection()
            .query_row(
                "SELECT m.guid, m.text, m.attributedBody, m.date, m.handle_id, c.guid
                 FROM message m
                 JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
                 JOIN chat c ON c.ROWID = cmj.chat_id
                 LEFT JOIN handle h ON h.ROWID = m.handle_id
                 WHERE m.ROWID = ?1",
                [rowid],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(guid, spec.guid);
        assert!(text.is_none());
        assert_eq!(
            decode_attributed_body(&body).as_deref(),
            Some("schema probe")
        );
        assert_eq!(date, unix_ms_to_apple_ns(when));
        assert_eq!(handle_id, handle);
        assert_eq!(chat_guid, "any;-;+15551230001");
        let joined: i64 = db
            .connection()
            .query_row(
                "SELECT message_date FROM chat_message_join WHERE message_id = ?1",
                [rowid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(joined, date);
    }

    #[test]
    fn seed_basic_counts() {
        let (_dir, db) = fresh();
        let seed = seed_basic(&db);
        assert_eq!(seed.message_rowids.len(), 25);
        assert_eq!(seed.message_guids.len(), 25);
        assert_eq!(seed.message_rowids, (1..=25).collect::<Vec<_>>());
        assert_eq!(seed.dm_chat_guid, "any;-;+15551230001");
        assert_eq!(seed.dm_display_name, "Alex");
        assert_eq!(seed.group_chat_guid, "any;+;chat100200300");
        assert_eq!(seed.group_display_name, "Ski Trip");
        assert_eq!(seed.email_chat_guid, "any;-;casey@example.com");
        assert_eq!(seed.own.id, "+15551230000");
        assert_eq!(seed.alex.id, "+15551230001");
        assert_eq!(seed.casey.id, "casey@example.com");
        assert_eq!(seed.group_participants.len(), 3);
        assert_eq!(
            seed.group_participants
                .iter()
                .map(|person| person.id.as_str())
                .collect::<Vec<_>>(),
            vec!["+15551230002", "+15551230003", "+15551230004"]
        );
        assert!(seed.tapback_guid.len() > 8);
        assert_eq!(
            format!("p:0/{}", seed.tapback_target_guid),
            db.connection()
                .query_row(
                    "SELECT associated_message_guid FROM message WHERE ROWID = ?1",
                    [seed.tapback_rowid],
                    |row| row.get::<_, String>(0),
                )
                .unwrap()
        );

        assert_eq!(count(&db, "SELECT COUNT(*) FROM handle"), 6);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM chat"), 3);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM message"), 25);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM chat_message_join"), 25);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM chat_handle_join"), 5);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM chat WHERE style = 45"), 2);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM chat WHERE style = 43"), 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM message WHERE is_from_me = 1"),
            10
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE text IS NULL AND attributedBody IS NOT NULL"
            ),
            24
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM message WHERE text IS NOT NULL"),
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE associated_message_type = 2001"
            ),
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM message WHERE item_type = 1"),
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE cache_has_attachments = 1"
            ),
            1
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM message WHERE is_read = 0"),
            1
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE destination_caller_id = '+15551230000'"
            ),
            25
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM chat WHERE account_login = '+15551230000' AND last_addressed_handle = '+15551230000'"),
            3
        );

        let body = |rowid: i64| -> Vec<u8> {
            db.connection()
                .query_row(
                    "SELECT attributedBody FROM message WHERE ROWID = ?1",
                    [rowid],
                    |row| row.get(0),
                )
                .unwrap()
        };
        assert_eq!(
            decode_attributed_body(&body(seed.emoji_message_rowid)).as_deref(),
            Some("🎿")
        );
        assert_eq!(
            decode_attributed_body(&body(seed.newline_message_rowid)).as_deref(),
            Some("Cabin is booked.\nKeys are at the office.")
        );
        let placeholder = decode_attributed_body(&body(seed.attachment_message_rowid)).unwrap();
        assert!(is_placeholder_only(&placeholder));
        assert_eq!(placeholder, "\u{FFFC}");
        let (plain, plain_body): (String, Vec<u8>) = db
            .connection()
            .query_row(
                "SELECT text, attributedBody FROM message WHERE ROWID = ?1",
                [seed.text_column_rowid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(plain, "Yes, paying tonight");
        assert_eq!(
            decode_attributed_body(&plain_body).as_deref(),
            Some(plain.as_str())
        );

        let stored_ns: i64 = db
            .connection()
            .query_row(
                "SELECT date FROM message WHERE ROWID = ?1",
                [seed.tapback_target_rowid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(apple_ns_to_unix_ms(stored_ns), seed.tapback_target_date_ms);
        assert_eq!(stored_ns, unix_ms_to_apple_ns(seed.tapback_target_date_ms));
        let joined_ns: i64 = db
            .connection()
            .query_row(
                "SELECT message_date FROM chat_message_join WHERE message_id = ?1",
                [seed.tapback_target_rowid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(joined_ns, stored_ns);

        let (filename, mime, uti, transfer_name, total): (String, String, String, String, i64) = db
            .connection()
            .query_row(
                "SELECT a.filename, a.mime_type, a.uti, a.transfer_name, a.total_bytes
                 FROM attachment a
                 JOIN message_attachment_join maj ON maj.attachment_id = a.ROWID
                 WHERE maj.message_id = ?1",
                [seed.attachment_message_rowid],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            filename,
            "/Users/test/Library/Messages/Attachments/ab/cd/IMG_0001.jpeg"
        );
        assert_eq!(mime, "image/jpeg");
        assert_eq!(uti, "public.jpeg");
        assert_eq!(transfer_name, "IMG_0001.jpeg");
        assert_eq!(total, 245_760);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE item_type = 1 AND group_action_type = 0"
            ),
            1
        );

        let joined: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM message m
                 JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
                 JOIN chat c ON c.ROWID = cmj.chat_id
                 LEFT JOIN handle h ON h.ROWID = m.handle_id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(joined, 25);
        let group_people: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM chat_handle_join WHERE chat_id = ?1",
                [seed.group_chat_rowid],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(group_people, 3);
    }

    #[test]
    fn rowids_are_not_dense() {
        let (_dir, db) = fresh();
        db.bump_rowids(0);
        db.bump_rowids(-3);
        db.bump_rowids(7);
        let handle = db.add_handle("+15551230001", "SMS");
        let chat = db.add_chat(
            "any;-;+15551230001",
            CHAT_STYLE_DIRECT,
            "+15551230001",
            None,
            "SMS",
            &[handle],
        );
        let first = db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat)
                .text("first")
                .is_from_me(true)
                .date_ms(1_700_000_000_000),
        );
        assert_eq!(first, 8);
        db.bump_rowids(40);
        let second = db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat)
                .text("second")
                .is_from_me(true)
                .date_ms(1_700_000_060_000),
        );
        assert_eq!(second, first + 41);
        let (rows, max_row): (i64, i64) = db
            .connection()
            .query_row("SELECT COUNT(*), MAX(ROWID) FROM message", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(rows, 2);
        assert_eq!(max_row, second);
        assert!(max_row > rows);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM message WHERE guid LIKE '\\_\\_bump%' ESCAPE '\\'"
            ),
            0
        );
    }

    #[test]
    fn mutators_update_and_delete() {
        let (_dir, db) = fresh();
        let handle = db.add_handle("casey@example.com", "iMessage");
        let chat = db.add_chat(
            "any;-;casey@example.com",
            CHAT_STYLE_DIRECT,
            "casey@example.com",
            None,
            "iMessage",
            &[handle],
        );
        let when = 1_794_063_600_000;
        let attributed = db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat)
                .handle_rowid(Some(handle))
                .text("original")
                .date_ms(when),
        );
        let plain = db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat)
                .text("plain original")
                .is_from_me(true)
                .date_ms(when + 1_000)
                .body_in_attributed_only(false),
        );

        let read_ms = when + 60_000;
        db.mark_read(attributed, read_ms);
        let (is_read, date_read): (i64, i64) = db
            .connection()
            .query_row(
                "SELECT is_read, date_read FROM message WHERE ROWID = ?1",
                [attributed],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(is_read, 1);
        assert_eq!(apple_ns_to_unix_ms(date_read), read_ms);

        let delivered_ms = when + 5_000;
        db.mark_delivered(plain, delivered_ms);
        let (is_delivered, date_delivered): (i64, i64) = db
            .connection()
            .query_row(
                "SELECT is_delivered, date_delivered FROM message WHERE ROWID = ?1",
                [plain],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(is_delivered, 1);
        assert_eq!(apple_ns_to_unix_ms(date_delivered), delivered_ms);

        let edited_ms = when + 120_000;
        db.edit_message(attributed, "revised café", edited_ms);
        db.edit_message(plain, "revised plain", edited_ms);
        let (text, body, date_edited): (Option<String>, Vec<u8>, i64) = db
            .connection()
            .query_row(
                "SELECT text, attributedBody, date_edited FROM message WHERE ROWID = ?1",
                [attributed],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert!(text.is_none());
        assert_eq!(
            decode_attributed_body(&body).as_deref(),
            Some("revised café")
        );
        assert_eq!(apple_ns_to_unix_ms(date_edited), edited_ms);
        let (plain_text, plain_body): (String, Vec<u8>) = db
            .connection()
            .query_row(
                "SELECT text, attributedBody FROM message WHERE ROWID = ?1",
                [plain],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(plain_text, "revised plain");
        assert_eq!(
            decode_attributed_body(&plain_body).as_deref(),
            Some("revised plain")
        );

        let retracted_ms = when + 180_000;
        db.retract(attributed, retracted_ms);
        let date_retracted: i64 = db
            .connection()
            .query_row(
                "SELECT date_retracted FROM message WHERE ROWID = ?1",
                [attributed],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(apple_ns_to_unix_ms(date_retracted), retracted_ms);

        db.set_error(plain, 22);
        let error: i64 = db
            .connection()
            .query_row(
                "SELECT error FROM message WHERE ROWID = ?1",
                [plain],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(error, 22);

        let attachment = db.add_attachment(plain, "/tmp/note.pdf", "application/pdf", 99);
        assert!(attachment > 0);
        assert_eq!(
            count(&db, "SELECT cache_has_attachments FROM message WHERE ROWID = (SELECT MAX(ROWID) FROM message WHERE text = 'revised plain')"),
            1
        );

        db.rename_chat(chat, "Casey");
        let name: String = db
            .connection()
            .query_row(
                "SELECT display_name FROM chat WHERE ROWID = ?1",
                [chat],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(name, "Casey");

        db.delete_message(plain);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM message"), 1);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM chat_message_join WHERE message_id = (SELECT ROWID FROM message)"),
            1
        );
        assert_eq!(
            count(
                &db,
                &format!("SELECT COUNT(*) FROM chat_message_join WHERE message_id = {plain}")
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                &format!("SELECT COUNT(*) FROM message_attachment_join WHERE message_id = {plain}")
            ),
            0
        );
        assert_eq!(count(&db, "SELECT COUNT(*) FROM attachment"), 1);
    }

    #[test]
    fn readonly_connection_reads_wal_while_writer_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let db = FixtureDb::create(&path).unwrap();
        let reader = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        reader
            .busy_timeout(std::time::Duration::from_millis(2_000))
            .unwrap();

        let handle = db.add_handle("+15551230001", "iMessage");
        let chat = db.add_chat(
            "any;-;+15551230001",
            CHAT_STYLE_DIRECT,
            "+15551230001",
            Some("Alex"),
            "iMessage",
            &[handle],
        );
        let spec = MsgSpec::default()
            .chat_rowid(chat)
            .handle_rowid(Some(handle))
            .text("hello from writer")
            .date_ms(1_794_063_600_000);
        let rowid = db.add_message(&spec);

        let (got_row, body): (i64, Vec<u8>) = reader
            .query_row(
                "SELECT ROWID, attributedBody FROM message WHERE guid = ?1",
                [spec.guid.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(got_row, rowid);
        assert_eq!(
            decode_attributed_body(&body).as_deref(),
            Some("hello from writer")
        );
        let mode: String = reader
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert!(mode.eq_ignore_ascii_case("wal"));
        assert!(path.with_extension("db-wal").exists());
        assert!(reader.execute("DELETE FROM message", []).is_err());

        let read_ms = 1_794_063_660_000;
        db.mark_read(rowid, read_ms);
        let (is_read, date_read): (i64, i64) = reader
            .query_row(
                "SELECT is_read, date_read FROM message WHERE ROWID = ?1",
                [rowid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(is_read, 1);
        assert_eq!(date_read, unix_ms_to_apple_ns(read_ms));
    }
}
