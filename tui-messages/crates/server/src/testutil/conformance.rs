//! Conformance suite for [`Store`](crate::store::Store).
//!
//! [`run_all`] calls every case with the same factory. Each case builds its
//! own store, so cases do not share rows. [`retention_and_oldest_seq`] always
//! checks the empty-log and short-log rules. The count-based prune runs only
//! when `make_with_retention` is `Some` (a production store's floor is 7 days
//! and 100_000 events, which a small test cannot fill).
//!
//! These functions panic on failure (`assert!`). They do not need a Tokio
//! test runtime: [`subscribe_notifies_on_append`] uses `watch::Receiver`.

use tm_proto::{
    Chat, ChatKind, DeliveryState, EventData, MarkStatus, Message, MessageKind, OutboxItem,
    OutboxState, Participant,
};

use crate::store::{OutboxCreate, Store, StoreResult};

/// Run every case. Each case calls `make` for a fresh store.
///
/// Retention pruning is skipped here. Call [`retention_and_oldest_seq`] with
/// a factory when the store can be built with a small cap.
pub fn run_all(make: &dyn Fn() -> Box<dyn Store>) {
    append_assigns_gapless_seq(make);
    upsert_is_idempotent(make);
    delete_unknown_is_noop(make);
    events_after_respects_cursor_and_limit(make);
    list_chats_order_and_paging(make);
    list_chats_tied_activity_pages(make);
    list_messages_paging_ascending(make);
    find_direct_chat_matches_handle(make);
    outbox_create_is_idempotent(make);
    outbox_state_only_moves_forward(make);
    outbox_pending_excludes_terminal(make);
    outbox_updates_emit_events(make);
    retention_and_oldest_seq(make, None);
    rebuild_resets_epoch_and_seq(make);
    contact_marks_survive_rebuild(make);
    subscribe_notifies_on_append(make);
    meta_roundtrip(make);
    sync_bounds_matches_parts(make);
}

/// `seq` starts at 1, stays gapless across batches, and unknown deletes do not
/// consume a sequence number. Every logged event carries `ts_ms` from the call.
pub fn append_assigns_gapless_seq(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    assert_eq!(must(store.head_seq(), "head"), 0, "fresh head is 0");
    assert_eq!(
        must(store.oldest_seq(), "oldest"),
        1,
        "empty log oldest_seq is head+1"
    );

    let before = chrono::Utc::now().timestamp_millis();
    let head = must(
        store.append(vec![
            EventData::ChatUpsert {
                chat: sample_chat("c1", 1),
            },
            EventData::MessageUpsert {
                message: sample_message("m1", "c1", 1, "a", false),
            },
            EventData::ChatUpsert {
                chat: sample_chat("c2", 2),
            },
        ]),
        "first batch",
    );
    assert_eq!(head, 3, "three logged changes");
    assert_eq!(must(store.head_seq(), "head"), 3, "head matches append");

    let head = must(
        store.append(vec![
            EventData::MessageDelete {
                guid: "missing".into(),
                chat_guid: "c1".into(),
            },
            EventData::ChatUpsert {
                chat: sample_chat("c3", 3),
            },
            EventData::MessageDelete {
                guid: "also-missing".into(),
                chat_guid: "c1".into(),
            },
        ]),
        "batch with unknown deletes",
    );
    assert_eq!(head, 4, "unknown deletes do not consume seq");
    let after = chrono::Utc::now().timestamp_millis();

    let events = must(store.events_after(0, 10), "events");
    let seqs: Vec<i64> = events.iter().map(|event| event.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4], "gapless seq from 1");
    for event in &events {
        assert!(
            event.ts_ms >= before && event.ts_ms <= after,
            "ts_ms {} is outside {before}..={after}",
            event.ts_ms
        );
    }
    assert!(
        matches!(events[3].data, EventData::ChatUpsert { .. }),
        "the only event in the second batch is the chat upsert"
    );
}

/// Upserts replace by guid. The store does not recompute chat activity from messages.
pub fn upsert_is_idempotent(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let mut first = sample_chat("c", 10);
    first.name = "first".into();
    let mut second = sample_chat("c", 20);
    second.name = "second".into();
    must(
        store.append(vec![
            EventData::ChatUpsert { chat: first },
            EventData::ChatUpsert { chat: second },
        ]),
        "chat upserts",
    );
    let chat = must(store.get_chat("c"), "get chat").expect("chat exists");
    assert_eq!(chat.name, "second", "later upsert replaces the chat");
    assert_eq!(chat.last_activity_ms, 20, "activity is the writer's value");
    assert!(
        chat.last_message.is_none(),
        "store does not invent last_message"
    );

    must(
        store.append(vec![EventData::MessageUpsert {
            message: sample_message("m", "c", 99, "new", true),
        }]),
        "message",
    );
    let chat = must(store.get_chat("c"), "get chat again").expect("chat still exists");
    assert_eq!(
        chat.last_activity_ms, 20,
        "a message upsert does not recompute last_activity_ms"
    );
    let message = must(store.get_message("m"), "get message").expect("message exists");
    assert_eq!(message.text, "new");

    must(
        store.append(vec![EventData::MessageUpsert {
            message: sample_message("m", "c", 100, "newer", true),
        }]),
        "replace message",
    );
    let message = must(store.get_message("m"), "replaced").expect("message exists");
    assert_eq!(message.text, "newer", "later upsert replaces the message");
    assert_eq!(message.sent_ms, 100, "sent_ms comes from the new row");

    let chats = must(store.list_chats(None, 10), "list").0;
    assert_eq!(chats.len(), 1, "one guid is one chat");
    assert!(
        must(store.get_chat("other"), "missing chat").is_none(),
        "unknown chat is None"
    );
}

/// Deleting an unknown guid logs nothing. Deleting a real guid removes it once.
pub fn delete_unknown_is_noop(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let head = must(
        store.append(vec![EventData::MessageDelete {
            guid: "nope".into(),
            chat_guid: "c".into(),
        }]),
        "delete missing",
    );
    assert_eq!(head, 0, "unknown delete does not move head");
    assert!(
        must(store.events_after(0, 10), "events").is_empty(),
        "unknown delete logs nothing"
    );

    must(
        store.append(vec![EventData::MessageUpsert {
            message: sample_message("m", "c", 5, "hi", false),
        }]),
        "insert",
    );
    let head = must(
        store.append(vec![EventData::MessageDelete {
            guid: "m".into(),
            chat_guid: "c".into(),
        }]),
        "delete",
    );
    assert_eq!(head, 2, "delete of a real message is logged");
    assert!(
        must(store.get_message("m"), "gone").is_none(),
        "message was removed"
    );
    let again = must(
        store.append(vec![EventData::MessageDelete {
            guid: "m".into(),
            chat_guid: "c".into(),
        }]),
        "delete again",
    );
    assert_eq!(again, 2, "second delete is a no-op");
    assert_eq!(
        must(store.events_after(0, 10), "events").len(),
        2,
        "no third event"
    );
}

/// `events_after` is `seq > cursor`, ascending, capped by `limit`.
pub fn events_after_respects_cursor_and_limit(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    for index in 1..=4 {
        must(
            store.append(vec![EventData::ChatUpsert {
                chat: sample_chat(&format!("c{index}"), index),
            }]),
            "append",
        );
    }
    let first_page = must(store.events_after(0, 2), "first");
    assert_eq!(seq_list(&first_page), vec![1, 2], "limit caps the page");
    let second_page = must(store.events_after(2, 2), "second");
    assert_eq!(seq_list(&second_page), vec![3, 4], "cursor is exclusive");
    assert!(
        must(store.events_after(4, 2), "past head").is_empty(),
        "cursor at head yields nothing"
    );
    assert_eq!(
        seq_list(&must(store.events_after(1, 10), "rest")),
        vec![2, 3, 4],
        "seq greater than cursor, ascending"
    );
}

/// Chat list is `last_activity_ms` DESC, `guid` ASC, paged by a strict timestamp.
pub fn list_chats_order_and_paging(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let specs = [("m", 50_i64), ("b", 40), ("a", 40), ("z", 10), ("c", 30)];
    let changes = specs
        .into_iter()
        .map(|(guid, activity)| EventData::ChatUpsert {
            chat: sample_chat(guid, activity),
        })
        .collect();
    must(store.append(changes), "seed");

    let (page, next) = must(store.list_chats(None, 10), "all");
    assert_eq!(
        guids(&page),
        vec!["m", "a", "b", "c", "z"],
        "activity DESC, guid ASC inside a tie (a before b at 40)"
    );
    assert!(next.is_none(), "a full page has no next_before");

    let (page, next) = must(store.list_chats(None, 2), "page 1");
    assert_eq!(guids(&page), vec!["m", "a"]);
    assert_eq!(
        next,
        Some((40, "a".to_string())),
        "next cursor is the last row"
    );

    let (page, next) = must(store.list_chats(Some((40, "a".to_string())), 2), "page 2");
    assert_eq!(
        guids(&page),
        vec!["b", "c"],
        "same activity continues at the next guid, then older chats"
    );
    assert_eq!(next, Some((30, "c".to_string())));

    let (page, _) = must(
        store.list_chats(Some((50, String::new())), 10),
        "exclude top",
    );
    assert_eq!(
        guids(&page),
        vec!["a", "b", "c", "z"],
        "activity equal to before_ms is excluded"
    );

    let (legacy, legacy_next) = must(
        store.list_chats(Some((40, String::new())), 2),
        "legacy before without guid",
    );
    assert_eq!(
        guids(&legacy),
        vec!["c", "z"],
        "empty guid stays a strict timestamp cut and skips the rest of the tie"
    );
    assert!(legacy_next.is_none());
}

/// More than `limit` chats share one `last_activity_ms` and still page through.
pub fn list_chats_tied_activity_pages(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let changes = ["a", "b", "c", "d", "e"]
        .into_iter()
        .map(|guid| EventData::ChatUpsert {
            chat: sample_chat(guid, 7),
        })
        .collect();
    must(store.append(changes), "seed ties");

    let (page, next) = must(store.list_chats(None, 2), "page 1");
    assert_eq!(guids(&page), vec!["a", "b"]);
    assert_eq!(next, Some((7, "b".to_string())));

    let (page, next) = must(store.list_chats(next, 2), "page 2");
    assert_eq!(guids(&page), vec!["c", "d"]);
    assert_eq!(next, Some((7, "d".to_string())));

    let (page, next) = must(store.list_chats(next, 2), "page 3");
    assert_eq!(guids(&page), vec!["e"]);
    assert!(next.is_none(), "exhausted");
}

/// `sync_bounds` agrees with the individual reads on one store.
pub fn sync_bounds_matches_parts(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let bounds = must(store.sync_bounds(), "empty");
    assert_eq!(bounds.epoch, store.epoch());
    assert_eq!(bounds.head, 0);
    assert_eq!(bounds.oldest, 1);
    must(
        store.append(vec![EventData::ChatUpsert {
            chat: sample_chat("c", 1),
        }]),
        "one",
    );
    let bounds = must(store.sync_bounds(), "after append");
    assert_eq!(bounds.epoch, store.epoch());
    assert_eq!(bounds.head, must(store.head_seq(), "head"));
    assert_eq!(bounds.oldest, must(store.oldest_seq(), "oldest"));
    assert_eq!(bounds.head, 1);
}

/// Messages come back ascending. The cursor is the oldest row of the previous page.
pub fn list_messages_paging_ascending(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let rows = [
        ("d", 30_i64),
        ("a", 10),
        ("c", 10),
        ("b", 20),
        ("other", 99),
    ];
    let changes = rows
        .into_iter()
        .map(|(guid, sent)| {
            let chat_guid = if guid == "other" { "elsewhere" } else { "chat" };
            EventData::MessageUpsert {
                message: sample_message(guid, chat_guid, sent, guid, false),
            }
        })
        .collect();
    must(store.append(changes), "seed");

    let (page, next) = must(store.list_messages("chat", None, 2), "newest");
    assert_eq!(
        guids_msg(&page),
        vec!["b", "d"],
        "newest two, returned ascending by (sent_ms, guid)"
    );
    assert_eq!(
        next.as_deref(),
        Some("20:b"),
        "next_before is the oldest row in the page"
    );

    let (page, next) = must(store.list_messages("chat", Some("20:b"), 10), "older");
    assert_eq!(
        guids_msg(&page),
        vec!["a", "c"],
        "strictly older than (20, b), guid ASC at the same sent_ms"
    );
    assert!(next.is_none(), "nothing older than a/c");

    let (page, next) = must(store.list_messages("chat", Some("10:c"), 10), "same ms");
    assert_eq!(
        guids_msg(&page),
        vec!["a"],
        "same sent_ms compares guid, so only a is older than c"
    );
    assert!(next.is_none(), "a is the oldest");

    let (page, _) = must(store.list_messages("missing", None, 10), "empty chat");
    assert!(page.is_empty(), "unknown chat has no messages");
}

/// Direct chats match one participant: emails ignore ASCII case, phones are exact.
pub fn find_direct_chat_matches_handle(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let mut email = sample_chat("email", 5);
    email.participants = vec![participant("Alex@Example.com")];
    let mut phone = sample_chat("phone", 4);
    phone.participants = vec![participant("+15551234567")];
    let mut group = sample_chat("group", 9);
    group.kind = ChatKind::Group;
    group.participants = vec![participant("Alex@Example.com")];
    let mut pair = sample_chat("pair", 8);
    pair.participants = vec![participant("Alex@Example.com"), participant("+15551234567")];
    let mut empty = sample_chat("empty", 7);
    empty.participants.clear();
    must(
        store.append(vec![
            EventData::ChatUpsert { chat: email },
            EventData::ChatUpsert { chat: phone },
            EventData::ChatUpsert { chat: group },
            EventData::ChatUpsert { chat: pair },
            EventData::ChatUpsert { chat: empty },
        ]),
        "seed",
    );

    assert_eq!(
        must(store.find_direct_chat("alex@example.com"), "email"),
        Some("email".into()),
        "email handles compare case-insensitively"
    );
    assert_eq!(
        must(store.find_direct_chat("+15551234567"), "phone"),
        Some("phone".into()),
        "exact phone handle matches"
    );
    assert_eq!(
        must(store.find_direct_chat("+15557654321"), "other phone"),
        None,
        "a different phone number does not match"
    );
    assert_eq!(
        must(store.find_direct_chat("nobody@example.com"), "missing"),
        None,
        "unknown handle"
    );
}

/// Creating the same `client_id` twice returns the original item and one event.
pub fn outbox_create_is_idempotent(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let item = sample_outbox("client", "chat", "hello");
    match must(store.outbox_create(item.clone()), "create") {
        OutboxCreate::Created(got) => assert_eq!(got, item, "created item is stored as given"),
        OutboxCreate::Existing(_) => panic!("first create should be Created"),
    }
    assert_eq!(must(store.head_seq(), "head"), 1, "create logs one event");

    let mut replay = item.clone();
    replay.text = "different".into();
    replay.state = OutboxState::Sent;
    match must(store.outbox_create(replay), "replay") {
        OutboxCreate::Existing(got) => {
            assert_eq!(got, item, "existing client_id returns the stored item");
        }
        OutboxCreate::Created(_) => panic!("second create should be Existing"),
    }
    assert_eq!(must(store.head_seq(), "head"), 1, "replay logs nothing");
    let stored = must(store.outbox_get("client"), "get").expect("row");
    assert_eq!(stored.text, "hello");
    assert_eq!(stored.state, OutboxState::Queued);
}

/// State moves only to a higher rank. Terminal and backwards calls append nothing.
pub fn outbox_state_only_moves_forward(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let mut item = sample_outbox("client", "chat", "hello");
    item.created_ms = 10;
    item.updated_ms = 10;
    must(store.outbox_create(item), "create");

    let same = must(
        store.outbox_set_state("client", OutboxState::Queued, Some("nope"), Some("nope")),
        "same state",
    )
    .expect("known");
    assert_eq!(same.state, OutboxState::Queued);
    assert!(
        same.message_guid.is_none(),
        "same-state call does not write fields"
    );
    assert!(
        same.error.is_none(),
        "same-state call does not write fields"
    );
    assert_eq!(must(store.head_seq(), "head"), 1, "same state logs nothing");

    let sending = must(
        store.outbox_set_state("client", OutboxState::Sending, None, None),
        "sending",
    )
    .expect("known");
    assert_eq!(sending.state, OutboxState::Sending);
    assert!(sending.updated_ms >= 10, "forward move bumps updated_ms");
    assert_eq!(sending.created_ms, 10, "created_ms stays put");
    assert_eq!(
        must(store.head_seq(), "head"),
        2,
        "forward move logs an event"
    );

    let back = must(
        store.outbox_set_state("client", OutboxState::Queued, Some("guid"), Some("err")),
        "backwards",
    )
    .expect("known");
    assert_eq!(back, sending, "backwards returns the item unchanged");
    assert_eq!(must(store.head_seq(), "head"), 2, "backwards logs nothing");

    let sent = must(
        store.outbox_set_state("client", OutboxState::Sent, None, None),
        "sent",
    )
    .expect("known");
    assert_eq!(sent.state, OutboxState::Sent);

    let confirmed = must(
        store.outbox_set_state("client", OutboxState::Confirmed, Some("msg-1"), None),
        "confirmed",
    )
    .expect("known");
    assert_eq!(confirmed.state, OutboxState::Confirmed);
    assert_eq!(confirmed.message_guid.as_deref(), Some("msg-1"));
    assert!(
        confirmed.error.is_none(),
        "None error leaves the field empty"
    );
    let head = must(store.head_seq(), "head");

    let stuck = must(
        store.outbox_set_state("client", OutboxState::Failed, None, Some("too late")),
        "terminal",
    )
    .expect("known");
    assert_eq!(stuck, confirmed, "terminal item does not move to failed");
    assert_eq!(
        must(store.head_seq(), "head"),
        head,
        "terminal logs nothing"
    );

    assert!(
        must(
            store.outbox_set_state("missing", OutboxState::Sent, None, None),
            "unknown"
        )
        .is_none(),
        "unknown client_id is None"
    );

    let mut failed = sample_outbox("other", "chat", "x");
    failed.created_ms = 1;
    must(store.outbox_create(failed), "other");
    let failed = must(
        store.outbox_set_state("other", OutboxState::Failed, None, Some("nope")),
        "fail from queued",
    )
    .expect("known");
    assert_eq!(
        failed.state,
        OutboxState::Failed,
        "failed is reachable from queued"
    );
    assert_eq!(failed.error.as_deref(), Some("nope"));
    let frozen = must(
        store.outbox_set_state("other", OutboxState::Confirmed, Some("msg"), None),
        "failed to confirmed",
    )
    .expect("known");
    assert_eq!(frozen, failed, "failed does not move to confirmed");
}

/// Pending is queued/sending/sent, oldest `created_ms` first.
pub fn outbox_pending_excludes_terminal(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    for (client_id, created_ms) in [("a", 30_i64), ("b", 10), ("c", 20), ("d", 5), ("e", 40)] {
        let mut item = sample_outbox(client_id, "chat", client_id);
        item.created_ms = created_ms;
        item.updated_ms = created_ms;
        must(store.outbox_create(item), "create");
    }
    must(
        store.outbox_set_state("b", OutboxState::Sending, None, None),
        "sending",
    );
    must(
        store.outbox_set_state("c", OutboxState::Sending, None, None),
        "c sending",
    );
    must(
        store.outbox_set_state("c", OutboxState::Sent, None, None),
        "sent",
    );
    must(
        store.outbox_set_state("d", OutboxState::Confirmed, Some("m"), None),
        "confirmed",
    );
    must(
        store.outbox_set_state("e", OutboxState::Failed, None, Some("x")),
        "failed",
    );

    let pending = must(store.outbox_pending(), "pending");
    let ids: Vec<&str> = pending.iter().map(|item| item.client_id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["b", "c", "a"],
        "oldest created_ms first, terminals omitted"
    );
}

/// Create and each forward move emit `outbox.update`. No-ops do not.
pub fn outbox_updates_emit_events(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let item = sample_outbox("client", "chat", "hello");
    must(store.outbox_create(item), "create");
    must(
        store.outbox_set_state("client", OutboxState::Sending, None, None),
        "sending",
    );
    must(
        store.outbox_set_state("client", OutboxState::Queued, None, None),
        "back",
    );
    must(
        store.outbox_create(sample_outbox("client", "chat", "other")),
        "replay",
    );

    let events = must(store.events_after(0, 10), "events");
    assert_eq!(events.len(), 2, "create + one forward move");
    match &events[0].data {
        EventData::OutboxUpdate { outbox } => {
            assert_eq!(outbox.state, OutboxState::Queued);
            assert_eq!(outbox.client_id, "client");
        }
        other => panic!("expected outbox.update, got {other:?}"),
    }
    match &events[1].data {
        EventData::OutboxUpdate { outbox } => assert_eq!(outbox.state, OutboxState::Sending),
        other => panic!("expected outbox.update, got {other:?}"),
    }
}

/// Empty and short logs, plus count-based pruning when a factory is provided.
pub fn retention_and_oldest_seq(
    make: &dyn Fn() -> Box<dyn Store>,
    make_with_retention: Option<&dyn Fn(usize) -> Box<dyn Store>>,
) {
    let store = make();
    assert_eq!(must(store.head_seq(), "head"), 0, "fresh head");
    assert_eq!(
        must(store.oldest_seq(), "oldest"),
        1,
        "empty log oldest_seq is head+1"
    );

    let store = make();
    for index in 1..=5 {
        must(
            store.append(vec![EventData::ChatUpsert {
                chat: sample_chat(&format!("k{index}"), index),
            }]),
            "append",
        );
    }
    assert_eq!(
        must(store.oldest_seq(), "oldest"),
        1,
        "a handful of fresh events stays inside the 7-day / 100_000 floor"
    );
    assert_eq!(must(store.events_after(0, 10), "events").len(), 5);

    let Some(make_small) = make_with_retention else {
        return;
    };

    let store = make_small(3);
    let changes = (1..=5)
        .map(|index| EventData::ChatUpsert {
            chat: sample_chat(&format!("c{index}"), index),
        })
        .collect();
    let head = must(store.append(changes), "batch");
    assert_eq!(head, 5, "head counts events that were later pruned");
    assert_eq!(
        must(store.oldest_seq(), "oldest"),
        3,
        "smallest retained seq"
    );
    assert_eq!(
        seq_list(&must(store.events_after(0, 10), "retained")),
        vec![3, 4, 5],
        "only the newest max_events rows remain"
    );
    assert_eq!(
        seq_list(&must(store.events_after(2, 10), "continue")),
        vec![3, 4, 5],
        "cursor oldest_seq-1 still returns the retained suffix"
    );
    assert!(
        must(store.get_chat("c1"), "materialized").is_some(),
        "pruning the log does not drop chats already applied"
    );

    let store = make_small(0);
    must(
        store.append(vec![EventData::ChatUpsert {
            chat: sample_chat("z", 1),
        }]),
        "append",
    );
    assert_eq!(
        must(store.head_seq(), "head"),
        1,
        "head survives an empty cap"
    );
    assert_eq!(
        must(store.oldest_seq(), "oldest"),
        2,
        "a log pruned to empty reports head+1"
    );
    assert!(
        must(store.events_after(0, 10), "none").is_empty(),
        "cap 0 retains no events"
    );
    assert!(
        must(store.get_chat("z"), "chat").is_some(),
        "the upsert still landed"
    );
}

/// Rebuild drops the replicated cache, keeps outbox and meta, and restarts seq.
/// Contact marks upsert, clear, and stay after `rebuild` wipes chats and events.
pub fn contact_marks_survive_rebuild(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    must(
        store.append(vec![EventData::ContactMark {
            handle: "+15551234567".into(),
            status: MarkStatus::Spam,
            updated_ms: 10,
        }]),
        "spam",
    );
    let marks = must(store.list_marks(), "list");
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].handle, "+15551234567");
    assert_eq!(marks[0].status, MarkStatus::Spam);
    let events = must(store.events_after(0, 10), "events");
    assert!(matches!(
        events[0].data,
        EventData::ContactMark {
            status: MarkStatus::Spam,
            ..
        }
    ));

    must(
        store.append(vec![EventData::ContactMark {
            handle: "+15551234567".into(),
            status: MarkStatus::Blocked,
            updated_ms: 20,
        }]),
        "blocked",
    );
    let marks = must(store.list_marks(), "replaced");
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].status, MarkStatus::Blocked);
    assert_eq!(marks[0].updated_ms, 20);

    must(store.rebuild(), "rebuild");
    let marks = must(store.list_marks(), "after rebuild");
    assert_eq!(marks.len(), 1, "marks survive rebuild");
    assert_eq!(marks[0].status, MarkStatus::Blocked);
    assert_eq!(must(store.head_seq(), "head"), 0, "log restarted");

    must(
        store.append(vec![EventData::ContactMark {
            handle: "+15551234567".into(),
            status: MarkStatus::Clear,
            updated_ms: 30,
        }]),
        "clear",
    );
    assert!(
        must(store.list_marks(), "cleared").is_empty(),
        "clear deletes the row"
    );
}

pub fn rebuild_resets_epoch_and_seq(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let epoch = store.epoch();
    assert!(!epoch.is_empty(), "epoch is set");
    assert_eq!(store.epoch(), epoch, "epoch is stable until rebuild");

    must(
        store.append(vec![
            EventData::ChatUpsert {
                chat: sample_chat("c", 1),
            },
            EventData::MessageUpsert {
                message: sample_message("m", "c", 1, "hi", false),
            },
        ]),
        "seed",
    );
    must(
        store.outbox_create(sample_outbox("client", "c", "hi")),
        "outbox",
    );
    must(store.meta_set("watermark", "7"), "meta");

    let mut rx = store.subscribe();
    let _ = rx.borrow_and_update();
    must(store.rebuild(), "rebuild");
    assert!(
        rx.has_changed().expect("watch open"),
        "rebuild notifies subscribers"
    );
    assert_eq!(*rx.borrow(), 0, "rebuild publishes head 0");

    let new_epoch = store.epoch();
    assert_ne!(new_epoch, epoch, "rebuild picks a new epoch");
    assert_eq!(must(store.head_seq(), "head"), 0, "seq restarts at 0");
    assert_eq!(must(store.oldest_seq(), "oldest"), 1, "empty log");
    assert!(must(store.events_after(0, 10), "events").is_empty());
    assert!(must(store.get_chat("c"), "chat").is_none(), "chats dropped");
    assert!(
        must(store.get_message("m"), "message").is_none(),
        "messages dropped"
    );
    assert!(
        must(store.outbox_get("client"), "outbox").is_some(),
        "outbox is kept"
    );
    assert_eq!(
        must(store.meta_get("watermark"), "meta").as_deref(),
        Some("7"),
        "meta is kept"
    );

    let head = must(
        store.append(vec![EventData::ChatUpsert {
            chat: sample_chat("c2", 2),
        }]),
        "after rebuild",
    );
    assert_eq!(head, 1, "the next event is seq 1 in the new epoch");
}

/// Subscribers observe the current head, then wake when a later append moves it.
///
/// `watch` version checks do not need a running Tokio runtime.
pub fn subscribe_notifies_on_append(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    let head = must(
        store.append(vec![EventData::ChatUpsert {
            chat: sample_chat("c", 1),
        }]),
        "before subscribe",
    );
    let mut rx = store.subscribe();
    assert_eq!(
        *rx.borrow(),
        head,
        "a subscriber opened later still sees the current head"
    );
    assert!(
        !rx.has_changed().expect("watch open"),
        "subscribe starts caught up"
    );

    let noop = must(store.append(vec![]), "empty");
    assert_eq!(noop, head, "empty append keeps the head");
    assert!(
        !rx.has_changed().expect("watch open"),
        "empty append does not notify"
    );

    let still = must(
        store.append(vec![EventData::MessageDelete {
            guid: "missing".into(),
            chat_guid: "c".into(),
        }]),
        "unknown delete",
    );
    assert_eq!(still, head, "unknown delete keeps the head");
    assert!(
        !rx.has_changed().expect("watch open"),
        "a no-op delete does not notify"
    );

    let head = must(
        store.append(vec![EventData::ChatUpsert {
            chat: sample_chat("c2", 2),
        }]),
        "real",
    );
    assert!(
        rx.has_changed().expect("watch open"),
        "append notifies subscribers"
    );
    assert_eq!(
        *rx.borrow_and_update(),
        head,
        "notification carries the new head"
    );
    assert!(
        !rx.has_changed().expect("watch open"),
        "borrow_and_update consumes the notification"
    );
}

/// Meta is a plain string map.
pub fn meta_roundtrip(make: &dyn Fn() -> Box<dyn Store>) {
    let store = make();
    assert!(
        must(store.meta_get("missing"), "missing").is_none(),
        "unset key is None"
    );
    must(store.meta_set("watermark", "1"), "set");
    assert_eq!(
        must(store.meta_get("watermark"), "get").as_deref(),
        Some("1")
    );
    must(store.meta_set("watermark", "2"), "overwrite");
    must(store.meta_set("other", "x"), "other");
    assert_eq!(
        must(store.meta_get("watermark"), "overwritten").as_deref(),
        Some("2"),
        "set overwrites"
    );
    assert_eq!(
        must(store.meta_get("other"), "other get").as_deref(),
        Some("x"),
        "keys are independent"
    );
}

/// Direct chat with no participants and the given activity time.
pub fn sample_chat(guid: &str, last_activity_ms: i64) -> Chat {
    Chat {
        guid: guid.to_string(),
        kind: ChatKind::Direct,
        name: guid.to_string(),
        group_name: None,
        service: "iMessage".into(),
        participants: Vec::new(),
        last_message: None,
        last_activity_ms,
        unread_count: 0,
        archived: false,
    }
}

/// Text message. `from_me` sets delivery state `sent` and omits the sender.
pub fn sample_message(
    guid: &str,
    chat_guid: &str,
    sent_ms: i64,
    text: &str,
    from_me: bool,
) -> Message {
    Message {
        guid: guid.to_string(),
        chat_guid: chat_guid.to_string(),
        is_from_me: from_me,
        sender: if from_me {
            None
        } else {
            Some(participant("+15551234567"))
        },
        kind: MessageKind::Text,
        text: text.to_string(),
        sent_ms,
        delivered_ms: None,
        read_ms: None,
        edited_ms: None,
        retracted: false,
        service: "iMessage".into(),
        state: from_me.then_some(DeliveryState::Sent),
        client_id: None,
        reply_to_guid: None,
        attachments: Vec::new(),
        reactions: Vec::new(),
    }
}

/// Queued outbox row with the caller's ids and zero timestamps.
pub fn sample_outbox(client_id: &str, chat_guid: &str, text: &str) -> OutboxItem {
    OutboxItem {
        client_id: client_id.to_string(),
        chat_guid: Some(chat_guid.to_string()),
        to: None,
        text: text.to_string(),
        state: OutboxState::Queued,
        message_guid: None,
        error: None,
        attachment_path: None,
        created_ms: 0,
        updated_ms: 0,
        send_at_ms: None,
    }
}

fn participant(handle: &str) -> Participant {
    Participant {
        handle: handle.to_string(),
        name: None,
    }
}

#[track_caller]
fn must<T>(result: StoreResult<T>, ctx: &str) -> T {
    match result {
        Ok(value) => value,
        Err(err) => panic!("{ctx}: {err:#}"),
    }
}

fn seq_list(events: &[tm_proto::Event]) -> Vec<i64> {
    events.iter().map(|event| event.seq).collect()
}

fn guids(chats: &[Chat]) -> Vec<&str> {
    chats.iter().map(|chat| chat.guid.as_str()).collect()
}

fn guids_msg(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .map(|message| message.guid.as_str())
        .collect()
}
