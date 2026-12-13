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
    pub const SIDE_MIN: f32 = 180.0;
    pub const SIDE_MAX: f32 = 560.0;

    pub fn clamp(mut self) -> Self {
        self.side_width = self.side_width.clamp(Self::SIDE_MIN, Self::SIDE_MAX);
        self.ai_height = self.ai_height.clamp(110.0, 420.0);
        self
    }

    /// Keep a usable thread pane when the window shrinks.
    pub fn side_width_range(window_width: f32) -> (f32, f32) {
        let min_thread = 280.0;
        let min_side = Self::SIDE_MIN.min(window_width * 0.35).max(140.0);
        let max_side = (window_width - min_thread)
            .clamp(min_side, Self::SIDE_MAX)
            .max(min_side);
        (min_side, max_side)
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

pub const CHATS_PANEL_ID: &str = "chats";

/// Write the *outer* panel width into egui's `PanelState`.
///
/// `SidePanel` loads `state.rect.width()` as the panel width, then stores the
/// *inner* content rect. Copying that inner width back shrinks the panel by
/// the frame margin every frame until `width_range.min`.
pub fn store_side_panel_width(ctx: &egui::Context, width: f32) {
    let id = egui::Id::new(CHATS_PANEL_ID);
    let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 8.0));
    ctx.data_mut(|d| {
        d.insert_persisted(id, egui::containers::panel::PanelState { rect });
    });
}

/// Left-edge X of the chats panel (after top/bottom panels, before this panel).
pub fn chats_panel_left(ctx: &egui::Context) -> f32 {
    ctx.available_rect().left()
}

pub fn dragged_outer_width(
    ctx: &egui::Context,
    panel_left: f32,
    min_side: f32,
    max_side: f32,
) -> Option<f32> {
    let resize_id = egui::Id::new(CHATS_PANEL_ID).with("__resize");
    let resp = ctx.read_response(resize_id)?;
    if !resp.dragged() {
        return None;
    }
    let pos = resp.interact_pointer_pos()?;
    Some((pos.x - panel_left).clamp(min_side, max_side))
}

#[cfg(test)]
mod tests {
    use super::GuiLayout;

    #[test]
    fn narrow_window_keeps_thread_room() {
        let (min_side, max_side) = GuiLayout::side_width_range(700.0);
        assert!(min_side <= max_side);
        assert!(max_side <= 700.0 - 280.0 + 1.0);
        assert!(max_side >= min_side);
        let mut layout = GuiLayout {
            side_width: 480.0,
            ai_height: 180.0,
        };
        layout.side_width = layout.side_width.clamp(min_side, max_side);
        assert!(layout.side_width <= max_side);
    }

    #[test]
    fn wide_window_allows_wide_list() {
        let (_min_side, max_side) = GuiLayout::side_width_range(1400.0);
        assert!(max_side >= 480.0);
    }
}
