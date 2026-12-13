//! TUI state: shell brain plus crossterm key handling.

mod keys;

pub use keys::{apply_paste, handle_key, sync_list_selection, KeyContext, OverlayChoice};
pub use tm_shell::state::{
    build_view_model, build_view_model_with_ai, marks, noise, overlay, selected_image_for_graphics,
    sort_chats_favorites_first, Action, AppState, DataSnapshot, OverlayState,
};

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod integration_tests {
    use super::*;
    use tm_client::Cache;
    use tm_proto::model::ChatKind;
    use tm_proto::Chat;

    #[test]
    fn send_flow_key_to_view_model() {
        let mut state = AppState::default();
        state.open_chat_guid = Some("c1".into());
        state.focus = crate::viewmodel::Focus::Composer;
        state.composer_text = "hi".into();
        let mut cache = Cache::open_in_memory().unwrap();
        cache
            .store_chats(&[Chat {
                guid: "c1".into(),
                kind: ChatKind::Direct,
                name: "Alex".into(),
                group_name: None,
                service: "iMessage".into(),
                participants: vec![],
                last_message: None,
                last_activity_ms: 1,
                unread_count: 0,
                archived: false,
            }])
            .unwrap();
        let snap = DataSnapshot::from_cache(
            &cache,
            Some("c1"),
            tm_client::SyncStatus::Connecting,
            false,
            40,
        )
        .unwrap();
        let acts = handle_key(
            &mut state,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Enter,
                crossterm::event::KeyModifiers::empty(),
            ),
            &KeyContext::default(),
        );
        assert!(acts.iter().any(|a| matches!(a, Action::SendMessage { .. })));
        let vm = build_view_model(&state, &snap, 0, 0, true);
        assert!(vm.composer.text.is_empty());
    }
}
