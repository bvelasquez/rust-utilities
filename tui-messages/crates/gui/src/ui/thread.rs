use std::collections::HashMap;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};

use tm_shell::media::ThumbStatus;
use tm_shell::{Action, AppState, Bubble, BubbleStatus, Focus, ThreadItem, ViewModel};

use crate::persist::GuiLayout;
use crate::theme::Theme;
use crate::time::{format_clock, format_day};

use super::helpers::{hairline, more_menu, more_menu_item, tool_button, tool_button_colored};
use super::one_line;

#[allow(clippy::too_many_arguments)]
pub fn show_thread(
    ui: &mut Ui,
    vm: &ViewModel,
    state: &mut AppState,
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
    scroll_selected: bool,
    focus_composer: &mut bool,
    layout: &mut GuiLayout,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let Some(thread) = vm.thread.as_ref() else {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("Select a conversation")
                        .size(16.0)
                        .strong()
                        .color(theme.text),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Pick a chat on the left, or press Ctrl-K to jump.")
                        .size(12.5)
                        .color(theme.muted),
                );
            });
        });
        return actions;
    };

    header(
        ui,
        thread.title.as_str(),
        thread.subtitle.as_str(),
        thread.is_group,
        state,
        theme,
        &mut actions,
    );
    if !thread.pinned_strip.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Pinned").size(11.0).color(theme.muted));
            for pin in &thread.pinned_strip {
                let label = one_line(&pin.snippet, 36);
                if ui
                    .small_button(label)
                    .on_hover_text(&pin.snippet)
                    .clicked()
                {
                    actions.push(Action::OpenSavedHit {
                        chat_guid: thread.chat_guid.clone(),
                        message_guid: pin.message_guid.clone(),
                    });
                }
            }
        });
    }
    hairline(ui, theme);

    // Dock composer (and AI) to the bottom first so buttons never clip under the status bar.
    egui::TopBottomPanel::bottom("composer_dock")
        .resizable(false)
        .frame(Frame::NONE)
        .show_inside(ui, |ui| {
            // Gap between AI strip (panel above) and composer.
            if vm.ai_strip.is_some() {
                ui.add_space(12.0);
            }
            actions.extend(show_composer(ui, vm, state, theme, focus_composer));
        });

    if vm.ai_strip.is_some() {
        // Exact height keeps the dock from oscillating every frame when content
        // swaps (loading ↔ brief). Drag still works via the resize grip.
        let ai_resp = egui::TopBottomPanel::bottom("ai_dock")
            .resizable(true)
            .exact_height(layout.ai_height)
            .default_height(layout.ai_height)
            .min_height(110.0)
            .max_height(420.0)
            .frame(Frame::NONE)
            .show_inside(ui, |ui| {
                if let Some(strip) = vm.ai_strip.as_ref() {
                    actions.extend(show_ai_strip(ui, strip, theme));
                }
            });
        let h = ai_resp.response.rect.height().clamp(110.0, 420.0);
        // Only persist meaningful drag deltas — avoid 0.1px feedback loops.
        if (h - layout.ai_height).abs() > 1.5 {
            layout.ai_height = h;
        }
    }

    let stick = state.thread_sel_from_bottom == 0;
    // Per-chat scroll state — sharing one id made the previous chat's offset
    // fight stick-to-bottom on open (visible bounce/jitter).
    let scroll_out = ScrollArea::vertical()
        .id_salt(("thread", thread.chat_guid.as_str()))
        .stick_to_bottom(stick)
        .animated(false)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(4.0);
            // Hide top chrome while stick-to-bottom — prefetch still runs, but a
            // spinner above the viewport used to flash on every chat open.
            if !stick {
                if thread.loading_older {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(
                            RichText::new("Loading earlier messages…")
                                .small()
                                .color(theme.muted),
                        );
                    });
                } else if thread.has_older
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Load earlier").color(theme.muted))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, theme.hairline)),
                        )
                        .clicked()
                {
                    actions.push(Action::LoadOlder(thread.chat_guid.clone()));
                }
            }

            let bubble_count = thread
                .items
                .iter()
                .filter(|it| matches!(it, ThreadItem::Bubble(_)))
                .count();
            let mut seen_bubbles = 0usize;
            for (idx, item) in thread.items.iter().enumerate() {
                match item {
                    ThreadItem::DaySeparator { ms } => {
                        ui.add_space(10.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(format_day(*ms))
                                    .size(11.0)
                                    .strong()
                                    .color(theme.muted),
                            );
                        });
                        ui.add_space(4.0);
                    }
                    ThreadItem::System { text } => {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(text).size(12.0).italics().color(theme.muted));
                        });
                    }
                    ThreadItem::Bubble(bubble) => {
                        let from_bottom = bubble_count.saturating_sub(seen_bubbles + 1);
                        seen_bubbles += 1;
                        let selected = thread.selected_item_index == Some(idx);
                        ui.add_space(4.0);
                        // Never scroll_to_me while stick-to-bottom is on — both
                        // fight and bounce the viewport on first paint.
                        if draw_bubble(
                            ui,
                            bubble,
                            selected,
                            theme,
                            textures,
                            state,
                            &mut actions,
                            scroll_selected && selected && !stick,
                        ) {
                            state.thread_sel_from_bottom = from_bottom;
                            state.focus = Focus::Thread;
                            actions.push(Action::MarkViewed(thread.chat_guid.clone()));
                        }
                    }
                }
            }
            ui.add_space(8.0);
        });

    // Infinite-scroll only when the user has scrolled toward the top.
    // While stick-to-bottom is on, offset.y is often 0 for short threads —
    // treating that as "near top" caused LoadOlder loops (shake/flash).
    if thread.has_older
        && !state.loading_older
        && !stick
        && scroll_out.state.offset.y < 48.0
        && scroll_out.content_size.y > scroll_out.inner_rect.height() + 48.0
    {
        actions.push(Action::LoadOlder(thread.chat_guid.clone()));
    }

    actions
}

fn header(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    is_group: bool,
    state: &mut AppState,
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.vertical(|ui| {
            let max = ((ui.max_rect().width() / 12.0) as usize).clamp(10, 36);
            ui.label(
                RichText::new(one_line(title, max))
                    .strong()
                    .size(17.0)
                    .color(theme.text),
            )
            .on_hover_text(title);
            if !subtitle.is_empty() {
                ui.label(
                    RichText::new(one_line(subtitle, max.saturating_add(8)))
                        .size(12.0)
                        .color(theme.muted),
                );
            }
        });

        // Priority: day-to-day chat actions stay on the bar.
        if tool_button(ui, "Photos", theme)
            .on_hover_text("Photos shared in this chat (Shift+P)")
            .clicked()
        {
            // Always open scoped to the conversation you're viewing.
            state.album.chat_only = true;
            actions.push(Action::OpenAlbum);
        }
        let feel_on =
            state.ai.strip_visible && state.ai.strip_mode == tm_shell::ai::AiStripMode::Feel;
        if tool_button_colored(ui, "Feel", theme.accent, theme, feel_on)
            .on_hover_text("Feel / direction reading (e)")
            .clicked()
        {
            actions.extend(activate_feel_mode(state));
        }
        let ai_on =
            state.ai.strip_visible && state.ai.strip_mode == tm_shell::ai::AiStripMode::Brief;
        let ai_label = if state.ai.strip_visible {
            "AI"
        } else {
            "AI off"
        };
        let ai_hint = if ai_on {
            "Hide brief AI strip (a)"
        } else {
            "Show brief AI analysis (a)"
        };
        if tool_button_colored(ui, ai_label, theme.accent, theme, ai_on)
            .on_hover_text(ai_hint)
            .clicked()
        {
            actions.extend(toggle_ai_strip(state));
        }
        if tool_button(ui, "Ask", theme)
            .on_hover_text("AI Coach — follow up on Brief / Feel (Ctrl+Shift+A)")
            .clicked()
        {
            actions.push(Action::OpenAiCoach);
        }
        let guid = state.open_chat_guid.clone();
        let starred = guid.as_deref().is_some_and(|g| state.is_favorite(g));
        let star = if starred { "★" } else { "☆" };
        let star_color = if starred { theme.favorite } else { theme.muted };
        if tool_button_colored(ui, star, star_color, theme, starred)
            .on_hover_text("Favorite (f)")
            .clicked()
        {
            if let Some(guid) = guid.clone() {
                let on = state.toggle_favorite(&guid);
                actions.push(Action::PersistFavorites);
                actions.push(Action::ShowToast(
                    if on { "Favorited" } else { "Unfavorited" }.into(),
                ));
            }
        }

        // Spill-over: dossier / moderation up top (Spam/Block must stay reachable),
        // then message tools / help.
        let noise_on = guid.as_deref().is_some_and(|g| state.is_noise_marked(g));
        more_menu(ui, "thread-more-menu", theme, noise_on, |ui| {
            if more_menu_item(ui, "Them")
                .on_hover_text("Recipient facts for this chat (Shift+F)")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Facts {
                    selected: 0,
                    filter: String::new(),
                });
            }
            if more_menu_item(ui, "Me")
                .on_hover_text("Your dossier — facts about you only (Shift+D)")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Dossier {
                    selected: 0,
                    draft: String::new(),
                    category: String::new(),
                    filter: String::new(),
                });
            }
            if more_menu_item(ui, "Context")
                .on_hover_text("Private notes for this chat — used by Brief / Feel (Shift+C)")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::ContextNotes {
                    selected: 0,
                    draft: String::new(),
                    when: String::new(),
                    filter: String::new(),
                });
            }
            if more_menu_item(ui, "Ask coach")
                .on_hover_text("Multi-turn follow-up on Brief / Feel (Ctrl+Shift+A)")
                .clicked()
            {
                actions.push(Action::OpenAiCoach);
            }
            if more_menu_item(ui, "Tone")
                .on_hover_text("Your writing voice — mined from typed sends (Shift+T)")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Tone);
            }
            ui.separator();
            let noise_label = if noise_on {
                "Unmark noise"
            } else {
                "Mark as noise"
            };
            if more_menu_item(ui, noise_label)
                .on_hover_text(if noise_on {
                    "Unmark this chat as noise (Shift+N)"
                } else {
                    "Mark this chat as noise — Hide filter (Shift+N)"
                })
                .clicked()
            {
                if let Some(guid) = state.open_chat_guid.clone() {
                    let on = state.toggle_noise(&guid);
                    actions.push(Action::PersistNoiseGuids);
                    actions.push(Action::ShowToast(
                        if on {
                            "Marked as noise"
                        } else {
                            "Unmarked noise"
                        }
                        .into(),
                    ));
                }
            }
            if !is_group {
                if more_menu_item(ui, "Spam")
                    .on_hover_text("Hide this contact as spam")
                    .clicked()
                {
                    actions.push(Action::SetOpenChatMark(tm_proto::MarkStatus::Spam));
                }
                if more_menu_item(ui, "Block")
                    .on_hover_text("Hide this contact as blocked")
                    .clicked()
                {
                    actions.push(Action::SetOpenChatMark(tm_proto::MarkStatus::Blocked));
                }
            }
            ui.separator();
            if more_menu_item(ui, "Save message")
                .on_hover_text("Toggle save on selected message (s)")
                .clicked()
            {
                actions.push(Action::ToggleSaveSelectedMessage);
            }
            if more_menu_item(ui, "Pin message")
                .on_hover_text("Toggle pin on saved message (P)")
                .clicked()
            {
                actions.push(Action::TogglePinSelectedMessage);
            }
            if more_menu_item(ui, "Todo from message")
                .on_hover_text("Add todo from selection (L)")
                .clicked()
            {
                actions.push(Action::AddTodoFromSelected);
            }
            if more_menu_item(ui, "Remind 1h")
                .on_hover_text("Reminder in one hour (H)")
                .clicked()
            {
                actions.push(Action::SetReminderOnSelected {
                    preset: tm_shell::state::ReminderPreset::OneHour,
                });
            }
            if more_menu_item(ui, "Remind tomorrow")
                .on_hover_text("Tomorrow ~9am local (M)")
                .clicked()
            {
                actions.push(Action::SetReminderOnSelected {
                    preset: tm_shell::state::ReminderPreset::TomorrowMorning,
                });
            }
            ui.separator();
            if more_menu_item(ui, "Help")
                .on_hover_text("Keyboard shortcuts (? )")
                .clicked()
            {
                state.overlay = Some(tm_shell::OverlayState::Help);
            }
        });
    });
}

/// Toggle AI strip visibility (TUI `a` parity). Turning on requests brief analysis.
pub fn toggle_ai_strip(state: &mut AppState) -> Vec<Action> {
    if state.ai.strip_visible && state.ai.strip_mode == tm_shell::ai::AiStripMode::Brief {
        state.ai.strip_visible = false;
        return vec![
            Action::PersistAiStripVisible,
            Action::ShowToast("AI strip off".into()),
        ];
    }
    state.ai.strip_visible = true;
    state.ai.strip_mode = tm_shell::ai::AiStripMode::Brief;
    let mut actions = vec![
        Action::PersistAiStripVisible,
        Action::ShowToast("AI brief on".into()),
    ];
    actions.push(Action::RequestAiAnalysis);
    actions
}

/// Show the strip in feel/direction mode and request a reading.
pub fn activate_feel_mode(state: &mut AppState) -> Vec<Action> {
    state.ai.strip_visible = true;
    state.ai.strip_mode = tm_shell::ai::AiStripMode::Feel;
    vec![
        Action::PersistAiStripVisible,
        Action::ShowToast("Feel reading…".into()),
        Action::RequestAiFeel,
    ]
}

fn bubble_radius(from_me: bool) -> CornerRadius {
    if from_me {
        CornerRadius {
            nw: 14,
            ne: 14,
            sw: 14,
            se: 4,
        }
    } else {
        CornerRadius {
            nw: 14,
            ne: 14,
            sw: 4,
            se: 14,
        }
    }
}

fn draw_bubble(
    ui: &mut Ui,
    bubble: &Bubble,
    selected: bool,
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
    state: &mut AppState,
    actions: &mut Vec<Action>,
    scroll_to: bool,
) -> bool {
    let align = if bubble.is_from_me {
        egui::Align::Max
    } else {
        egui::Align::Min
    };
    let fill = if bubble.is_from_me {
        theme.outgoing
    } else {
        theme.incoming
    };
    let fg = if bubble.is_from_me {
        theme.outgoing_fg
    } else {
        theme.text
    };
    let max_w = (ui.available_width() * 0.70).clamp(180.0, 540.0);
    let mut clicked = false;
    ui.with_layout(egui::Layout::top_down(align), |ui| {
        ui.set_width(ui.available_width());
        let mut frame = Frame::new()
            .fill(fill)
            .inner_margin(Margin::symmetric(12, 9))
            .corner_radius(bubble_radius(bubble.is_from_me));
        if selected {
            frame = frame.stroke(Stroke::new(1.5_f32, theme.accent));
        }
        let inner = frame.show(ui, |ui| {
            ui.set_max_width(max_w);
            if let Some(ref rp) = bubble.reply_preview {
                let quote = format!("↩ {} — {}", rp.author_label, rp.snippet);
                let q = ui.add(
                    egui::Label::new(RichText::new(quote).size(12.0).italics().color(theme.muted))
                        .sense(egui::Sense::click()),
                );
                if q.clicked() {
                    state.pending_select_message_guid = Some(rp.parent_guid.clone());
                }
                if q.hovered() {
                    ui.ctx()
                        .set_cursor_icon(egui::CursorIcon::PointingHand);
                    q.on_hover_text("Jump to quoted message");
                }
                ui.add_space(4.0);
            }
            if let Some(sender) = bubble.sender_label.as_deref() {
                ui.label(
                    RichText::new(sender)
                        .size(11.5)
                        .strong()
                        .color(theme.accent),
                );
                ui.add_space(2.0);
            }
            if !bubble.text.trim().is_empty() {
                ui.label(RichText::new(&bubble.text).size(14.0).color(fg));
            }
            clicked |= show_attachment(ui, bubble, selected, theme, textures, state);
            let mut meta = format_clock(bubble.sent_ms);
            if let Some(status) = status_label(&bubble.status) {
                if !meta.is_empty() {
                    meta.push_str(" · ");
                }
                meta.push_str(&status);
            }
            if bubble.edited {
                meta.push_str(" · edited");
            }
            if bubble.saved {
                meta.push_str(" · ★");
            }
            if bubble.pinned_in_chat {
                meta.push_str(" · pin");
            }
            if !meta.is_empty() {
                ui.add_space(3.0);
                let color = if matches!(bubble.status, BubbleStatus::Failed { .. }) {
                    theme.err
                } else {
                    theme.muted
                };
                ui.label(RichText::new(meta).size(11.0).color(color));
            }
        });
        if selected {
            let key = bubble.key.clone();
            let attach_id = bubble.attachment_ids.first().cloned();
            let attach_label = bubble.attachment_label.clone();
            inner.response.context_menu(|ui| {
                if ui.button("Reply").clicked() {
                    actions.push(Action::SetReplyTarget {
                        message_guid: key.clone(),
                    });
                    ui.close_menu();
                }
                if let Some(id) = attach_id {
                    ui.separator();
                    if ui.button("Open file").clicked() {
                        actions.push(Action::OpenAttachmentFile {
                            attachment_id: id.clone(),
                            message_guid: Some(key.clone()),
                        });
                        ui.close_menu();
                    }
                    if ui.button("Show in folder").clicked() {
                        actions.push(Action::RevealAttachmentFile {
                            attachment_id: id.clone(),
                            message_guid: Some(key.clone()),
                        });
                        ui.close_menu();
                    }
                    if ui.button("Save as…").clicked() {
                        actions.push(Action::SaveAttachmentFile {
                            attachment_id: id,
                            message_guid: Some(key),
                            suggested_name: attach_label,
                        });
                        ui.close_menu();
                    }
                }
            });
        }
        if inner.response.interact(egui::Sense::click()).clicked() {
            clicked = true;
        }
        if scroll_to {
            inner.response.scroll_to_me(Some(egui::Align::Center));
        }
        // Tapbacks sit under the bubble as chips (iMessage-style), not inside the text.
        if !bubble.reactions.is_empty() {
            ui.add_space(-6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for r in &bubble.reactions {
                    reaction_chip(ui, r, theme);
                }
            });
            ui.add_space(2.0);
        }
    });
    clicked
}

fn reaction_chip(ui: &mut Ui, reaction: &tm_shell::ReactionChip, theme: &Theme) {
    let glyph = reaction_display_glyph(reaction);
    let label = if reaction.count > 1 {
        format!("{glyph} {}", reaction.count)
    } else {
        glyph
    };
    Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0_f32, theme.hairline))
        .inner_margin(Margin::symmetric(8, 3))
        .corner_radius(CornerRadius::same(255))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(15.0).color(theme.text));
        });
}

/// Prefer glyphs egui's bundled NotoEmoji can draw; keep a text fallback.
fn reaction_display_glyph(reaction: &tm_shell::ReactionChip) -> String {
    match reaction.kind.as_str() {
        "love" => "❤".into(),
        "like" => "👍".into(),
        "dislike" => "👎".into(),
        "laugh" => "😂".into(),
        "emphasis" => "‼".into(),
        "question" => "?".into(),
        other if other.starts_with("emoji:") => {
            let emoji = other.trim_start_matches("emoji:");
            if emoji.is_empty() {
                reaction.glyph.clone()
            } else {
                emoji.to_string()
            }
        }
        _ => {
            // Strip variation selectors that often missing-glyph in monochrome emoji fonts.
            reaction
                .glyph
                .chars()
                .filter(|c| *c != '\u{FE0F}' && *c != '\u{FE0E}')
                .collect()
        }
    }
}

fn show_attachment(
    ui: &mut Ui,
    bubble: &Bubble,
    selected: bool,
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
    state: &AppState,
) -> bool {
    let Some(id) = bubble.attachment_ids.first() else {
        if let Some(label) = bubble.attachment_label.as_deref() {
            ui.label(RichText::new(label).italics().color(theme.muted));
        }
        return false;
    };
    if !bubble.attachment_is_image {
        let label = bubble.attachment_label.as_deref().unwrap_or("Attachment");
        ui.label(RichText::new(label).italics().color(theme.muted));
        return false;
    }
    // Always consume the same slot so decode/select never reflows the thread.
    let slot = if selected {
        egui::vec2(280.0, 220.0)
    } else {
        egui::vec2(240.0, 180.0)
    };
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(slot, egui::Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(10),
        theme.surface,
        Stroke::new(1.0_f32, theme.hairline),
        egui::StrokeKind::Inside,
    );
    if let Some(tex) = textures.get(id) {
        let size = tex.size_vec2();
        let scale = (rect.width() / size.x).min(rect.height() / size.y).min(1.0);
        let draw = size * scale;
        let image_rect = egui::Rect::from_center_size(rect.center(), draw);
        egui::Image::from_texture(tex)
            .maintain_aspect_ratio(true)
            .fit_to_exact_size(draw)
            .corner_radius(CornerRadius::same(10))
            .paint_at(ui, image_rect);
        return false;
    }
    match state.images.get(id) {
        Some(ThumbStatus::Failed(err)) => {
            ui.put(
                rect,
                egui::Label::new(
                    RichText::new(format!("Image failed: {err}"))
                        .small()
                        .color(theme.err),
                ),
            );
        }
        Some(ThumbStatus::Pending) | None if bubble.image_loading || selected => {
            ui.allocate_new_ui(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Loading…").small().color(theme.muted));
                    });
                },
            );
        }
        _ => {
            let label = bubble.attachment_label.as_deref().unwrap_or("Image");
            ui.put(
                rect,
                egui::Label::new(RichText::new(label).italics().color(theme.muted)),
            );
        }
    }
    false
}

fn status_label(status: &BubbleStatus) -> Option<String> {
    match status {
        BubbleStatus::None => None,
        BubbleStatus::Pending => Some("Sending…".into()),
        BubbleStatus::Sent => Some("Sent".into()),
        BubbleStatus::Delivered => Some("Delivered".into()),
        BubbleStatus::Read => Some("Read".into()),
        BubbleStatus::Failed { reason } => {
            let reason = one_line(reason, 80);
            Some(format!("Failed: {reason}"))
        }
    }
}

fn show_ai_strip(ui: &mut Ui, strip: &tm_shell::AiStripView, theme: &Theme) -> Vec<Action> {
    let mut actions = Vec::new();
    // Allocate the full dock rect up front and paint the chrome ourselves.
    // egui::Frame shrink-wraps to header text when summary/replies are empty.
    let size = egui::vec2(ui.available_width(), ui.available_height().max(80.0));
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let radius = CornerRadius::same(10);
    ui.painter().rect(
        rect,
        radius,
        theme.ai_bg,
        Stroke::new(1.0_f32, theme.hairline),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(egui::vec2(14.0, 12.0));
    ui.allocate_new_ui(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.horizontal(|ui| {
                let title = if strip.mode_label.is_empty() {
                    "AI".to_string()
                } else {
                    format!("AI · {}", strip.mode_label)
                };
                ui.label(RichText::new(title).strong().size(14.0).color(theme.accent));
                ui.label(
                    RichText::new("drag edge to resize")
                        .size(11.0)
                        .color(theme.muted),
                );
                if strip.loading {
                    ui.spinner();
                    let loading = if strip.mode_label == "Feel" {
                        "Reading feel…"
                    } else {
                        "Analyzing…"
                    };
                    ui.label(RichText::new(loading).size(13.0).color(theme.muted));
                }
            });
            if let Some(pace) = strip.pace_alert.as_deref() {
                ui.add_space(4.0);
                ui.label(RichText::new(pace).size(12.5).color(theme.warn));
            }
            ui.add_space(6.0);

            // Dock suggestion chips first so the summary ScrollArea can't eat their space.
            if !strip.suggested_replies.is_empty() {
                egui::TopBottomPanel::bottom("ai_replies")
                    .resizable(false)
                    .frame(Frame::NONE)
                    .show_inside(ui, |ui| {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                            for reply in &strip.suggested_replies {
                                let label = one_line(reply, 48);
                                let button = egui::Button::new(
                                    RichText::new(label).size(13.0).color(theme.text),
                                )
                                .fill(theme.ai_chip)
                                .corner_radius(CornerRadius::same(255));
                                if ui.add(button).on_hover_text(reply).clicked() {
                                    actions.push(Action::FillComposer(reply.clone()));
                                }
                            }
                        });
                    });
            }

            if let Some(hint) = strip.setup_hint.as_deref() {
                ui.label(RichText::new(hint).size(14.0).color(theme.warn));
            } else if let Some(err) = strip.error.as_deref() {
                ui.label(RichText::new(err).size(14.0).color(theme.err));
            } else if !strip.summary.is_empty() {
                ScrollArea::vertical()
                    .id_salt("ai-summary")
                    .stick_to_bottom(true)
                    .animated(false)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for (i, block) in summary_blocks(&strip.summary).into_iter().enumerate() {
                            if i > 0 {
                                ui.add_space(12.0);
                            }
                            ui.label(RichText::new(block).size(15.5).color(theme.text));
                        }
                        ui.add_space(4.0);
                    });
            }
        },
    );
    actions
}

/// Split AI summary into readable blocks (blank lines or bullet beats).
fn summary_blocks(summary: &str) -> Vec<String> {
    let normalized = tm_shell::ai::normalize_model_text(summary);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    let mut para = String::new();
    for raw in trimmed.lines() {
        // A single physical line may still jam several "* beat" segments together.
        for line in split_inline_beats(raw.trim()) {
            if line.is_empty() {
                if !para.is_empty() {
                    blocks.push(std::mem::take(&mut para));
                }
                continue;
            }
            let bullet = line.starts_with("* ")
                || line.starts_with("- ")
                || line.starts_with("• ")
                || line.starts_with('*')
                || line.starts_with('•');
            if bullet {
                if !para.is_empty() {
                    blocks.push(std::mem::take(&mut para));
                }
                let body = line
                    .trim_start_matches(['*', '-', '•'])
                    .trim_start()
                    .to_string();
                if !body.is_empty() {
                    blocks.push(body);
                }
            } else if para.is_empty() {
                para = line.to_string();
            } else {
                para.push(' ');
                para.push_str(&line);
            }
        }
    }
    if !para.is_empty() {
        blocks.push(para);
    }
    if blocks.is_empty() {
        vec![trimmed.to_string()]
    } else {
        blocks
    }
}

/// Split `"intro. * Beat * Beat2"` style lines into separate chunks.
fn split_inline_beats(line: &str) -> Vec<String> {
    if line.is_empty() {
        return vec![String::new()];
    }
    // Fast path: already a single beat or plain prose.
    if !line.contains(" * ") && !line.contains(" • ") {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(idx) = rest.find(" * ").or_else(|| rest.find(" • ")) {
        let (head, tail) = rest.split_at(idx);
        let head = head.trim();
        if !head.is_empty() {
            out.push(head.to_string());
        }
        rest = tail.trim_start();
    }
    let rest = rest.trim();
    if !rest.is_empty() {
        out.push(rest.to_string());
    }
    if out.is_empty() {
        vec![line.to_string()]
    } else {
        out
    }
}

fn show_composer(
    ui: &mut Ui,
    vm: &ViewModel,
    state: &mut AppState,
    theme: &Theme,
    focus_composer: &mut bool,
) -> Vec<Action> {
    let mut actions = Vec::new();
    Frame::new()
        .fill(theme.composer_bg)
        .stroke(Stroke::new(1.0_f32, theme.hairline))
        .inner_margin(Margin::symmetric(12, 10))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            if let Some(ref banner) = vm.composer.reply_banner {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "↩ Replying to {} — {}",
                            banner.author_label, banner.snippet
                        ))
                        .size(12.0)
                        .color(theme.muted)
                        .italics(),
                    );
                    if ui
                        .small_button("✕")
                        .on_hover_text("Cancel reply")
                        .clicked()
                    {
                        actions.push(Action::ClearReplyTarget);
                    }
                });
                ui.add_space(4.0);
            }
            let editor = TextEdit::multiline(&mut state.composer_text)
                .id(egui::Id::new("composer"))
                .desired_rows(2)
                .hint_text(if vm.composer.placeholder.is_empty() {
                    "Write a message"
                } else {
                    vm.composer.placeholder.as_str()
                })
                .frame(false)
                .desired_width(f32::INFINITY)
                .interactive(vm.composer.enabled);
            let response = ui.add(editor);
            if *focus_composer {
                response.request_focus();
                *focus_composer = false;
            }
            if response.changed() {
                state.composer_cursor = state.composer_text.chars().count();
                state.focus = Focus::Composer;
                state.note_composer_if_blank();
            }
            if response.has_focus() {
                state.focus = Focus::Composer;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let can_send = vm.composer.enabled && !state.composer_text.trim().is_empty();
                if ui
                    .add_enabled(
                        can_send,
                        egui::Button::new(RichText::new("Send").strong().color(theme.accent_fg))
                            .fill(theme.accent)
                            .corner_radius(CornerRadius::same(8))
                            .min_size(egui::vec2(72.0, 28.0)),
                    )
                    .clicked()
                {
                    actions.extend(queue_send(state, None));
                }
                ui.add_enabled_ui(can_send, |ui| {
                    let response = ui
                        .add(
                            egui::Button::new(RichText::new("Later ▾").color(theme.text))
                                .fill(theme.surface)
                                .stroke(Stroke::new(1.0_f32, theme.hairline))
                                .corner_radius(CornerRadius::same(8)),
                        )
                        .on_hover_text("Schedule send on the Mac (tmd)");
                    let popup_id = ui.make_persistent_id("composer-later-menu");
                    if response.clicked() {
                        ui.memory_mut(|mem| mem.toggle_popup(popup_id));
                    }
                    egui::popup::popup_below_widget(
                        ui,
                        popup_id,
                        &response,
                        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                        |ui| {
                            ui.set_min_width(168.0);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (label, at) in crate::time::later_presets() {
                                if more_menu_item(ui, label).clicked() {
                                    actions.extend(queue_send(state, Some(at)));
                                }
                            }
                        },
                    );
                });
                if ui
                    .add_enabled(
                        vm.composer.enabled && state.open_chat_guid.is_some(),
                        egui::Button::new(RichText::new("Attach").color(theme.text))
                            .fill(theme.surface)
                            .stroke(Stroke::new(1.0_f32, theme.hairline))
                            .corner_radius(CornerRadius::same(8)),
                    )
                    .on_hover_text("Attach a file from disk (or drag & drop)")
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter(
                            "Images",
                            &["png", "jpg", "jpeg", "gif", "webp", "heic", "heif"],
                        )
                        .add_filter("All files", &["*"])
                        .pick_file()
                    {
                        actions.push(Action::AttachFile(path.display().to_string()));
                    }
                }
                if ui
                    .add_enabled(
                        vm.composer.enabled && state.open_chat_guid.is_some(),
                        egui::Button::new(RichText::new("Paste").color(theme.text))
                            .fill(theme.surface)
                            .stroke(Stroke::new(1.0_f32, theme.hairline))
                            .corner_radius(CornerRadius::same(8)),
                    )
                    .on_hover_text("Ctrl+V — paste text or a screenshot from the clipboard")
                    .clicked()
                {
                    actions.push(Action::PasteClipboard);
                }
                if ui
                    .add_enabled(
                        vm.composer.enabled,
                        egui::Button::new(RichText::new("Critique").color(theme.text))
                            .fill(theme.surface)
                            .stroke(Stroke::new(1.0_f32, theme.hairline))
                            .corner_radius(CornerRadius::same(8)),
                    )
                    .on_hover_text("Ctrl-G — critique this draft")
                    .clicked()
                {
                    actions.push(Action::RequestDraftCritique);
                }
                if ui
                    .add_enabled(
                        state.open_chat_guid.is_some(),
                        egui::Button::new(RichText::new("Reply").color(theme.text))
                            .fill(theme.surface)
                            .stroke(Stroke::new(1.0_f32, theme.hairline))
                            .corner_radius(CornerRadius::same(8)),
                    )
                    .on_hover_text("Reply to selected message (T)")
                    .clicked()
                {
                    if let Some(guid) = selected_bubble_key_vm(vm) {
                        actions.push(Action::SetReplyTarget {
                            message_guid: guid,
                        });
                    }
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Copy").color(theme.muted))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                    )
                    .on_hover_text("Copy selected message")
                    .clicked()
                {
                    actions.push(Action::CopySelectedMessage);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("Enter send · Shift+Enter newline · Ctrl+V paste/screenshot")
                            .size(11.0)
                            .color(theme.muted),
                    );
                });
            });
        });
    actions
}

fn selected_bubble_key_vm(vm: &ViewModel) -> Option<String> {
    let thread = vm.thread.as_ref()?;
    let idx = thread.selected_item_index?;
    match thread.items.get(idx)? {
        ThreadItem::Bubble(b) => Some(b.key.clone()),
        _ => None,
    }
}

pub fn queue_send(state: &mut AppState, send_at_ms: Option<i64>) -> Vec<Action> {
    let body = state.composer_text.trim().to_string();
    if body.is_empty() {
        return Vec::new();
    }
    let text = if let Some(ref rt) = state.reply_target {
        tm_shell::state::prepend_soft_quote(&body, rt)
    } else {
        body
    };
    state.reply_target = None;
    let target = if let Some(guid) = state.open_chat_guid.clone() {
        tm_client::SendTarget::Chat(guid)
    } else if let Some(to) = state.draft_to.clone() {
        tm_client::SendTarget::To(to)
    } else {
        return vec![Action::ShowToast("Open a chat first".into())];
    };
    state.composer_text.clear();
    state.composer_cursor = 0;
    vec![Action::SendMessage {
        target,
        text,
        send_at_ms,
    }]
}

#[cfg(test)]
mod tests {
    use super::{reaction_display_glyph, summary_blocks};

    #[test]
    fn splits_bullet_beats() {
        let blocks = summary_blocks("* one topic\n* two topic\n\nClosing note.");
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], "one topic");
        assert_eq!(blocks[1], "two topic");
        assert_eq!(blocks[2], "Closing note.");
    }

    #[test]
    fn splits_literal_escaped_newlines() {
        let blocks =
            summary_blocks("Intro logistics.\\n* Marcus is the hub.\\n* Best message about pets.");
        assert_eq!(blocks.len(), 3);
        assert!(blocks[0].contains("Intro logistics"));
        assert_eq!(blocks[1], "Marcus is the hub.");
        assert_eq!(blocks[2], "Best message about pets.");
    }

    #[test]
    fn reaction_glyphs_prefer_simple_forms() {
        let love = tm_shell::ReactionChip {
            kind: "love".into(),
            glyph: "❤️".into(),
            count: 1,
        };
        assert_eq!(reaction_display_glyph(&love), "❤");
        let custom = tm_shell::ReactionChip {
            kind: "emoji:🎉".into(),
            glyph: "🎉".into(),
            count: 2,
        };
        assert_eq!(reaction_display_glyph(&custom), "🎉");
    }
}
