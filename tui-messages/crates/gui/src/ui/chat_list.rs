use egui::{CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};

use tm_client::NoiseFilterMode;
use tm_shell::{Action, AppState, Focus, ViewModel};

use crate::theme::Theme;
use crate::time::format_relative;

use super::helpers::{
    data_row, more_menu, more_menu_item, section_header, tool_button, tool_button_colored,
    unread_pill,
};
use super::one_line;

pub fn show_chat_list(
    ui: &mut Ui,
    vm: &ViewModel,
    state: &mut AppState,
    theme: &Theme,
    focus_filter: &mut bool,
    scroll_selected: bool,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let list_w = ui.available_width();
    ui.set_min_width(list_w);
    ui.set_width(list_w);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(
            RichText::new("Messages")
                .strong()
                .size(20.0)
                .color(theme.text),
        );
        // Priority: filters + open loops stay on the bar.
        let (label, active, tip) = noise_filter_button(state.noise_filter);
        if tool_button_colored(ui, label, theme.accent, theme, active)
            .on_hover_text(tip)
            .clicked()
        {
            state.noise_filter = state.noise_filter.cycle();
            actions.push(Action::PersistNoiseFilter);
            actions.push(Action::ShowToast(state.noise_filter.toast_label().into()));
        }
        if tool_button(ui, "Needs You", theme)
            .on_hover_text("Who is waiting on you (Shift+U)")
            .clicked()
        {
            state.overlay = Some(tm_shell::OverlayState::NeedsYou {
                filter: String::new(),
                selected: 0,
                show_ignored: false,
            });
        }
        if tool_button(ui, "Saved", theme)
            .on_hover_text("Saved messages (V)")
            .clicked()
        {
            actions.push(Action::OpenSavedMessages);
        }
        if tool_button(ui, "Todos", theme)
            .on_hover_text("Message todos (L)")
            .clicked()
        {
            actions.push(Action::OpenTodos);
        }
        if tool_button(ui, "Reminders", theme)
            .on_hover_text("Reminders (@)")
            .clicked()
        {
            actions.push(Action::OpenReminders);
        }
        let spam_label = if vm.spam_count == 0 {
            "Spam".to_string()
        } else {
            format!("Spam {}", vm.spam_count)
        };
        if tool_button_colored(ui, &spam_label, theme.warn, theme, vm.spam_count > 0)
            .on_hover_text("Spam and blocked contacts (Shift+S)")
            .clicked()
        {
            state.overlay = Some(tm_shell::OverlayState::Spam { selected: 0 });
        }
        if !state.agent_pending.is_empty()
            && tool_button_colored(
                ui,
                &format!("Pending {}", state.agent_pending.len()),
                theme.warn,
                theme,
                true,
            )
            .on_hover_text("Agent sends waiting for Approve (Shift+A)")
            .clicked()
        {
            state.overlay = Some(tm_shell::OverlayState::AgentPending { selected: 0 });
        }
        // Spill-over: tone / help.
        more_menu(ui, "chat-list-more-menu", theme, false, |ui| {
            if more_menu_item(ui, "Tone")
                .on_hover_text("Your writing voice — mined from typed sends (Shift+T)")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Tone);
            }
            if more_menu_item(ui, "Help")
                .on_hover_text("Keyboard shortcuts")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Help);
            }
        });
    });
    ui.add_space(10.0);

    Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.hairline))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            let filter = TextEdit::singleline(&mut state.chat_filter)
                .id(egui::Id::new("chat-filter"))
                .hint_text("Search chats")
                .frame(false)
                .desired_width(f32::INFINITY);
            let filter_resp = ui.add(filter);
            if *focus_filter {
                filter_resp.request_focus();
                *focus_filter = false;
            }
            if filter_resp.changed() {
                state.list_cursor = 0;
            }
        });
    ui.add_space(6.0);

    if vm.chats.is_empty() {
        ui.add_space(28.0);
        ui.vertical_centered(|ui| {
            let (title, hint) = if !state.chat_filter.trim().is_empty() {
                (
                    "No matches",
                    "Try another search, or clear the filter with Esc.",
                )
            } else if state.noise_filter == NoiseFilterMode::Hide {
                (
                    "No people chats",
                    "OTP / bank short-codes are hidden. Click People to show everything.",
                )
            } else if state.noise_filter == NoiseFilterMode::Only {
                (
                    "No noise chats",
                    "Only short-code / OTP threads are shown. Click Noise to cycle the filter.",
                )
            } else {
                (
                    "No conversations yet",
                    "Pair with your Mac, then wait for the first sync.",
                )
            };
            ui.label(RichText::new(title).strong().color(theme.text));
            ui.add_space(4.0);
            ui.label(RichText::new(hint).small().color(theme.muted));
        });
        return actions;
    }

    ScrollArea::vertical()
        .id_salt("chat-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (i, row) in vm.chats.iter().enumerate() {
                if vm.favorite_count == 0 && i == 0 {
                    section_header(ui, "Chats", theme);
                } else if i == 0 && vm.favorite_count > 0 {
                    section_header(ui, "Favorites", theme);
                } else if vm.favorite_count > 0 && i == vm.favorite_count {
                    section_header(ui, "Chats", theme);
                }

                let selected = vm.selected_chat == Some(i);
                let response = data_row(ui, ("chat", i), selected, theme, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        avatar(ui, &row.title, theme);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.horizontal(|ui| {
                                let mut title = row.title.clone();
                                if row.favorited {
                                    title = format!("★ {title}");
                                }
                                if row.noise_marked {
                                    title = format!("# {title}");
                                }
                                if let Some(ref needs) = row.needs_you {
                                    title = format!("{} {title}", needs.glyph);
                                }
                                let title_resp = ui.label(
                                    RichText::new(one_line(&title, 26))
                                        .strong()
                                        .size(14.0)
                                        .color(theme.text),
                                );
                                if let Some(ref needs) = row.needs_you {
                                    title_resp.on_hover_text(format!(
                                        "{} · {}",
                                        needs.kind_label, needs.age_label
                                    ));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let when = format_relative(row.last_activity_ms, vm.now_ms);
                                        if !when.is_empty() {
                                            ui.label(
                                                RichText::new(when).size(11.0).color(theme.muted),
                                            );
                                        }
                                    },
                                );
                            });
                            ui.horizontal(|ui| {
                                let prefix = if row.preview_from_me { "You: " } else { "" };
                                let preview = format!("{prefix}{}", row.preview);
                                ui.label(
                                    RichText::new(one_line(&preview, 40))
                                        .size(12.5)
                                        .color(theme.muted),
                                );
                                if row.unread > 0 {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            unread_pill(ui, row.unread, theme);
                                        },
                                    );
                                }
                            });
                        });
                    });
                });
                if response.clicked() {
                    state.list_cursor = i;
                    state.selected_chat_guid = Some(row.guid.clone());
                    state.focus = Focus::Thread;
                    actions.push(Action::OpenChat(row.guid.clone()));
                }
                if scroll_selected && selected {
                    response.scroll_to_me(Some(egui::Align::Center));
                }
            }
            ui.add_space(8.0);
        });
    actions
}

/// Button label for the chat-list noise filter (cycles All → People → Noise).
fn noise_filter_button(mode: NoiseFilterMode) -> (&'static str, bool, &'static str) {
    match mode {
        NoiseFilterMode::All => (
            "All",
            false,
            "Showing every chat. Click to hide OTP / bank noise (n)",
        ),
        NoiseFilterMode::Hide => (
            "People",
            true,
            "Hiding OTP / bank short-codes. Click for noise-only, or All (n)",
        ),
        NoiseFilterMode::Only => (
            "Noise",
            true,
            "Only OTP / bank short-codes. Click to show everyone (n)",
        ),
    }
}

fn avatar(ui: &mut Ui, title: &str, theme: &Theme) {
    let initial = title
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "#".into());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), 18.0, theme.avatar_fill(title));
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(14.0),
        theme.accent_fg,
    );
}
