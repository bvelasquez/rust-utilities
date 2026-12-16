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
use crate::chatdb::reader::MessageRef;
use crate::chatdb::reader::{ChatDb, ChatFingerprint, GlobalFingerprint, MessageFingerprint};
use crate::chatdb::tapback::{apply_tapback_row, is_tapback, tapback_target};
use crate::config::default_chat_db_path;
use crate::contacts::ContactsMap;
use crate::reconcile::{claim, confirm, expire_unconfirmed_sent};
use crate::store::Store;

const WATERMARK_KEY: &str = "ingest.watermark";
const SCHEMA_PROFILE_KEY: &str = "ingest.chat_schema_profile";
/// One-shot: fold historical tapbacks onto parents already in the store.
const REACTIONS_BACKFILL_KEY: &str = "ingest.reactions_backfill_v1";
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
    /// Live `chat.db` profile (`macos26`, `legacy`, `compatible`, `unsupported`).
    pub schema_profile: Option<String>,
    /// Coarse failure class for doctor: `missing`, `schema`, `fda`, `io`.
    pub fail_kind: Option<String>,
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

#[allow(dead_code)]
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
    builders_reloaded_this_sync: bool,
    /// After startup (or a contacts map change), push resolved names into the store once.
    contacts_names_pushed: bool,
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
            builders_reloaded_this_sync: false,
            contacts_names_pushed: false,
        })
    }

    fn chat_needs_upsert(stored: Option<&tm_proto::Chat>, rebuilt: &tm_proto::Chat) -> bool {
        match stored {
            None => true,
            Some(s) => {
                s.last_message != rebuilt.last_message
                    || s.last_activity_ms != rebuilt.last_activity_ms
                    || s.unread_count != rebuilt.unread_count
                    || s.name != rebuilt.name
                    || s.archived != rebuilt.archived
                    || s.participants != rebuilt.participants
                    || s.group_name != rebuilt.group_name
            }
        }
    }

    fn ensure_chat_builders(&mut self, db: &ChatDb, needed: &[String]) -> anyhow::Result<()> {
        if self.builders_reloaded_this_sync {
            return Ok(());
        }
        if needed.iter().any(|g| !self.chat_builders.contains_key(g)) {
            self.reload_chat_builders(db)?;
            self.builders_reloaded_this_sync = true;
        }
        Ok(())
    }

    fn open_db(&self) -> anyhow::Result<ChatDb> {
        if !self.opts.chat_db_path.exists() {
            anyhow::bail!(
                "chat.db missing at {} (waiting for Messages login)",
                self.opts.chat_db_path.display()
            );
        }
        ChatDb::open(&self.opts.chat_db_path).with_context(|| {
            format!(
                "Cannot open {} (grant Full Disk Access to read Messages)",
                self.opts.chat_db_path.display()
            )
        })
    }

    pub fn sync_once(&mut self) -> anyhow::Result<SyncStats> {
        self.builders_reloaded_this_sync = false;
        let mut stats = SyncStats::default();

        // Contact-name repair does not need chat.db — keep titles correct even
        // when Full Disk Access is missing/temporarily revoked.
        if self.opts.load_contacts && !self.contacts_names_pushed {
            let _ = self.contacts.reload_if_stale(CONTACTS_TTL);
            match self.refresh_contact_names_in_store() {
                Ok(n) => {
                    stats.upserted_chats += u64::from(n);
                    self.contacts_names_pushed = true;
                }
                Err(e) => {
                    warn!(error = %e, "contact name refresh failed");
                }
            }
        }

        let db = self.open_db()?;
        let profile = db.schema_profile().as_str().to_string();
        if let Some(prev) = self.store.meta_get(SCHEMA_PROFILE_KEY)? {
            if prev != profile {
                info!(from = %prev, to = %profile, "chat.db schema profile changed; rebuilding cache");
                self.store.rebuild()?;
                self.watermark = 0;
                self.fp_by_guid.clear();
                self.last_global = None;
                self.chat_fp.clear();
                self.chat_builders.clear();
            }
        }
        self.store.meta_set(SCHEMA_PROFILE_KEY, &profile)?;

        if self.opts.load_contacts && self.contacts.reload_if_stale(CONTACTS_TTL) {
            self.contacts_names_pushed = false;
            stats.upserted_chats += self.refresh_chats_for_contacts(&db)? as u64;
            let _ = self.refresh_contact_names_in_store().map(|n| {
                stats.upserted_chats += u64::from(n);
            });
            self.contacts_names_pushed = true;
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
            // The bulk load logs no events, so a client that snapshotted the
            // empty/partial store beforehand (e.g. between a rebuild and this
            // load) would never learn about the new rows. A fresh epoch forces
            // it to resnapshot the complete store.
            self.store.bump_epoch()?;
            // Fresh scan already folded tapbacks in map_rows — skip one-shot backfill.
            let _ = self.store.meta_set(REACTIONS_BACKFILL_KEY, "1");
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

        // Existing installs ingested before reaction folding — backfill once.
        stats.updated_messages += self.backfill_reactions_if_needed(&db)?;

        // Ensure store chat titles match the best AddressBook names (duplicate
        // cards like "Macros"/"Spawnpoint" vs "Marcus/Nora Velasquez").
        if self.opts.load_contacts && !self.contacts_names_pushed && !self.chat_builders.is_empty()
        {
            stats.upserted_chats += self.refresh_chats_for_contacts(&db)? as u64;
            self.contacts_names_pushed = true;
        }

        stats += self.ingest_new(&db)?;
        stats += self.ingest_fingerprint_window(&db)?;
        stats += self.ingest_chat_fps(&db)?;

        if self.last_sweep.elapsed() >= self.opts.sweep_interval {
            stats += self.maybe_global_sweep(&db)?;
            self.last_sweep = Instant::now();
        }

        expire_unconfirmed_sent(self.store.as_ref())?;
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
        let mut by_guid: HashMap<String, Message> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        let mut tapbacks = Vec::new();
        for row in rows {
            if is_tapback(row.associated_message_type) {
                tapbacks.push(row);
                continue;
            }
            let atts = db.attachments_for_message(row.rowid)?;
            if let Some(msg) = map_message(row, &atts, &self.contacts) {
                order.push(msg.guid.clone());
                by_guid.insert(msg.guid.clone(), msg);
            }
        }
        for row in tapbacks {
            let Some(target) = tapback_target(row) else {
                continue;
            };
            if let Some(parent) = by_guid.get_mut(&target) {
                apply_tapback_row(parent, row, &self.contacts);
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|g| by_guid.remove(&g))
            .collect())
    }

    /// Apply all historical tapbacks onto store parents (once per install).
    fn backfill_reactions_if_needed(&mut self, db: &ChatDb) -> anyhow::Result<u64> {
        if self.store.meta_get(REACTIONS_BACKFILL_KEY)?.as_deref() == Some("1") {
            return Ok(0);
        }
        let started = Instant::now();
        let rows = db.tapback_rows()?;
        let mut by_target: HashMap<String, Vec<&crate::chatdb::RawMessageRow>> = HashMap::new();
        for row in &rows {
            let Some(target) = tapback_target(row) else {
                continue;
            };
            by_target.entry(target).or_default().push(row);
        }
        let mut changes: Vec<EventData> = Vec::new();
        let mut updated = 0u64;
        for (target, taps) in by_target {
            let Some(mut parent) = self.store.get_message(&target)? else {
                continue;
            };
            parent.reactions.clear();
            for row in taps {
                apply_tapback_row(&mut parent, row, &self.contacts);
            }
            changes.push(EventData::MessageUpsert { message: parent });
            updated += 1;
            if changes.len() >= BATCH {
                self.store.append(std::mem::take(&mut changes))?;
            }
        }
        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        // Force clients to resnapshot so bubbles pick up reactions.
        if updated > 0 {
            self.store.bump_epoch()?;
        }
        self.store.meta_set(REACTIONS_BACKFILL_KEY, "1")?;
        info!(
            parents = updated,
            tapbacks = rows.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "reactions backfill complete"
        );
        Ok(updated)
    }

    /// Fold a tapback onto its parent (store or chat.db) and return the updated parent.
    fn fold_tapback(
        &self,
        db: &ChatDb,
        row: &crate::chatdb::RawMessageRow,
    ) -> anyhow::Result<Option<Message>> {
        let Some(target) = tapback_target(row) else {
            return Ok(None);
        };
        let mut parent = if let Some(stored) = self.store.get_message(&target)? {
            stored
        } else if let Some(raw) = db.message_by_guid(&target)? {
            let atts = db.attachments_for_message(raw.rowid)?;
            match map_message(&raw, &atts, &self.contacts) {
                Some(m) => m,
                None => return Ok(None),
            }
        } else {
            return Ok(None);
        };
        if apply_tapback_row(&mut parent, row, &self.contacts) {
            Ok(Some(parent))
        } else {
            // Removal with no matching reaction, or no-op — still upsert so clients converge.
            Ok(Some(parent))
        }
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

        let mut next_watermark = self.watermark;
        let mut by_chat: HashMap<String, Vec<crate::chatdb::RawMessageRow>> = HashMap::new();
        for row in &rows {
            next_watermark = next_watermark.max(row.rowid);
            by_chat
                .entry(row.chat_guid.clone())
                .or_default()
                .push(row.clone());
        }

        let chat_guids: Vec<String> = by_chat.keys().cloned().collect();
        self.ensure_chat_builders(db, &chat_guids)?;

        let mut stats = SyncStats::default();
        let mut chat_changes: Vec<EventData> = Vec::new();
        for chat_guid in &chat_guids {
            let Some(builder) = self.chat_builders.get(chat_guid) else {
                continue;
            };
            let chat = self.rebuild_chat_summary(db, builder)?;
            let stored = self.store.get_chat(chat_guid)?;
            if Self::chat_needs_upsert(stored.as_ref(), &chat) {
                chat_changes.push(EventData::ChatUpsert { chat });
                stats.upserted_chats += 1;
            }
        }
        if !chat_changes.is_empty() {
            self.store.append(chat_changes)?;
        }

        let mut message_changes: Vec<EventData> = Vec::new();
        let mut confirm_queue: Vec<(String, Message)> = Vec::new();
        let mut fp_updates: Vec<(String, FpEntry)> = Vec::new();
        let mut pending_tapbacks: Vec<&crate::chatdb::RawMessageRow> = Vec::new();

        // Pass 1: emit normal messages so tapback parents exist in the store.
        for (chat_guid, chat_rows) in &by_chat {
            for row in chat_rows {
                if is_tapback(row.associated_message_type) {
                    pending_tapbacks.push(row);
                    continue;
                }
                let atts = db.attachments_for_message(row.rowid)?;
                let Some(mut msg) = map_message(row, &atts, &self.contacts) else {
                    continue;
                };
                if msg.is_from_me {
                    if let Some(cid) = claim(self.store.as_ref(), &msg, &self.claimed)? {
                        msg.client_id = Some(cid.clone());
                        self.claimed.insert(cid);
                    }
                }
                message_changes.push(EventData::MessageUpsert {
                    message: msg.clone(),
                });
                stats.new_messages += 1;
                if let Some(cid) = msg.client_id.clone() {
                    confirm_queue.push((cid, msg.clone()));
                }
                let entry = FpEntry {
                    rowid: row.rowid,
                    chat_guid: chat_guid.clone(),
                    fp: MessageFingerprint::from_row(row),
                };
                fp_updates.push((msg.guid.clone(), entry));
            }
        }
        if !message_changes.is_empty() {
            self.store.append(std::mem::take(&mut message_changes))?;
        }
        // Pass 2: fold tapbacks onto parents.
        for row in pending_tapbacks {
            if let Some(parent) = self.fold_tapback(db, row)? {
                message_changes.push(EventData::MessageUpsert { message: parent });
                stats.updated_messages += 1;
            }
        }

        if !message_changes.is_empty() {
            self.store.append(message_changes)?;
        }
        for (cid, msg) in confirm_queue {
            let _ = confirm(self.store.as_ref(), &cid, &msg)?;
        }

        self.watermark = next_watermark;
        for (guid, entry) in fp_updates {
            if let Some(old) = self.fp_by_guid.get_mut(&guid) {
                *old = entry;
            } else {
                self.fp_by_guid.insert(guid, entry);
            }
        }
        self.messages_ingested += stats.new_messages;
        Ok(stats)
    }

    fn ingest_fingerprint_window(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let min = (db.max_rowid()? - self.opts.fingerprint_window).max(0);
        let window = db.fingerprint_window(min)?;
        let mut stats = SyncStats::default();
        let mut message_changes: Vec<EventData> = Vec::new();
        let mut confirm_queue: Vec<(String, Message)> = Vec::new();
        let mut touched_chats: HashSet<String> = HashSet::new();
        let mut need_builder: Vec<String> = Vec::new();

        for (rowid, guid, fp) in &window {
            match self.fp_by_guid.get(guid) {
                Some(old) if old.fp == *fp => continue,
                Some(old) => {
                    let rows = db.messages_by_rowids(&[*rowid])?;
                    let Some(row) = rows.first() else { continue };
                    if is_tapback(row.associated_message_type) {
                        if let Some(parent) = self.fold_tapback(db, row)? {
                            touched_chats.insert(parent.chat_guid.clone());
                            need_builder.push(parent.chat_guid.clone());
                            message_changes.push(EventData::MessageUpsert { message: parent });
                            stats.updated_messages += 1;
                        }
                        self.fp_by_guid.insert(
                            guid.clone(),
                            FpEntry {
                                rowid: *rowid,
                                chat_guid: old.chat_guid.clone(),
                                fp: fp.clone(),
                            },
                        );
                        continue;
                    }
                    let atts = db.attachments_for_message(*rowid)?;
                    let Some(mut msg) = map_message(row, &atts, &self.contacts) else {
                        continue;
                    };
                    if let Some(stored) = self.store.get_message(guid)? {
                        if msg.client_id.is_none() {
                            msg.client_id = stored.client_id;
                        }
                    }
                    if msg.is_from_me && msg.client_id.is_none() {
                        if let Some(cid) = claim(self.store.as_ref(), &msg, &self.claimed)? {
                            msg.client_id = Some(cid.clone());
                            self.claimed.insert(cid);
                        }
                    }
                    message_changes.push(EventData::MessageUpsert {
                        message: msg.clone(),
                    });
                    stats.updated_messages += 1;
                    touched_chats.insert(msg.chat_guid.clone());
                    need_builder.push(msg.chat_guid.clone());
                    if msg.is_from_me {
                        if let Some(cid) = msg.client_id.clone() {
                            confirm_queue.push((cid, msg));
                        }
                    }
                    self.fp_by_guid.insert(
                        guid.clone(),
                        FpEntry {
                            rowid: *rowid,
                            chat_guid: old.chat_guid.clone(),
                            fp: fp.clone(),
                        },
                    );
                }
                None => {
                    let rows = db.messages_by_rowids(&[*rowid])?;
                    let Some(row) = rows.first() else { continue };
                    if is_tapback(row.associated_message_type) {
                        if let Some(parent) = self.fold_tapback(db, row)? {
                            touched_chats.insert(parent.chat_guid.clone());
                            need_builder.push(parent.chat_guid.clone());
                            message_changes.push(EventData::MessageUpsert { message: parent });
                            stats.updated_messages += 1;
                        }
                        self.fp_by_guid.insert(
                            guid.clone(),
                            FpEntry {
                                rowid: *rowid,
                                chat_guid: row.chat_guid.clone(),
                                fp: fp.clone(),
                            },
                        );
                        continue;
                    }
                    let atts = db.attachments_for_message(*rowid)?;
                    let Some(mut msg) = map_message(row, &atts, &self.contacts) else {
                        continue;
                    };
                    if let Some(stored) = self.store.get_message(guid)? {
                        if msg.client_id.is_none() {
                            msg.client_id = stored.client_id;
                        }
                    }
                    message_changes.push(EventData::MessageUpsert {
                        message: msg.clone(),
                    });
                    stats.updated_messages += 1;
                    touched_chats.insert(msg.chat_guid.clone());
                    need_builder.push(msg.chat_guid.clone());
                    self.fp_by_guid.insert(
                        guid.clone(),
                        FpEntry {
                            rowid: *rowid,
                            chat_guid: msg.chat_guid.clone(),
                            fp: fp.clone(),
                        },
                    );
                }
            }
        }

        self.ensure_chat_builders(db, &need_builder)?;
        let mut chat_changes: Vec<EventData> = Vec::new();
        for chat_guid in touched_chats {
            let Some(builder) = self.chat_builders.get(&chat_guid) else {
                continue;
            };
            let chat = self.rebuild_chat_summary(db, builder)?;
            let stored = self.store.get_chat(&chat_guid)?;
            if Self::chat_needs_upsert(stored.as_ref(), &chat) {
                chat_changes.push(EventData::ChatUpsert { chat });
                stats.upserted_chats += 1;
            }
        }
        let mut batch = chat_changes;
        batch.append(&mut message_changes);
        if !batch.is_empty() {
            self.store.append(batch)?;
        }
        for (cid, msg) in confirm_queue {
            let _ = confirm(self.store.as_ref(), &cid, &msg)?;
        }
        Ok(stats)
    }

    fn ingest_chat_fps(&mut self, db: &ChatDb) -> anyhow::Result<SyncStats> {
        let fps = db.chat_fingerprints()?;
        let mut stats = SyncStats::default();
        let mut changes = Vec::new();
        let mut need_builder: Vec<String> = Vec::new();
        for (guid, fp) in fps {
            if self.chat_fp.get(&guid) == Some(&fp) {
                continue;
            }
            need_builder.push(guid.clone());
            if let Some(builder) = self.chat_builders.get_mut(&guid) {
                if fp.display_name != builder.display_name {
                    builder.display_name = fp.display_name.clone();
                }
                builder.archived = fp.archived;
            }
            self.chat_fp.insert(guid, fp);
        }
        self.ensure_chat_builders(db, &need_builder)?;
        for guid in need_builder {
            if let Some(builder) = self.chat_builders.get(&guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                let stored = self.store.get_chat(&guid)?;
                if Self::chat_needs_upsert(stored.as_ref(), &chat) {
                    changes.push(EventData::ChatUpsert { chat });
                    stats.upserted_chats += 1;
                }
            }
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
                    if is_tapback(row.associated_message_type) {
                        if let Some(parent) = self.fold_tapback(db, row)? {
                            touched_chats.insert(parent.chat_guid.clone());
                            changes.push(EventData::MessageUpsert { message: parent });
                            stats.updated_messages += 1;
                        }
                    } else {
                        let atts = db.attachments_for_message(rowid)?;
                        if let Some(msg) = map_message(row, &atts, &self.contacts) {
                            changes.push(EventData::MessageUpsert { message: msg });
                            stats.updated_messages += 1;
                            touched_chats.insert(chat_guid.clone());
                        }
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
                            if is_tapback(row.associated_message_type) {
                                if let Some(parent) = self.fold_tapback(db, row)? {
                                    touched_chats.insert(parent.chat_guid.clone());
                                    changes.push(EventData::MessageUpsert { message: parent });
                                    stats.updated_messages += 1;
                                }
                            } else {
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
        }

        self.ensure_chat_builders(db, &touched_chats.iter().cloned().collect::<Vec<_>>())?;
        for chat_guid in touched_chats {
            if let Some(builder) = self.chat_builders.get(&chat_guid) {
                let chat = self.rebuild_chat_summary(db, builder)?;
                let stored = self.store.get_chat(&chat_guid)?;
                if Self::chat_needs_upsert(stored.as_ref(), &chat) {
                    changes.push(EventData::ChatUpsert { chat });
                    stats.upserted_chats += 1;
                }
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
        self.rebuild_chat_summary_with_refs(db, builder, &refs)
    }

    fn rebuild_chat_summary_with_refs(
        &self,
        db: &ChatDb,
        builder: &ChatBuilder,
        refs: &[MessageRef],
    ) -> anyhow::Result<tm_proto::Chat> {
        let rowids: Vec<i64> = refs.iter().map(|r| r.rowid).collect();
        let rows = db.messages_by_rowids(&rowids)?;
        let msgs = self.map_rows(db, &rows)?;
        let unread = unread_for_chat(&rows.iter().collect::<Vec<_>>());
        Ok(compute_chat_from_messages(builder, &msgs, unread))
    }

    /// Update chat titles/participant names from AddressBook using the store only
    /// (no `chat.db`). Used on startup and when FDA is unavailable.
    fn refresh_contact_names_in_store(&mut self) -> anyhow::Result<u32> {
        use tm_proto::ChatKind;

        let (chats, _) = self.store.list_chats(None, 10_000)?;
        let mut changes = Vec::new();
        let mut n = 0u32;
        for mut chat in chats {
            let mut changed = false;
            for p in &mut chat.participants {
                let resolved = self.contacts.name_for(&p.handle);
                if p.name != resolved {
                    p.name = resolved;
                    changed = true;
                }
            }
            let new_name = match chat.kind {
                ChatKind::Direct => chat
                    .participants
                    .first()
                    .map(|p| p.label().to_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| chat.name.clone()),
                ChatKind::Group => {
                    if let Some(ref gn) = chat.group_name {
                        if !gn.trim().is_empty() {
                            gn.clone()
                        } else {
                            let labels: Vec<&str> =
                                chat.participants.iter().map(|p| p.label()).collect();
                            if labels.is_empty() {
                                chat.name.clone()
                            } else if labels.len() <= 3 {
                                labels.join(", ")
                            } else {
                                format!(
                                    "{}, +{}",
                                    labels[..3].join(", "),
                                    labels.len().saturating_sub(3)
                                )
                            }
                        }
                    } else {
                        chat.name.clone()
                    }
                }
            };
            if chat.name != new_name {
                chat.name = new_name;
                changed = true;
            }
            if changed {
                changes.push(EventData::ChatUpsert { chat });
                n += 1;
            }
        }
        if !changes.is_empty() {
            self.store.append(changes)?;
        }
        Ok(n)
    }

    fn refresh_chats_for_contacts(&mut self, db: &ChatDb) -> anyhow::Result<u32> {
        let mut n = 0u32;
        let guids: Vec<String> = self.chat_builders.keys().cloned().collect();
        let mut changes = Vec::new();
        let all_refs = db.message_refs()?;
        let mut refs_by_chat: HashMap<String, Vec<MessageRef>> = HashMap::new();
        for r in all_refs {
            refs_by_chat.entry(r.chat_guid.clone()).or_default().push(r);
        }
        for guid in guids {
            if let Some(builder) = self.chat_builders.get_mut(&guid) {
                for p in &mut builder.participants {
                    p.name = self.contacts.name_for(&p.handle);
                }
            }
            if let Some(builder) = self.chat_builders.get(&guid) {
                let refs = refs_by_chat.get(&guid).map(Vec::as_slice).unwrap_or(&[]);
                let chat = self.rebuild_chat_summary_with_refs(db, builder, refs)?;
                let stored = self.store.get_chat(&guid)?;
                if Self::chat_needs_upsert(stored.as_ref(), &chat) {
                    changes.push(EventData::ChatUpsert { chat });
                    n += 1;
                }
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
    let join = thread::spawn(move || ingest_supervisor(store, opts, health_th, shutdown_th));
    IngestHandle {
        health,
        shutdown,
        join: Mutex::new(Some(join)),
    }
}

fn ingest_supervisor(
    store: Arc<dyn Store>,
    opts: IngestOptions,
    health: SharedHealth,
    shutdown: Arc<AtomicBool>,
) {
    let mut backoff = Duration::from_secs(1);
    while !shutdown.load(Ordering::SeqCst) {
        match ingest_session(
            Arc::clone(&store),
            opts.clone(),
            Arc::clone(&health),
            Arc::clone(&shutdown),
        ) {
            Ok(()) => break,
            Err(e) => {
                let msg = format!("{e:#}");
                warn!(error = %msg, "ingest session ended; restarting");
                set_health(
                    &health,
                    false,
                    Some(msg.clone()),
                    classify_fail(&msg),
                    None,
                    0,
                    0,
                );
                let deadline = Instant::now() + backoff;
                while Instant::now() < deadline && !shutdown.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(50));
                }
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}

fn ingest_session(
    store: Arc<dyn Store>,
    opts: IngestOptions,
    health: SharedHealth,
    shutdown: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let parent = opts
        .chat_db_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    while !parent.exists() && !shutdown.load(Ordering::SeqCst) {
        set_health(
            &health,
            false,
            Some(format!(
                "Messages directory missing at {} (waiting for login)",
                parent.display()
            )),
            Some("missing".into()),
            None,
            0,
            0,
        );
        thread::sleep(OPEN_RETRY);
    }
    if shutdown.load(Ordering::SeqCst) {
        return Ok(());
    }

    let wake = Arc::new(AtomicBool::new(true));
    let wake_poll = Arc::clone(&wake);

    let mut debouncer = match new_debouncer(Duration::from_millis(300), move |_| {
        wake_poll.store(true, Ordering::SeqCst);
    }) {
        Ok(d) => Some(d),
        Err(e) => {
            warn!(error = %e, "debouncer init failed; poll backstop only");
            None
        }
    };
    if let Some(d) = debouncer.as_mut() {
        if let Err(e) = d
            .watcher()
            .watch(&parent, notify::RecursiveMode::NonRecursive)
        {
            warn!(error = %e, "file watch setup failed; poll backstop only");
        }
    }

    let mut ingestor = Ingestor::new(Arc::clone(&store), opts.clone())?;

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
                let profile = ingestor.store.meta_get(SCHEMA_PROFILE_KEY).ok().flatten();
                set_health(
                    &health,
                    true,
                    None,
                    None,
                    profile,
                    ingestor.watermark,
                    ingestor.messages_ingested,
                );
                debug!(?stats, "ingest tick");
            }
            Err(e) => {
                let msg = format!("{e:#}");
                warn!(error = %msg, "ingest tick failed");
                set_health(
                    &health,
                    false,
                    Some(msg.clone()),
                    classify_fail(&msg),
                    None,
                    ingestor.watermark,
                    ingestor.messages_ingested,
                );
                thread::sleep(OPEN_RETRY);
            }
        }
    }
    Ok(())
}

fn classify_fail(msg: &str) -> Option<String> {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("unsupported chat.db schema") {
        Some("schema".into())
    } else if lower.contains("missing") || lower.contains("waiting for") {
        Some("missing".into())
    } else if lower.contains("full disk")
        || lower.contains("permission")
        || lower.contains("unable to open")
        || lower.contains("authorization")
    {
        Some("fda".into())
    } else {
        Some("io".into())
    }
}

fn set_health(
    h: &SharedHealth,
    ok: bool,
    err: Option<String>,
    fail_kind: Option<String>,
    schema_profile: Option<String>,
    watermark: i64,
    n: u64,
) {
    if let Ok(mut g) = h.lock() {
        g.ok = ok;
        g.last_error = err;
        g.last_sync_ms = Some(crate::events::now_ms());
        g.watermark = watermark;
        g.messages_ingested = n;
        g.fail_kind = fail_kind;
        if schema_profile.is_some() {
            g.schema_profile = schema_profile;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::SqliteStore;
    use crate::testutil::chatdb_fixture::{seed_basic, FixtureDb, MsgSpec};
    use tm_proto::{EventData, OutboxItem, OutboxState};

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
        assert_eq!(stats.new_messages, 24); // 25 rows minus tapback (folded onto parent)
        assert_eq!(stats.upserted_chats, 3);
        let parent = store
            .get_message(&_seed.tapback_target_guid)
            .unwrap()
            .expect("tapback target");
        assert!(
            parent.reactions.iter().any(|r| r.kind == "like"),
            "expected like tapback on parent, got {:?}",
            parent.reactions
        );
        assert!(store.get_message(&_seed.tapback_guid).unwrap().is_none());
    }

    #[test]
    fn reactions_backfill_repairs_existing_store() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let parent = store
            .get_message(&seed.tapback_target_guid)
            .unwrap()
            .unwrap();
        assert!(parent.reactions.iter().any(|r| r.kind == "like"));

        // Simulate a pre-feature cache: reactions missing, backfill flag cleared.
        let mut wiped = parent.clone();
        wiped.reactions.clear();
        store
            .append(vec![EventData::MessageUpsert { message: wiped }])
            .unwrap();
        store.meta_set(REACTIONS_BACKFILL_KEY, "0").unwrap();

        ing.sync_once().unwrap();
        let restored = store
            .get_message(&seed.tapback_target_guid)
            .unwrap()
            .unwrap();
        assert!(
            restored.reactions.iter().any(|r| r.kind == "like"),
            "backfill should restore like reaction"
        );
        assert_eq!(
            store.meta_get(REACTIONS_BACKFILL_KEY).unwrap().as_deref(),
            Some("1")
        );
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
            attachment_path: None,
            created_ms: seed.base_ms,
            updated_ms: seed.base_ms + 500,
            send_at_ms: None,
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
    fn classify_fail_splits_schema_missing_and_fda() {
        assert_eq!(
            classify_fail("unsupported chat.db schema (missing table handle)").as_deref(),
            Some("schema")
        );
        assert_eq!(
            classify_fail("chat.db missing at /tmp/chat.db (waiting for Messages login)")
                .as_deref(),
            Some("missing")
        );
        assert_eq!(
            classify_fail("Cannot open chat.db (grant Full Disk Access to read Messages)")
                .as_deref(),
            Some("fda")
        );
    }

    #[test]
    fn legacy_ingest_maps_text_without_emoji_column() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create_legacy(&chat_path).unwrap();
        seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let chats = store.list_chats(None, 20).unwrap().0;
        assert!(!chats.is_empty());
        let (msgs, _) = store.list_messages(&chats[0].guid, None, 20).unwrap();
        assert!(msgs.iter().any(|m| !m.text.is_empty()));
    }

    #[test]
    fn unsupported_schema_sets_ingest_health() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let _fx = FixtureDb::create_unsupported(&chat_path).unwrap();
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let handle = spawn(store, opts(&chat_path));
        thread::sleep(Duration::from_millis(250));
        let h = handle.health.lock().unwrap();
        assert!(!h.ok);
        assert_eq!(h.fail_kind.as_deref(), Some("schema"));
        handle.shutdown();
    }

    struct FailFirstMeta {
        inner: SqliteStore,
        fails_left: std::sync::atomic::AtomicUsize,
    }

    impl Store for FailFirstMeta {
        fn epoch(&self) -> String {
            self.inner.epoch()
        }
        fn head_seq(&self) -> crate::store::StoreResult<i64> {
            self.inner.head_seq()
        }
        fn oldest_seq(&self) -> crate::store::StoreResult<i64> {
            self.inner.oldest_seq()
        }
        fn subscribe(&self) -> tokio::sync::watch::Receiver<i64> {
            self.inner.subscribe()
        }
        fn events_after(
            &self,
            cursor: i64,
            limit: usize,
        ) -> crate::store::StoreResult<Vec<tm_proto::Event>> {
            self.inner.events_after(cursor, limit)
        }
        fn list_chats(
            &self,
            before: Option<(i64, String)>,
            limit: usize,
        ) -> crate::store::StoreResult<(Vec<tm_proto::Chat>, Option<(i64, String)>)> {
            self.inner.list_chats(before, limit)
        }
        fn get_chat(&self, guid: &str) -> crate::store::StoreResult<Option<tm_proto::Chat>> {
            self.inner.get_chat(guid)
        }
        fn get_message(&self, guid: &str) -> crate::store::StoreResult<Option<tm_proto::Message>> {
            self.inner.get_message(guid)
        }
        fn list_messages(
            &self,
            chat_guid: &str,
            before: Option<&str>,
            limit: usize,
        ) -> crate::store::StoreResult<(Vec<tm_proto::Message>, Option<String>)> {
            self.inner.list_messages(chat_guid, before, limit)
        }
        fn find_direct_chat(&self, handle: &str) -> crate::store::StoreResult<Option<String>> {
            self.inner.find_direct_chat(handle)
        }
        fn list_marks(&self) -> crate::store::StoreResult<Vec<tm_proto::ContactMark>> {
            self.inner.list_marks()
        }
        fn append(&self, changes: Vec<tm_proto::EventData>) -> crate::store::StoreResult<i64> {
            self.inner.append(changes)
        }
        fn rebuild(&self) -> crate::store::StoreResult<()> {
            self.inner.rebuild()
        }
        fn bump_epoch(&self) -> crate::store::StoreResult<()> {
            self.inner.bump_epoch()
        }
        fn outbox_get(
            &self,
            client_id: &str,
        ) -> crate::store::StoreResult<Option<tm_proto::OutboxItem>> {
            self.inner.outbox_get(client_id)
        }
        fn outbox_create(
            &self,
            item: tm_proto::OutboxItem,
        ) -> crate::store::StoreResult<crate::store::OutboxCreate> {
            self.inner.outbox_create(item)
        }
        fn outbox_set_state(
            &self,
            client_id: &str,
            state: tm_proto::OutboxState,
            message_guid: Option<&str>,
            error: Option<&str>,
        ) -> crate::store::StoreResult<Option<tm_proto::OutboxItem>> {
            self.inner
                .outbox_set_state(client_id, state, message_guid, error)
        }
        fn outbox_pending(&self) -> crate::store::StoreResult<Vec<tm_proto::OutboxItem>> {
            self.inner.outbox_pending()
        }
        fn outbox_agent_pending(&self) -> crate::store::StoreResult<Vec<tm_proto::OutboxItem>> {
            self.inner.outbox_agent_pending()
        }
        fn meta_get(&self, key: &str) -> crate::store::StoreResult<Option<String>> {
            if self
                .fails_left
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                anyhow::bail!("injected meta_get failure");
            }
            self.inner.meta_get(key)
        }
        fn meta_set(&self, key: &str, value: &str) -> crate::store::StoreResult<()> {
            self.inner.meta_set(key, value)
        }
    }

    #[test]
    fn supervisor_restarts_after_session_error() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        seed_basic(&fixture);
        let store = Arc::new(FailFirstMeta {
            inner: SqliteStore::open_in_memory().unwrap(),
            fails_left: std::sync::atomic::AtomicUsize::new(1),
        });
        let handle = spawn(store.clone(), opts(&chat_path));
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let h = handle.health.lock().unwrap().clone();
            if h.ok {
                break;
            }
            if Instant::now() >= deadline {
                panic!("supervisor did not recover: {:?}", h.last_error);
            }
            drop(h);
            thread::sleep(Duration::from_millis(50));
        }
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

    #[test]
    fn new_chat_after_daemon_start_emits_chat_before_message() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        ing.chat_builders.remove(&seed.dm_chat_guid);

        let handle = fixture.add_handle("+15550009999", "iMessage");
        let new_guid = "any;-;+15550009999";
        let chat_rowid = fixture.add_chat(
            new_guid,
            crate::testutil::chatdb_fixture::CHAT_STYLE_DIRECT,
            "+15550009999",
            None,
            "iMessage",
            &[handle],
        );
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(chat_rowid)
                .text("brand new chat")
                .date_ms(seed.base_ms + 50_000_000),
        );
        ing.sync_once().unwrap();
        let events = store.events_after(0, 500).unwrap();
        let seq_chat = events.iter().position(
            |e| matches!(&e.data, EventData::ChatUpsert { chat } if chat.guid == new_guid),
        );
        let seq_msg = events.iter().position(|e| {
            matches!(&e.data, EventData::MessageUpsert { message } if message.text == "brand new chat")
        });
        assert!(seq_chat.is_some());
        assert!(seq_msg.is_some());
        assert!(seq_chat.unwrap() < seq_msg.unwrap());
    }

    #[test]
    fn tapback_only_batch_keeps_last_message() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let before = store.get_chat(&seed.dm_chat_guid).unwrap().unwrap();
        assert!(before.last_message.is_some());

        let target = seed.message_guids[1].clone();
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(seed.dm_chat_rowid)
                .associated_message_type(2000)
                .associated_message_guid(Some(&format!("p:0/{target}")))
                .text("")
                .date_ms(seed.base_ms + 40_000_000),
        );
        ing.sync_once().unwrap();
        let after = store.get_chat(&seed.dm_chat_guid).unwrap().unwrap();
        assert_eq!(after.last_message, before.last_message);
        assert_eq!(after.last_activity_ms, before.last_activity_ms);
        let parent = store.get_message(&target).unwrap().unwrap();
        assert!(
            parent.reactions.iter().any(|r| r.kind == "love"),
            "expected love reaction after incremental tapback"
        );
    }

    #[test]
    fn fingerprint_update_preserves_client_id() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        let from_me = store
            .list_messages(&seed.dm_chat_guid, None, 50)
            .unwrap()
            .0
            .into_iter()
            .find(|m| m.is_from_me && !m.text.is_empty())
            .expect("outgoing");
        let cid = "persist-client-42";
        let mut patched = from_me.clone();
        patched.client_id = Some(cid.into());
        store
            .append(vec![EventData::MessageUpsert { message: patched }])
            .unwrap();
        let idx = seed
            .message_guids
            .iter()
            .position(|g| g == &from_me.guid)
            .expect("rowid");
        let rowid = seed.message_rowids[idx];
        fixture.mark_delivered(rowid, seed.base_ms + 5_000);
        ing.sync_once().unwrap();
        let updated = store.get_message(&from_me.guid).unwrap().unwrap();
        assert_eq!(updated.client_id.as_deref(), Some(cid));
    }

    #[test]
    fn late_row_inside_watermark_emits_upsert() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(
            store.clone(),
            IngestOptions {
                fingerprint_window: 1_000_000,
                ..opts(&chat_path)
            },
        )
        .unwrap();
        ing.sync_once().unwrap();
        let head = store.head_seq().unwrap();
        let late_guid = "late-fp-guid";
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(seed.dm_chat_rowid)
                .guid(late_guid)
                .text("late fingerprint")
                .date_ms(seed.base_ms + 2_000),
        );
        ing.fp_by_guid.remove(late_guid);
        ing.sync_once().unwrap();
        assert!(
            store.get_message(late_guid).unwrap().is_some(),
            "late row should be ingested"
        );
        assert!(store.head_seq().unwrap() > head);
    }

    #[test]
    fn outbox_claim_with_new_chat_in_store() {
        let dir = tempfile::tempdir().unwrap();
        let chat_path = dir.path().join("chat.db");
        let fixture = FixtureDb::create(&chat_path).unwrap();
        let seed = seed_basic(&fixture);
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let mut ing = Ingestor::new(store.clone(), opts(&chat_path)).unwrap();
        ing.sync_once().unwrap();
        ing.chat_builders.clear();

        let handle = fixture.add_handle("+15550008888", "iMessage");
        let chat_guid = "any;-;+15550008888";
        let chat_rowid = fixture.add_chat(
            chat_guid,
            crate::testutil::chatdb_fixture::CHAT_STYLE_DIRECT,
            "+15550008888",
            None,
            "iMessage",
            &[handle],
        );
        let item = OutboxItem {
            client_id: "client-new-chat".into(),
            chat_guid: Some(chat_guid.into()),
            to: None,
            text: "first in new".into(),
            state: OutboxState::Sent,
            message_guid: None,
            error: None,
            attachment_path: None,
            created_ms: seed.base_ms + 60_000,
            updated_ms: seed.base_ms + 60_500,
            send_at_ms: None,
        };
        store.outbox_create(item).unwrap();
        fixture.add_message(
            &MsgSpec::default()
                .chat_rowid(chat_rowid)
                .text("first in new")
                .is_from_me(true)
                .date_ms(seed.base_ms + 61_000)
                .body_in_attributed_only(true),
        );
        ing.sync_once().unwrap();
        let ob = store.outbox_get("client-new-chat").unwrap().unwrap();
        assert_eq!(ob.state, OutboxState::Confirmed);
    }
}
