//! End-to-end convergence: real `tm_client` against the real axum router.
//!
//! The synthetic `FixtureDb` is the only chat.db. Initial ingest bulk-loads
//! history (no event log). A fresh client therefore snapshots chats and
//! `last_message`, then fills message rows with `load_older`. Later fixture
//! inserts show up as delta events.

#[path = "e2e_common/mod.rs"]
mod e2e_common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use e2e_common::{
    assert_caches_equal, cache_chats, cache_has_guid, cache_message_count, connect, drain_history,
    harness, harness_raw_info, harness_with_failures, lock_cache, max_rss_bytes, mem_router,
    message_tuples, pause_for_restart, resume, send_to, server_chats, server_message_count,
    wait_sent, wait_synced, wait_until, wall_ms, Harness, Live,
};
use tm_client::SyncStatus;
use tm_proto::{EventData, OutboxState};
use tm_server::store::Store;
use tm_server::testutil::conformance::sample_chat;
use tm_server::testutil::mem_store::MemStore;

const CHATS: usize = 3;

fn push_n(h: &Harness, count: usize) -> Vec<String> {
    (0..count)
        .map(|index| {
            let chat = index % CHATS;
            h.push_incoming(chat, &format!("burst-{index}"))
        })
        .collect()
}

fn guids_present(cache: &tm_client::Cache, guids: &[String]) -> bool {
    guids.iter().all(|guid| cache_has_guid(cache, guid))
}

async fn online_pair(h: &Harness) -> (Live, Live) {
    let a = connect(h, "alpha").await;
    let b = connect(h, "beta").await;
    wait_synced(&a.cache, h.store.as_ref(), CHATS).await;
    wait_synced(&b.cache, h.store.as_ref(), CHATS).await;
    (a, b)
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_client_snapshot_matches_server() {
    let started = Instant::now();
    let h = harness().await;
    assert_eq!(
        h.store.head_seq().expect("head"),
        0,
        "initial scan bulk-loads and does not emit events"
    );
    let live = connect(&h, "solo").await;
    wait_synced(&live.cache, h.store.as_ref(), CHATS).await;

    let server = server_chats(h.store.as_ref());
    let client = cache_chats(&lock_cache(&live.cache));
    assert_eq!(client, server, "chat snapshot including last_message");
    assert_eq!(
        cache_message_count(&lock_cache(&live.cache)),
        0,
        "snapshot does not copy historical message rows"
    );

    drain_history(&live).await;
    for chat in &server {
        let count = server_message_count(h.store.as_ref(), &chat.guid);
        let cached = {
            let guard = lock_cache(&live.cache);
            e2e_common::all_messages(&guard, &chat.guid).len()
        };
        assert_eq!(cached, count, "message count for {}", chat.guid);
        assert!(count >= 1, "seed message missing for {}", chat.guid);
    }
    eprintln!("e2e fresh_snapshot: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_clients_converge_across_pause() {
    let started = Instant::now();
    let mut h = harness().await;
    let (alpha, beta) = online_pair(&h).await;
    let epoch = {
        let guard = lock_cache(&beta.cache);
        guard.epoch().expect("epoch")
    };

    let mut seen = Vec::new();
    for burst in 0..2 {
        let guids = push_n(&h, 50);
        h.ingest();
        seen.extend(guids);
        let label = format!("burst {burst} on both clients");
        wait_until(Duration::from_secs(8), &label, || {
            let a = lock_cache(&alpha.cache);
            let b = lock_cache(&beta.cache);
            guids_present(&a, &seen) && guids_present(&b, &seen)
        })
        .await;
    }

    let cursor_at_pause = lock_cache(&beta.cache).cursor();
    let paused_guids = seen.clone();
    pause_for_restart(&beta).await;
    assert_eq!(
        lock_cache(&beta.cache).cursor(),
        cursor_at_pause,
        "cursor moved after shutdown"
    );
    assert_eq!(
        lock_cache(&beta.cache).epoch().as_deref(),
        Some(epoch.as_str())
    );

    for _ in 0..2 {
        let guids = push_n(&h, 50);
        h.ingest();
        seen.extend(guids);
    }
    wait_until(
        Duration::from_secs(8),
        "alpha caught up while beta paused",
        || guids_present(&lock_cache(&alpha.cache), &seen),
    )
    .await;

    let beta_path_cursor = cursor_at_pause;
    let beta = resume(&h.base, &beta);

    wait_until(Duration::from_secs(8), "beta caught up from delta", || {
        guids_present(&lock_cache(&beta.cache), &seen)
            && lock_cache(&beta.cache).cursor() == h.store.head_seq().unwrap_or(-1)
    })
    .await;

    let beta_cache = lock_cache(&beta.cache);
    let alpha_cache = lock_cache(&alpha.cache);
    assert_eq!(beta_cache.epoch().as_deref(), Some(epoch.as_str()));
    assert!(
        beta_cache.cursor() >= beta_path_cursor,
        "cursor went backwards: {} -> {}",
        beta_path_cursor,
        beta_cache.cursor()
    );
    assert!(
        guids_present(&beta_cache, &paused_guids),
        "paused messages disappeared; client reset instead of applying the delta"
    );
    assert_caches_equal(&alpha_cache, &beta_cache);
    assert_eq!(message_tuples(&alpha_cache).len(), 200);
    eprintln!("e2e pause_converge: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn epoch_rebuild_resets_both_clients() {
    let started = Instant::now();
    let mut h = harness().await;
    let (alpha, beta) = online_pair(&h).await;
    let guids = push_n(&h, 10);
    h.ingest();
    wait_until(Duration::from_secs(8), "pre-rebuild messages", || {
        guids_present(&lock_cache(&alpha.cache), &guids)
            && guids_present(&lock_cache(&beta.cache), &guids)
    })
    .await;
    let epoch_before = h.store.epoch();

    // Disconnect first. An in-flight poll can snapshot the store in the gap
    // after `rebuild` deletes rows and before bulk re-ingest, and bulk_load
    // emits no events to repair that empty snapshot. The e2e_sync rebuild-gap test covers
    // that gap; this one checks epoch reset on a cache that reconnects after
    // the store is full again.
    alpha.handle.shutdown();
    beta.handle.shutdown();
    tokio::time::sleep(Duration::from_millis(2_200)).await;
    h.rebuild_and_reingest();
    let alpha = resume(&h.base, &alpha);
    let beta = resume(&h.base, &beta);
    let epoch_after = h.store.epoch();
    assert_ne!(epoch_before, epoch_after);
    assert_eq!(h.store.head_seq().expect("head"), 0);

    wait_synced(&alpha.cache, h.store.as_ref(), CHATS).await;
    wait_synced(&beta.cache, h.store.as_ref(), CHATS).await;
    assert_eq!(cache_message_count(&lock_cache(&alpha.cache)), 0);
    assert_eq!(cache_message_count(&lock_cache(&beta.cache)), 0);
    assert_eq!(
        lock_cache(&alpha.cache).epoch().as_deref(),
        Some(epoch_after.as_str())
    );
    assert_eq!(
        lock_cache(&beta.cache).epoch().as_deref(),
        Some(epoch_after.as_str())
    );

    drain_history(&alpha).await;
    drain_history(&beta).await;
    assert_caches_equal(&lock_cache(&alpha.cache), &lock_cache(&beta.cache));
    let server = server_chats(h.store.as_ref());
    assert_eq!(cache_chats(&lock_cache(&alpha.cache)), server);
    for chat in &server {
        let count = server_message_count(h.store.as_ref(), &chat.guid);
        let cached = e2e_common::all_messages(&lock_cache(&alpha.cache), &chat.guid).len();
        assert_eq!(cached, count, "re-converged count for {}", chat.guid);
    }
    eprintln!("e2e rebuild: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn retention_gap_client_recovers() {
    // SqliteStore retains 7 days and 100_000 events, so a tiny window is only
    // available on MemStore. The client still talks to the real router.
    let started = Instant::now();
    let store = Arc::new(MemStore::with_retention(3));
    store
        .append(vec![EventData::ChatUpsert {
            chat: sample_chat("retain-chat", 1),
        }])
        .expect("seed");
    let (base, auth, _server) = mem_router(Arc::clone(&store)).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let (token, device_id) = e2e_common::pair(&base, &auth, "retain").await;
    let path = dir.path().join("retain.sqlite");
    let live = e2e_common::spawn_live(&base, token, device_id, &path);
    wait_synced(&live.cache, store.as_ref(), 1).await;
    let cursor = lock_cache(&live.cache).cursor();
    pause_for_restart(&live).await;

    for step in 0..12 {
        let mut chat = sample_chat("retain-chat", 1_000 + step);
        chat.name = format!("n{step}");
        store
            .append(vec![EventData::ChatUpsert { chat }])
            .expect("append");
    }
    let oldest = store.oldest_seq().expect("oldest");
    assert!(
        cursor + 1 < oldest,
        "retention did not drop the paused cursor {cursor}, oldest {oldest}"
    );

    let live = resume(&base, &live);
    wait_synced(&live.cache, store.as_ref(), 1).await;
    let chats = cache_chats(&lock_cache(&live.cache));
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].name, "n11");
    assert_eq!(chats[0].last_activity_ms, 1_011);
    assert!(matches!(live.handle.status(), SyncStatus::Online { .. }));
    eprintln!("e2e retention: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn long_poll_delivers_within_budget() {
    let started = Instant::now();
    let mut h = harness().await;
    let live = connect(&h, "push").await;
    wait_synced(&live.cache, h.store.as_ref(), CHATS).await;
    wait_until(Duration::from_secs(3), "online before push", || {
        matches!(live.handle.status(), SyncStatus::Online { .. })
    })
    .await;

    let guid = h.push_incoming(0, "long-poll-hello");
    h.ingest();
    let pushed = Instant::now();
    wait_until(
        Duration::from_millis(1_500),
        "pushed message in cache",
        || cache_has_guid(&lock_cache(&live.cache), &guid),
    )
    .await;
    eprintln!(
        "e2e long_poll: {:?} (delivery {:?})",
        started.elapsed(),
        pushed.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicate_post_retry_confirms_once() {
    let started = Instant::now();
    let mut h = harness_with_failures(2).await;
    let live = connect(&h, "sender").await;
    wait_synced(&live.cache, h.store.as_ref(), CHATS).await;

    let chat = h.chats[0].guid.clone();
    let text = "retry-hello";
    let client_id = send_to(&live, &chat, text);
    wait_until(
        Duration::from_secs(8),
        "one mock send after retries",
        || h.mock.sent().len() == 1,
    )
    .await;
    assert_eq!(h.mock.sent().len(), 1);
    assert_eq!(h.mock.sent()[0].1, text);
    wait_sent(h.store.as_ref(), &client_id).await;

    let guid = "CONFIRM-RETRY";
    h.push_from_me(0, guid, text, wall_ms());
    h.ingest();

    wait_until(
        Duration::from_secs(8),
        "pending replaced by confirmed row",
        || {
            let guard = lock_cache(&live.cache);
            let pending = guard.pending().expect("pending");
            let still_pending = pending.iter().any(|row| row.client_id == client_id);
            let confirmed = e2e_common::all_messages(&guard, &chat)
                .iter()
                .any(|message| {
                    message.guid == guid && message.client_id.as_deref() == Some(client_id.as_str())
                });
            !still_pending && confirmed
        },
    )
    .await;
    assert_eq!(h.mock.sent().len(), 1, "retry posted a second send");
    let item = h
        .store
        .outbox_get(&client_id)
        .expect("outbox")
        .expect("item");
    assert_eq!(item.state, OutboxState::Confirmed);
    assert_eq!(item.message_guid.as_deref(), Some(guid));
    eprintln!("e2e retry_confirm: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_same_text_confirms_fifo() {
    let started = Instant::now();
    let mut h = harness().await;
    let (alpha, beta) = online_pair(&h).await;
    let chat = h.chats[1].guid.clone();
    let text = "twin-text";
    let first = send_to(&alpha, &chat, text);
    let second = send_to(&beta, &chat, text);
    wait_until(Duration::from_secs(5), "two mock sends", || {
        h.mock.sent().len() == 2
    })
    .await;
    wait_sent(h.store.as_ref(), &first).await;
    wait_sent(h.store.as_ref(), &second).await;

    let older_guid = "TWIN-1";
    let newer_guid = "TWIN-2";
    let now = wall_ms();
    h.push_from_me(1, older_guid, text, now);
    h.push_from_me(1, newer_guid, text, now.saturating_add(10));
    h.ingest();

    wait_until(Duration::from_secs(8), "both twins confirmed", || {
        matches!(
            h.store
                .outbox_get(&first)
                .ok()
                .flatten()
                .map(|item| item.state),
            Some(OutboxState::Confirmed)
        ) && matches!(
            h.store
                .outbox_get(&second)
                .ok()
                .flatten()
                .map(|item| item.state),
            Some(OutboxState::Confirmed)
        )
    })
    .await;

    let mut items = [
        h.store.outbox_get(&first).expect("first").expect("row"),
        h.store.outbox_get(&second).expect("second").expect("row"),
    ];
    items.sort_by(|left, right| {
        (left.created_ms, &left.client_id).cmp(&(right.created_ms, &right.client_id))
    });
    assert_eq!(items[0].message_guid.as_deref(), Some(older_guid));
    assert_eq!(items[1].message_guid.as_deref(), Some(newer_guid));
    assert_eq!(h.mock.sent().len(), 2);
    assert!(h.mock.sent().iter().all(|(_, body)| body == text));

    wait_until(
        Duration::from_secs(8),
        "both caches have both twins",
        || {
            let a = lock_cache(&alpha.cache);
            let b = lock_cache(&beta.cache);
            cache_has_guid(&a, older_guid)
                && cache_has_guid(&a, newer_guid)
                && cache_has_guid(&b, older_guid)
                && cache_has_guid(&b, newer_guid)
        },
    )
    .await;
    assert_caches_equal(&lock_cache(&alpha.cache), &lock_cache(&beta.cache));
    let pending = lock_cache(&alpha.cache)
        .pending()
        .expect("pending")
        .into_iter()
        .chain(lock_cache(&beta.cache).pending().expect("pending"))
        .any(|row| row.text == text);
    assert!(!pending, "pending bubble still present after confirm");
    eprintln!("e2e fifo: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn revoked_token_goes_offline_and_stops() {
    let started = Instant::now();
    let mut h = harness().await;
    let live = connect(&h, "victim").await;
    let admin = connect(&h, "admin").await;
    wait_synced(&live.cache, h.store.as_ref(), CHATS).await;

    let revoker = tm_client::Client::new(&h.base, Some(admin.token.clone())).expect("admin http");
    revoker
        .revoke_device(&live.device_id)
        .await
        .expect("revoke");

    wait_until(Duration::from_secs(5), "offline after revoke", || {
        matches!(live.handle.status(), SyncStatus::Offline { .. })
    })
    .await;
    match live.handle.status() {
        SyncStatus::Offline { error } => {
            assert!(
                error.contains("Pair again"),
                "unexpected offline error: {error}"
            );
        }
        other => panic!("expected Offline, got {other:?}"),
    }

    let cursor = lock_cache(&live.cache).cursor();
    let guid = h.push_incoming(2, "after-revoke");
    h.ingest();
    let watch = Instant::now();
    while watch.elapsed() < Duration::from_millis(1_200) {
        assert!(
            matches!(live.handle.status(), SyncStatus::Offline { .. }),
            "client left Offline: {:?}",
            live.handle.status()
        );
        tokio::time::sleep(e2e_common::POLL).await;
    }
    assert_eq!(lock_cache(&live.cache).cursor(), cursor);
    assert!(!cache_has_guid(&lock_cache(&live.cache), &guid));
    eprintln!("e2e revoke: {:?}", started.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn soak_three_clients_two_thousand_events() {
    let started = Instant::now();
    let rss_before = max_rss_bytes();
    let mut h = harness().await;
    let a = connect(&h, "s0").await;
    let b = connect(&h, "s1").await;
    let c = connect(&h, "s2").await;
    wait_synced(&a.cache, h.store.as_ref(), CHATS).await;
    wait_synced(&b.cache, h.store.as_ref(), CHATS).await;
    wait_synced(&c.cache, h.store.as_ref(), CHATS).await;

    const N: usize = 2_000;
    for index in 0..N {
        let _guid = h.push_incoming(index % CHATS, &format!("soak-{index}"));
    }
    h.ingest();
    let head = h.store.head_seq().expect("head");
    assert!(head >= i64::try_from(N).unwrap_or(i64::MAX));

    for (name, live) in [("s0", &a), ("s1", &b), ("s2", &c)] {
        wait_until(
            Duration::from_secs(30),
            &format!("{name} soak cursor"),
            || {
                lock_cache(&live.cache).cursor() == head
                    && lock_cache(&live.cache).epoch().as_deref() == Some(h.store.epoch().as_str())
            },
        )
        .await;
    }

    assert_caches_equal(&lock_cache(&a.cache), &lock_cache(&b.cache));
    assert_caches_equal(&lock_cache(&b.cache), &lock_cache(&c.cache));
    assert_eq!(message_tuples(&lock_cache(&a.cache)).len(), N);

    let elapsed = started.elapsed();
    let rss = max_rss_bytes();
    assert!(
        elapsed < Duration::from_secs(45),
        "soak too slow: {elapsed:?}"
    );
    assert!(
        rss < 800 * 1024 * 1024,
        "rss {rss} after soak (before {rss_before})"
    );
    eprintln!("e2e soak: {elapsed:?} rss={rss} before={rss_before} head={head}");
}

/// Online clients that observe `rebuild` before the fixture is bulk-loaded
/// snapshot zero chats. `bulk_load` does not emit events, so they stay empty.
#[tokio::test(flavor = "multi_thread")]
async fn online_client_misses_chats_across_rebuild_gap() {
    let mut h = harness().await;
    let live = connect(&h, "gap").await;
    wait_synced(&live.cache, h.store.as_ref(), CHATS).await;
    h.store.rebuild().expect("rebuild");
    wait_until(
        Duration::from_secs(5),
        "empty snapshot after rebuild",
        || {
            lock_cache(&live.cache).epoch().as_deref() == Some(h.store.epoch().as_str())
                && cache_chats(&lock_cache(&live.cache)).is_empty()
        },
    )
    .await;
    h.reingest_fresh();
    let recovered = tokio::time::timeout(Duration::from_secs(3), async {
        wait_until(
            Duration::from_secs(3),
            "chats return after re-ingest",
            || cache_chats(&lock_cache(&live.cache)).len() >= CHATS,
        )
        .await;
    })
    .await;
    assert!(
        recovered.is_ok(),
        "client stayed at {} chats after re-ingest",
        cache_chats(&lock_cache(&live.cache)).len()
    );
}

/// The real router omits `ready`. `SyncEngine` treats that as "not ready" and
/// retries `unavailable` forever, so this assertion fails.
#[tokio::test(flavor = "multi_thread")]
async fn raw_info_client_never_becomes_online() {
    let h = harness_raw_info().await;
    let live = connect(&h, "raw").await;
    wait_until(
        Duration::from_secs(3),
        "online against unmodified /v1/info",
        || {
            matches!(live.handle.status(), SyncStatus::Online { .. })
                && lock_cache(&live.cache)
                    .chats()
                    .map(|c| c.len())
                    .unwrap_or(0)
                    >= CHATS
        },
    )
    .await;
}
