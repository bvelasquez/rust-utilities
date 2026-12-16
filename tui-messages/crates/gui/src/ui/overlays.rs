use std::collections::HashMap;

use egui::{RichText, ScrollArea, TextEdit, Ui};

use tm_proto::{Chat, ContactMark, MarkStatus};
use tm_shell::media::ThumbStatus;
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
f                  favorite the selection (chat)
V / L / @          Saved messages / Todos / Reminders
s / p (thread)     save / pin selected message
d / H / M          todo from selection / remind 1h / tomorrow 9am
T / Reply          soft-quote reply to selected message
Later ▾            schedule send (15m…Monday 9am)
Shift+F            recipient (Them) facts for this chat
Shift+D            Me dossier — your facts only (add / copy / delete)
Shift+C            chat context notes for AI Brief / Feel (this thread)
Ask / Ctrl+Shift+A AI Coach — multi-turn follow-up on Brief / Feel
Shift+T / Tone     writing-voice profile (mined from typed sends)
Shift+U / Needs You kinds + age + snooze; list glyphs ! … ~
Shift+A            agent sends waiting for Approve
Shift+N / Noise    mark or unmark this chat as noise
Shift+S / Spam     spam and blocked contacts
S / B in tm        mark the open direct chat spam or blocked
Shift+P            photos shared in this chat (toggle All inside)
o / Save as…       open photo externally · save a copy (Photos lightbox)
n / People btn     cycle noise filter (all / people / noise-only)
[ ]                cycle Ready Replies · Ctrl/Cmd+Y use · Ctrl/Cmd+X discard
a                  brief AI strip (analyze when turning on)
e                  feel / direction reading
Ask                coach chat about Brief / Feel (Ctrl+Shift+A)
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
    marks: &[ContactMark],
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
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
        OverlayState::AiCoach => {
            let title = {
                let mode = state.ai.coach.mode.label();
                state
                    .open_chat_guid
                    .as_deref()
                    .map(|_| format!("Coach · {mode}"))
                    .unwrap_or_else(|| "Coach".into())
            };
            modal_card(ctx, &title, theme, |ui| {
                draw_ai_coach(ui, state, theme, &mut actions);
            })
        }
        OverlayState::Facts { .. } => modal_card(ctx, "Them · recipient facts", theme, |ui| {
            draw_facts(ui, state, theme, &mut actions);
        }),
        OverlayState::Dossier { .. } => modal_card(ctx, "Me · your dossier", theme, |ui| {
            draw_dossier(ui, state, theme, &mut actions);
        }),
        OverlayState::ContextNotes { .. } => {
            let title = state
                .open_chat_guid
                .as_deref()
                .map(|_| "Context · this chat")
                .unwrap_or("Context");
            modal_card(ctx, title, theme, |ui| {
                draw_context_notes(ui, state, theme, &mut actions);
            })
        }
        OverlayState::QuickSwitcher { .. } => modal_card(ctx, "Jump to chat", theme, |ui| {
            let inbox = tm_shell::state::marks::inbox_chats(chats, marks);
            draw_switcher(ui, state, &inbox, theme, &mut actions);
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
        OverlayState::Album => {
            let title = if state.album.chat_only {
                state
                    .album
                    .entries
                    .first()
                    .map(|e| format!("Photos · {}", e.chat_title))
                    .or_else(|| {
                        state
                            .album
                            .chat_guid
                            .as_ref()
                            .map(|_| "Photos · this chat".into())
                    })
                    .unwrap_or_else(|| "Photos · this chat".into())
            } else {
                "Photos · all chats".into()
            };
            modal_card(ctx, &title, theme, |ui| {
                draw_album(ui, state, theme, textures, &mut actions);
            })
        }
        OverlayState::NeedsYou { .. } => modal_card(ctx, "Needs You", theme, |ui| {
            let inbox = tm_shell::state::marks::inbox_chats(chats, marks);
            draw_needs_you(ui, state, &inbox, theme, &mut actions);
        }),
        OverlayState::Spam { .. } => modal_card(ctx, "Spam & blocked", theme, |ui| {
            draw_spam(ui, state, chats, marks, theme, &mut actions);
        }),
        OverlayState::AgentPending { .. } => modal_card(ctx, "Agent pending", theme, |ui| {
            draw_agent_pending(ui, state, chats, theme, &mut actions);
        }),
        OverlayState::Tone => modal_card(ctx, "Tone profile", theme, |ui| {
            draw_tone_editor(ui, theme, &mut actions);
            keybind_footer(ui, "Esc closes", theme);
        }),
        OverlayState::SavedMessages { .. } => modal_card(ctx, "Saved messages", theme, |ui| {
            draw_saved_messages(ui, state, theme, &mut actions);
        }),
        OverlayState::Todos { .. } => modal_card(ctx, "Todos", theme, |ui| {
            draw_todos(ui, state, theme, &mut actions);
        }),
        OverlayState::Reminders { .. } => modal_card(ctx, "Reminders", theme, |ui| {
            draw_reminders(ui, state, theme, &mut actions);
        }),
    };
    if dismiss {
        state.overlay = None;
    }
    actions
}

const TONE_KEYS: &[&str] = tm_shell::ai::TONE_KEYS;

fn draw_tone_editor(ui: &mut Ui, theme: &Theme, actions: &mut Vec<Action>) {
    let profile = tm_shell::ai::load_tone();
    ui.label(
        RichText::new("Voice mined from your typed sends. Overrides shape AI suggestions.")
            .size(13.5)
            .color(theme.muted),
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "Samples: {}  ·  {}",
                profile.sample_count,
                if profile.mining_paused {
                    "mining paused"
                } else {
                    "mining on"
                }
            ))
            .color(theme.text),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button("Backfill from cache")
                .on_hover_text("Pull recent texts you sent from the local sync cache")
                .clicked()
            {
                actions.push(Action::BackfillTone { limit: 40 });
            }
            if ui
                .button(if profile.mining_paused {
                    "Resume mining"
                } else {
                    "Pause mining"
                })
                .clicked()
            {
                let _ = tm_shell::ai::set_mining_paused(!profile.mining_paused);
            }
            if ui.button("Clear overrides").clicked() {
                let _ = tm_shell::ai::clear_overrides();
            }
            if ui.button("Reset mined").clicked() {
                let _ = tm_shell::ai::reset_mined();
            }
            if ui.button("Delete samples").clicked() {
                let _ = tm_shell::ai::delete_samples();
            }
        });
    });
    ui.add_space(8.0);
    ui.label(
        RichText::new("Dimensions (mined, unless an override is set)")
            .strong()
            .color(theme.text),
    );
    ui.add_space(4.0);
    for key in TONE_KEYS {
        let mined = tm_shell::ai::dimension_str(&profile.dimensions, key);
        let over = tm_shell::ai::override_str(&profile.manual_overrides, key);
        let line = if over.is_empty() {
            if mined.is_empty() {
                format!("{key}: —")
            } else {
                format!("{key}: {mined}")
            }
        } else {
            format!("{key}: {over}  (override)")
        };
        ui.label(RichText::new(line).size(12.5).color(theme.text));
    }
    if !profile.examples.is_empty() {
        ui.add_space(6.0);
        ui.label(
            RichText::new("Recent typed samples")
                .strong()
                .color(theme.text),
        );
        for sample in profile.examples.iter().rev().take(4) {
            ui.label(
                RichText::new(one_line(&sample.text, 96))
                    .size(12.0)
                    .color(theme.muted),
            );
        }
    }
    ui.add_space(8.0);
    ui.label(RichText::new("Manual overrides").strong().color(theme.text));
    ui.add_space(4.0);
    let key_id = egui::Id::new("tone_override_key");
    let draft_id = egui::Id::new("tone_override_draft");
    let mut selected_key = ui.ctx().data_mut(|d| {
        d.get_temp_mut_or_insert_with(key_id, || TONE_KEYS[0].to_string())
            .clone()
    });
    let mut draft = ui
        .ctx()
        .data_mut(|d| d.get_temp_mut_or_insert_with(draft_id, String::new).clone());
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("tone-key")
            .selected_text(&selected_key)
            .show_ui(ui, |ui| {
                for key in TONE_KEYS {
                    if ui.selectable_label(selected_key == *key, *key).clicked() {
                        selected_key = (*key).to_string();
                    }
                }
            });
        ui.add(
            TextEdit::singleline(&mut draft)
                .id(egui::Id::new("tone-override-value"))
                .hint_text("Override value…")
                .desired_width(280.0),
        );
        if ui.button("Set").clicked() {
            let _ = tm_shell::ai::set_override(&selected_key, &draft);
            draft.clear();
        }
    });
    ui.ctx().data_mut(|d| {
        *d.get_temp_mut_or_insert_with(key_id, || TONE_KEYS[0].to_string()) = selected_key;
        *d.get_temp_mut_or_insert_with(draft_id, String::new) = draft;
    });
    ui.add_space(8.0);
    let block = tm_shell::ai::tone_prompt_block();
    ui.label(
        RichText::new("Effective (for AI prompts)")
            .strong()
            .color(theme.text),
    );
    ui.add_space(4.0);
    ScrollArea::vertical()
        .id_salt("tone-effective")
        .max_height(200.0)
        .show(ui, |ui| {
            for line in block.lines().filter(|l| !l.trim().is_empty()) {
                ui.label(RichText::new(line.trim()).color(theme.muted).size(12.5));
            }
        });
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
                        ui.label(
                            RichText::new(one_line(&title, 40))
                                .strong()
                                .color(theme.text),
                        );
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

fn draw_ai_coach(ui: &mut Ui, state: &mut AppState, theme: &Theme, actions: &mut Vec<Action>) {
    if state.open_chat_guid.is_none() {
        ui.label(
            RichText::new("Open a chat first — Coach follows up on that thread's Brief or Feel.")
                .color(theme.muted),
        );
        return;
    }

    egui::TopBottomPanel::bottom("coach_footer")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            keybind_footer(
                ui,
                "Ctrl+Enter sends · Clear resets · Save note feeds Brief/Feel · Esc closes",
                theme,
            );
        });

    egui::TopBottomPanel::bottom("coach_compose")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            ui.separator();
            ui.add_space(4.0);
            let loading = state.ai.coach.loading;
            let draft = &mut state.ai.coach.draft;
            let resp = ui.add(
                TextEdit::multiline(draft)
                    .id(egui::Id::new("ai-coach-draft"))
                    .hint_text("Ask about this reading, push back, or add private context…")
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            if !loading && !resp.has_focus() && state.ai.coach.turns.len() <= 2 {
                resp.request_focus();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let can_send = !loading && !state.ai.coach.draft.trim().is_empty();
                if ui
                    .add_enabled(
                        can_send,
                        egui::Button::new(RichText::new("Send").strong().color(theme.accent_fg))
                            .fill(theme.accent),
                    )
                    .clicked()
                    || (can_send
                        && resp.has_focus()
                        && ui.input(|i| {
                            i.key_pressed(egui::Key::Enter)
                                && (i.modifiers.command || i.modifiers.ctrl)
                        }))
                {
                    actions.push(Action::SendAiCoach);
                }
                if ui
                    .add_enabled(
                        !loading,
                        egui::Button::new(RichText::new("Clear").color(theme.text))
                            .fill(theme.surface),
                    )
                    .on_hover_text("Reset coach transcript for this chat")
                    .clicked()
                {
                    actions.push(Action::ClearAiCoach);
                }
                let has_assistant = state.ai.coach.last_assistant_text().is_some();
                if ui
                    .add_enabled(
                        has_assistant && !loading,
                        egui::Button::new(RichText::new("Save as note").color(theme.text))
                            .fill(theme.surface),
                    )
                    .on_hover_text("Save the last coach reply as a private context note")
                    .clicked()
                {
                    actions.push(Action::SaveCoachAsContext);
                }
                if loading {
                    ui.spinner();
                    ui.label(RichText::new("Thinking…").color(theme.muted));
                }
            });
            ui.add_space(4.0);
        });

    ui.label(
        RichText::new(format!(
            "Follow-up on the {} reading — advisory only. Save durable bits as context notes; re-run Brief/Feel to refresh the strip.",
            state.ai.coach.mode.label()
        ))
        .size(12.5)
        .color(theme.muted),
    );
    ui.add_space(6.0);

    if let Some(err) = state.ai.coach.error.as_deref() {
        ui.label(RichText::new(err).color(theme.err));
        ui.add_space(4.0);
    }

    let turns: Vec<(bool, String)> = state
        .ai
        .coach
        .turns
        .iter()
        .skip(2)
        .filter(|t| t.role == "user" || t.role == "assistant")
        .map(|t| (t.role == "user", t.content.clone()))
        .collect();

    if turns.is_empty() && !state.ai.coach.loading {
        ui.label(
            RichText::new(
                "Ask anything about this reading — motives, timing, what to say, or context the texts omit.",
            )
            .color(theme.muted),
        );
        return;
    }

    ScrollArea::vertical()
        .id_salt("ai-coach-turns")
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (is_user, text) in &turns {
                let (label, fill) = if *is_user {
                    ("You", theme.outgoing)
                } else {
                    ("Coach", theme.incoming)
                };
                egui::Frame::new()
                    .fill(fill)
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() * 0.92);
                        ui.label(RichText::new(label).small().color(theme.muted));
                        ui.label(RichText::new(text).color(theme.text));
                    });
                ui.add_space(8.0);
            }
        });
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
        .filter(|(_, f)| tm_shell::ai::fact_matches_query(&f.text, f.category.as_deref(), &filter))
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
                    if let Some(OverlayState::Facts { selected: slot, .. }) = state.overlay.as_mut()
                    {
                        *slot = row;
                    }
                    actions.push(Action::CopySelectedFact);
                }
            }
        });
}

fn draw_context_notes(ui: &mut Ui, state: &mut AppState, theme: &Theme, actions: &mut Vec<Action>) {
    let Some(guid) = state.open_chat_guid.clone() else {
        ui.label(
            RichText::new("Open a chat first — context notes are per conversation.")
                .color(theme.muted),
        );
        return;
    };
    let notes = tm_shell::ai::load_context_notes(&guid);
    let filter = match state.overlay.as_ref() {
        Some(OverlayState::ContextNotes { filter, .. }) => filter.clone(),
        _ => String::new(),
    };
    let filtered: Vec<(usize, &tm_shell::ai::ContextNote)> = notes
        .iter()
        .enumerate()
        .filter(|(_, n)| tm_shell::ai::fact_matches_query(&n.text, n.when.as_deref(), &filter))
        .map(|(i, n)| (i, n))
        .collect();

    egui::TopBottomPanel::bottom("context_footer")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            keybind_footer(
                ui,
                "Enter adds · click copies · Del deletes · used by Brief / Feel / Ctrl-G",
                theme,
            );
        });

    egui::TopBottomPanel::top("context_add")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            ui.label(
                RichText::new(
                    "Private notes for this thread only — situation, stakes, what a moment meant. \
                     AI uses them as ground truth; they are never sent as messages.",
                )
                .size(12.5)
                .color(theme.muted),
            );
            ui.add_space(6.0);
            let (draft, when, filter, selected) = match state.overlay.as_mut() {
                Some(OverlayState::ContextNotes {
                    draft,
                    when,
                    filter,
                    selected,
                    ..
                }) => (draft, when, filter, selected),
                _ => return,
            };
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(when)
                        .id(egui::Id::new("context-when"))
                        .hint_text("when / about")
                        .desired_width(120.0),
                );
                let resp = ui.add(
                    TextEdit::singleline(draft)
                        .id(egui::Id::new("context-draft"))
                        .hint_text("Add context the messages omit…")
                        .desired_width(ui.available_width() - 72.0),
                );
                if ui.button("Add").clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    actions.push(Action::AddContextNote);
                }
            });
            ui.add_space(6.0);
            let before = filter.clone();
            ui.add(
                TextEdit::singleline(filter)
                    .id(egui::Id::new("context-filter"))
                    .hint_text("Filter notes…")
                    .desired_width(f32::INFINITY),
            );
            if *filter != before {
                *selected = 0;
            }
            ui.add_space(4.0);
            let shown = filtered.len();
            let total = notes.len();
            ui.label(
                RichText::new(if filter.trim().is_empty() {
                    format!("{total} notes")
                } else {
                    format!("Showing {shown} of {total}")
                })
                .size(12.0)
                .color(theme.muted),
            );
            ui.add_space(4.0);
            ui.separator();
        });

    if notes.is_empty() {
        ui.label(
            RichText::new(
                "Empty for now. Add anything Brief/Feel should know that isn't in the texts.",
            )
            .color(theme.muted),
        );
        return;
    }
    if filtered.is_empty() {
        ui.label(RichText::new("No notes match this filter.").color(theme.muted));
        return;
    }

    let selected = match state.overlay.as_ref() {
        Some(OverlayState::ContextNotes { selected, .. }) => {
            (*selected).min(filtered.len().saturating_sub(1))
        }
        _ => 0,
    };
    if let Some(OverlayState::ContextNotes { selected: slot, .. }) = state.overlay.as_mut() {
        *slot = selected;
    }

    ScrollArea::vertical()
        .id_salt("context-list")
        .auto_shrink([false, false])
        .show_rows(ui, FACT_ROW_HEIGHT, filtered.len(), |ui, row_range| {
            for row in row_range {
                let (orig_i, note) = filtered[row];
                let response = data_row(ui, ("context", orig_i), row == selected, theme, |ui| {
                    ui.set_min_height(FACT_ROW_HEIGHT - 16.0);
                    if let Some(when) = note.when.as_deref() {
                        ui.label(RichText::new(when).small().color(theme.accent));
                    }
                    ui.label(one_line(&note.text, 160));
                });
                if response.clicked() {
                    if let Some(OverlayState::ContextNotes { selected: slot, .. }) =
                        state.overlay.as_mut()
                    {
                        *slot = row;
                    }
                    actions.push(Action::CopySelectedContextNote);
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
        .filter(|(_, f)| tm_shell::ai::fact_matches_query(&f.text, f.category.as_deref(), &filter))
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

const ALBUM_THUMB: f32 = 112.0;

fn draw_album(
    ui: &mut Ui,
    state: &mut AppState,
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
    actions: &mut Vec<Action>,
) {
    let filtered = state.album.filtered_indices();
    let total = state.album.entries.len();
    let shown = filtered.len();

    egui::TopBottomPanel::bottom("album_footer")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            keybind_footer(
                ui,
                "Click preview · o open file · f folder · s save as · Enter open in chat · Esc",
                theme,
            );
        });

    egui::TopBottomPanel::top("album_toolbar")
        .resizable(false)
        .frame(egui::Frame::NONE)
        .show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                let before = state.album.filter.clone();
                ui.add(
                    TextEdit::singleline(&mut state.album.filter)
                        .id(egui::Id::new("album-filter"))
                        .hint_text(if state.album.chat_only {
                            "Filter by filename…"
                        } else {
                            "Filter by chat or filename…"
                        })
                        .desired_width(ui.available_width() - 220.0),
                );
                if state.album.filter != before {
                    state.album.selected = 0;
                    state.album.lightbox = None;
                }
                let chat_only = state.album.chat_only;
                let label = if chat_only { "This chat" } else { "All chats" };
                if ui
                    .button(label)
                    .on_hover_text("This chat (default) vs every synced chat")
                    .clicked()
                {
                    state.album.chat_only = !chat_only;
                    if state.album.chat_only {
                        state.album.chat_guid = state.open_chat_guid.clone();
                    }
                    actions.push(Action::OpenAlbum);
                }
            });
            ui.add_space(4.0);
            let scope = if state.album.chat_only {
                "this chat"
            } else {
                "all chats"
            };
            ui.label(
                RichText::new(if state.album.filter.trim().is_empty() {
                    format!("{total} images in {scope} (cached history)")
                } else {
                    format!("Showing {shown} of {total} in {scope}")
                })
                .size(12.0)
                .color(theme.muted),
            );
            ui.add_space(4.0);
            ui.separator();
        });

    if let Some(lb) = state.album.lightbox {
        if let Some(&orig) = filtered.get(lb) {
            if let Some(entry) = state.album.entries.get(orig).cloned() {
                draw_album_lightbox(ui, state, theme, textures, &entry, actions, lb, shown);
                return;
            }
        }
        state.album.lightbox = None;
    }

    if total == 0 {
        ui.label(
            RichText::new(
                "No images in the local cache yet. Open chats that have photos so they sync, then reopen Photos.",
            )
            .color(theme.muted),
        );
        return;
    }
    if filtered.is_empty() {
        ui.label(RichText::new("No images match this filter.").color(theme.muted));
        return;
    }

    let selected = state.album.selected.min(shown.saturating_sub(1));
    state.album.selected = selected;

    ScrollArea::vertical()
        .id_salt("album-grid")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                for (filt_i, &orig) in filtered.iter().enumerate() {
                    let entry = &state.album.entries[orig];
                    let id = &entry.attachment_id;
                    let selected_cell = filt_i == selected;
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(ALBUM_THUMB, ALBUM_THUMB + 28.0),
                        egui::Sense::click(),
                    );
                    let thumb_rect =
                        egui::Rect::from_min_size(rect.min, egui::vec2(ALBUM_THUMB, ALBUM_THUMB));
                    let fill = if selected_cell {
                        theme.selected
                    } else if response.hovered() {
                        theme.hover
                    } else {
                        theme.bg
                    };
                    ui.painter().rect_filled(thumb_rect, 10.0, fill);
                    if let Some(tex) = textures.get(id) {
                        ui.painter().image(
                            tex.id(),
                            thumb_rect.shrink(4.0),
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                    } else {
                        match state.images.get(id) {
                            Some(ThumbStatus::Pending) | None => {
                                ui.painter().text(
                                    thumb_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "…",
                                    egui::FontId::proportional(18.0),
                                    theme.muted,
                                );
                            }
                            Some(ThumbStatus::Failed(_)) => {
                                ui.painter().text(
                                    thumb_rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "!",
                                    egui::FontId::proportional(18.0),
                                    theme.err,
                                );
                            }
                            Some(ThumbStatus::Ready(_)) => {}
                        }
                    }
                    let caption = one_line(&entry.chat_title, 14);
                    ui.painter().text(
                        egui::pos2(rect.left() + 4.0, thumb_rect.bottom() + 4.0),
                        egui::Align2::LEFT_TOP,
                        caption,
                        egui::FontId::proportional(11.0),
                        theme.muted,
                    );
                    if response.clicked() {
                        state.album.selected = filt_i;
                        state.album.lightbox = Some(filt_i);
                    }
                }
            });
        });
}

fn draw_album_lightbox(
    ui: &mut Ui,
    state: &mut AppState,
    theme: &Theme,
    textures: &HashMap<String, egui::TextureHandle>,
    entry: &tm_client::ImageAttachmentHit,
    actions: &mut Vec<Action>,
    filt_i: usize,
    filtered_len: usize,
) {
    ui.horizontal(|ui| {
        if ui.button("← Grid").clicked() {
            state.album.lightbox = None;
        }
        if ui.button("Open in chat").clicked() {
            actions.push(Action::OpenAlbumHit {
                chat_guid: entry.chat_guid.clone(),
                message_guid: entry.message_guid.clone(),
                attachment_id: entry.attachment_id.clone(),
            });
            state.overlay = None;
        }
        if ui
            .button("Open file")
            .on_hover_text("Download and open with the system viewer (o)")
            .clicked()
        {
            actions.push(Action::OpenAttachmentFile {
                attachment_id: entry.attachment_id.clone(),
                message_guid: Some(entry.message_guid.clone()),
            });
        }
        if ui
            .button("Show in folder")
            .on_hover_text("Download and reveal in the file manager")
            .clicked()
        {
            actions.push(Action::RevealAttachmentFile {
                attachment_id: entry.attachment_id.clone(),
                message_guid: Some(entry.message_guid.clone()),
            });
        }
        if ui
            .button("Save as…")
            .on_hover_text("Download a durable copy you can reuse elsewhere")
            .clicked()
        {
            actions.push(Action::SaveAttachmentFile {
                attachment_id: entry.attachment_id.clone(),
                message_guid: Some(entry.message_guid.clone()),
                suggested_name: entry.name.clone(),
            });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(filt_i + 1 < filtered_len, egui::Button::new("Next →"))
                .clicked()
            {
                state.album.lightbox = Some(filt_i + 1);
                state.album.selected = filt_i + 1;
            }
            if ui
                .add_enabled(filt_i > 0, egui::Button::new("← Prev"))
                .clicked()
            {
                state.album.lightbox = Some(filt_i - 1);
                state.album.selected = filt_i - 1;
            }
        });
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new(format!(
            "{} · {}",
            entry.chat_title,
            if entry.is_from_me { "You" } else { "Them" }
        ))
        .strong()
        .color(theme.text),
    );
    if let Some(name) = entry.name.as_deref() {
        ui.label(RichText::new(name).small().color(theme.muted));
    }
    ui.add_space(8.0);
    let id = &entry.attachment_id;
    if let Some(tex) = textures.get(id) {
        let max = egui::vec2(ui.available_width(), ui.available_height().max(280.0) - 8.0);
        ui.add(
            egui::Image::from_texture(tex)
                .maintain_aspect_ratio(true)
                .fit_to_exact_size(max)
                .max_size(max)
                .corner_radius(10.0),
        );
    } else {
        match state.images.get(id) {
            Some(ThumbStatus::Pending) | None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Loading image…").color(theme.muted));
                });
            }
            Some(ThumbStatus::Failed(err)) => {
                ui.label(RichText::new(format!("Failed: {err}")).color(theme.err));
            }
            Some(ThumbStatus::Ready(_)) => {
                ui.label(RichText::new("Preparing preview…").color(theme.muted));
            }
        }
    }
}

fn draw_agent_pending(
    ui: &mut Ui,
    state: &mut AppState,
    chats: &[tm_proto::Chat],
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    let selected = match state.overlay.as_ref() {
        Some(OverlayState::AgentPending { selected, .. }) => *selected,
        _ => 0,
    };
    if state.agent_pending.is_empty() {
        ui.label(RichText::new("No agent sends waiting.").color(theme.text));
        keybind_footer(ui, "Esc closes", theme);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("agent-pending")
        .max_height(360.0)
        .show(ui, |ui| {
            for (i, entry) in state.agent_pending.iter().enumerate() {
                let label = chats
                    .iter()
                    .find(|c| Some(&c.guid) == entry.chat_guid.as_ref())
                    .map(|c| c.name.as_str())
                    .or(entry.to.as_deref())
                    .unwrap_or("Conversation");
                let preview = super::one_line(&entry.text, 100);
                let sel = i == selected.min(state.agent_pending.len() - 1);
                let row = ui.selectable_label(sel, format!("{label}: {preview}"));
                if row.clicked() {
                    if let Some(OverlayState::AgentPending { selected, .. }) =
                        state.overlay.as_mut()
                    {
                        *selected = i;
                    }
                }
                row.context_menu(|ui| {
                    if ui.button("Approve").clicked() {
                        actions.push(Action::ApproveAgentPending(entry.client_id.clone()));
                        ui.close_menu();
                    }
                    if ui.button("Reject").clicked() {
                        actions.push(Action::RejectAgentPending(entry.client_id.clone()));
                        ui.close_menu();
                    }
                    if let Some(ref g) = entry.chat_guid {
                        if ui.button("Open chat").clicked() {
                            actions.push(Action::OpenChat(g.clone()));
                            ui.close_menu();
                        }
                    }
                });
            }
        });
    ui.horizontal(|ui| {
        if let Some(entry) = state.agent_pending.get(selected) {
            if ui.button("Approve").clicked() {
                actions.push(Action::ApproveAgentPending(entry.client_id.clone()));
            }
            if ui.button("Reject").clicked() {
                actions.push(Action::RejectAgentPending(entry.client_id.clone()));
            }
            if let Some(ref g) = entry.chat_guid {
                if ui.button("Open chat").clicked() {
                    actions.push(Action::OpenChat(g.clone()));
                }
            }
        }
    });
    keybind_footer(ui, "Approve/Reject · right-click menu · Esc closes", theme);
}

fn draw_spam(
    ui: &mut Ui,
    state: &mut AppState,
    chats: &[Chat],
    marks: &[ContactMark],
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    let rows = tm_shell::state::marks::spam_contacts(chats, marks);
    let selected = match state.overlay.as_ref() {
        Some(OverlayState::Spam { selected }) => *selected,
        _ => 0,
    };
    if rows.is_empty() {
        ui.label(RichText::new("No spam or blocked contacts.").color(theme.text));
        ui.label(
            RichText::new("Mark a direct chat with Spam or Block in the thread.")
                .small()
                .color(theme.muted),
        );
        keybind_footer(ui, "Esc closes", theme);
        return;
    }
    ui.label(
        RichText::new("Hidden from the inbox. Switch status, clear, or open the thread.")
            .small()
            .color(theme.muted),
    );
    ui.add_space(6.0);
    egui::ScrollArea::vertical()
        .id_salt("spam-marks")
        .max_height(360.0)
        .show(ui, |ui| {
            for (i, row) in rows.iter().enumerate() {
                let label = format!(
                    "{}  {}  {}",
                    if i == selected { ">" } else { " " },
                    row.title,
                    row.handle
                );
                ui.horizontal(|ui| {
                    ui.label(RichText::new(label).color(theme.text));
                    ui.label(RichText::new(row.status.as_str()).small().color(theme.warn));
                    if ui.button("Open").clicked() {
                        if let Some(guid) = row.chat_guid.clone() {
                            actions.push(Action::OpenChat(guid));
                            state.overlay = None;
                        }
                    }
                    let other = if row.status == MarkStatus::Spam {
                        ("Blocked", MarkStatus::Blocked)
                    } else {
                        ("Spam", MarkStatus::Spam)
                    };
                    if ui.button(other.0).clicked() {
                        actions.push(Action::SetMark {
                            handle: row.handle.clone(),
                            status: other.1,
                        });
                    }
                    if ui.button("Clear").clicked() {
                        actions.push(Action::SetMark {
                            handle: row.handle.clone(),
                            status: MarkStatus::Clear,
                        });
                    }
                });
            }
        });
    keybind_footer(ui, "Esc closes", theme);
}

fn draw_needs_you(
    ui: &mut Ui,
    state: &mut AppState,
    chats: &[tm_proto::Chat],
    theme: &Theme,
    actions: &mut Vec<Action>,
) {
    let now = chrono::Utc::now().timestamp_millis();
    let (filter, selected, show_ignored) = match state.overlay.as_ref() {
        Some(OverlayState::NeedsYou {
            filter,
            selected,
            show_ignored,
        }) => (filter.clone(), *selected, *show_ignored),
        _ => return,
    };
    let index = tm_shell::state::needs_you::index_needs_you(
        chats,
        &state.noise_guids,
        now,
        |_| Vec::new(),
        &state.needs_you,
        show_ignored,
    );
    let q = filter.trim().to_ascii_lowercase();
    let rows: Vec<_> = index
        .visible
        .into_iter()
        .filter(|i| {
            q.is_empty()
                || i.title.to_ascii_lowercase().contains(&q)
                || i.beat.to_ascii_lowercase().contains(&q)
                || i.kind.label().to_ascii_lowercase().contains(&q)
        })
        .collect();

    ui.horizontal(|ui| {
        for key in tm_client::NeedsYouKindKey::all() {
            let kind = tm_shell::state::needs_you::NeedsYouKind::from_key(key);
            let count = index.kind_counts.get(&kind).copied().unwrap_or(0);
            let on = state.needs_you.kind_enabled(key);
            let label = format!("{} {} ({count})", if on { "●" } else { "○" }, key.label());
            let color = if on { theme.accent } else { theme.muted };
            if ui
                .add(egui::Button::new(RichText::new(label).color(color)).frame(false))
                .clicked()
            {
                actions.push(Action::ToggleNeedsYouKind(key));
            }
        }
        ui.separator();
        ui.label(
            RichText::new(format!("Age {}", state.needs_you.age_label()))
                .small()
                .color(theme.muted),
        );
        if ui.small_button("<").clicked() {
            actions.push(Action::CycleNeedsYouAge { forward: false });
        }
        if ui.small_button(">").clicked() {
            actions.push(Action::CycleNeedsYouAge { forward: true });
        }
        let ign_label = if show_ignored {
            "Hide ignored"
        } else {
            "Show ignored"
        };
        if ui.small_button(ign_label).clicked() {
            if let Some(OverlayState::NeedsYou {
                show_ignored,
                selected,
                ..
            }) = state.overlay.as_mut()
            {
                *show_ignored = !*show_ignored;
                *selected = 0;
            }
        }
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Filter").small().color(theme.muted));
        let mut f = filter;
        if ui
            .add(
                egui::TextEdit::singleline(&mut f)
                    .desired_width(220.0)
                    .hint_text("name or beat"),
            )
            .changed()
        {
            if let Some(OverlayState::NeedsYou {
                filter, selected, ..
            }) = state.overlay.as_mut()
            {
                *filter = f;
                *selected = 0;
            }
        }
    });
    if let Some(ref hint) = index.hint {
        ui.label(RichText::new(hint).small().color(theme.muted));
    }
    ui.add_space(6.0);

    if rows.is_empty() {
        ui.label(
            RichText::new(if index.hint.is_some() {
                "Nothing in current filters."
            } else {
                "Nothing waiting — you're clear."
            })
            .size(14.0)
            .color(theme.text),
        );
        keybind_footer(ui, "Esc closes · Shift+U opens", theme);
        return;
    }

    ScrollArea::vertical()
        .id_salt("needs-you")
        .max_height(360.0)
        .show(ui, |ui| {
            for (i, row) in rows.iter().enumerate() {
                let sel = i == selected.min(rows.len() - 1);
                let ignored = state
                    .needs_you
                    .dismissal(&row.chat_guid)
                    .is_some_and(|d| matches!(d.mode, tm_client::NeedsYouDismissMode::Ignore));
                let response = ui.selectable_label(
                    sel,
                    format!(
                        "{:<14}  {}  ·  {}  ·  {}{}",
                        row.kind.label(),
                        row.title,
                        row.age_label,
                        row.beat,
                        if ignored { "  [ignored]" } else { "" }
                    ),
                );
                if response.clicked() {
                    if let Some(OverlayState::NeedsYou { selected, .. }) = state.overlay.as_mut() {
                        *selected = i;
                    }
                    actions.push(Action::OpenChat(row.chat_guid.clone()));
                    state.overlay = None;
                }
                response.context_menu(|ui| {
                    if ui.button("Snooze until new activity").clicked() {
                        actions.push(Action::SnoozeNeedsYou(row.chat_guid.clone()));
                        ui.close_menu();
                    }
                    if ignored {
                        if ui.button("Clear ignore").clicked() {
                            actions.push(Action::ClearNeedsYouDismiss(row.chat_guid.clone()));
                            ui.close_menu();
                        }
                    } else if ui.button("Ignore on radar").clicked() {
                        actions.push(Action::IgnoreNeedsYou(row.chat_guid.clone()));
                        ui.close_menu();
                    }
                });
            }
        });
    keybind_footer(
        ui,
        "Click open · right-click snooze/ignore · Esc closes",
        theme,
    );
}

fn draw_saved_messages(
    ui: &mut Ui,
    _state: &mut AppState,
    theme: &Theme,
    _actions: &mut Vec<Action>,
) {
    ui.label(RichText::new("Saved messages").strong());
    ui.add_space(8.0);
    ui.label(
        RichText::new("Loading saved list…")
            .color(theme.muted),
    );
    keybind_footer(ui, "Esc closes", theme);
}

fn draw_todos(ui: &mut Ui, state: &mut AppState, theme: &Theme, _actions: &mut Vec<Action>) {
    ui.label(RichText::new("Todos").strong());
    ui.add_space(8.0);
    let open = state
        .message_todos
        .iter()
        .filter(|t| !t.done)
        .count();
    ui.label(
        RichText::new(format!("{open} open · {} total", state.message_todos.len()))
            .color(theme.muted),
    );
    keybind_footer(ui, "Esc closes", theme);
}

fn draw_reminders(
    ui: &mut Ui,
    state: &mut AppState,
    theme: &Theme,
    _actions: &mut Vec<Action>,
) {
    ui.label(RichText::new("Reminders").strong());
    ui.add_space(8.0);
    let pending = state
        .message_reminders
        .iter()
        .filter(|r| !r.dismissed && !r.fired)
        .count();
    ui.label(
        RichText::new(format!("{pending} pending"))
            .color(theme.muted),
    );
    keybind_footer(ui, "Esc closes", theme);
}
