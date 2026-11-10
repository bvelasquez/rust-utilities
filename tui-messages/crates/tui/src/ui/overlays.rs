use ratatui::layout::{Alignment, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::viewmodel::{Overlay, ViewModel};

use super::theme::Theme;
use super::wrap::truncate_ellipsis;

pub fn draw_overlays(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    let Some(ref overlay) = vm.overlay else {
        return;
    };
    frame.render_widget(Clear, area);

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

fn draw_picker(frame: &mut Frame, area: Rect, theme: &Theme, params: PickerParams<'_>) {
    let PickerParams {
        title,
        query,
        results,
        selected,
        empty,
    } = params;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme.style_accent())
        .title(format!(" {title} "));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 {
        return;
    }

    let query_area = Rect::new(inner.x, inner.y, inner.width, 1);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("> "),
            Span::styled(query, theme.style_text()),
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
            theme.style_selected()
        } else {
            theme.style_text()
        };
        let mut spans = vec![Span::styled(format!(" {title}"), style)];
        if !item.subtitle.is_empty() {
            spans.push(Span::styled(
                format!(" — {}", truncate_ellipsis(&item.subtitle, inner.width / 2)),
                theme.style_muted(),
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
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme.style_accent())
        .title(" New message ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = vec![Line::from(vec![
        Span::raw("To: "),
        Span::styled(n.to_input.as_str(), theme.style_text()),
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
                theme.style_selected()
            } else {
                theme.style_text()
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
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(theme.style_accent())
        .title(" Help ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let text = "\
Chat list: j/k g/G Enter / n ^K ? q
Thread: j/k PgUp/PgDn Home/End Tab Esc r
Composer: Enter send  Shift-Enter newline  Esc  ^C
Overlays: type  ↑↓  Enter  Esc";
    frame.render_widget(
        Paragraph::new(text)
            .style(theme.style_text())
            .wrap(Wrap { trim: true }),
        inner,
    );
}
