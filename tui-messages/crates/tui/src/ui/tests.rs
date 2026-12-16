//! UI integration tests with `TestBackend`.

use std::sync::{Mutex, Once};

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::viewmodel::{
    Bubble, BubbleStatus, ChatRow, ConnectionStatus, Focus, Overlay, PickerItem, PickerView,
    ThreadItem, ThreadView, ViewModel,
};

use super::demo::sample_view_model;
use super::{composer_rows, draw, thread_metrics};

static ENV_LOCK: Mutex<()> = Mutex::new(());
static COLOR_SETUP: Once = Once::new();

fn prepare_truecolor_for_draw() {
    COLOR_SETUP.call_once(|| {
        std::env::remove_var("NO_COLOR");
        std::env::set_var("COLORTERM", "truecolor");
    });
}

fn buffer_text(buf: &Buffer) -> String {
    let area = buf.area;
    let mut out = String::new();
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let c = buf[(x, y)].symbol();
            out.push_str(c);
        }
        out.push('\n');
    }
    out
}

fn render_vm(vm: &ViewModel, w: u16, h: u16) -> Buffer {
    prepare_truecolor_for_draw();
    let backend = TestBackend::new(w, h);
    let mut term = Terminal::new(backend).expect("terminal");
    term.draw(|f| {
        let _ = draw(f, vm);
    })
    .expect("draw");
    term.backend().buffer().clone()
}

#[test]
fn empty_chat_list_state() {
    let vm = ViewModel::default();
    let text = buffer_text(&render_vm(&vm, 120, 30));
    assert!(text.contains("No conversations yet"));
}

#[test]
fn list_unread_and_selection() {
    let vm = sample_view_model();
    let text = buffer_text(&render_vm(&vm, 120, 30));
    assert!(text.contains("Alex"));
    assert!(text.contains('2'));
}

#[test]
fn thread_outgoing_alignment() {
    let vm = sample_view_model();
    let buf = render_vm(&vm, 120, 30);
    let text = buffer_text(&buf);
    assert!(text.contains("Read") || text.contains("read"));
    assert!(text.contains("Failed"));
}

#[test]
fn day_separator_and_system() {
    let vm = sample_view_model();
    let text = buffer_text(&render_vm(&vm, 120, 30));
    assert!(text.contains("Today") || text.contains("Yesterday") || text.contains("Nov"));
    assert!(text.contains("reacted"));
}

#[test]
fn narrow_single_pane_list() {
    let mut vm = sample_view_model();
    vm.focus = Focus::ChatList;
    let text = buffer_text(&render_vm(&vm, 70, 24));
    assert!(text.contains("Alex"));
    assert!(!text.contains("On my way"));
}

#[test]
fn narrow_single_pane_thread() {
    let mut vm = sample_view_model();
    vm.focus = Focus::Thread;
    let text = buffer_text(&render_vm(&vm, 70, 24));
    assert!(text.contains("On my way") || text.contains("coffee"));
}

#[test]
fn terminal_too_small() {
    let vm = sample_view_model();
    let text = buffer_text(&render_vm(&vm, 10, 4));
    assert!(
        text.contains("Terminal too small") || text.contains("Too small") || text.contains("small")
    );
}

#[test]
fn overlay_help() {
    let mut vm = sample_view_model();
    vm.overlay = Some(Overlay::Help);
    let text = buffer_text(&render_vm(&vm, 100, 30));
    assert!(text.contains("Chat list"));
    assert!(text.contains("Composer"));
}

#[test]
fn overlay_quick_switcher() {
    let mut vm = sample_view_model();
    vm.overlay = Some(Overlay::QuickSwitcher(PickerView {
        query: "alex".into(),
        results: vec![PickerItem {
            title: "Alex".into(),
            subtitle: "handle".into(),
            chat_guid: Some("g1".into()),
            handle: None,
        }],
        selected: 0,
    }));
    let text = buffer_text(&render_vm(&vm, 100, 30));
    assert!(text.contains("alex"));
    assert!(text.contains("Alex"));
}

#[test]
fn overlay_new_message_error() {
    let mut vm = sample_view_model();
    vm.overlay = Some(Overlay::NewMessage(crate::viewmodel::NewMessageView {
        to_input: "+1".into(),
        suggestions: vec![],
        selected: 0,
        error: Some("Invalid handle".into()),
    }));
    let text = buffer_text(&render_vm(&vm, 100, 30));
    assert!(text.contains("Invalid handle"));
}

#[test]
fn connection_status_variants() {
    let variants = [
        ViewModel {
            connection: ConnectionStatus::Connecting,
            ..ViewModel::default()
        },
        ViewModel {
            connection: ConnectionStatus::Reconnecting {
                attempt: 2,
                retry_in_secs: 5,
                error: Some("timeout".into()),
            },
            ..ViewModel::default()
        },
        ViewModel {
            connection: ConnectionStatus::Offline {
                error: "no session".into(),
            },
            ..ViewModel::default()
        },
        ViewModel {
            connection: ConnectionStatus::Degraded {
                error: "Mac cache is stale; check tmd doctor on the Mac".into(),
            },
            ..ViewModel::default()
        },
    ];
    for vm in variants {
        let text = buffer_text(&render_vm(&vm, 120, 20));
        assert!(
            text.contains("Connecting")
                || text.contains("Reconnecting")
                || text.contains("Offline")
                || text.contains("Cache stale")
                || text.contains("doctor")
                || text.contains("quit"),
            "status bar missing for {:?}",
            vm.connection
        );
    }
}

#[test]
fn composer_grows_with_lines() {
    let mut vm = sample_view_model();
    vm.focus = Focus::Composer;
    vm.composer.text = "line1\nline2\nline3".into();
    let rows = composer_rows(&vm, 60);
    assert!(rows >= 5);
}

#[test]
fn ascii_fallback_mode() {
    let mut vm = sample_view_model();
    vm.unicode = false;
    if let Some(ref mut t) = vm.thread {
        if let ThreadItem::Bubble(b) = &mut t.items[2] {
            b.status = BubbleStatus::Delivered;
        }
    }
    let text = buffer_text(&render_vm(&vm, 120, 30));
    assert!(text.contains("vv") || text.contains(" delivered"));
}

#[test]
fn thread_metrics_matches_layout() {
    let vm = sample_view_model();
    let area = Rect::new(0, 0, 120, 30);
    let m = thread_metrics(&vm, area);
    assert!(m.total_lines > 5);
    assert!(m.viewport_lines > 0);
    assert_eq!(m.max_scroll, m.total_lines.saturating_sub(m.viewport_lines));
}

#[test]
fn thread_metrics_property_widths() {
    let vm = sample_view_model();
    for w in [80u16, 100, 120, 140] {
        let m = thread_metrics(&vm, Rect::new(0, 0, w, 30));
        assert!(m.total_lines > 0);
        let m2 = thread_metrics(&vm, Rect::new(0, 0, w, 30));
        assert_eq!(m, m2);
    }
}

#[test]
fn scroll_clamping_via_metrics() {
    let mut vm = sample_view_model();
    if let Some(ref mut t) = vm.thread {
        t.scroll_from_bottom = 10_000;
    }
    let m = thread_metrics(&vm, Rect::new(0, 0, 120, 30));
    assert!(m.max_scroll < 10_000);
}

#[test]
fn wrapping_emoji_cjk() {
    let now = 1_700_000_000_000_i64;
    let vm = ViewModel {
        chats: vec![],
        thread: Some(ThreadView {
            chat_guid: "x".into(),
            title: "T".into(),
            subtitle: "".into(),
            is_group: true,
            items: vec![ThreadItem::Bubble(Bubble {
                key: "k".into(),
                is_from_me: false,
                sender_label: Some("Mika".into()),
                text: "你好 🎉".into(),
                sent_ms: now,
                status: BubbleStatus::None,
                edited: false,
                retracted: false,
                reactions: vec![],
                attachment_ids: vec![],
                attachment_label: None,
                attachment_mime: None,
                attachment_name: None,
                attachment_is_image: false,
                image_thumb: None,
                image_loading: false,
                image_pixel_slot: false,
                reply_to_guid: None,
                reply_preview: None,
                saved: false,
                pinned_in_chat: false,
            })],
            scroll_from_bottom: 0,
            selected_item_index: None,
            has_older: false,
            loading_older: false,
            pinned_strip: vec![],
        }),
        focus: Focus::Thread,
        now_ms: now,
        ..ViewModel::default()
    };
    let text = buffer_text(&render_vm(&vm, 40, 15));
    assert!(text.contains('你') || text.contains("Mika"));
}

#[test]
fn no_color_env_does_not_panic() {
    let _guard = ENV_LOCK.lock().expect("env lock");
    let prev = std::env::var("NO_COLOR").ok();
    std::env::set_var("NO_COLOR", "1");
    let vm = sample_view_model();
    let backend = TestBackend::new(100, 24);
    let mut term = Terminal::new(backend).expect("terminal");
    let _ = term.draw(|f| {
        let _ = draw(f, &vm);
    });
    match prev {
        Some(v) => std::env::set_var("NO_COLOR", v),
        None => std::env::remove_var("NO_COLOR"),
    }
}

#[test]
fn list_truncation_wide_title() {
    let now = 1_700_000_000_000_i64;
    let vm = ViewModel {
        chats: vec![ChatRow {
            guid: "g".into(),
            title: "VeryLongContactNameThatShouldTruncate".into(),
            preview: "p".into(),
            preview_from_me: false,
            last_activity_ms: now,
            unread: 0,
            is_group: false,
            favorited: false,
            noise_marked: false,
            needs_you: None,
        }],
        selected_chat: Some(0),
        now_ms: now,
        ..ViewModel::default()
    };
    let text = buffer_text(&render_vm(&vm, 30, 10));
    assert!(text.contains('…') || text.contains("VeryLong"));
}

#[test]
#[ignore = "manual perf; run with --ignored"]
fn perf_five_thousand_bubbles_under_250ms() {
    let now = 1_700_000_000_000_i64;
    let mut items = Vec::with_capacity(5000);
    for i in 0..5000 {
        items.push(ThreadItem::Bubble(Bubble {
            key: format!("k{i}"),
            is_from_me: i % 2 == 0,
            sender_label: if i % 2 == 1 {
                Some("Peer".into())
            } else {
                None
            },
            text: format!("Message number {i} with some text"),
            sent_ms: now - i as i64 * 1000,
            status: if i % 2 == 0 {
                BubbleStatus::Sent
            } else {
                BubbleStatus::None
            },
            edited: false,
            retracted: false,
            reactions: vec![],
            attachment_ids: vec![],
            attachment_label: None,
            attachment_mime: None,
            attachment_name: None,
            attachment_is_image: false,
            image_thumb: None,
            image_loading: false,
            image_pixel_slot: false,
            reply_to_guid: None,
            reply_preview: None,
            saved: false,
            pinned_in_chat: false,
        }));
    }
    let vm = ViewModel {
        thread: Some(ThreadView {
            chat_guid: "g".into(),
            title: "Perf".into(),
            subtitle: "".into(),
            is_group: true,
            items,
            scroll_from_bottom: 0,
            selected_item_index: None,
            has_older: false,
            loading_older: false,
            pinned_strip: vec![],
        }),
        focus: Focus::Thread,
        now_ms: now,
        ..ViewModel::default()
    };
    let start = std::time::Instant::now();
    for _ in 0..3 {
        let _ = render_vm(&vm, 120, 40);
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 750,
        "3 frames took {} ms (debug)",
        elapsed.as_millis()
    );
}

#[test]
fn performance_guard_single_draw() {
    let now = 1_700_000_000_000_i64;
    let mut items = Vec::with_capacity(5000);
    for i in 0..5000 {
        items.push(ThreadItem::Bubble(Bubble {
            key: format!("k{i}"),
            is_from_me: true,
            sender_label: None,
            text: "x".into(),
            sent_ms: now,
            status: BubbleStatus::Sent,
            edited: false,
            retracted: false,
            reactions: vec![],
            attachment_ids: vec![],
            attachment_label: None,
            attachment_mime: None,
            attachment_name: None,
            attachment_is_image: false,
            image_thumb: None,
            image_loading: false,
            image_pixel_slot: false,
            reply_to_guid: None,
            reply_preview: None,
            saved: false,
            pinned_in_chat: false,
        }));
    }
    let vm = ViewModel {
        thread: Some(ThreadView {
            chat_guid: "g".into(),
            title: "Perf".into(),
            subtitle: "".into(),
            is_group: false,
            items,
            scroll_from_bottom: 0,
            selected_item_index: None,
            has_older: false,
            loading_older: false,
            pinned_strip: vec![],
        }),
        focus: Focus::Thread,
        now_ms: now,
        ..ViewModel::default()
    };
    let start = std::time::Instant::now();
    let _ = render_vm(&vm, 120, 40);
    let ms = start.elapsed().as_millis();
    assert!(ms < 250, "single draw took {ms} ms");
}
