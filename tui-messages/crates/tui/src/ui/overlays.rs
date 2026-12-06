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
    }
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
Chat list: j/k g/G Enter / f noise n ^K ? q  R refresh  +/- font
Thread: j/k select msg  y/c copy (2FA code if present)  Y full text
        PgUp/PgDn scroll  o open file  r retry  R refresh  Tab Esc
Composer: Enter send  Shift-Enter newline  ^V paste  ^T attach path  Esc
Copy: y/c · double-click bubble · right-click bubble · Ctrl-Shift-C
Paste: middle-click · Ctrl/Cmd-V · terminal paste (Ctrl-Shift-V)
Native select: Shift-drag (kitty/iTerm) bypasses mouse capture
Global: Ctrl-R / F5 refresh · Ctrl-D quit · Ctrl-+/- font
Noise: f cycles All → Hide → Only (2FA/bank short-codes; saved)
Attachments: o opens selected/newest file · path + Ctrl-T to send";
    frame.render_widget(
        Paragraph::new(text)
            .style(theme.style_text().bg(theme.surface))
            .wrap(Wrap { trim: true }),
        inner,
    );
}
