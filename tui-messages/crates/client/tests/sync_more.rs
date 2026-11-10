mod mock_server;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tm_client::cache::Cache;
use tm_client::http::Client;
use tm_client::sync::{SyncEngine, SyncOpts, SyncStatus, SyncUpdate};
use tm_proto::events::{Event, EventData};

async fn start_mock(state: mock_server::MockState) -> String {
    let app = state.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    base
}

#[tokio::test]
async fn snapshot_pages_with_before_guid() {
    let state = mock_server::MockState::new();
    let chats: Vec<_> = (0..101)
        .map(|i| mock_server::sample_chat(&format!("g{i:03}"), 5000))
        .collect();
    state.set_chats(chats);
    state.bump_epoch("epoch-snap");
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    {
        let mut c = cache.lock().unwrap();
        c.apply_events("epoch-old", &[], 1).unwrap();
    }
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(
        client,
        Arc::clone(&cache),
        SyncOpts {
            wait_secs: 0,
            backoff_schedule_secs: vec![1],
            jitter_ms: 0,
        },
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if cache.lock().unwrap().chats().unwrap().len() == 101 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(cache.lock().unwrap().chats().unwrap().len(), 101);
    let queries = state.chat_queries();
    assert!(queries.len() >= 2, "queries: {queries:?}");
    assert_eq!(queries[0], (None, None));
    assert_eq!(queries[1].0, Some(5000));
    assert!(queries[1].1.as_deref().is_some());
    handle.shutdown();
}

#[tokio::test]
async fn unavailable_shows_startup_not_error() {
    let state = mock_server::MockState::new();
    state.set_sync_unavailable(1);
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(
        client,
        cache,
        SyncOpts {
            wait_secs: 0,
            backoff_schedule_secs: vec![30],
            jitter_ms: 0,
        },
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw = false;
    while tokio::time::Instant::now() < deadline {
        if let SyncStatus::Reconnecting { error, .. } = handle.status() {
            let msg = error.unwrap_or_default();
            assert!(
                msg.contains("Server is starting up (initial scan)"),
                "{msg}"
            );
            assert!(!msg.to_ascii_lowercase().contains("initial scan error"));
            saw = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw, "status was {:?}", handle.status());
    handle.shutdown();
}

#[tokio::test]
async fn info_not_ready_shows_startup() {
    let state = mock_server::MockState::new();
    state.set_info_ready(false);
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(
        client,
        cache,
        SyncOpts {
            wait_secs: 0,
            backoff_schedule_secs: vec![30],
            jitter_ms: 0,
        },
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw = false;
    while tokio::time::Instant::now() < deadline {
        if let SyncStatus::Reconnecting { error, .. } = handle.status() {
            let msg = error.unwrap_or_default();
            assert!(
                msg.contains("Server is starting up (initial scan)"),
                "{msg}"
            );
            saw = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw, "status was {:?}", handle.status());
    handle.shutdown();
}

#[tokio::test]
async fn load_older_history_paging() {
    let state = mock_server::MockState::new();
    let chat = state.first_chat().guid.clone();
    let msgs: Vec<_> = (0..10)
        .map(|i| mock_server::sample_message(&format!("m{i}"), &chat, i as i64 * 100, None))
        .collect();
    state.add_messages(&chat, msgs);
    let base = start_mock(state).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(client, cache.clone(), SyncOpts::default());
    let n = handle.load_older(&chat).await.unwrap();
    assert_eq!(n, 10);
    let stored = cache.lock().unwrap().messages(&chat, 100, None).unwrap();
    assert_eq!(stored.len(), 10);
    handle.shutdown();
}

#[tokio::test]
async fn long_poll_delivers_when_armed() {
    let state = mock_server::MockState::new();
    let (base, state) = {
        let base = start_mock(state.clone()).await;
        (base, state)
    };
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let mut handle = SyncEngine::spawn(
        client,
        cache.clone(),
        SyncOpts {
            wait_secs: 2,
            ..SyncOpts::default()
        },
    );
    let mut updates = handle.updates().unwrap();
    state.arm_long_poll();
    let release = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        release.release_long_poll_with_chat();
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw_chats = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(SyncUpdate::ChatsChanged) = updates.try_recv() {
            saw_chats = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(saw_chats);
    handle.shutdown();
}

#[tokio::test]
async fn reconnect_backoff_same_cursor() {
    let state = mock_server::MockState::new();
    state.push_event(Event {
        seq: 0,
        ts_ms: 1,
        data: EventData::ChatUpsert {
            chat: state.first_chat(),
        },
    });
    let base = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(
        client,
        cache.clone(),
        SyncOpts {
            wait_secs: 0,
            backoff_schedule_secs: vec![1],
            jitter_ms: 0,
        },
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let cursor_after = cache.lock().unwrap().cursor();
    assert_eq!(cursor_after, 1);

    // simulate transient outage on sync only: flip unauthorized briefly then off
    state.set_unauthorized(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(handle.status(), SyncStatus::Offline { .. }));
    // cursor unchanged in cache
    assert_eq!(cache.lock().unwrap().cursor(), 1);
    handle.shutdown();
}
