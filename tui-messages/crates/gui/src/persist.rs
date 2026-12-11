//! Session UI geometry persisted via eframe storage.

use serde::{Deserialize, Serialize};

pub const STORAGE_KEY: &str = "tm_gui_layout";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct GuiLayout {
    /// Left chat-list panel width in points.
    pub side_width: f32,
    /// AI strip height in points (resizable).
    pub ai_height: f32,
}

impl Default for GuiLayout {
    fn default() -> Self {
        Self {
            side_width: 300.0,
            ai_height: 180.0,
        }
    }
}

impl GuiLayout {
    pub fn clamp(mut self) -> Self {
        self.side_width = self.side_width.clamp(220.0, 480.0);
        self.ai_height = self.ai_height.clamp(110.0, 420.0);
        self
    }

    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        storage
            .and_then(|s| eframe::get_value::<GuiLayout>(s, STORAGE_KEY))
            .unwrap_or_default()
            .clamp()
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, STORAGE_KEY, &self.clamp());
    }
}
