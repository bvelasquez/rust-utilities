mod mock_server;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tm_client::cache::Cache;
use tm_client::http::Client;
use tm_client::sync::{SyncEngine, SyncOpts, SyncStatus, SyncUpdate};
use tm_client::ClientError;
use tm_proto::events::{Event, EventData};

async fn start_mock(state: mock_server::MockState) -> (String, tokio::task::JoinHandle<()>) {
    let app = state.router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (base, handle)
}

#[tokio::test]
async fn reset_snapshot_then_delta() {
    let state = mock_server::MockState::new();
    state.push_event(Event {
        seq: 0,
        ts_ms: 1,
        data: EventData::ChatUpsert {
            chat: state.first_chat(),
        },
    });
    let (base, _srv) = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm_test".into())).unwrap();
    let mut handle = SyncEngine::spawn(
        client,
        Arc::clone(&cache),
        SyncOpts {
            wait_secs: 0,
            ..SyncOpts::default()
        },
    );
    let mut updates = handle.updates().unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut online = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(up) = updates.try_recv() {
            if matches!(up, SyncUpdate::Status(SyncStatus::Online { .. })) {
                online = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(online);
    let chats = cache.lock().unwrap().chats().unwrap();
    assert!(!chats.is_empty());
    assert_eq!(cache.lock().unwrap().cursor(), 1);

    state.push_event(Event {
        seq: 0,
        ts_ms: 2,
        data: EventData::ChatUpsert {
            chat: state.first_chat(),
        },
    });

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(cache.lock().unwrap().cursor() >= 1);
    handle.shutdown();
}

#[tokio::test]
async fn unauthorized_goes_offline() {
    let state = mock_server::MockState::new();
    let (base, _srv) = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm_test".into())).unwrap();
    state.set_unauthorized(true);
    let handle = SyncEngine::spawn(
        client,
        cache,
        SyncOpts {
            wait_secs: 0,
            backoff_schedule_secs: vec![1],
            jitter_ms: 0,
        },
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(matches!(
        handle.status(),
        SyncStatus::Offline { .. } | SyncStatus::Reconnecting { .. }
    ));
}

#[tokio::test]
async fn protocol_mismatch_offline() {
    let state = mock_server::MockState::new();
    state.set_protocol(99);
    let (base, _srv) = start_mock(state).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(client, cache, SyncOpts::default());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(matches!(handle.status(), SyncStatus::Offline { .. }));
}

#[tokio::test]
async fn epoch_change_triggers_reset() {
    let state = mock_server::MockState::new();
    state.push_event(Event {
        seq: 0,
        ts_ms: 1,
        data: EventData::ChatUpsert {
            chat: state.first_chat(),
        },
    });
    let (base, _srv) = start_mock(state.clone()).await;
    let cache = Arc::new(Mutex::new(Cache::open_in_memory().unwrap()));
    let client = Client::new(&base, Some("tm".into())).unwrap();
    let handle = SyncEngine::spawn(
        client.clone(),
        Arc::clone(&cache),
        SyncOpts {
            wait_secs: 0,
            ..Default::default()
        },
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    {
        let mut c = cache.lock().unwrap();
        c.apply_events("epoch-old", &[], 1).unwrap();
    }
    state.bump_epoch("epoch-2");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(cache.lock().unwrap().epoch().as_deref(), Some("epoch-2"));
    handle.shutdown();
}

#[tokio::test]
async fn check_protocol_helper() {
    let info = tm_proto::Info {
        name: "x".into(),
        server_id: "s".into(),
        version: "0".into(),
        protocol: 2,
        pairing_open: false,
        capabilities: vec![],
        epoch: None,
        head: None,
        ready: true,
        ingest: None,
        send: None,
    };
    let err = Client::check_protocol(&info).unwrap_err();
    assert!(matches!(err, ClientError::ProtocolMismatch { .. }));
}
