//! Telegram-style composer painted with `ratatui-textarea`.
//!
//! `ComposerView` remains the source of truth (keys/send live in `state`).
//! Each frame we rebuild a `TextArea` from that view for display only —
//! Enter-to-send stays in the app loop.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;
use ratatui_textarea::{CursorMove, TextArea, WrapMode};
use unicode_segmentation::UnicodeSegmentation;

use crate::viewmodel::{ComposerView, Focus, ViewModel};

use super::theme::Theme;
use super::wrap::wrap_lines;

const MAX_COMPOSER_LINES: usize = 6;

pub fn composer_row_count(composer: &ComposerView, width: u16) -> u16 {
    if width < 4 {
        return 3;
    }
    let banner = composer.reply_banner.is_some() as u16;
    let inner = width.saturating_sub(2);
    let text = if composer.text.is_empty() {
        " "
    } else {
        composer.text.as_str()
    };
    let lines = wrap_lines(text, inner).len().clamp(1, MAX_COMPOSER_LINES);
    (lines as u16).saturating_add(2).saturating_add(banner)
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

    if let Some(ref banner) = c.reply_banner {
        if area.height > 1 {
            let banner_h = 1u16.min(area.height);
            let banner_area = Rect {
                x: area.x,
                y: area.y,
                width: area.width,
                height: banner_h,
            };
            let text = format!("↩ Replying to {} — {}", banner.author_label, banner.snippet);
            let line = ratatui::text::Line::from(vec![ratatui::text::Span::styled(
                text,
                theme.style_muted(),
            )]);
            frame.render_widget(Paragraph::new(line), banner_area);
        }
    }

    let top = area.y.saturating_add(c.reply_banner.is_some() as u16);
    let height = area.height.saturating_sub(c.reply_banner.is_some() as u16);
    let composer_area = Rect {
        x: area.x,
        y: top,
        width: area.width,
        height,
    };

    let block = Block::default()
        .borders(theme.block_borders())
        .border_type(theme.border_type())
        .border_style(theme.style_border(focused))
        .style(Style::default().bg(theme.surface));

    let mut textarea = TextArea::from(c.text.lines());
    textarea.set_block(block);
    // Soft-wrap at the composer width; without this, long lines scroll off horizontally.
    textarea.set_wrap_mode(WrapMode::WordOrGlyph);
    textarea.set_style(if c.enabled {
        theme.style_text().bg(theme.surface)
    } else {
        theme.style_muted().bg(theme.surface)
    });
    textarea.set_cursor_line_style(Style::default().bg(theme.surface));
    if focused && set_cursor && c.enabled {
        textarea.set_cursor_style(
            Style::default()
                .bg(theme.accent)
                .fg(theme.accent_fg)
                .add_modifier(Modifier::BOLD),
        );
    } else {
        textarea.set_cursor_style(Style::default().bg(theme.surface));
    }

    if c.text.is_empty() {
        let hint = if c.placeholder.is_empty() {
            "Write a message…"
        } else {
            c.placeholder.as_str()
        };
        textarea.set_placeholder_text(hint);
        textarea.set_placeholder_style(theme.style_muted().bg(theme.surface));
    }

    // Sync caret from ComposerView's grapheme cursor.
    let (row, col) = cursor_row_col(&c.text, c.cursor);
    textarea.move_cursor(CursorMove::Jump(row as u16, col as u16));

    frame.render_widget(&textarea, composer_area);
}

fn cursor_row_col(text: &str, cursor: usize) -> (usize, usize) {
    let before: String = text.graphemes(true).take(cursor).collect();
    if before.is_empty() {
        return (0, 0);
    }
    let lines: Vec<&str> = before.split('\n').collect();
    let row = lines.len().saturating_sub(1);
    let col = lines.last().map(|l| l.chars().count()).unwrap_or(0);
    (row, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_maps_multiline() {
        assert_eq!(cursor_row_col("hi", 2), (0, 2));
        assert_eq!(cursor_row_col("a\nbc", 4), (1, 2));
    }
}
