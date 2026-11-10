use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;
use unicode_segmentation::UnicodeSegmentation;

use crate::viewmodel::{ComposerView, Focus, ViewModel};

use super::theme::Theme;
use super::wrap::wrap_lines;

const MAX_COMPOSER_LINES: usize = 6;

pub fn composer_row_count(composer: &ComposerView, width: u16) -> u16 {
    if width < 4 {
        return 3;
    }
    let inner = width.saturating_sub(2);
    let text = if composer.text.is_empty() {
        " "
    } else {
        composer.text.as_str()
    };
    let lines = wrap_lines(text, inner).len().clamp(1, MAX_COMPOSER_LINES);
    (lines as u16).saturating_add(2)
}

pub fn draw_composer(
    frame: &mut Frame,
    vm: &ViewModel,
    area: Rect,
    theme: &Theme,
    set_cursor: bool,
) {
    let c = &vm.composer;
    let focused = vm.focus == Focus::Composer && vm.overlay.is_none();
    let border_style = if focused {
        theme.style_accent()
    } else if c.enabled {
        theme.style_dim_focus()
    } else {
        theme.style_muted()
    };

    let title = composer_title(c);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(
            title,
            theme.style_text().add_modifier(Modifier::BOLD),
        ));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (content, style) = if c.text.is_empty() {
        (
            if c.placeholder.is_empty() {
                " ".to_string()
            } else {
                c.placeholder.clone()
            },
            theme.style_muted(),
        )
    } else if c.enabled {
        (c.text.clone(), theme.style_text())
    } else {
        (c.text.clone(), theme.style_muted())
    };

    let wrapped = wrap_lines(&content, inner.width);
    let scroll = wrapped.len().saturating_sub(MAX_COMPOSER_LINES);
    let visible: Vec<Line> = wrapped
        .into_iter()
        .skip(scroll)
        .take(MAX_COMPOSER_LINES)
        .map(|s| Line::from(Span::styled(s, style)))
        .collect();

    let lines = if visible.is_empty() {
        vec![Line::from(Span::raw(" "))]
    } else {
        visible
    };

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);

    if set_cursor && focused && c.enabled {
        if let Some((cx, cy)) = cursor_xy(&c.text, c.cursor, inner) {
            frame.set_cursor_position((cx, cy));
        }
    }
}

fn composer_title(c: &ComposerView) -> String {
    if !c.placeholder.is_empty() {
        format!(" {} ", c.placeholder)
    } else {
        " Message ".into()
    }
}

fn cursor_xy(text: &str, cursor: usize, inner: Rect) -> Option<(u16, u16)> {
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    let before: String = text.graphemes(true).take(cursor).collect();
    let wrapped = wrap_lines(&before, inner.width);
    let scroll = wrap_lines(text, inner.width)
        .len()
        .saturating_sub(MAX_COMPOSER_LINES);
    let row = wrapped.len().saturating_sub(1).saturating_sub(scroll);
    let col = wrapped
        .last()
        .map(|l| unicode_width::UnicodeWidthStr::width(l.as_str()))
        .unwrap_or(0) as u16;
    let row = row.min(inner.height.saturating_sub(1) as usize) as u16;
    let x = inner
        .x
        .saturating_add(col)
        .min(inner.x.saturating_add(inner.width.saturating_sub(1)));
    let y = inner
        .y
        .saturating_add(row)
        .min(inner.y.saturating_add(inner.height.saturating_sub(1)));
    Some((x, y))
}
