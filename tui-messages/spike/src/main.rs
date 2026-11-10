//! Phase-0 spike driver. Never prints message bodies / identifiers: counts and redactions only.
#![allow(dead_code)] // spike: modules are meant to be lifted, not all used by the driver

mod contacts;
mod decode;
mod queries;
mod send;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn db_path() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap()).join("Library/Messages/chat.db")
}

fn open_ro(busy_ms: u64) -> Result<Connection> {
    let c = Connection::open_with_flags(db_path(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .context("open chat.db")?;
    c.busy_timeout(Duration::from_millis(busy_ms))?;
    c.execute_batch("PRAGMA query_only=1;")?;
    Ok(c)
}

fn redact(s: &str) -> String {
    format!("{}***(len={})", s.chars().take(2).collect::<String>(), s.chars().count())
}

fn scan() -> Result<()> {
    let c = open_ro(2000)?;
    let t = Instant::now();
    let mut st = c.prepare(
        "SELECT ROWID, text, attributedBody, associated_message_type, item_type, cache_has_attachments,
                date_edited, date_retracted, balloon_bundle_id, length(attributedBody)
         FROM message",
    )?;
    struct R { id: i64, text: Option<String>, ab: Option<Vec<u8>>, amt: i64, item: i64, att: i64, edited: i64, retr: i64, balloon: bool }
    let rows: Vec<R> = st
        .query_map([], |r| {
            Ok(R { id: r.get(0)?, text: r.get(1)?, ab: r.get(2)?, amt: r.get(3)?, item: r.get(4)?, att: r.get(5)?,
                   edited: r.get(6)?, retr: r.get(7)?, balloon: r.get::<_, Option<String>>(8)?.is_some() })
        })?
        .collect::<Result<_, _>>()?;
    println!("loaded {} rows in {:?} (raw SELECT incl. blobs)", rows.len(), t.elapsed());

    let (mut null_total, mut ok, mut fail, mut placeholder) = (0, 0, 0, 0);
    let (mut both, mut mism, mut both_none) = (0, 0, 0);
    let mut cats: BTreeMap<&str, usize> = BTreeMap::new();
    let mut mism_kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut ok_cats: BTreeMap<&str, usize> = BTreeMap::new();
    let mut sample_fail = vec![];
    let t = Instant::now();
    let mut bytes = 0usize;
    for r in &rows {
        let Some(ab) = &r.ab else { continue };
        bytes += ab.len();
        let dec = decode::decode_attributed_body(ab);
        match (&r.text, dec) {
            (None, d) => {
                null_total += 1;
                match d {
                    Some(s) if decode::is_placeholder_only(&s) => { ok += 1; placeholder += 1; *ok_cats.entry("placeholder-only (U+FFFC/whitespace)").or_default() += 1 }
                    Some(_) => ok += 1,
                    None => {
                        fail += 1;
                        let k = if r.retr != 0 { "retracted" } else if r.edited != 0 { "edited" }
                            else if (2000..4000).contains(&r.amt) { "tapback" } else if r.item != 0 { "item_type!=0" }
                            else if r.balloon { "balloon/app payload" } else if r.att != 0 { "attachment" } else { "other" };
                        *cats.entry(k).or_default() += 1;
                        if sample_fail.len() < 5 { sample_fail.push((r.id, k, ab.len())); }
                    }
                }
            }
            (Some(t), d) => {
                both += 1;
                match d {
                    Some(s) if &s == t => {}
                    Some(s) => { mism += 1; *mism_kinds.entry(if s.trim() == t.trim() { "whitespace-only diff" } else { "content diff" }).or_default() += 1 }
                    None => { both_none += 1; mism += 1; *mism_kinds.entry("decoder returned None").or_default() += 1 }
                }
            }
        }
    }
    let dt = t.elapsed();
    println!("DECODE-only pass over {} blobs ({:.1} MB): {:?} ({:.2} µs/blob)", null_total + both, bytes as f64 / 1e6, dt, dt.as_secs_f64() * 1e6 / (null_total + both) as f64);
    println!("text IS NULL & attributedBody NOT NULL: {null_total}; decoded ok: {ok} ({:.3}%), of which placeholder-only: {placeholder}; failed: {fail}", 100.0 * ok as f64 / null_total.max(1) as f64);
    println!("failure categories: {cats:?}; ok-notes: {ok_cats:?}");
    println!("sample failures (rowid, cat, blob_len): {sample_fail:?}");
    println!("rows with text AND attributedBody: {both}; mismatches: {mism} ({:.3}%) kinds={mism_kinds:?}; decoder-None: {both_none}", 100.0 * mism as f64 / both.max(1) as f64);
    // redacted sample
    if let Some(r) = rows.iter().find(|r| r.text.is_none() && r.ab.is_some()) {
        if let Some(s) = decode::decode_attributed_body(r.ab.as_ref().unwrap()) { println!("redacted sample: {}", redact(&s)); }
    }

    // Query timings
    let t = Instant::now();
    let mut st = c.prepare(queries::NEW_MESSAGES)?;
    let mut n = 0; let mut texts = 0;
    let mut q = st.query([0i64, i64::MAX])?;
    while let Some(r) = q.next()? {
        let text: Option<String> = r.get(2)?;
        let ab: Option<Vec<u8>> = r.get(3)?;
        let body = text.or_else(|| ab.as_deref().and_then(decode::decode_attributed_body));
        texts += body.is_some() as usize; n += 1;
    }
    println!("FULL INITIAL SCAN (NEW_MESSAGES from 0, joined, with decode): {n} rows, {texts} with body, {:?}", t.elapsed());
    let max: i64 = c.query_row(queries::MAX_ROWID, [], |r| r.get(0))?;
    let t = Instant::now();
    let n: usize = c.prepare(queries::FINGERPRINT_WINDOW)?.query_map([max - 5000], |_| Ok(()))?.count();
    println!("FINGERPRINT_WINDOW (last 5000 ROWIDs): {n} rows in {:?}", t.elapsed());
    let t = Instant::now();
    let g: (i64, i64, i64, i64, i64, i64) = c.query_row(queries::FINGERPRINT_GLOBAL, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?;
    println!("FINGERPRINT_GLOBAL: count={} in {:?}", g.0, t.elapsed());
    let t = Instant::now();
    let rows: Vec<(String, Option<String>, i64)> = c.prepare(queries::CHATS_WITH_PARTICIPANTS)?.query_map([], |r| Ok((r.get(1)?, r.get(8)?, r.get(5)?)))?.collect::<Result<_, _>>()?;
    let chats: std::collections::HashSet<_> = rows.iter().map(|r| &r.0).collect();
    println!("CHATS_WITH_PARTICIPANTS: {} rows / {} chats in {:?}", rows.len(), chats.len(), t.elapsed());
    let t = Instant::now();
    let m: i64 = c.query_row(queries::MAX_ROWID, [], |r| r.get(0))?;
    println!("MAX_ROWID={m} in {:?}", t.elapsed());
    let (mn, mx): (i64, i64) = c.query_row("SELECT MIN(date), MAX(date) FROM message WHERE date>0", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    println!("date unit check: min={:?} max={:?} unix-ms (1e9 ns? ns/1e6 ms ok)", queries::apple_ns_to_unix_ms(mn), queries::apple_ns_to_unix_ms(mx));
    Ok(())
}

fn busy() -> Result<()> {
    let c = open_ro(0)?; // busy_timeout 0: worst case, surfaces SQLITE_BUSY immediately
    let (mut ok, mut err) = (0, 0);
    let mut worst = Duration::ZERO;
    let mut errs = BTreeMap::new();
    let mut dv = std::collections::BTreeSet::new();
    for _ in 0..1000 {
        let t = Instant::now();
        match c.query_row(queries::MAX_ROWID, [], |r| r.get::<_, i64>(0)) {
            Ok(_) => ok += 1,
            Err(e) => { err += 1; *errs.entry(e.to_string()).or_insert(0) += 1 }
        }
        worst = worst.max(t.elapsed());
        if let Ok(v) = c.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0)) { dv.insert(v); }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("1000 MAX(ROWID) polls, busy_timeout=0, Messages.app running: ok={ok} err={err} worst={worst:?} errs={errs:?} distinct data_version={}", dv.len());
    // concurrent heavy scan + polling on a second connection
    let h = std::thread::spawn(|| -> Result<()> {
        let c = open_ro(0)?;
        for _ in 0..3 { let n = c.prepare("SELECT ROWID,text,attributedBody FROM message")?.query_map([], |_| Ok(()))?.count(); let _ = n; }
        Ok(())
    });
    let mut e2 = 0;
    while !h.is_finished() { if c.query_row(queries::MAX_ROWID, [], |r| r.get::<_, i64>(0)).is_err() { e2 += 1 } }
    h.join().unwrap()?;
    println!("polls during concurrent full scans: errors={e2}");
    Ok(())
}

fn watch() -> Result<()> {
    use notify::RecursiveMode;
    use notify_debouncer_mini::new_debouncer;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut deb = new_debouncer(Duration::from_millis(300), tx)?;
    let base = db_path();
    let wal = base.with_file_name("chat.db-wal");
    // Watch files directly and also the parent directory (robust to WAL file re-creation).
    deb.watcher().watch(&base, RecursiveMode::NonRecursive)?;
    deb.watcher().watch(&wal, RecursiveMode::NonRecursive)?;
    deb.watcher().watch(base.parent().unwrap(), RecursiveMode::NonRecursive)?;
    println!("watcher attached to chat.db, chat.db-wal and parent dir OK; waiting up to 90s for any event…");
    let t = Instant::now();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    while t.elapsed() < Duration::from_secs(90) {
        if let Ok(Ok(evs)) = rx.recv_timeout(Duration::from_secs(1)) {
            for e in evs { *seen.entry(e.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()).or_default() += 1; }
            if t.elapsed() > Duration::from_secs(1) && !seen.is_empty() { break; }
        }
    }
    println!("events seen (file name → debounced count): {seen:?} after {:?}", t.elapsed());
    Ok(())
}

/// Prove the notify+debouncer approach fires on WAL-mode SQLite writes (temp DB, never chat.db).
fn watch_selftest() -> Result<()> {
    use notify::RecursiveMode;
    use notify_debouncer_mini::new_debouncer;
    let dir = std::env::temp_dir().join(format!("tmd-spike-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let db = dir.join("t.db");
    let w = Connection::open(&db)?;
    w.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x);")?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut deb = new_debouncer(Duration::from_millis(300), tx)?;
    deb.watcher().watch(&db, RecursiveMode::NonRecursive)?;
    deb.watcher().watch(&dir.join("t.db-wal"), RecursiveMode::NonRecursive)?;
    let t = Instant::now();
    w.execute("INSERT INTO t VALUES (1)", [])?;
    let mut names = std::collections::BTreeSet::new();
    while t.elapsed() < Duration::from_secs(3) {
        if let Ok(Ok(evs)) = rx.recv_timeout(Duration::from_millis(100)) {
            for e in evs { names.insert(e.path.file_name().unwrap().to_string_lossy().into_owned()); }
            break;
        }
    }
    println!("selftest: first debounced event after {:?}, files={names:?}", t.elapsed());
    drop(deb); drop(w);
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}

fn contacts_cmd() -> Result<()> {
    let t = Instant::now();
    let (map, n) = contacts::load_contacts()?;
    println!("addressbook dbs read: {n}; keys: {} (phones+emails) in {:?}", map.len(), t.elapsed());
    let c = open_ro(2000)?;
    let ids: Vec<String> = c.prepare("SELECT DISTINCT id FROM handle")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let (mut phones, mut emails, mut other, mut rp, mut re) = (0, 0, 0, 0, 0);
    for id in &ids {
        match (id.contains('@'), contacts::normalize_handle(id)) {
            (true, Some(k)) => { emails += 1; re += map.contains_key(&k) as usize }
            (false, Some(k)) => { phones += 1; rp += map.contains_key(&k) as usize }
            _ => other += 1,
        }
    }
    println!("distinct handle ids: {} (phones {phones}, emails {emails}, other/short-code {other}); resolved: phones {rp}, emails {re}, total {} ({:.1}%)", ids.len(), rp + re, 100.0 * (rp + re) as f64 / ids.len() as f64);
    Ok(())
}

fn self_chat_guid(c: &Connection) -> Result<Option<String>> {
    // chat with exactly one participant whose handle is one of our own addresses.
    let mut st = c.prepare(
        "SELECT c.guid FROM chat c JOIN chat_handle_join j ON j.chat_id=c.ROWID JOIN handle h ON h.ROWID=j.handle_id
         WHERE c.style=45 AND (SELECT COUNT(*) FROM chat_handle_join WHERE chat_id=c.ROWID)=1
           AND (h.id IN (SELECT destination_caller_id FROM message WHERE is_from_me=1 AND destination_caller_id IS NOT NULL)
                OR h.id IN (SELECT account_login FROM chat))
         ORDER BY (SELECT MAX(message_date) FROM chat_message_join WHERE chat_id=c.ROWID) DESC LIMIT 1")?;
    Ok(st.query_row([], |r| r.get(0)).ok())
}

fn probe() -> Result<()> {
    let c = open_ro(2000)?;
    let Some(g) = self_chat_guid(&c)? else { println!("no self-chat"); return Ok(()) };
    println!("self-chat found (guid prefix {:?}, len {})", g.split(';').next(), g.len());
    let r = send::run_script(send::PROBE_CHAT, &[&g])?;
    println!("probe: code={:?} elapsed={:?} stdout_len={} stderr={:?}", r.code, r.elapsed, r.stdout.len(), r.stderr.replace(&g, "<guid>"));
    Ok(())
}

/// Send a test message to the self chat and measure latency to chat.db appearance.
fn send_self(body: &str) -> Result<()> {
    let c = open_ro(2000)?;
    let g = self_chat_guid(&c)?.context("no self chat")?;
    let before: i64 = c.query_row(queries::MAX_ROWID, [], |r| r.get(0))?;
    let t = Instant::now();
    let r = send::send_to_chat(&g, body)?;
    println!("send: code={:?} osascript={:?} stdout={:?} stderr={:?}", r.code, r.elapsed, r.stdout, r.stderr.replace(&g, "<guid>"));
    if r.code != Some(0) { return Ok(()); }
    let mut seen_at = None;
    let mut last = String::new();
    while t.elapsed() < Duration::from_secs(30) {
        let mut st = c.prepare("SELECT m.ROWID, m.guid, m.text, m.attributedBody, m.is_from_me, m.service, m.is_sent, m.is_delivered, m.date, m.date_delivered, m.date_read, m.error FROM message m JOIN chat_message_join j ON j.message_id=m.ROWID JOIN chat c ON c.ROWID=j.chat_id WHERE c.guid=?1 AND m.ROWID>?2 ORDER BY m.ROWID")?;
        let mut q = st.query(rusqlite::params![g, before])?;
        while let Some(row) = q.next()? {
            let text: Option<String> = row.get(2)?; let ab: Option<Vec<u8>> = row.get(3)?;
            let body = text.or_else(|| ab.as_deref().and_then(decode::decode_attributed_body)).unwrap_or_default();
            let guid: String = row.get(1)?;
            let shape: String = guid.chars().map(|c| if c.is_ascii_hexdigit() { 'x' } else { c }).collect();
            let (dd, dr): (i64, i64) = (row.get(9)?, row.get(10)?);
            let desc = format!("rowid={} guid_shape={} is_from_me={} service={} is_sent={} is_delivered={} date_delivered_set={} date_read_set={} error={} body_matches={} body_len={}",
                row.get::<_, i64>(0)?, shape, row.get::<_, i64>(4)?, row.get::<_, String>(5)?, row.get::<_, i64>(6)?, row.get::<_, i64>(7)?, dd != 0, dr != 0, row.get::<_, i64>(11)?, body == body_ref(), body.chars().count());
            if seen_at.is_none() { seen_at = Some(t.elapsed()); println!("appeared in chat.db after {:?}", seen_at.unwrap()); }
            if desc != last { println!("  t={:?} {desc}", t.elapsed()); last = desc; }
        }
        if seen_at.is_some() && t.elapsed() > seen_at.unwrap() + Duration::from_secs(6) { break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
fn body_ref() -> String { std::env::var("TMD_SENT_BODY").unwrap_or_default() }

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    match a.get(1).map(String::as_str) {
        Some("scan") => scan(),
        Some("busy") => busy(),
        Some("watch") => watch(),
        Some("watch-selftest") => watch_selftest(),
        Some("contacts") => contacts_cmd(),
        Some("probe") => probe(),
        Some("send-self") => { let b = a.get(2).cloned().unwrap_or_else(|| "tmd spike test".into()); std::env::set_var("TMD_SENT_BODY", &b); send_self(&b) }
        _ => { eprintln!("usage: tmd-spike scan|busy|watch|contacts|probe|send-self [text]"); Ok(()) }
    }
}
