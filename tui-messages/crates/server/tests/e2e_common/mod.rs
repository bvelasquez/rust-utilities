//! Shared harness for `e2e_sync`: real axum router, `SqliteStore`, synthetic
//! `FixtureDb`, and the real `tm_client` sync engine.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use axum::Router;
use http_body_util::BodyExt;
use tm_client::{Cache, Client, Outbox, SendTarget, SyncEngine, SyncHandle, SyncOpts};
use tm_proto::{ApiError, Chat, ErrorCode, Message, OutboxState, PairRequest};
use tm_server::api::{router, ApiState};
use tm_server::auth::AuthStore;
use tm_server::cache::SqliteStore;
use tm_server::ingest::{IngestOptions, Ingestor, SyncStats};
use tm_server::sender::{spawn_worker, MockSender, Sender};
use tm_server::store::Store;
use tm_server::testutil::chatdb_fixture::{FixtureDb, MsgSpec, CHAT_STYLE_DIRECT};
use tm_server::testutil::mem_store::MemStore;
use tokio::task::JoinHandle;

pub const POLL: Duration = Duration::from_millis(25);

/// Long-poll short enough that shutdown is observed quickly, long enough that
/// a parked client receives a push without spinning.
pub fn test_opts() -> SyncOpts {
    SyncOpts {
        wait_secs: 1,
        backoff_schedule_secs: vec![1, 1, 1, 1],
        jitter_ms: 0,
    }
}

pub fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub struct ServerGuard(JoinHandle<()>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
struct FailFirstMessages {
    remaining: Arc<AtomicUsize>,
}

async fn fail_first_messages(
    State(fail): State<FailFirstMessages>,
    req: Request<Body>,
    next: Next,
) -> Response {
    if req.method() == axum::http::Method::POST && req.uri().path() == "/v1/messages" {
        let failed = fail
            .remaining
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if failed.is_ok() {
            let body = ApiError::new(ErrorCode::Unavailable, "try again");
            return (StatusCode::SERVICE_UNAVAILABLE, Json(body)).into_response();
        }
    }
    next.run(req).await
}

/// Strip `Accept-Encoding` so the body stays JSON, then set `"ready": true`.
async fn advertise_ready_info(mut req: Request<Body>, next: Next) -> Response {
    let is_info = req.method() == axum::http::Method::GET && req.uri().path() == "/v1/info";
    req.headers_mut()
        .remove(axum::http::header::ACCEPT_ENCODING);
    let response = next.run(req).await;
    if !is_info {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => return Response::from_parts(parts, Body::empty()),
    };
    let mut value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => return Response::from_parts(parts, Body::from(bytes)),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("ready".to_string(), serde_json::Value::Bool(true));
    }
    let encoded = serde_json::to_vec(&value).unwrap_or_else(|_| bytes.to_vec());
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    parts.headers.remove(axum::http::header::CONTENT_ENCODING);
    Response::from_parts(parts, Body::from(encoded))
}

pub async fn bind(app: Router) -> (String, ServerGuard) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        if let Err(err) = axum::serve(listener, app.into_make_service()).await {
            eprintln!("e2e server stopped: {err}");
        }
    });
    (format!("http://{addr}"), ServerGuard(handle))
}

pub struct SeedChat {
    pub rowid: i64,
    pub guid: String,
    pub handle_rowid: i64,
}

pub struct Harness {
    pub dir: tempfile::TempDir,
    pub store: Arc<SqliteStore>,
    pub auth: AuthStore,
    pub mock: Arc<MockSender>,
    pub db: FixtureDb,
    pub ingestor: Ingestor,
    pub base: String,
    pub chats: Vec<SeedChat>,
    _server: ServerGuard,
    next_ms: AtomicI64,
    next_id: AtomicU64,
}

pub async fn harness() -> Harness {
    harness_with_failures(0).await
}

/// `fail_posts` makes the first N `POST /v1/messages` calls return 503
/// before the handler runs. Later posts proceed.
pub async fn harness_with_failures(fail_posts: usize) -> Harness {
    build_harness(fail_posts, true).await
}

/// Same server with the info body left exactly as `router()` emits it.
/// `SyncEngine` currently treats a missing `"ready": true` as not ready.
pub async fn harness_raw_info() -> Harness {
    build_harness(0, false).await
}

async fn build_harness(fail_posts: usize, advertise_ready: bool) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let chat_path = dir.path().join("chat.db");
    let db = FixtureDb::create(&chat_path).expect("fixture");
    let chats = seed_chats(&db);
    let store = Arc::new(SqliteStore::open(&dir.path().join("tmd")).expect("store"));
    let auth = AuthStore::open_in_memory().expect("auth");
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(
        store.clone() as Arc<dyn Store>,
        mock.clone() as Arc<dyn Sender>,
    );
    let state = ApiState {
        store: store.clone(),
        auth: auth.clone(),
        send,
        health: None,
        automation: None,
        version: "0.1.0-e2e",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    };
    let mut app = router(state);
    if advertise_ready {
        // The production `Info` document has no `ready` field. The current
        // client will not sync until the JSON says `"ready": true`. This
        // layer only rewrites the test response so the other scenarios can
        // exercise ingest, delta, and send. See the ignored test.
        app = app.layer(axum::middleware::from_fn(advertise_ready_info));
    }
    if fail_posts > 0 {
        let fail = FailFirstMessages {
            remaining: Arc::new(AtomicUsize::new(fail_posts)),
        };
        app = app.layer(axum::middleware::from_fn_with_state(
            fail,
            fail_first_messages,
        ));
    }
    let (base, server) = bind(app).await;
    let opts = IngestOptions {
        chat_db_path: chat_path,
        poll_interval: Duration::from_secs(3600),
        sweep_interval: Duration::from_secs(3600),
        fingerprint_window: 100,
        load_contacts: false,
    };
    let mut ingestor = Ingestor::new(store.clone() as Arc<dyn Store>, opts).expect("ingestor");
    ingestor.sync_once().expect("initial ingest");
    Harness {
        dir,
        store,
        auth,
        mock,
        db,
        ingestor,
        base,
        chats,
        _server: server,
        next_ms: AtomicI64::new(1_700_100_000_000),
        next_id: AtomicU64::new(1),
    }
}

fn seed_chats(db: &FixtureDb) -> Vec<SeedChat> {
    const PEOPLE: [(&str, &str); 3] = [
        ("+15551110001", "Alex"),
        ("+15551110002", "Blair"),
        ("+15551110003", "Casey"),
    ];
    let mut chats = Vec::with_capacity(PEOPLE.len());
    for (index, (handle, name)) in PEOPLE.iter().enumerate() {
        let handle_rowid = db.add_handle(handle, "iMessage");
        let guid = format!("any;-;{handle}");
        let rowid = db.add_chat(
            &guid,
            CHAT_STYLE_DIRECT,
            handle,
            Some(name),
            "iMessage",
            &[handle_rowid],
        );
        db.add_message(
            &MsgSpec::default()
                .chat_rowid(rowid)
                .handle_rowid(Some(handle_rowid))
                .guid(format!("SEED-{index}"))
                .text(format!("seed {index}"))
                .date_ms(1_700_000_000_000 + i64::try_from(index).unwrap_or(0) * 60_000)
                .is_delivered(true)
                .is_read(true),
        );
        chats.push(SeedChat {
            rowid,
            guid,
            handle_rowid,
        });
    }
    chats
}

impl Harness {
    pub fn push_incoming(&self, chat_idx: usize, text: &str) -> String {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let guid = format!("M{id}");
        let date_ms = self.next_ms.fetch_add(1_000, Ordering::Relaxed);
        let chat = &self.chats[chat_idx];
        self.db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat.rowid)
                .handle_rowid(Some(chat.handle_rowid))
                .guid(&guid)
                .text(text)
                .date_ms(date_ms)
                .is_delivered(true),
        );
        guid
    }

    pub fn push_from_me(&self, chat_idx: usize, guid: &str, text: &str, date_ms: i64) {
        let chat = &self.chats[chat_idx];
        self.db.add_message(
            &MsgSpec::default()
                .chat_rowid(chat.rowid)
                .handle_rowid(None)
                .guid(guid)
                .text(text)
                .is_from_me(true)
                .is_sent(true)
                .is_delivered(true)
                .date_ms(date_ms)
                .date_delivered_ms(date_ms.saturating_add(1_000)),
        );
    }

    pub fn ingest(&mut self) -> SyncStats {
        self.ingestor.sync_once().expect("sync_once")
    }

    /// Drop the event log and materialised rows, then scan the fixture again.
    ///
    /// The live ingestor keeps its watermark in memory, so a new ingestor is
    /// built after the watermark meta is cleared. That is the same recovery a
    /// process restart performs after `rebuild`.
    pub fn rebuild_and_reingest(&mut self) {
        self.store.rebuild().expect("rebuild");
        self.reingest_fresh();
    }

    /// Scan the fixture from rowid 0 into the current epoch. Does not rebuild.
    pub fn reingest_fresh(&mut self) {
        self.store
            .meta_set("ingest.watermark", "0")
            .expect("clear watermark");
        let opts = IngestOptions {
            chat_db_path: self.db.path().to_path_buf(),
            poll_interval: Duration::from_secs(3600),
            sweep_interval: Duration::from_secs(3600),
            fingerprint_window: 100,
            load_contacts: false,
        };
        self.ingestor =
            Ingestor::new(self.store.clone() as Arc<dyn Store>, opts).expect("reingest ingestor");
        self.ingestor.sync_once().expect("reingest");
    }
}

pub struct Live {
    pub handle: SyncHandle,
    pub cache: Arc<Mutex<Cache>>,
    pub outbox: Outbox,
    pub device_id: String,
    pub token: String,
    pub cache_path: PathBuf,
}

pub async fn connect(h: &Harness, name: &str) -> Live {
    let (token, device_id) = pair(&h.base, &h.auth, name).await;
    let path = h.dir.path().join(format!("{name}.sqlite"));
    spawn_live(&h.base, token, device_id, &path)
}

pub async fn pair(base: &str, auth: &AuthStore, name: &str) -> (String, String) {
    let code = auth.create_pairing_code().expect("pairing code").code;
    let anon = Client::new(base, None).expect("anon client");
    let resp = anon
        .pair(&PairRequest {
            code,
            device_name: name.to_string(),
            full_trust: true,
        })
        .await
        .expect("pair");
    (resp.token, resp.device_id)
}

pub fn spawn_live(base: &str, token: String, device_id: String, path: &Path) -> Live {
    let cache = Arc::new(Mutex::new(Cache::open(path).expect("cache")));
    let client = Client::new(base, Some(token.clone())).expect("client");
    let outbox = Outbox::new(client.clone(), Arc::clone(&cache));
    let mut handle = SyncEngine::spawn(client, Arc::clone(&cache), test_opts());
    // The engine keeps running when the update receiver is dropped.
    drop(handle.updates());
    Live {
        handle,
        cache,
        outbox,
        device_id,
        token,
        cache_path: path.to_path_buf(),
    }
}

pub async fn pause_for_restart(live: &Live) {
    live.handle.shutdown();
    // The in-flight long poll (wait_secs) must finish before the cache file
    // is opened again, otherwise two engines write one SQLite file.
    tokio::time::sleep(Duration::from_millis(2_200)).await;
}

pub fn resume(base: &str, previous: &Live) -> Live {
    spawn_live(
        base,
        previous.token.clone(),
        previous.device_id.clone(),
        &previous.cache_path,
    )
}

pub async fn wait_until(timeout: Duration, what: &str, mut pred: impl FnMut() -> bool) {
    let start = Instant::now();
    while start.elapsed() <= timeout {
        if pred() {
            return;
        }
        tokio::time::sleep(POLL).await;
    }
    panic!("timed out after {timeout:?} waiting for {what}");
}

pub fn lock_cache(cache: &Mutex<Cache>) -> std::sync::MutexGuard<'_, Cache> {
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn synced(cache: &Mutex<Cache>, store: &dyn Store, min_chats: usize) -> bool {
    let head = store.head_seq().unwrap_or(-1);
    let epoch = store.epoch();
    let guard = lock_cache(cache);
    guard.cursor() == head
        && guard.epoch().as_deref() == Some(epoch.as_str())
        && guard.chats().map(|c| c.len() >= min_chats).unwrap_or(false)
}

pub async fn wait_synced(cache: &Mutex<Cache>, store: &dyn Store, min_chats: usize) {
    wait_until(Duration::from_secs(8), "client caught up", || {
        synced(cache, store, min_chats)
    })
    .await;
}

pub fn server_chats(store: &dyn Store) -> Vec<Chat> {
    let (mut chats, _) = store.list_chats(None, 200).expect("list chats");
    chats.sort_by(|a, b| a.guid.cmp(&b.guid));
    chats
}

pub fn cache_chats(cache: &Cache) -> Vec<Chat> {
    let mut chats = cache.chats().expect("cache chats");
    chats.sort_by(|a, b| a.guid.cmp(&b.guid));
    chats
}

pub fn server_message_count(store: &dyn Store, chat_guid: &str) -> usize {
    let mut total = 0usize;
    let mut before: Option<String> = None;
    loop {
        let (page, next) = store
            .list_messages(chat_guid, before.as_deref(), 200)
            .expect("list messages");
        if page.is_empty() {
            break;
        }
        total += page.len();
        match next {
            Some(token) => before = Some(token),
            None => break,
        }
    }
    total
}

pub fn all_messages(cache: &Cache, chat_guid: &str) -> Vec<Message> {
    let mut pages = Vec::new();
    let mut before: Option<(i64, String)> = None;
    loop {
        let page = cache
            .messages(chat_guid, 200, before.clone())
            .expect("cache messages");
        if page.is_empty() {
            break;
        }
        let oldest = &page[0];
        before = Some((oldest.sent_ms, oldest.guid.clone()));
        pages.push(page);
    }
    pages.reverse();
    pages.into_iter().flatten().collect()
}

pub fn cache_message_count(cache: &Cache) -> usize {
    cache
        .chats()
        .expect("chats")
        .iter()
        .map(|chat| all_messages(cache, &chat.guid).len())
        .sum()
}

fn state_label(message: &Message) -> &'static str {
    match message.state {
        Some(tm_proto::DeliveryState::Sent) => "sent",
        Some(tm_proto::DeliveryState::Delivered) => "delivered",
        Some(tm_proto::DeliveryState::Read) => "read",
        Some(tm_proto::DeliveryState::Failed) => "failed",
        None => "",
    }
}

pub fn message_tuples(cache: &Cache) -> Vec<(String, String, String)> {
    let mut tuples = Vec::new();
    for chat in cache.chats().expect("chats") {
        for message in all_messages(cache, &chat.guid) {
            tuples.push((
                message.guid.clone(),
                message.text.clone(),
                state_label(&message).to_string(),
            ));
        }
    }
    tuples.sort();
    tuples
}

pub fn assert_caches_equal(a: &Cache, b: &Cache) {
    let left_chats = cache_chats(a);
    let right_chats = cache_chats(b);
    assert_eq!(left_chats.len(), right_chats.len(), "chat count");
    for (left, right) in left_chats.iter().zip(right_chats.iter()) {
        assert_eq!(left.guid, right.guid);
        assert_eq!(left.last_message, right.last_message, "last message");
        assert_eq!(left.last_activity_ms, right.last_activity_ms);
    }
    assert_eq!(
        message_tuples(a),
        message_tuples(b),
        "message (guid, text, state)"
    );
}

pub async fn drain_history(live: &Live) {
    let guids: Vec<String> = lock_cache(&live.cache)
        .chats()
        .expect("chats")
        .into_iter()
        .map(|chat| chat.guid)
        .collect();
    for guid in guids {
        loop {
            let count = live
                .handle
                .load_older(&guid)
                .await
                .unwrap_or_else(|err| panic!("load_older {guid}: {err}"));
            if count == 0 {
                break;
            }
        }
    }
}

pub fn cache_has_guid(cache: &Cache, guid: &str) -> bool {
    cache.chats().expect("chats").iter().any(|chat| {
        all_messages(cache, &chat.guid)
            .iter()
            .any(|message| message.guid == guid)
    })
}

pub fn max_rss_bytes() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    assert_eq!(rc, 0, "getrusage");
    let usage = unsafe { usage.assume_init() };
    u64::try_from(usage.ru_maxrss).unwrap_or(0)
}

pub async fn mem_router(store: Arc<MemStore>) -> (String, AuthStore, ServerGuard) {
    let auth = AuthStore::open_in_memory().expect("auth");
    let mock = Arc::new(MockSender::new());
    let send = spawn_worker(store.clone() as Arc<dyn Store>, mock as Arc<dyn Sender>);
    let state = ApiState {
        store,
        auth: auth.clone(),
        send,
        health: None,
        automation: None,
        version: "0.1.0-e2e",
        chat_db_path: tm_server::config::default_chat_db_path(),
        attachments_root: tm_server::config::default_attachments_root(),
    };
    let app = router(state).layer(axum::middleware::from_fn(advertise_ready_info));
    let (base, server) = bind(app).await;
    (base, auth, server)
}

pub fn outbox_state(store: &dyn Store, client_id: &str) -> Option<OutboxState> {
    store
        .outbox_get(client_id)
        .expect("outbox")
        .map(|item| item.state)
}

pub async fn wait_sent(store: &dyn Store, client_id: &str) {
    wait_until(Duration::from_secs(5), "outbox sent", || {
        matches!(outbox_state(store, client_id), Some(OutboxState::Sent))
    })
    .await;
}

pub fn send_to(live: &Live, chat_guid: &str, text: &str) -> String {
    live.outbox
        .send(SendTarget::Chat(chat_guid.to_string()), text)
        .expect("enqueue send")
}
