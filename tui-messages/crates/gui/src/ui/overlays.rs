use egui::{RichText, ScrollArea, TextEdit, Ui};

use tm_proto::Chat;
use tm_shell::state::overlay::quick_switcher_results;
use tm_shell::{Action, AppState, OverlayState};

use crate::theme::Theme;

use super::helpers::{data_row, keybind_footer, modal_card};
use crate::ui::one_line;

const HELP: &str = "\
j / k or arrows    move in the list or the thread
Enter              open the highlighted chat
Enter              send (composer)
Shift+Enter        new line in composer
Attach / drop      attach a file to the open chat
Ctrl+V             paste text, or attach a screenshot from the clipboard
/                  focus chat-list filter
Ctrl+F             search messages (server, fuzzy)
f                  favorite the selection
Shift+F            recipient (Them) facts for this chat
Shift+D            Me dossier — your facts only (add / copy / delete)
n                  cycle noise filter (all / hide / only)
a                  brief AI strip (analyze when turning on)
e                  feel / direction reading
1–3                fill AI reply suggestion
Ctrl-G             critique the draft
Ctrl-K             quick switcher
y                  copy the selected message
Tab                cycle list, thread, composer
Esc                close overlay, clear search, or return to the list
q q                quit
";

pub fn show_overlays(
    ctx: &egui::Context,
    state: &mut AppState,
    chats: &[Chat],
    theme: &Theme,
) -> Vec<Action> {
    let Some(overlay) = state.overlay.clone() else {
        return Vec::new();
    };
    let mut actions = Vec::new();
    let dismiss = match overlay {
        OverlayState::Help => modal_card(ctx, "Keyboard shortcuts", theme, |ui| {
            ui.label(RichText::new(HELP).size(13.0));
            keybind_footer(ui, "Esc closes", theme);
        }),
        OverlayState::DraftReview => modal_card(ctx, "Draft review", theme, |ui| {
            draw_draft(ui, state, theme, &mut actions);
            keybind_footer(ui, "Apply writes the rewrite into the composer", theme);
        }),
        OverlayState::Facts { .. } => modal_card(ctx, "Them · recipient facts", theme, |ui| {
            draw_facts(ui, state, theme, &mut actions);
        }),
        OverlayState::Dossier { .. } => modal_card(ctx, "Me · your dossier", theme, |ui| {
            draw_dossier(ui, state, theme, &mut actions);
        }),
        OverlayState::QuickSwitcher { .. } => modal_card(ctx, "Jump to chat", theme, |ui| {
            draw_switcher(ui, state, chats, theme, &mut actions);
        }),
        OverlayState::NewMessage { .. } => modal_card(ctx, "New message", theme, |ui| {
            ui.label(
                RichText::new("Starting a brand-new thread is still in the terminal client.")
                    .size(13.5),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Open an existing chat from the list, or press Ctrl-K to jump.")
                    .color(theme.muted),
            );
        }),
        OverlayState::MessageSearch => modal_card(ctx, "Search messages", theme, |ui| {
            draw_message_search(ui, state, theme, &mut actions);
        }),
    };
    if dismiss {
        state.overlay = None;
    }
    actions
}

fn draw_message_search(
    ui: &mut Ui,
    state: &mut AppState,
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    let search = &mut state.message_search;
    let resp = ui.add(
        TextEdit::singleline(&mut search.query)
            .id(egui::Id::new("message-search-query"))
            .hint_text("Find in messages…")
            .desired_width(f32::INFINITY),
    );
    if !resp.has_focus() && !search.loading && search.results.is_empty() {
        resp.request_focus();
    }

    ui.add_space(6.0);
    if search.loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Searching…").color(theme.muted));
        });
    } else if let Some(err) = search.error.as_deref() {
        ui.label(RichText::new(err).color(theme.err));
    } else if search.query.trim().is_empty() {
        ui.label(
            RichText::new("Type a phrase, then wait — results come from your Mac.")
                .color(theme.muted),
        );
    } else if search.results.is_empty() {
        ui.label(RichText::new("No matches").color(theme.muted));
    } else {
        let selected = search.selected.min(search.results.len().saturating_sub(1));
        search.selected = selected;
        let results = search.results.clone();
        ScrollArea::vertical()
            .id_salt("message-search-hits")
            .max_height(360.0)
            .show(ui, |ui| {
                for (i, hit) in results.iter().enumerate() {
                    let title = if hit.chat_title.is_empty() {
                        hit.chat_guid.clone()
                    } else {
                        hit.chat_title.clone()
                    };
                    let response = data_row(ui, ("search-hit", i), i == selected, theme, |ui| {
                        ui.label(RichText::new(one_line(&title, 40)).strong().color(theme.text));
                        ui.label(
                            RichText::new(one_line(&hit.snippet, 72))
                                .size(12.5)
                                .color(theme.muted),
                        );
                    });
                    if response.clicked() {
                        state.message_search.selected = i;
                        actions.push(Action::OpenSearchHit {
                            chat_guid: hit.chat_guid.clone(),
                            message_guid: hit.message_guid.clone(),
                        });
                        state.overlay = None;
                        state.focus = tm_shell::Focus::Thread;
                    }
                }
            });
    }
    keybind_footer(ui, "Enter / click opens · Esc closes", theme);
}

fn draw_draft(ui: &mut Ui, state: &AppState, theme: &Theme, actions: &mut Vec<Action>) {
    let review = &state.ai.draft_review;
    if !review.model.is_empty() {
        ui.label(RichText::new(&review.model).small().color(theme.muted));
    }
    if review.loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Reading the draft…");
        });
        return;
    }
    if let Some(err) = review.error.as_deref() {
        ui.label(RichText::new(err).color(theme.err));
        return;
    }
    if let Some(score) = review.score {
        let fit = if review.fit.is_empty() {
            String::new()
        } else {
            format!(" · {}", review.fit)
        };
        ui.label(RichText::new(format!("Score {score}/10{fit}")).strong());
    }
    if !review.summary.is_empty() {
        ui.label(&review.summary);
    }
    for issue in &review.issues {
        ui.label(RichText::new(format!("• {issue}")).color(theme.warn));
    }
    if let Some(rewrite) = review.rewrite.as_deref() {
        ui.separator();
        ui.label(RichText::new("Rewrite").small().color(theme.muted));
        ui.label(rewrite);
        if ui.button("Apply rewrite").clicked() {
            actions.push(Action::ApplyDraftRewrite);
        }
    }
}

/// Fixed row height for virtualized fact lists (category + text + margins).
const FACT_ROW_HEIGHT: f32 = 56.0;

fn draw_facts(ui: &mut Ui, state: &mut AppState, theme: &Theme, actions: &mut Vec<Action>) {
    let Some(guid) = state.open_chat_guid.clone() else {
        ui.label(RichText::new("Open a chat first").color(theme.muted));
        return;
    };
    let facts = tm_shell::ai::load_facts(&guid);
    let filter = match state.overlay.as_ref() {
        Some(OverlayState::Facts { filter, .. }) => filter.clone(),
        _ => String::new(),
    };
    let filtered: Vec<(usize, &tm_shell::ai::FactRecord)> = facts
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            tm_shell::ai::fact_matches_query(&f.text, f.category.as_deref(), &filter)
        })
        .map(|(i, f)| (i, f))
        .collect();

    egui::TopBottomPanel::bottom("facts_footer")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            keybind_footer(
                ui,
                "Click copies · type to filter · j/k move · drag edges to resize",
                theme,
            );
        });

    egui::TopBottomPanel::top("facts_filter")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            let Some(OverlayState::Facts {
                filter, selected, ..
            }) = state.overlay.as_mut()
            else {
                return;
            };
            let before = filter.clone();
            let resp = ui.add(
                TextEdit::singleline(filter)
                    .id(egui::Id::new("facts-filter"))
                    .hint_text("Filter facts…")
                    .desired_width(f32::INFINITY),
            );
            if *filter != before {
                *selected = 0;
            }
            if facts.is_empty() && !resp.has_focus() {
                // keep layout
            }
            ui.add_space(4.0);
            let shown = filtered.len();
            let total = facts.len();
            ui.label(
                RichText::new(if filter.trim().is_empty() {
                    format!("{total} facts")
                } else {
                    format!("Showing {shown} of {total}")
                })
                .size(12.0)
                .color(theme.muted),
            );
            ui.add_space(4.0);
            ui.separator();
        });

    if facts.is_empty() {
        ui.label(
            RichText::new(
                "No recipient facts yet. Run Brief analysis — only facts about them land here.",
            )
            .color(theme.muted),
        );
        return;
    }
    if filtered.is_empty() {
        ui.label(RichText::new("No facts match this filter.").color(theme.muted));
        return;
    }

    let selected = match state.overlay.as_ref() {
        Some(OverlayState::Facts { selected, .. }) => {
            (*selected).min(filtered.len().saturating_sub(1))
        }
        _ => 0,
    };
    if let Some(OverlayState::Facts { selected: slot, .. }) = state.overlay.as_mut() {
        *slot = selected;
    }

    ScrollArea::vertical()
        .id_salt("facts-list")
        .auto_shrink([false, false])
        .show_rows(ui, FACT_ROW_HEIGHT, filtered.len(), |ui, row_range| {
            for row in row_range {
                let (orig_i, fact) = filtered[row];
                let response = data_row(ui, ("fact", orig_i), row == selected, theme, |ui| {
                    ui.set_min_height(FACT_ROW_HEIGHT - 16.0);
                    if let Some(cat) = fact.category.as_deref() {
                        ui.label(RichText::new(cat).small().color(theme.accent));
                    }
                    ui.label(one_line(&fact.text, 160));
                });
                if response.clicked() {
                    if let Some(OverlayState::Facts { selected: slot, .. }) =
                        state.overlay.as_mut()
                    {
                        *slot = row;
                    }
                    actions.push(Action::CopySelectedFact);
                }
            }
        });
}

fn draw_dossier(ui: &mut Ui, state: &mut AppState, theme: &Theme, actions: &mut Vec<Action>) {
    let facts = tm_shell::ai::load_dossier();
    let filter = match state.overlay.as_ref() {
        Some(OverlayState::Dossier { filter, .. }) => filter.clone(),
        _ => String::new(),
    };
    let filtered: Vec<(usize, &tm_shell::ai::DossierFact)> = facts
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            tm_shell::ai::fact_matches_query(&f.text, f.category.as_deref(), &filter)
        })
        .map(|(i, f)| (i, f))
        .collect();

    egui::TopBottomPanel::bottom("dossier_footer")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            keybind_footer(
                ui,
                "Enter adds · click copies · Del deletes · filter above list",
                theme,
            );
        });

    egui::TopBottomPanel::top("dossier_add")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            ui.label(
                RichText::new(
                    "Only facts about you. Kept separate from recipient facts. Used for AI replies and sharing.",
                )
                .size(12.5)
                .color(theme.muted),
            );
            ui.add_space(6.0);
            let (draft, category, filter, selected) = match state.overlay.as_mut() {
                Some(OverlayState::Dossier {
                    draft,
                    category,
                    filter,
                    selected,
                    ..
                }) => (draft, category, filter, selected),
                _ => return,
            };
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(category)
                        .id(egui::Id::new("dossier-cat"))
                        .hint_text("category")
                        .desired_width(100.0),
                );
                let resp = ui.add(
                    TextEdit::singleline(draft)
                        .id(egui::Id::new("dossier-draft"))
                        .hint_text("Add a fact about you…")
                        .desired_width(ui.available_width() - 72.0),
                );
                if ui.button("Add").clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    actions.push(Action::AddDossierFact);
                }
            });
            ui.add_space(6.0);
            let before = filter.clone();
            ui.add(
                TextEdit::singleline(filter)
                    .id(egui::Id::new("dossier-filter"))
                    .hint_text("Filter dossier…")
                    .desired_width(f32::INFINITY),
            );
            if *filter != before {
                *selected = 0;
            }
            ui.add_space(4.0);
            let shown = filtered.len();
            let total = facts.len();
            ui.label(
                RichText::new(if filter.trim().is_empty() {
                    format!("{total} facts")
                } else {
                    format!("Showing {shown} of {total}")
                })
                .size(12.0)
                .color(theme.muted),
            );
            ui.add_space(4.0);
            ui.separator();
        });

    if facts.is_empty() {
        ui.label(
            RichText::new("Empty for now. Add manually, or run Brief/Feel analysis.")
                .color(theme.muted),
        );
        return;
    }
    if filtered.is_empty() {
        ui.label(RichText::new("No facts match this filter.").color(theme.muted));
        return;
    }

    let selected = match state.overlay.as_ref() {
        Some(OverlayState::Dossier { selected, .. }) => {
            (*selected).min(filtered.len().saturating_sub(1))
        }
        _ => 0,
    };
    if let Some(OverlayState::Dossier { selected: slot, .. }) = state.overlay.as_mut() {
        *slot = selected;
    }

    ScrollArea::vertical()
        .id_salt("dossier-list")
        .auto_shrink([false, false])
        .show_rows(ui, FACT_ROW_HEIGHT, filtered.len(), |ui, row_range| {
            for row in row_range {
                let (orig_i, fact) = filtered[row];
                let response = data_row(ui, ("dossier", orig_i), row == selected, theme, |ui| {
                    ui.set_min_height(FACT_ROW_HEIGHT - 16.0);
                    let label = match (fact.category.as_deref(), fact.source) {
                        (Some(c), tm_shell::ai::DossierSource::Manual) => {
                            format!("{c} · manual")
                        }
                        (None, tm_shell::ai::DossierSource::Manual) => "manual".into(),
                        (Some(c), _) => c.to_string(),
                        (None, _) => "ai".into(),
                    };
                    ui.label(RichText::new(label).small().color(theme.accent));
                    ui.label(one_line(&fact.text, 160));
                });
                if response.clicked() {
                    if let Some(OverlayState::Dossier { selected: slot, .. }) =
                        state.overlay.as_mut()
                    {
                        *slot = row;
                    }
                    actions.push(Action::CopySelectedDossierFact);
                }
            }
        });
}

fn draw_switcher(
    ui: &mut Ui,
    state: &mut AppState,
    chats: &[Chat],
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    let Some(OverlayState::QuickSwitcher { query, selected }) = state.overlay.as_mut() else {
        return;
    };
    ui.add(
        TextEdit::singleline(query)
            .id(egui::Id::new("switcher-query"))
            .hint_text("Filter chats")
            .desired_width(f32::INFINITY),
    );
    let query_owned = query.clone();
    let mut selected_idx = *selected;
    let picker = quick_switcher_results(chats, &query_owned, 20);
    if picker.results.is_empty() {
        ui.label(RichText::new("No matches").color(theme.muted));
        return;
    }
    if selected_idx >= picker.results.len() {
        selected_idx = 0;
    }
    if let Some(OverlayState::QuickSwitcher { selected, .. }) = state.overlay.as_mut() {
        *selected = selected_idx;
    }
    ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        for (i, item) in picker.results.iter().enumerate() {
            let response = data_row(ui, ("pick", i), i == selected_idx, theme, |ui| {
                ui.label(RichText::new(one_line(&item.title, 48)).strong());
                ui.label(
                    RichText::new(one_line(&item.subtitle, 48))
                        .small()
                        .color(theme.muted),
                );
            });
            if response.clicked() {
                if let Some(guid) = item.chat_guid.clone() {
                    actions.push(Action::OpenChat(guid));
                    state.overlay = None;
                    state.focus = tm_shell::Focus::Thread;
                } else if let Some(handle) = item.handle.clone() {
                    state.draft_to = Some(handle);
                    state.open_chat_guid = None;
                    state.overlay = None;
                    state.focus = tm_shell::Focus::Composer;
                }
            }
        }
    });
    keybind_footer(ui, "Click a row to open", theme);
}
