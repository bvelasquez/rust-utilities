use tm_client::{NoiseFilterMode, SyncStatus};

use crate::viewmodel::Focus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayState {
    QuickSwitcher { query: String, selected: usize },
    NewMessage { to_input: String, selected: usize },
    Help,
}

#[derive(Debug, Clone)]
pub struct AppState {
    pub focus: Focus,
    pub selected_chat_guid: Option<String>,
    pub list_cursor: usize,
    pub chat_filter: String,
    pub filter_active: bool,
    /// Hide / only-show short-code OTP & bank chats in the list.
    pub noise_filter: NoiseFilterMode,
    pub open_chat_guid: Option<String>,
    pub scroll_from_bottom: usize,
    /// Selected bubble in the open thread: 0 = newest message, 1 = one older, …
    pub thread_sel_from_bottom: usize,
    pub composer_text: String,
    pub composer_cursor: usize,
    pub overlay: Option<OverlayState>,
    pub toast: Option<(String, i64)>,
    pub sync_status: SyncStatus,
    pub loading_older: bool,
    pub quit_armed: bool,
    pub draft_to: Option<String>,
    /// For double-click → copy on a thread bubble.
    pub last_click_ms: i64,
    pub last_click_item: Option<usize>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            focus: Focus::ChatList,
            selected_chat_guid: None,
            list_cursor: 0,
            chat_filter: String::new(),
            filter_active: false,
            noise_filter: NoiseFilterMode::default(),
            open_chat_guid: None,
            scroll_from_bottom: 0,
            thread_sel_from_bottom: 0,
            composer_text: String::new(),
            composer_cursor: 0,
            overlay: None,
            toast: None,
            sync_status: SyncStatus::Connecting,
            loading_older: false,
            quit_armed: false,
            draft_to: None,
            last_click_ms: 0,
            last_click_item: None,
        }
    }
}

impl AppState {
    pub fn clear_toast_if_expired(&mut self, now_ms: i64) {
        if let Some((_, exp)) = self.toast {
            if now_ms >= exp {
                self.toast = None;
            }
        }
    }
}
