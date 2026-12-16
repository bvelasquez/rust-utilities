use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::viewmodel::{Overlay, ViewModel};

use super::paint::fill_bg;
use super::theme::Theme;
use super::wrap::truncate_ellipsis;

pub fn draw_overlays(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    let Some(ref overlay) = vm.overlay else {
        return;
    };

    fill_bg(frame, area, theme);
    frame.render_widget(Clear, area);
    fill_bg(frame, area, theme);

    let popup_w = (area.width * 3 / 4).clamp(24, area.width);
    let popup_h = (area.height * 3 / 4).clamp(10, area.height);
    let x = area.x + (area.width.saturating_sub(popup_w)) / 2;
    let y = area.y + (area.height.saturating_sub(popup_h)) / 2;
    let popup = Rect::new(x, y, popup_w, popup_h);

    match overlay {
        Overlay::QuickSwitcher(p) => draw_picker(
            frame,
            popup,
            theme,
            PickerParams {
                title: "Quick switcher",
                query: &p.query,
                results: &p.results,
                selected: p.selected,
                empty: "No matches",
            },
        ),
        Overlay::NewMessage(n) => draw_new_message(frame, popup, theme, n),
        Overlay::Help => draw_help(frame, popup, theme),
        Overlay::Facts(f) => draw_facts(frame, popup, theme, f),
        Overlay::Dossier(d) => draw_dossier(frame, popup, theme, d),
        Overlay::ContextNotes(c) => draw_context_notes(frame, popup, theme, c),
        Overlay::DraftReview(d) => draw_draft_review(frame, popup, theme, d),
        Overlay::AiCoach(c) => draw_ai_coach(frame, popup, theme, c),
        Overlay::NeedsYou(n) => draw_needs_you(frame, popup, theme, n),
        Overlay::AgentPending(a) => draw_agent_pending(frame, popup, theme, a),
        Overlay::Tone(t) => draw_tone(frame, popup, theme, t),
        Overlay::Spam(s) => draw_spam(frame, popup, theme, s),
        Overlay::SavedMessages(s) => draw_saved_messages(frame, popup, theme, s),
        Overlay::Todos(t) => draw_todos(frame, popup, theme, t),
        Overlay::Reminders(r) => draw_reminders(frame, popup, theme, r),
    }
}

fn draw_saved_messages(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    view: &crate::viewmodel::SavedMessagesView,
) {
    let _ = view;
    draw_placeholder_overlay(frame, area, theme, "Saved messages — use tm-gui");
}

fn draw_todos(frame: &mut Frame, area: Rect, theme: &Theme, view: &crate::viewmodel::TodosView) {
    let _ = view;
    draw_placeholder_overlay(frame, area, theme, "Todos — use tm-gui");
}

fn draw_reminders(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    view: &crate::viewmodel::RemindersView,
) {
    let _ = view;
    draw_placeholder_overlay(frame, area, theme, "Reminders — use tm-gui");
}

fn draw_placeholder_overlay(frame: &mut Frame, area: Rect, theme: &Theme, title: &str) {
    let block = Block::default()
        .borders(theme.block_borders())
        .border_type(theme.border_type())
        .title(title);
    frame.render_widget(Paragraph::new(title).block(block), area);
    let _ = theme;
}

struct PickerParams<'a> {
    title: &'a str,
    query: &'a str,
    results: &'a [crate::viewmodel::PickerItem],
    selected: usize,
    empty: &'a str,
}

fn modal_block<'a>(title: &str, theme: &Theme) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border_type())
        .border_style(theme.style_border(true))
        .style(Style::default().bg(theme.surface))
        .title(Span::styled(
            format!(" {title} "),
            theme.style_title().bg(theme.surface),
        ))
}

fn draw_picker(frame: &mut Frame, area: Rect, theme: &Theme, params: PickerParams<'_>) {
    let PickerParams {
        title,
        query,
        results,
        selected,
        empty,
    } = params;
    let block = modal_block(title, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 {
        return;
    }

    let query_area = Rect::new(inner.x, inner.y, inner.width, 1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("> "),
            Span::styled(query, theme.style_text().bg(theme.surface)),
        ])),
        query_area,
    );

    let list_area = Rect::new(
        inner.x,
        inner.y + 1,
        inner.width,
        inner.height.saturating_sub(1),
    );

    if results.is_empty() {
        frame.render_widget(Paragraph::new(empty).style(theme.style_muted()), list_area);
        return;
    }

    let mut lines = Vec::new();
    for (i, item) in results.iter().enumerate() {
        let title = truncate_ellipsis(&item.title, inner.width.saturating_sub(2));
        let style = if i == selected {
            theme.style_selected_row().bg(theme.surface)
        } else {
            theme.style_text().bg(theme.surface)
        };
        let mut spans = vec![Span::styled(format!(" {title}"), style)];
        if !item.subtitle.is_empty() {
            spans.push(Span::styled(
                format!(" — {}", truncate_ellipsis(&item.subtitle, inner.width / 2)),
                theme.style_muted().bg(theme.surface),
            ));
        }
        lines.push(Line::from(spans));
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), list_area);
}

fn draw_new_message(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    n: &crate::viewmodel::NewMessageView,
) {
    let block = modal_block("New message", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = vec![Line::from(vec![
        Span::raw("To: "),
        Span::styled(n.to_input.as_str(), theme.style_text().bg(theme.surface)),
    ])];
    if let Some(ref err) = n.error {
        lines.push(Line::from(Span::styled(
            err.clone(),
            theme.style_err().add_modifier(Modifier::BOLD),
        )));
    }
    if n.suggestions.is_empty() {
        lines.push(Line::from(Span::styled("No matches", theme.style_muted())));
    } else {
        for (i, s) in n.suggestions.iter().enumerate() {
            let style = if i == n.selected {
                theme.style_selected_row().bg(theme.surface)
            } else {
                theme.style_text().bg(theme.surface)
            };
            lines.push(Line::from(Span::styled(
                format!(" {} — {}", s.title, s.subtitle),
                style,
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_help(frame: &mut Frame, area: Rect, theme: &Theme) {
    let block = modal_block("Help", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let text = "\
Chat list: j/k g/G Enter / f noise * favorite  V Saved  L Todos  @ Reminders
        a AI brief  e Feel  F facts  n new  ^K switcher  ? help  R refresh  q quit
Thread: j/k select  y/c copy  Y full  PgUp/PgDn  o file  O save→Downloads  r retry
        s save msg  p pin  d todo  H/M remind  T soft-quote reply
        * favorite chat  a AI  F facts  1-3 chip  Tab Esc
        (select image for preview — Kitty/Sixel when available; o opens · O saves)
Composer: Enter send  Shift-Enter newline  1-3 chip (if empty)  ^V  ^T  Esc
        Esc clears reply banner  Ctrl-G grade draft
Copy/Paste: y/c · dbl/right-click · Ctrl-Shift-C · middle-click · Ctrl/Cmd-V
Global: Ctrl-R / F5 refresh · Ctrl-D quit · Ctrl-+/- font
Noise: f cycles All → Hide → Only (saved)
AI: configure [ai] in ~/.config/tm/config.toml or TM_AI_API_KEY
Facts: F opens extracted facts for the open chat (y to copy)
Context: Shift+C private chat notes for Brief/Feel (edit in tm-gui)
Coach: Ask / Ctrl+Shift+A in tm-gui (multi-turn on Brief/Feel)
Draft: Ctrl-G reviews composer text; Enter applies rewrite";
    frame.render_widget(
        Paragraph::new(text)
            .style(theme.style_text().bg(theme.surface))
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_facts(frame: &mut Frame, area: Rect, theme: &Theme, facts: &crate::viewmodel::FactsView) {
    let title = format!("Them · {}", facts.chat_title);
    let block = modal_block(&title, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = Vec::new();
    let filter_label = if facts.filter.trim().is_empty() {
        format!(" {} facts", facts.total)
    } else {
        format!(
            " filter: {} · {}/{}",
            facts.filter,
            facts.facts.len(),
            facts.total
        )
    };
    lines.push(Line::from(Span::styled(
        truncate_ellipsis(&filter_label, inner.width.saturating_sub(1)),
        theme.style_muted().bg(theme.surface),
    )));

    if facts.total == 0 {
        lines.push(Line::from(Span::styled(
            " No recipient facts yet. Run Brief — Them only. Me dossier: GUI Shift+D.",
            theme.style_muted().bg(theme.surface),
        )));
    } else if facts.facts.is_empty() {
        lines.push(Line::from(Span::styled(
            " No facts match this filter.",
            theme.style_muted().bg(theme.surface),
        )));
    } else {
        let max_rows = inner.height.saturating_sub(3) as usize;
        let start = facts
            .selected
            .saturating_sub(max_rows.saturating_sub(1) / 2)
            .min(
                facts
                    .facts
                    .len()
                    .saturating_sub(max_rows.min(facts.facts.len())),
            );
        let end = (start + max_rows).min(facts.facts.len());
        for (i, f) in facts.facts[start..end].iter().enumerate() {
            let idx = start + i;
            let style = if idx == facts.selected {
                theme.style_selected_row().bg(theme.surface)
            } else {
                theme.style_text().bg(theme.surface)
            };
            let mut text = f.text.clone();
            if let Some(ref cat) = f.category {
                text = format!("[{cat}] {text}");
            }
            lines.push(Line::from(Span::styled(
                format!(
                    " {}",
                    truncate_ellipsis(&text, inner.width.saturating_sub(2))
                ),
                style,
            )));
        }
    }
    lines.push(Line::from(Span::styled(
        " type filter · ↑↓ move · Ctrl-y/Enter copy · Esc close",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_context_notes(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    notes: &crate::viewmodel::ContextNotesView,
) {
    let title = format!("Context · {}", notes.chat_title);
    let block = modal_block(&title, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = Vec::new();
    let filter_label = if notes.filter.trim().is_empty() {
        format!(" {} notes · edit in tm-gui (Shift+C)", notes.total)
    } else {
        format!(
            " filter: {} · {}/{}",
            notes.filter,
            notes.notes.len(),
            notes.total
        )
    };
    lines.push(Line::from(Span::styled(
        truncate_ellipsis(&filter_label, inner.width.saturating_sub(1)),
        theme.style_muted().bg(theme.surface),
    )));

    if notes.total == 0 {
        lines.push(Line::from(Span::styled(
            " No context notes yet. Add in tm-gui (Shift+C / More → Context).",
            theme.style_muted().bg(theme.surface),
        )));
    } else if notes.notes.is_empty() {
        lines.push(Line::from(Span::styled(
            " No notes match this filter.",
            theme.style_muted().bg(theme.surface),
        )));
    } else {
        let max_rows = inner.height.saturating_sub(3) as usize;
        let start = notes
            .selected
            .saturating_sub(max_rows.saturating_sub(1) / 2)
            .min(
                notes
                    .notes
                    .len()
                    .saturating_sub(max_rows.min(notes.notes.len())),
            );
        let end = (start + max_rows).min(notes.notes.len());
        for (i, n) in notes.notes[start..end].iter().enumerate() {
            let idx = start + i;
            let style = if idx == notes.selected {
                theme
                    .style_text()
                    .bg(theme.surface)
                    .add_modifier(Modifier::REVERSED)
            } else {
                theme.style_text().bg(theme.surface)
            };
            let label = match n.category.as_deref() {
                Some(when) => format!("[{when}] {}", n.text),
                None => n.text.clone(),
            };
            lines.push(Line::from(Span::styled(
                truncate_ellipsis(&format!(" {label}"), inner.width.saturating_sub(1)),
                style,
            )));
        }
    }

    frame.render_widget(
        Paragraph::new(lines)
            .style(theme.style_text().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_dossier(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    dossier: &crate::viewmodel::DossierView,
) {
    let block = modal_block("Me · your dossier", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = Vec::new();
    let filter_label = if dossier.filter.trim().is_empty() {
        format!(" {} facts", dossier.total)
    } else {
        format!(
            " filter: {} · {}/{}",
            dossier.filter,
            dossier.facts.len(),
            dossier.total
        )
    };
    lines.push(Line::from(Span::styled(
        truncate_ellipsis(&filter_label, inner.width.saturating_sub(1)),
        theme.style_muted().bg(theme.surface),
    )));

    if dossier.total == 0 {
        lines.push(Line::from(Span::styled(
            " No Me facts yet. Add in tm-gui (Shift+D). Them stays separate.",
            theme.style_muted().bg(theme.surface),
        )));
    } else if dossier.facts.is_empty() {
        lines.push(Line::from(Span::styled(
            " No facts match this filter.",
            theme.style_muted().bg(theme.surface),
        )));
    } else {
        let max_rows = inner.height.saturating_sub(3) as usize;
        let start = dossier
            .selected
            .saturating_sub(max_rows.saturating_sub(1) / 2)
            .min(
                dossier
                    .facts
                    .len()
                    .saturating_sub(max_rows.min(dossier.facts.len())),
            );
        let end = (start + max_rows).min(dossier.facts.len());
        for (i, f) in dossier.facts[start..end].iter().enumerate() {
            let idx = start + i;
            let style = if idx == dossier.selected {
                theme.style_selected_row().bg(theme.surface)
            } else {
                theme.style_text().bg(theme.surface)
            };
            let mut text = f.text.clone();
            if let Some(ref cat) = f.category {
                text = format!("[{cat}] {text}");
            }
            lines.push(Line::from(Span::styled(
                format!(
                    " {}",
                    truncate_ellipsis(&text, inner.width.saturating_sub(2))
                ),
                style,
            )));
        }
    }
    lines.push(Line::from(Span::styled(
        " type filter · ↑↓ · Esc · edit/add in tm-gui",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_ai_coach(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    coach: &crate::viewmodel::AiCoachView,
) {
    let title = format!("Coach · {}", coach.mode_label);
    let block = modal_block(&title, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        format!(" {}", coach.chat_title),
        theme.style_muted().bg(theme.surface),
    )));
    lines.push(Line::from(Span::styled(
        " AI Coach chat is in tm-gui — Ask button or Ctrl+Shift+A.",
        theme.style_text().bg(theme.surface),
    )));
    if coach.loading {
        lines.push(Line::from(Span::styled(
            " Thinking…",
            theme.style_muted().bg(theme.surface),
        )));
    }
    if let Some(ref err) = coach.error {
        lines.push(Line::from(Span::styled(
            format!(" {err}"),
            theme.style_err().bg(theme.surface),
        )));
    }
    for turn in coach
        .turns
        .iter()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let who = if turn.is_user { "You" } else { "Coach" };
        lines.push(Line::from(Span::styled(
            format!(
                " {who}: {}",
                truncate_ellipsis(&turn.text, inner.width.saturating_sub(4))
            ),
            theme.style_text().bg(theme.surface),
        )));
    }
    lines.push(Line::from(Span::styled(
        " Esc closes",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Left)
            .wrap(Wrap { trim: true }),
        inner,
    );
}

fn draw_draft_review(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    review: &crate::viewmodel::DraftReviewView,
) {
    let title = if review.model.is_empty() {
        "Draft review".into()
    } else {
        format!("Draft review · {}", review.model)
    };
    let block = modal_block(&title, theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    if review.loading && review.summary.is_empty() && review.error.is_none() {
        lines.push(Line::from(Span::styled(
            " Reviewing draft…",
            theme.style_muted().bg(theme.surface),
        )));
    } else if let Some(ref err) = review.error {
        lines.push(Line::from(Span::styled(
            format!(" {err}"),
            theme.style_err().bg(theme.surface),
        )));
    } else {
        let score = review
            .score
            .map(|s| s.to_string())
            .unwrap_or_else(|| "-".into());
        let fit = if review.fit.is_empty() {
            "-"
        } else {
            review.fit.as_str()
        };
        let header_style = match fit {
            "good" => theme.style_ok().bg(theme.surface),
            "risky" | "bad" => theme.style_warn().bg(theme.surface),
            _ => theme.style_text().bg(theme.surface),
        };
        lines.push(Line::from(Span::styled(
            format!(" Score {score}/10 · fit: {fit}"),
            header_style.add_modifier(Modifier::BOLD),
        )));
        if !review.summary.is_empty() {
            lines.push(Line::from(Span::styled(
                format!(" {}", review.summary),
                theme.style_text().bg(theme.surface),
            )));
        }
        if !review.issues.is_empty() {
            lines.push(Line::from(Span::styled(
                " Issues:",
                theme.style_muted().bg(theme.surface),
            )));
            for issue in &review.issues {
                lines.push(Line::from(Span::styled(
                    format!("  * {issue}"),
                    theme.style_text().bg(theme.surface),
                )));
            }
        } else if review.score.is_some() {
            lines.push(Line::from(Span::styled(
                " No issues flagged.",
                theme.style_muted().bg(theme.surface),
            )));
        }
        if let Some(ref rewrite) = review.rewrite {
            lines.push(Line::from(Span::raw("")));
            lines.push(Line::from(Span::styled(
                " Suggested rewrite:",
                theme.style_muted().bg(theme.surface),
            )));
            for part in rewrite.lines() {
                lines.push(Line::from(Span::styled(
                    format!(" {part}"),
                    theme.style_text().bg(theme.surface),
                )));
            }
        }
    }
    lines.push(Line::from(Span::raw("")));
    let footer = if review.rewrite.as_ref().is_some_and(|s| !s.is_empty()) {
        " Enter/y apply rewrite · Esc close"
    } else {
        " Esc close"
    };
    lines.push(Line::from(Span::styled(
        footer,
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_needs_you(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    view: &crate::viewmodel::NeedsYouView,
) {
    let block = modal_block("Needs You", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    let chips: String = view
        .chips
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let mark = if c.enabled { "*" } else { " " };
            format!("{}{}{} {}", i + 1, mark, c.label, c.count)
        })
        .collect::<Vec<_>>()
        .join("  ");
    lines.push(Line::from(Span::styled(
        format!(
            " {chips}   age:{}  {}",
            view.age_label,
            if view.show_ignored { "ignored" } else { "" }
        ),
        theme.style_muted().bg(theme.surface),
    )));
    lines.push(Line::from(Span::styled(
        format!(" Filter: {}_", view.filter),
        theme.style_muted().bg(theme.surface),
    )));
    if let Some(ref hint) = view.hint {
        lines.push(Line::from(Span::styled(
            format!(" {hint}"),
            theme.style_muted().bg(theme.surface),
        )));
    }
    lines.push(Line::from(Span::raw("")));
    if view.items.is_empty() {
        lines.push(Line::from(Span::styled(
            if view.hint.is_some() {
                " Nothing in current filters."
            } else {
                " Nothing waiting — you're clear."
            },
            theme.style_text().bg(theme.surface),
        )));
    } else {
        for (i, row) in view.items.iter().enumerate() {
            let selected = i == view.selected;
            let style = if selected {
                theme.style_selected_row()
            } else {
                theme.style_text().bg(theme.surface)
            };
            let kind_style = if selected {
                theme.style_accent().bg(theme.surface)
            } else {
                theme.style_muted().bg(theme.surface)
            };
            let title = truncate_ellipsis(&row.title, 22);
            let beat = truncate_ellipsis(&row.beat, 36);
            let ignore_tag = if row.ignored { " [ign]" } else { "" };
            lines.push(Line::from(vec![
                Span::styled(format!(" {:<14} ", row.kind_label), kind_style),
                Span::styled(format!("{title:<22} "), style),
                Span::styled(format!("{:<6} ", row.age_label), kind_style),
                Span::styled(format!("{beat}{ignore_tag}"), style),
            ]));
        }
    }
    lines.push(Line::from(Span::raw("")));
    lines.push(Line::from(Span::styled(
        " Enter open · h snooze · x ignore · 1-4 kinds · [/] age · i ignored · Esc",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_agent_pending(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    view: &crate::viewmodel::AgentPendingView,
) {
    let block = modal_block("Agent pending — approve send", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    if view.items.is_empty() {
        lines.push(Line::from(Span::styled(
            " No agent sends waiting.",
            theme.style_text().bg(theme.surface),
        )));
    } else {
        for (i, row) in view.items.iter().enumerate() {
            let selected = i == view.selected;
            let style = if selected {
                theme.style_selected_row()
            } else {
                theme.style_text().bg(theme.surface)
            };
            let title = truncate_ellipsis(&row.chat_label, 20);
            let preview = truncate_ellipsis(&row.preview, 48);
            lines.push(Line::from(vec![
                Span::styled(format!(" {title:<20} "), style),
                Span::styled(preview, theme.style_muted().bg(theme.surface)),
            ]));
        }
    }
    lines.push(Line::from(Span::raw("")));
    lines.push(Line::from(Span::styled(
        " y approve · x reject · Enter open chat · Esc close",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_tone(frame: &mut Frame, area: Rect, theme: &Theme, view: &crate::viewmodel::ToneView) {
    let block = modal_block("Tone", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines = vec![Line::from(Span::styled(
        if view.mining_paused {
            " Mining paused"
        } else {
            " Mining on (typed sends)"
        },
        theme.style_muted().bg(theme.surface),
    ))];
    lines.push(Line::from(Span::styled(
        format!(" Samples: {}", view.sample_count),
        theme.style_text().bg(theme.surface),
    )));
    for line in &view.summary_lines {
        lines.push(Line::from(Span::styled(
            format!(" {line}"),
            theme.style_text().bg(theme.surface),
        )));
    }
    if view.summary_lines.is_empty() {
        lines.push(Line::from(Span::styled(
            " No tone profile yet — keep typing, or edit in tm-gui (Shift+T).",
            theme.style_muted().bg(theme.surface),
        )));
    }
    lines.push(Line::from(Span::raw("")));
    lines.push(Line::from(Span::styled(
        " Esc close",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}

fn draw_spam(frame: &mut Frame, area: Rect, theme: &Theme, view: &crate::viewmodel::SpamView) {
    let block = modal_block("Spam & blocked", theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line> = Vec::new();
    if view.rows.is_empty() {
        lines.push(Line::from(Span::styled(
            " No spam or blocked contacts.",
            theme.style_text().bg(theme.surface),
        )));
        lines.push(Line::from(Span::styled(
            " In a direct thread: Shift+S spam, Shift+B blocked.",
            theme.style_muted().bg(theme.surface),
        )));
    } else {
        for (i, row) in view.rows.iter().enumerate() {
            let selected = i == view.selected;
            let style = if selected {
                theme.style_selected_row()
            } else {
                theme.style_text().bg(theme.surface)
            };
            let title = truncate_ellipsis(&row.title, 22);
            lines.push(Line::from(vec![
                Span::styled(format!(" {title:<22} "), style),
                Span::styled(format!("{:<8} ", row.status_label), style),
                Span::styled(truncate_ellipsis(&row.handle, 24).to_string(), style),
            ]));
        }
    }
    lines.push(Line::from(Span::raw("")));
    lines.push(Line::from(Span::styled(
        " Enter open · s spam · b blocked · x clear · Esc close",
        theme.style_muted().bg(theme.surface),
    )));
    frame.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(theme.surface))
            .wrap(Wrap { trim: false }),
        inner,
    );
}
