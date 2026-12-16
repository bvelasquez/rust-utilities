//! Flatland-inspired layout primitives local to this crate.

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui};

use crate::theme::Theme;

pub fn section_header(ui: &mut Ui, title: &str, theme: &Theme) {
    ui.add_space(10.0);
    ui.label(
        RichText::new(title.to_uppercase())
            .size(11.0)
            .strong()
            .color(theme.muted),
    );
    ui.add_space(4.0);
}

pub fn hairline(ui: &mut Ui, theme: &Theme) {
    let y = ui.cursor().top() + 0.5;
    let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), y..=y);
    ui.painter()
        .hline(rect.x_range(), y, Stroke::new(1.0_f32, theme.hairline));
    ui.add_space(8.0);
}

/// Full-width row with hover + selected tint. Returns a click response.
pub fn data_row(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    selected: bool,
    theme: &Theme,
    add_contents: impl FnOnce(&mut Ui),
) -> egui::Response {
    let id = ui.make_persistent_id(("row", id));
    // Peek hover from previous frame for fill.
    let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let fill = if selected {
        theme.selected
    } else if hovered {
        theme.hover
    } else {
        Color32::TRANSPARENT
    };
    let frame = Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(10, 8))
        .corner_radius(CornerRadius::same(10));
    let prepared = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        add_contents(ui);
    });
    let rect = prepared.response.rect;
    let response = ui.interact(rect, id, Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.5_f32, theme.focus_ring),
            egui::StrokeKind::Outside,
        );
    }
    response
}

pub fn unread_pill(ui: &mut Ui, count: u32, theme: &Theme) {
    if count == 0 {
        return;
    }
    let label = if count > 99 {
        "99+".to_string()
    } else {
        count.to_string()
    };
    let galley = ui.painter().layout_no_wrap(
        label.clone(),
        egui::FontId::proportional(11.0),
        theme.unread_fg,
    );
    let pad_x = 7.0_f32;
    let pad_y = 2.0_f32;
    let size = egui::vec2(galley.size().x + pad_x * 2.0, galley.size().y + pad_y * 2.0)
        .max(egui::vec2(18.0, 18.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(255), theme.unread);
    ui.painter().galley(
        egui::pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        theme.unread_fg,
    );
}

/// Centered card. Returns true when the backdrop or window close button dismisses it.
pub fn modal_card(
    ctx: &egui::Context,
    title: &str,
    theme: &Theme,
    add_contents: impl FnOnce(&mut Ui),
) -> bool {
    let mut dismiss = false;
    let screen = ctx.screen_rect();
    egui::Area::new(egui::Id::new(format!("dim-{title}")))
        .order(egui::Order::Middle)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(168));
            if response.clicked() {
                dismiss = true;
            }
        });

    let mut open = true;
    let frame = Frame::window(&ctx.style())
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.hairline))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(18))
        .shadow(egui::Shadow {
            offset: [0, 10],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(140),
        });
    egui::Window::new(title)
        .open(&mut open)
        .collapsible(false)
        .resizable([true, true])
        .default_size([520.0, 520.0])
        .min_size([380.0, 280.0])
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .order(egui::Order::Foreground)
        .frame(frame)
        .show(ctx, |ui| {
            ui.set_min_size(egui::vec2(360.0, 220.0));
            add_contents(ui);
        });
    dismiss || !open
}

pub fn keybind_footer(ui: &mut Ui, hints: &str, theme: &Theme) {
    ui.add_space(6.0);
    ui.label(RichText::new(hints).size(11.0).color(theme.muted));
}

/// Header / secondary control that reads as a real button (stroke + fill).
pub fn tool_button(ui: &mut Ui, label: &str, theme: &Theme) -> egui::Response {
    tool_button_colored(ui, label, theme.muted, theme, false)
}

/// Like [`tool_button`], with an active (accent-tinted) state.
pub fn tool_button_colored(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    theme: &Theme,
    active: bool,
) -> egui::Response {
    let fill = if active {
        theme.selected
    } else {
        theme.surface
    };
    let stroke = if active {
        Stroke::new(1.0_f32, theme.accent)
    } else {
        Stroke::new(1.0_f32, theme.hairline)
    };
    let text = if active { theme.text } else { color };
    ui.add(
        egui::Button::new(RichText::new(label).size(12.5).color(text))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(8))
            .min_size(egui::vec2(0.0, 26.0)),
    )
}

/// Spill-over menu for secondary toolbar actions. `active` tints the trigger when
/// something inside the menu is currently on (e.g. noise-marked).
///
/// Uses click-outside close + a scroll cap so long menus (Spam/Block near the
/// bottom) stay reachable instead of clipping off the window.
pub fn more_menu(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    theme: &Theme,
    active: bool,
    add_contents: impl FnOnce(&mut Ui),
) {
    let response = tool_button_colored(ui, "More ▾", theme.muted, theme, active)
        .on_hover_text("More actions");
    let popup_id = ui.make_persistent_id(id);
    if response.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
    }
    egui::popup::popup_below_widget(
        ui,
        popup_id,
        &response,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_min_width(176.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .id_salt(("more-menu-scroll", popup_id))
                .max_height(320.0)
                .show(ui, |ui| {
                    add_contents(ui);
                });
        },
    );
}

/// Plain menu row used inside [`more_menu`]. Closes the popup when chosen.
pub fn more_menu_item(ui: &mut Ui, label: &str) -> egui::Response {
    let response = ui.add(
        egui::Button::new(RichText::new(label).size(13.0))
            .frame(false)
            .min_size(egui::vec2(164.0, 26.0)),
    );
    if response.clicked() {
        ui.memory_mut(|mem| mem.close_popup());
    }
    response
}
