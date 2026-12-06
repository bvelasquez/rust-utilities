//! Rich sample [`ViewModel`] for tests and manual review.

use crate::viewmodel::{
    Bubble, BubbleStatus, ChatRow, ComposerView, Focus, ThreadItem, ThreadView, ViewModel,
};

pub fn sample_view_model() -> ViewModel {
    let now = 1_700_000_000_000_i64;
    ViewModel {
        connection: crate::viewmodel::ConnectionStatus::Connecting,
        chats: vec![
            ChatRow {
                guid: "g1".into(),
                title: "Alex Chen".into(),
                preview: "Sounds good — see you then".into(),
                preview_from_me: false,
                last_activity_ms: now - 120_000,
                unread: 2,
                is_group: false,
            },
            ChatRow {
                guid: "g2".into(),
                title: "Design Crew".into(),
                preview: "Updated the mocks".into(),
                preview_from_me: true,
                last_activity_ms: now - 3_600_000,
                unread: 0,
                is_group: true,
            },
        ],
        selected_chat: Some(0),
        thread: Some(ThreadView {
            chat_guid: "g1".into(),
            title: "Alex Chen".into(),
            subtitle: "iMessage".into(),
            is_group: false,
            items: vec![
                ThreadItem::DaySeparator {
                    ms: now - 86_400_000,
                },
                ThreadItem::Bubble(Bubble {
                    key: "m1".into(),
                    is_from_me: false,
                    sender_label: None,
                    text: "Hey! Are we still on for coffee?".into(),
                    sent_ms: now - 3_600_000,
                    status: BubbleStatus::None,
                    edited: false,
                    retracted: false,
                    reactions: vec![],
                    attachment_ids: vec![],
                    attachment_label: None,
                }),
                ThreadItem::Bubble(Bubble {
                    key: "m2".into(),
                    is_from_me: true,
                    sender_label: None,
                    text: "Yes — 3pm works ☕".into(),
                    sent_ms: now - 3_500_000,
                    status: BubbleStatus::Read,
                    edited: false,
                    retracted: false,
                    reactions: vec![],
                    attachment_ids: vec![],
                    attachment_label: None,
                }),
                ThreadItem::System {
                    text: "Alex reacted with 👍".into(),
                },
                ThreadItem::Bubble(Bubble {
                    key: "m3".into(),
                    is_from_me: true,
                    sender_label: None,
                    text: "On my way".into(),
                    sent_ms: now - 60_000,
                    status: BubbleStatus::Failed {
                        reason: "Network unreachable".into(),
                    },
                    edited: true,
                    retracted: false,
                    reactions: vec![],
                    attachment_ids: vec![],
                    attachment_label: None,
                }),
            ],
            scroll_from_bottom: 0,
            selected_item_index: None,
            has_older: true,
            loading_older: false,
        }),
        composer: ComposerView {
            text: String::new(),
            cursor: 0,
            placeholder: "Message Alex Chen...".into(),
            enabled: true,
        },
        focus: Focus::Thread,
        overlay: None,
        now_ms: now,
        toast: None,
        unicode: true,
        noise_filter_label: Some("Noise:hide".into()),
    }
}
