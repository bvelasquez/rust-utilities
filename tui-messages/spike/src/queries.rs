//! SQL for the server ingestor. All verified against macOS 26.2 chat.db.
//! Dates are nanoseconds since 2001-01-01 UTC (0 = unset).

/// Apple epoch (2001-01-01) offset from Unix epoch, seconds.
pub const APPLE_EPOCH_UNIX: i64 = 978_307_200;

/// Convert a chat.db date (ns since 2001-01-01) to Unix milliseconds. `0` → `None`.
pub fn apple_ns_to_unix_ms(ns: i64) -> Option<i64> {
    (ns != 0).then(|| ns / 1_000_000 + APPLE_EPOCH_UNIX * 1000)
}

pub const PRAGMAS: &str = "PRAGMA query_only=1; PRAGMA busy_timeout=2000;";

/// Cheap change poll. (Used with `PRAGMA data_version` too, but that only changes on writes by
/// *other* connections, which is exactly what we want; see findings.)
pub const MAX_ROWID: &str = "SELECT COALESCE(MAX(ROWID),0) FROM message";

/// (a) New messages past the watermark, joined to chat guid + sender handle.
/// A message may be in >1 chat in theory; in practice 1:1. LEFT JOIN handle (is_from_me rows
/// in 1:1 chats have handle_id = 0 or the peer depending on version).
pub const NEW_MESSAGES: &str = "\
SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.date, m.date_read, m.date_delivered,
       m.date_edited, m.date_retracted, m.is_from_me, m.service, m.associated_message_guid,
       m.associated_message_type, m.item_type, m.group_action_type, m.cache_has_attachments,
       m.thread_originator_guid, m.balloon_bundle_id, m.is_read, m.is_sent, m.is_delivered,
       m.error, h.id AS handle_id, c.guid AS chat_guid
FROM message m
JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
JOIN chat c ON c.ROWID = cmj.chat_id
LEFT JOIN handle h ON h.ROWID = m.handle_id
WHERE m.ROWID > ?1
ORDER BY m.ROWID
LIMIT ?2";

/// (b) Change fingerprint for recent rows (ROWID > ?1 = max_rowid - window, e.g. 5000).
/// Mutable state lives in these columns. Hold last values per ROWID in memory and diff;
/// rows that disappeared from the result == deleted. Sweep the full table less often (~60s).
pub const FINGERPRINT_WINDOW: &str = "\
SELECT ROWID, date_read, date_delivered, date_edited, date_retracted, is_read, is_delivered,
       is_sent, error, (text IS NOT NULL) AS has_text, length(attributedBody) AS ab_len
FROM message WHERE ROWID > ?1";

/// Whole-table aggregate fingerprint: one row, very cheap, tells you *whether* to run the sweep.
/// Catches edits/retracts/read changes anywhere (not deletes of old rows – compare COUNT too).
pub const FINGERPRINT_GLOBAL: &str = "\
SELECT COUNT(*), COALESCE(MAX(date_edited),0), COALESCE(MAX(date_retracted),0),
       COALESCE(MAX(date_read),0), COALESCE(MAX(date_delivered),0), COALESCE(SUM(is_read),0)
FROM message";

/// (c) Chat list with participants (one row per chat/handle; group in Rust by chat guid).
/// style: 43 = group, 45 = 1:1. Last-activity via chat_message_join.message_date.
pub const CHATS_WITH_PARTICIPANTS: &str = "\
SELECT c.ROWID, c.guid, c.chat_identifier, c.display_name, c.service_name, c.style,
       c.is_archived, h.id AS participant, h.service AS participant_service,
       (SELECT MAX(message_date) FROM chat_message_join WHERE chat_id = c.ROWID) AS last_date
FROM chat c
LEFT JOIN chat_handle_join chj ON chj.chat_id = c.ROWID
LEFT JOIN handle h ON h.ROWID = chj.handle_id
ORDER BY last_date DESC, c.ROWID";

/// (d) Message classification. Skip/fold in v1:
///  * associated_message_type 2000..=2005 add / 3000..=3005 remove tapback (2006/2007 =
///    sticker/emoji tapback in 26.x; 1000 = sticker; 3 = ?) → fold onto `associated_message_guid`
///    (strip prefix `p:N/` or `bp:` to get target guid). 
///  * item_type != 0: 1 = member add/remove (group_action_type 0/1), 2 = group name/icon change,
///    3 = location/ shared / left group (group_action_type 1,3,7), 4 = share location, 5 = FaceTime/
///    call, 6 = kept audio …  → render as system line or skip.
///  * balloon_bundle_id != NULL → app/rich-link/Digital Touch payload; text is usually U+FFFC.
pub const IS_TAPBACK_SQL: &str =
    "(m.associated_message_type BETWEEN 2000 AND 2007 OR m.associated_message_type BETWEEN 3000 AND 3007)";

pub fn is_tapback(associated_message_type: i64) -> bool {
    (2000..=2007).contains(&associated_message_type) || (3000..=3007).contains(&associated_message_type)
}
/// 3000-series = tapback removal.
pub fn is_tapback_removal(t: i64) -> bool {
    (3000..=3007).contains(&t)
}

/// Attachments for a message.
pub const ATTACHMENTS_FOR_MESSAGE: &str = "\
SELECT a.ROWID, a.guid, a.filename, a.mime_type, a.uti, a.transfer_name, a.total_bytes,
       a.is_sticker, a.transfer_state
FROM message_attachment_join maj JOIN attachment a ON a.ROWID = maj.attachment_id
WHERE maj.message_id = ?1 ORDER BY a.ROWID";

/// Reconciliation: find the row for something we just sent.
/// `?1` chat guid, `?2` min date (apple ns), `?3` last seen ROWID.
pub const SENT_CANDIDATES: &str = "\
SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.date, m.service, m.is_sent, m.error
FROM message m JOIN chat_message_join cmj ON cmj.message_id = m.ROWID
JOIN chat c ON c.ROWID = cmj.chat_id
WHERE c.guid = ?1 AND m.is_from_me = 1 AND m.date >= ?2 AND m.ROWID > ?3
ORDER BY m.ROWID";
