//! Blocking ingest loop: `chat.db` → [`Store`](crate::store::Store).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Context;
use notify_debouncer_mini::new_debouncer;
use tm_proto::{EventData, Message};
use tracing::{debug, info, warn};

use crate::chatdb::map::{compute_chat_from_messages, map_message, unread_for_chat, ChatBuilder};
use crate::chatdb::reader::{ChatDb, ChatFingerprint, GlobalFingerprint, MessageFingerprint};
use crate::config::default_chat_db_path;
use crate::contacts::ContactsMap;
use crate::reconcile::{claim, confirm};
use crate::store::Store;

const WATERMARK_KEY: &str = "ingest.watermark";
const BATCH: usize = 2000;
const CONTACTS_TTL: Duration = Duration::from_secs(300);
const OPEN_RETRY: Duration = Duration::from_secs(5);

/// Options for the background ingest thread.
#[derive(Debug, Clone)]
pub struct IngestOptions {
    pub chat_db_path: PathBuf,
    pub poll_interval: Duration,
    pub sweep_interval: Duration,
    pub fingerprint_window: i64,
    pub load_contacts: bool,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            chat_db_path: default_chat_db_path(),
            poll_interval: Duration::from_secs(2),
            sweep_interval: Duration::from_secs(60),
            fingerprint_window: 5000,
            load_contacts: true,
        }
    }
}

/// Last sync health snapshot (updated by ingest).
#[derive(Debug, Clone, Default)]
pub struct IngestHealth {
    pub ok: bool,
    pub last_error: Option<String>,
    pub last_sync_ms: Option<i64>,
    pub messages_ingested: u64,
    pub watermark: i64,
}

pub type SharedHealth = Arc<Mutex<IngestHealth>>;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SyncStats {
    pub new_messages: u64,
    pub updated_messages: u64,
    pub deleted_messages: u64,
    pub upserted_chats: u64,
}

impl std::ops::AddAssign for SyncStats {
    fn add_assign(&mut self, rhs: Self) {
        self.new_messages += rhs.new_messages;
        self.updated_messages += rhs.updated_messages;
        self.deleted_messages += rhs.deleted_messages;
        self.upserted_chats += rhs.upserted_chats;
    }
}

struct FpEntry {
    rowid: i64,
    chat_guid: String,
    fp: MessageFingerprint,
}

pub struct Ingestor {
    store: Arc<dyn Store>,
    opts: IngestOptions,
    contacts: ContactsMap,
    watermark: i64,
    fp_by_guid: HashMap<String, FpEntry>,
    last_global: Option<GlobalFingerprint>,
    chat_fp: HashMap<String, ChatFingerprint>,
    chat_builders: HashMap<String, ChatBuilder>,
    claimed: HashSet<String>,
    last_sweep: Instant,
    messages_ingested: u64,
    chat_rowid_to_guid: HashMap<i64, String>,
}

impl Ingestor {
    pub fn new(store: Arc<dyn Store>, opts: IngestOptions) -> anyhow::Result<Self> {
        let contacts = if opts.load_contacts {
            ContactsMap::load()
        } else {
            ContactsMap::empty()
        };
        let watermark = store
            .meta_get(WATERMARK_KEY)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        Ok(Self {
            store,
            opts,
            contacts,
            watermark,
            fp_by_guid: HashMap::new(),
            last_global: None,
            chat_fp: HashMap::new(),
            chat_builders: HashMap::new(),
            claimed: HashSet::new(),
            last_sweep: Instant::now(),
            messages_ingested: 0,
            chat_rowid_to_guid: HashMap::new(),
        })
    }

    fn open_db(&self) -> anyhow::Result<ChatDb> {
        ChatDb::open(&self.opts.chat_db_path).with_context(|| {
            format!(
                "Cannot open {} (grant Full Disk Access to read Messages)",
                self.opts.chat_db_path.display()
            )
        })
    }

    pub fn sync_once(&mut self) -> anyhow::Result<SyncStats> {
        let mut stats = SyncStats::default();
        let db = self.open_db()?;

        if self.opts.load_contacts && self.contacts.reload_if_stale(CONTACTS_TTL) {
            stats.upserted_chats += self.refresh_chats_for_contacts(&db)? as u64;
        }

        let max_rowid = db.max_rowid()?;
        if self.watermark > max_rowid {
            info!("chat.db rowids regressed; rebuilding cache");
            self.store.rebuild()?;
            self.watermark = 0;
            self.fp_by_guid.clear();
            self.last_global = None;
            self.chat_fp.clear();
        }

        if self.watermark == 0 && self.store.head_seq()? == 0 {
            stats = self.initial_scan(&db)?;
            self.watermark = max_rowid;
            self.persist_watermark()?;
            self.build_fp_map(&db)?;
            self.load_chat_fps(&db)?;
            return Ok(stats);
        }

        if self.fp_by_guid.is_empty() {
            self.build_fp_map(&db)?;
        }
        if self.chat_fp.is_empty() {
            self.load_chat_fps(&db)?;
        }
        if self.chat_builders.is_empty() {
            self.reload_chat_builders(&db)?;
        }

        stats += self.ingest_new(&db)?;
        stats += self.ingest_fingerprint_window(&db)?;
        stats += self.ingest_chat_fps(&db)?;

        if self.last_sweep.elapsed() >= self.opts.sweep_interval {
            stats += self.maybe_global_sweep(&db)?;
            self.last_sweep = Instant::now();
        }

        self.persist_watermark()?;
        Ok(stats)
    }

    fn persist_watermark(&self) -> anyhow::Result<()> {
        self.store
            .meta_set(WATERMARK_KEY, &self.watermark.to_string())
    }

    fn reload_chat_builders(&mut self, db: &ChatDb) -> anyhow::Result<()> {
        let rows = db.chats_with_participants()?;
        self.chat_rowid_to_guid.clear();
        for r in &rows {
            self.chat_rowid_to_guid.insert(r.chat_rowid, r.guid.clone());
        }
        let builders = ChatBuilder::from_rows(&rows, &self.contacts);
        self.chat_builders = builders.into_iter().map(|b| (b.guid.clone(), b)).collect();
        Ok(())
    }

    fn load_chat_fps(&mut self, db: &ChatDb) -> anyhow::Result<()> {
        self.chat_fp = db
            .chat_fingerprints()?
            .into_iter()
            .collect::<HashMap<_, _>>();
        Ok(())
    }

    fn build_fp_map(&mut self, db: &ChatDb) -> anyhow::Result<()> {
        let refs = db.message_refs()?;
        let guid_to_chat: HashMap<String, String> = refs
            .iter()
            .map(|r| (r.guid.clone(), r.chat_guid.clone()))
            .collect();
        self.fp_by_guid = db
            .fingerprint_all()?
            .into_iter()
            .filter_map(|(rowid, guid, fp)| {
                guid_to_chat.get(&guid).cloned().map(|chat_guid| {
                    (
                        guid,
                        FpEntry {
                            rowid,
                            chat_guid,
                            fp,
                        },
                    )
                })
            })
            .collect();
        self.last_global = Some(db.fingerprint_global()?);
        Ok(())
    }

    fn initial_scan(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let started = Instant::now();
        self.reload_chat_builders(db)?;
        let summaries = db.chat_summaries()?;
        let unread_by_chat: HashMap<i64, u32> = summaries
            .iter()
            .map(|s| (s.chat_rowid, s.unread_count))
            .collect();

        let rows = db.all_messages()?;
        let mapped = self.map_rows(db, &rows)?;
        let by_chat = group_messages_mapped(mapped);

        let mut batch: Vec<EventData> = Vec::new();
        let mut chats = 0u64;
        let mut messages = 0u64;

        for (guid, builder) in &self.chat_builders {
            let msgs = by_chat.get(guid).map(Vec::as_slice).unwrap_or(&[]);
            let chat_rowid = self
                .chat_rowid_to_guid
                .iter()
                .find_map(|(id, g)| (g == guid).then_some(*id));
            let unread = chat_rowid
                .and_then(|id| unread_by_chat.get(&id).copied())
                .unwrap_or_else(|| {
                    unread_for_chat(
                        &rows
                            .iter()
                            .filter(|r| r.chat_guid == *guid)
                            .collect::<Vec<_>>(),
                    )
                });
            let chat = compute_chat_from_messages(builder, msgs, unread);
            batch.push(EventData::ChatUpsert { chat });
            chats += 1;
            if batch.len() >= BATCH {
                self.store.bulk_load(std::mem::take(&mut batch))?;
            }
        }

        for msg in by_chat.values().flatten() {
            batch.push(EventData::MessageUpsert {
                message: msg.clone(),
            });
            messages += 1;
            if batch.len() >= BATCH {
                self.store.bulk_load(std::mem::take(&mut batch))?;
            }
        }
        if !batch.is_empty() {
            self.store.bulk_load(batch)?;
        }

        self.messages_ingested += messages;
        debug!(
            chats,
            messages,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "initial scan complete"
        );
        Ok(SyncStats {
            new_messages: messages,
            updated_messages: 0,
            deleted_messages: 0,
            upserted_chats: chats,
        })
    }

    fn map_rows(
        &self,
        db: &ChatDb,
        rows: &[crate::chatdb::RawMessageRow],
    ) -> anyhow::Result<Vec<Message>> {
        let mut out = Vec::new();
        for row in rows {
            let atts = db.attachments_for_message(row.rowid)?;
            if let Some(msg) = map_message(row, &atts, &self.contacts) {
                out.push(msg);
            }
        }
        Ok(out)
    }

    fn ingest_new(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let max = db.max_rowid()?;
        if max <= self.watermark {
            return Ok(SyncStats::default());
        }
        let rows = db.new_messages(self.watermark, i64::MAX)?;
        if rows.is_empty() {
            return Ok(SyncStats::default());
        }

        let mut by_chat: HashMap<String, Vec<crate::chatdb::RawMessageRow>> = HashMap::new();
        for row in rows {
            self.watermark = self.watermark.max(row.rowid);
            by_chat.entry(row.chat_guid.clone()).or_default().push(row);
        }

        let mut changes: Vec<EventData> = Vec::new();
        let mut stats = SyncStats::default();

        for (chat_guid, chat_rows) in &by_chat {
            let mapped = self.map_rows(db, chat_rows)?;
            if let Some(builder) = self.chat_builders.get(chat_guid) {
                let existing: Vec<Message> = chat_rows
                    .iter()
                    .filter_map(|r| mapped.iter().find(|m| m.guid == r.guid).cloned())
                    .collect();
                let unread = unread_for_chat(&chat_rows.iter().collect::<Vec<_>>());
                let chat = compute_chat_from_messages(builder, &existing, unread);
                changes.push(EventData::ChatUpsert { chat: chat.clone() });
                stats.upserted_chats += 1;
            }
            for row in chat_rows {
                let atts = db.attachments_for_message(row.rowid)?;
                let Some(mut msg) = map_message(row, &atts, &self.contacts) else {
                    continue;
                };
                if msg.is_from_me {
                    if let Some(cid) = claim(self.store.as_ref(), &msg, &self.claimed)? {
                        msg.client_id = Some(cid.clone());
                        self.claimed.insert(cid.clone());
                    }
                }
                changes.push(EventData::MessageUpsert {
                    message: msg.clone(),
                });
                stats.new_messages += 1;
                if let Some(cid) = msg.client_id.as_deref() {
                    let _ = confirm(self.store.as_ref(), cid, &msg)?;
                }
                if let Some(fp) = self.fp_by_guid.get_mut(&msg.guid) {
                    fp.fp = MessageFingerprint::from_row(row);
                    fp.rowid = row.rowid;
                } else {
                    self.fp_by_guid.insert(
                        msg.guid.clone(),
                        FpEntry {
                            rowid: row.rowid,
                            chat_guid: msg.chat_guid.clone(),
                            fp: MessageFingerprint::from_row(row),
                        },
                    );
                }
            }
        }

        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        self.messages_ingested += stats.new_messages;
        Ok(stats)
    }

    fn ingest_fingerprint_window(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let min = (db.max_rowid()? - self.opts.fingerprint_window).max(0);
        let window = db.fingerprint_window(min)?;
        let mut stats = SyncStats::default();
        let mut changes: Vec<EventData> = Vec::new();
        let mut touched_chats: HashSet<String> = HashSet::new();

        for (rowid, guid, fp) in window {
            match self.fp_by_guid.get(&guid) {
                Some(old) if old.fp == fp => continue,
                Some(old) => {
                    let rows = db.messages_by_rowids(&[rowid])?;
                    let Some(row) = rows.first() else { continue };
                    let atts = db.attachments_for_message(rowid)?;
                    let Some(mut msg) = map_message(row, &atts, &self.contacts) else {
                        continue;
                    };
                    if msg.is_from_me {
                        if msg.client_id.is_none() {
                            if let Some(cid) = claim(self.store.as_ref(), &msg, &self.claimed)? {
                                msg.client_id = Some(cid.clone());
                                self.claimed.insert(cid);
                            }
                        }
                        if let Some(cid) = msg.client_id.as_deref() {
                            let _ = confirm(self.store.as_ref(), cid, &msg)?;
                        }
                    }
                    changes.push(EventData::MessageUpsert {
                        message: msg.clone(),
                    });
                    stats.updated_messages += 1;
                    touched_chats.insert(msg.chat_guid.clone());
                    self.fp_by_guid.insert(
                        guid,
                        FpEntry {
                            rowid,
                            chat_guid: old.chat_guid.clone(),
                            fp,
                        },
                    );
                }
                None => {
                    self.fp_by_guid.insert(
                        guid,
                        FpEntry {
                            rowid,
                            chat_guid: String::new(),
                            fp,
                        },
                    );
                }
            }
        }

        for chat_guid in touched_chats {
            if let Some(builder) = self.chat_builders.get(&chat_guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                changes.push(EventData::ChatUpsert { chat });
                stats.upserted_chats += 1;
            }
        }

        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        Ok(stats)
    }

    fn ingest_chat_fps(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let fps = db.chat_fingerprints()?;
        let mut stats = SyncStats::default();
        let mut changes = Vec::new();
        for (guid, fp) in fps {
            if self.chat_fp.get(&guid) == Some(&fp) {
                continue;
            }
            if let Some(builder) = self.chat_builders.get_mut(&guid) {
                if fp.display_name != builder.display_name {
                    builder.display_name = fp.display_name.clone();
                }
                builder.archived = fp.archived;
            }
            if let Some(builder) = self.chat_builders.get(&guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                changes.push(EventData::ChatUpsert { chat });
                stats.upserted_chats += 1;
            }
            self.chat_fp.insert(guid, fp);
        }
        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        Ok(stats)
    }

    fn maybe_global_sweep(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let g = db.fingerprint_global()?;
        if self.last_global.as_ref() == Some(&g) {
            return Ok(SyncStats::default());
        }
        let all = db.fingerprint_all()?;
        let refs = db.message_refs()?;
        let live: HashMap<String, (i64, String)> = refs
            .into_iter()
            .map(|r| (r.guid, (r.rowid, r.chat_guid)))
            .collect();

        let mut stats = SyncStats::default();
        let mut changes = Vec::new();
        let mut touched_chats = HashSet::new();

        for (guid, entry) in &self.fp_by_guid {
            if !live.contains_key(guid) {
                changes.push(EventData::MessageDelete {
                    guid: guid.clone(),
                    chat_guid: entry.chat_guid.clone(),
                });
                stats.deleted_messages += 1;
                touched_chats.insert(entry.chat_guid.clone());
            }
        }

        for (rowid, guid, fp) in all {
            let Some((_, chat_guid)) = live.get(&guid) else {
                continue;
            };
            match self.fp_by_guid.get(&guid) {
                Some(old) if old.fp == fp => continue,
                _ => {
                    let rows = db.messages_by_rowids(&[rowid])?;
                    let Some(row) = rows.first() else { continue };
                    let atts = db.attachments_for_message(rowid)?;
                    if let Some(msg) = map_message(row, &atts, &self.contacts) {
                        changes.push(EventData::MessageUpsert { message: msg });
                        stats.updated_messages += 1;
                        touched_chats.insert(chat_guid.clone());
                    }
                    self.fp_by_guid.insert(
                        guid,
                        FpEntry {
                            rowid,
                            chat_guid: chat_guid.clone(),
                            fp,
                        },
                    );
                }
            }
        }

        for guid in live.keys() {
            if !self.fp_by_guid.contains_key(guid) {
                if let Some((rowid, chat_guid)) = live.get(guid) {
                    if let Ok(rows) = db.messages_by_rowids(&[*rowid]) {
                        if let Some(row) = rows.first() {
                            let atts = db.attachments_for_message(*rowid)?;
                            if let Some(msg) = map_message(row, &atts, &self.contacts) {
                                changes.push(EventData::MessageUpsert { message: msg });
                                stats.new_messages += 1;
                                touched_chats.insert(chat_guid.clone());
                            }
                        }
                    }
                }
            }
        }

        for chat_guid in touched_chats {
            if let Some(builder) = self.chat_builders.get(&chat_guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                changes.push(EventData::ChatUpsert { chat });
                stats.upserted_chats += 1;
            }
        }

        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        self.last_global = Some(g);
        Ok(stats)
    }

    fn rebuild_chat_summary(
        &self,
        db: &ChatDb,
        builder: &ChatBuilder,
    ) -> anyhow::Result<tm_proto::Chat> {
        let refs: Vec<_> = db
            .message_refs()?
            .into_iter()
            .filter(|r| r.chat_guid == builder.guid)
            .collect();
        let rowids: Vec<i64> = refs.iter().map(|r| r.rowid).collect();
        let rows = db.messages_by_rowids(&rowids)?;
        let msgs = self.map_rows(db, &rows)?;
        let unread = unread_for_chat(&rows.iter().collect::<Vec<_>>());
        Ok(compute_chat_from_messages(builder, &msgs, unread))
    }

    fn refresh_chats_for_contacts(&mut self, db: &ChatDb) -> anyhow::Result<u32> {
        let mut n = 0u32;
        let guids: Vec<String> = self.chat_builders.keys().cloned().collect();
        let mut changes = Vec::new();
        for guid in guids {
            if let Some(builder) = self.chat_builders.get_mut(&guid) {
                for p in &mut builder.participants {
                    p.name = self.contacts.name_for(&p.handle);
                }
            }
            if let Some(builder) = self.chat_builders.get(&guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                changes.push(EventData::ChatUpsert { chat });
                n += 1;
            }
        }
        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        Ok(n)
    }
}

fn group_messages_mapped(msgs: Vec<Message>) -> HashMap<String, Vec<Message>> {
    let mut out: HashMap<String, Vec<Message>> = HashMap::new();
    for m in msgs {
        out.entry(m.chat_guid.clone()).or_default().push(m);
    }
    out
}

pub struct IngestHandle {
    pub health: SharedHealth,
    shutdown: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl IngestHandle {
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    pub async fn join(self) {
        let handle = self.join.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = handle {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = h.join();
            })
            .await;
        }
    }
}

pub fn spawn(store: Arc<dyn Store>, opts: IngestOptions) -> IngestHandle {
    let health = Arc::new(Mutex::new(IngestHealth::default()));
    let shutdown = Arc::new(AtomicBool::new(false));
    let health_th = Arc::clone(&health);
    let shutdown_th = Arc::clone(&shutdown);
    let join = thread::spawn(move || ingest_thread(store, opts, health_th, shutdown_th));
    IngestHandle {
        health,
        shutdown,
        join: Mutex::new(Some(join)),
    }
}

fn ingest_thread(
    store: Arc<dyn Store>,
    opts: IngestOptions,
    health: SharedHealth,
    shutdown: Arc<AtomicBool>,
) {
    let parent = opts
        .chat_db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let wake = Arc::new(AtomicBool::new(true));
    let wake_poll = Arc::clone(&wake);

    let mut debouncer = match new_debouncer(Duration::from_millis(300), move |_| {
        wake_poll.store(true, Ordering::SeqCst);
    }) {
        Ok(d) => d,
        Err(e) => {
            warn!(error = %e, "debouncer init failed");
            return;
        }
    };
    if let Err(e) = debouncer
        .watcher()
        .watch(&parent, notify::RecursiveMode::NonRecursive)
    {
        warn!(error = %e, "file watch setup failed; poll backstop only");
    }

    let mut ingestor = match Ingestor::new(Arc::clone(&store), opts.clone()) {
        Ok(i) => i,
        Err(e) => {
            set_health(&health, false, Some(e.to_string()), 0, 0);
            return;
        }
    };

    let mut next_poll = Instant::now();
    while !shutdown.load(Ordering::SeqCst) {
        let _debouncer_keepalive = &debouncer;
        let should = wake.swap(false, Ordering::SeqCst) || Instant::now() >= next_poll;
        if !should {
            thread::sleep(Duration::from_millis(50));
            continue;
        }
        next_poll = Instant::now() + opts.poll_interval;

        match ingestor.sync_once() {
            Ok(stats) => {
                set_health(
                    &health,
                    true,
                    None,
                    ingestor.watermark,
                    ingestor.messages_ingested,
                );
                debug!(?stats, "ingest tick");
            }
            Err(e) => {
                let msg = e.to_string();
                warn!(error = %msg, "ingest tick failed");
                set_health(
                    &health,
                    false,
                    Some(msg),
                    ingestor.watermark,
                    ingestor.messages_ingested,
                );
                thread::sleep(OPEN_RETRY);
            }
        }
    }
}

fn set_health(h: &SharedHealth, ok: bool, err: Option<String>, watermark: i64, n: u64) {
    if let Ok(mut g) = h.lock() {
        g.ok = ok;
        g.last_error = err;
        g.last_sync_ms = Some(crate::events::now_ms());
        g.watermark = watermark;
        g.messages_ingested = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::SqliteStore;
    use crate::testutil::chatdb_fixture::{seed_basic, FixtureDb, MsgSpec};
    use tm_proto::{OutboxItem, OutboxState};

    fn opts(path: &Path) -> IngestOptions {
        IngestOptions {
            chat_db_path: path.to_path_buf(),
            poll_interval: Duration::from_millis(100),
            sweep_interval: Duration::from_secs(3600),
            fingerprint_window: 5000,
            load_contacts: false,
        }
    }

    #[test]
    fn initial_scan_matches_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let _seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        let stats = ing.sync_once().unwrap();
        assert_eq!(store.head_seq().unwrap(), 0);
        assert_eq!(stats.new_messages, 24); // 25 rows minus tapback (skipped)
        assert_eq!(stats.upserted_chats, 3);
    }

    #[test]
    fn incremental_emits_events_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(seed.dm_chat_rowid)
                .text("after initial")
                .is_from_me(false)
                .date_ms(seed.base_ms + 9_000_000),
        );
        ing.sync_once().unwrap();
        let events = store.events_after(0, 100).unwrap();
        assert!(events.len() >= 2);
        let types: Vec<_> = events.iter().map(|e| format!("{:?}", e.data)).collect();
        assert!(types.iter().any(|t| t.contains("ChatUpsert")));
        assert!(types.iter().any(|t| t.contains("MessageUpsert")));
        assert_eq!(events.last().unwrap().seq, store.head_seq().unwrap());
    }

    #[test]
    fn watermark_persists_no_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let head = store.head_seq().unwrap();
        let mut ing2 = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing2.sync_once().unwrap();
        assert_eq!(store.head_seq().unwrap(), head);
    }

    #[test]
    fn rebuild_on_rowid_regression() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let e0 = store.epoch();
        store.meta_set(WATERMARK_KEY, "999999").unwrap();
        let small = dir.path().join("small.db");
        let f2 = FixtureDb::create(&small).unwrap();
        seed_basic(&f2);
        let mut ing2 = Ingestor::new(store.clone(), opts(&small)).unwrap();
        ing2.sync_once().unwrap();
        assert_ne!(store.epoch(), e0);
    }

    #[test]
    fn outbox_claim_on_outgoing_row() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();

        let item = OutboxItem {
            client_id: "client-test-1".into(),
            chat_guid: Some(seed.dm_chat_guid.clone()),
            to: None,
            text: "FIFO duplicate".into(),
            state: OutboxState::Sending,
            message_guid: None,
            error: None,
            created_ms: seed.base_ms,
            updated_ms: seed.base_ms + 500,
        };
        store.outbox_create(item).unwrap();

        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(seed.dm_chat_rowid)
                .text("FIFO duplicate")
                .is_from_me(true)
                .date_ms(seed.base_ms + 600)
                .body_in_attributed_only(true),
        );
        ing.sync_once().unwrap();
        let msg = store
            .list_messages(&seed.dm_chat_guid, None, 50)
            .unwrap()
            .0
            .into_iter()
            .find(|m| m.text == "FIFO duplicate")
            .expect("outgoing row");
        assert_eq!(msg.client_id.as_deref(), Some("client-test-1"));
        let ob = store.outbox_get("client-test-1").unwrap().unwrap();
        assert_eq!(ob.state, OutboxState::Confirmed);
    }

    #[test]
    fn delete_after_sweep() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(
            store.clone(),
            IngestOptions {
                sweep_interval: Duration::from_millis(0),
                ..opts(&chat_path)
            },
        )
        .unwrap();
        ing.sync_once().unwrap();
        fixture.delete_message(seed.message_rowids[0]);
        ing.sync_once().unwrap();
        let guid = &seed.message_guids[0];
        assert!(store.get_message(guid).unwrap().is_none());
    }

    #[test]
    fn missing_db_health_smoke() {
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let handle = spawn(
            store,
            IngestOptions {
                chat_db_path: PathBuf::from("/nonexistent/chat.db"),
                poll_interval: Duration::from_millis(50),
                sweep_interval: Duration::from_secs(60),
                fingerprint_window: 5000,
                load_contacts: false,
            },
        );
        thread::sleep(Duration::from_millis(200));
        let h = handle.health.lock().unwrap();
        assert!(!h.ok);
        assert!(h.last_error.is_some());
        handle.shutdown();
    }

    #[test]
    fn initial_scan_perf_loose() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let handle = fixture.add_handle("+15550000001", "iMessage");
        let chat = fixture.add_chat(
            "any;-;+15550000001",
            crate::testutil::chatdb_fixture::CHAT_STYLE_DIRECT,
            "+15550000001",
            None,
            "iMessage",
            &[handle],
        );
        let base = seed_base_ms();
        for i in 0..5000 {
            fixture.add_message(
                &MsgSpec::default()
                    .chat_rowid(chat)
                    .handle_rowid(Some(handle))
                    .text(format!("m{i}"))
                    .date_ms(base + i),
            );
        }
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store, opts(&chat_path)).unwrap();
        let started = Instant::now();
        ing.sync_once().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    fn seed_base_ms() -> i64 {
        crate::testutil::chatdb_fixture::unix_ms_to_apple_ns(1_794_063_600_000);
        1_794_063_600_000
    }
}
