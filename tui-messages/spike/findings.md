# tmd Phase 0 spike – findings (macOS 26.2, arm64, Rust 1.99)

All data below is counts/lengths only; no message content or identifiers were recorded.
Driver: `cargo run --release -- scan|busy|watch|watch-selftest|contacts|probe|send-self`.

## 1. attributedBody decoder (`src/decode.rs`)
- Layout: `04 0B "streamtyped" 81 E8 03 84 01 40 84 84 84 <len>"NSMutableAttributedString" … "NSString" 01 | 94 84 01 2B <len> <utf8> 86 84 …`.
  Algorithm: find `NSString`, find next `0x2B` within 16 bytes, read typedstream length (`<0x80` 1 byte; `0x81`+u16 LE; `0x82`+u32 LE), slice UTF-8. Bounds-checked; returns `None` on truncation.
- Results on live DB (69,865 rows): `text IS NULL AND attributedBody NOT NULL` = 69,202 → **decoded 69,202 (100.000%), 0 failures**.
  - 2,964 of those decode to only U+FFFC (attachment/balloon placeholder) → treat as "attachment-only", not text.
  - Rows with both text and attributedBody: 32; **0 mismatches**.
- Speed: decode of all 69,234 blobs (29.6 MB) = **10 ms (0.15 µs/blob)**. Raw SELECT of all rows incl. blobs = 73 ms.
- 7 unit tests pass (3 length encodings via hand-made fixtures, emoji, truncation/garbage, contacts normalization).
- Caveat: edited messages (118 rows have `date_edited>0`): attributedBody holds the latest text; earlier versions are in `message_summary_info` (not decoded; v1 can ignore).
  Only the first NSString run is returned (the plain text); attribute runs/mentions/links are ignored.

## 2. Schema facts (macOS 26.2)
- `message` columns of interest all exist: guid, text, attributedBody, date, date_read, date_delivered, date_edited, date_retracted, is_from_me, handle_id, service, associated_message_guid, associated_message_type, item_type, group_action_type, cache_has_attachments, thread_originator_guid, balloon_bundle_id, message_summary_info, is_read, is_sent, is_delivered, error, was_data_detected, destination_caller_id, reply_to_guid, part_count, associated_message_emoji (new), is_spam, date_recovered, …
- **Dates: ns since 2001-01-01 UTC** (min→2015, max→today). `unix_ms = ns/1_000_000 + 978_307_200_000`; 0 = unset. (`queries::apple_ns_to_unix_ms`)
- `chat`: guid, chat_identifier, display_name, service_name, style (43 group: 108, 45 1:1: 970), is_archived, account_login, last_addressed_handle.
- **SURPRISE: every chat guid now starts with `any;`** (`any;-;<handle>` 1:1, `any;+;chat…` group) regardless of service (iMessage/SMS/RCS). The old `iMessage;-;…`/`SMS;-;…` forms are gone in this DB. `chat.service_name` still tells the service. Use `chat.guid` verbatim for AppleScript `chat id`.
- `handle`: id (phone E.164 or email), service. 1,185 distinct handle ids; ~250 are short codes/non-numeric.
- joins: `chat_message_join(chat_id,message_id,message_date)`, `chat_handle_join(chat_id,handle_id)`, `message_attachment_join(message_id,attachment_id)`, `attachment(guid, filename, mime_type, uti, transfer_name, total_bytes, is_sticker, transfer_state)`.
- Messages counts: service iMessage 66,219 / SMS 3,509 / RCS 133 / SatelliteSMS 2 / iMessageLite 1.
- **1,061 messages are in no chat** (not in chat_message_join) → JOIN drops them (68,806 rows via join vs 69,865). Ignore. 2 messages belong to >1 chat.
- associated_message_type: 0 normal 65,889; 2000-2005 add tapback (love/like/dislike/laugh/emph/question), 3000-3005 remove; 2006/2007 (emoji/sticker tapbacks, new in 26), 1000 sticker, 2/3 misc. Target guid in `associated_message_guid` with prefix `p:N/` or `bp:` to strip.
- item_type!=0 ≈ 600 rows (1 member change, 2 name/icon, 3 left/location, 4, 5 call, 6); balloon_bundle_id non-null 4,668 (apps/rich links); replies via thread_originator_guid (442).
- Journal mode is WAL (`chat.db-wal` ~0.5 MB, `-shm`). Last checkpoint is old (shm from 3 Nov) so the WAL is where live data is → reader MUST open via SQLite (never copy chat.db alone).

## 3. Queries (see `src/queries.rs` for exact SQL)
Timings on full DB: 
| query | time |
|---|---|
| NEW_MESSAGES from watermark 0 (68,806 rows, joined, + decode) | **78 ms** (goal: seconds) |
| FINGERPRINT_WINDOW last 5000 ROWIDs (4,349 rows) | 1.9 ms |
| FINGERPRINT_GLOBAL (COUNT/MAX of edited/read/delivered, SUM is_read) | 26 ms (full scan) |
| CHATS_WITH_PARTICIPANTS (1,584 rows/1,078 chats) | 4.5 ms |
| `SELECT MAX(ROWID)` | 21 µs |
- Update detection: no `updated_at` column exists. Strategy: (1) poll `MAX(ROWID)` (+ `PRAGMA data_version`) for new rows; (2) every wake, diff `FINGERPRINT_WINDOW` (ROWID > max-5000) against an in-memory map of (date_read, date_delivered, date_edited, date_retracted, is_read, is_delivered, is_sent, error); (3) every ~60 s run FINGERPRINT_GLOBAL and, if anything differs from last, do a full sweep of the fingerprint (still only ~80 ms). Rows missing from sweep = deleted.
- ROWIDs are not dense (max 92,285 vs 69,865 rows) – never use count as a watermark.

## 4. File watch & locking
- `notify` 6 + `notify-debouncer-mini` (300 ms): attaches without error to `chat.db`, `chat.db-wal` and the parent dir. Real chat.db was idle during a 90 s window → no events observed (not proof either way). Self-test on a temp WAL SQLite DB: **first debounced event 311 ms after INSERT, for both `t.db` and `t.db-wal`** → mechanism works. Recommendation: watch the **parent dir** (WAL can be recreated/checkpointed) and ALSO keep a 2-3 s timer poll of `MAX(ROWID)` as backstop.
- Read-only open (`SQLITE_OPEN_READ_ONLY`, `PRAGMA query_only=1`) with Messages.app running: 1,000 polls at busy_timeout=0 → **0 SQLITE_BUSY**, worst 7.4 ms; 0 errors while another connection ran 3 full-table scans. Advise `busy_timeout=2000` ms anyway (WAL checkpoint/recovery can briefly lock). Connection can be kept open long-term; keep it read-only; don't hold a read transaction open (blocks checkpoints).

## 5. AddressBook (`src/contacts.rs`)
- 8 DBs: top-level `AddressBook-v22.abcddb` (3 records) + `Sources/<uuid>/AddressBook-v22.abcddb` (7; the ones with data have 78-112 records). Tables: `ZABCDRECORD` (ZFIRSTNAME, ZLASTNAME, ZORGANIZATION, ZNICKNAME), `ZABCDPHONENUMBER` (ZFULLNUMBER, ZOWNER→Z_PK), `ZABCDEMAILADDRESS` (ZADDRESS, ZOWNER). Reading works from this terminal read-only (FDA); all 8 read in ~60 ms.
- Map: 446 keys. Handles resolved: **91 of 1,185 distinct handle ids (7.7%)**: 76/823 phones, 15/112 emails; 250 handle ids are short codes/other. Low rate is due to a small address book (~380 contacts), not normalization (US 10-digit→+1, 11-digit 1…, `+` kept, emails lowercased). Fall back to formatted handle.
- Needs FDA or Contacts access for a daemon; `~/Library/Application Support/AddressBook` is TCC protected. Reload map on change (watch dir) or every few minutes.

## 6. AppleScript send (`src/send.rs`)
**NOT EXERCISED – BLOCKED by Automation permission.** No message was sent.
- A self-chat exists (1:1 chat whose only participant is one of the user's own addresses; 35 messages; guid `any;-;<own handle>`).
- From this agent shell (responsible process = Cursor), every AppleEvent to Messages (`count of services`, `chat id …`) hangs until `-1712 AppleEvent timed out` (default 120 s). The same happens with Finder, so this is an **unanswered Automation consent prompt (TCC kTCCServiceAppleEvents)**, not a Messages bug. TCC.db has no grant for Cursor→`com.apple.MobileSMS` (BlueBubbles, Terminal-family and the Cursor sandbox helper have). The user must open Messages-control prompt on screen (or System Settings → Privacy → Automation) and allow; then re-run `cargo run --release -- probe` and `-- send-self "tmd spike test"`.
- Lesson: **always wrap osascript in a hard timeout** (`with timeout of N seconds` plus `kill` after ~15 s); a pending TCC prompt otherwise blocks 120 s.
- Verified without Messages: all three scripts compile (`osacompile`); argv passing preserves quotes, backslashes, newlines and emoji exactly (`on run {a}`; `osascript -e <script> arg…`). `open -g -j -a Messages` returns 0 immediately (Messages was already running, so launch-from-cold not tested; the user's Messages was not quit).
- Intended forms (compile-checked, not run):
  - existing chat: `on run {chatGuid, bodyText} / tell application "Messages" / send bodyText to chat id chatGuid / end tell / end run` (use `chat.guid`, now `any;-;…` / `any;+;…`).
  - new 1:1: `set svc to 1st service whose service type = iMessage; send bodyText to participant handleId of svc`.
- Unverified (needs permission): latency, window foreground, resulting row fields, error surfacing for not-running/not-found (expect exit 1, stderr `…execution error: …(-1728)` not found, `(-1743)` Not authorized, `(-600)` not running).
  Automation denial surfaces as exit 1 + `-1743`; pending prompt as `-1712` after timeout.

## 7. Risks / surprises
1. Automation permission is per responsible process; the daemon (`tmd`) needs its own grant (run once interactively from Terminal/launchd agent identity and click Allow). Pending prompt = 120 s hang → timeouts mandatory.
2. Chat guids are `any;…` on macOS 26; do not assume service prefix, do not derive guid from handle+service – always read `chat.guid`.
3. 2,964 messages (4%) are placeholder-only; 4,668 balloon payloads: render as "[attachment]"/"[app message]".
4. Messages without chat rows (1,061) and non-dense ROWIDs.
5. SMS/RCS chats are also `any;`; AppleScript `send` to an SMS chat id relies on Messages' own routing (not tested).

## 8. Server design recommendations
- Ingest: initial scan (≈80 ms) → watermark = MAX(ROWID); loop on notify (dir watch, 300 ms debounce) + 2 s poll fallback; each tick: `NEW_MESSAGES` (ROWID>wm) + window fingerprint diff; 60 s global fingerprint sweep. Fold tapbacks onto target, skip item_type≠0 except render group events as system lines.
- Send reconciliation (AppleScript returns no guid): record `t0 = now` (apple ns) and `last_rowid` before osascript; on success poll `SENT_CANDIDATES` (chat guid, is_from_me=1, ROWID>last_rowid, date ≥ t0−2 s) every 100–250 ms up to ~10 s; compare normalized text (text or decoded attributedBody; trim; NFC; treat `\r\n`→`\n`). Take the oldest unclaimed matching row; keep a per-chat FIFO of pending client_ids so identical texts sent twice match in order. Edge cases: duplicate identical texts (FIFO + claim set); attachment-free but long texts (Messages may split? verify); attributedBody-only rows (always decode); SMS fallback creates a second row/service flip (`was_downgraded`, `service` changes iMessage→SMS) → match on ROWID/guid not service, re-fingerprint `error`/`is_sent`; failed sends have `error≠0`; time-window clock skew small (same host). If no match in timeout → mark "unconfirmed", let normal ingest adopt the row later and dedupe by guid.
- Always spawn osascript with argv, `kill_on_drop`, timeout ~15 s; serialize sends per chat; pre-warm Messages with `open -g -j -a Messages` if `pgrep -x Messages` fails.
