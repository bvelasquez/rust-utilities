use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;

use crate::viewmodel::{ChatRow, Focus, ViewModel};

use super::glyphs::Glyphs;
use super::layout::UiLayout;
use super::theme::Theme;
use super::time::format_relative;
use super::wrap::truncate_ellipsis;

const ROW_H: u16 = 2;

pub fn draw_chat_list(
    frame: &mut Frame,
    vm: &ViewModel,
    area: Rect,
    _layout: &UiLayout,
    theme: &Theme,
    offset_secs: i32,
) {
    let focused = vm.focus == Focus::ChatList && vm.overlay.is_none();
    let border_style = if focused {
        theme.style_accent()
    } else {
        theme.style_dim_focus()
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(
            " Chats ",
            theme.style_text().add_modifier(Modifier::BOLD),
        ));

    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if vm.chats.is_empty() {
        let p = Paragraph::new("No conversations yet. Messages sync automatically.")
            .style(theme.style_muted())
            .wrap(ratatui::widgets::Wrap { trim: true });
        frame.render_widget(p, inner);
        return;
    }

    let glyphs = Glyphs::new(vm.unicode);
    let compact = inner.height < ROW_H * 3;
    let row_h = if compact { 1 } else { ROW_H };

    let selected = vm
        .selected_chat
        .unwrap_or(0)
        .min(vm.chats.len().saturating_sub(1));
    let visible_rows = (inner.height / row_h).max(1) as usize;
    let scroll_row = selected.saturating_sub(visible_rows.saturating_sub(1));

    let mut y = inner.y;
    for (i, chat) in vm.chats.iter().enumerate().skip(scroll_row) {
        if y + row_h > inner.y + inner.height {
            break;
        }
        let row_area = Rect {
            x: inner.x,
            y,
            width: inner.width,
            height: row_h,
        };
        draw_row(
            frame,
            chat,
            row_area,
            i == selected,
            vm,
            theme,
            offset_secs,
            &glyphs,
            compact,
        );
        y = y.saturating_add(row_h);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_row(
    frame: &mut Frame,
    chat: &ChatRow,
    area: Rect,
    selected: bool,
    vm: &ViewModel,
    theme: &Theme,
    offset_secs: i32,
    glyphs: &Glyphs,
    compact: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    if selected {
        let bg = Paragraph::new("").style(theme.style_selected());
        frame.render_widget(bg, area);
    }

    let mut title = chat.title.clone();
    if chat.is_group {
        title.push(' ');
        title.push_str(glyphs.group());
    }

    let time = format_relative(chat.last_activity_ms, vm.now_ms, offset_secs);
    let time_w = time.len().min(area.width as usize) as u16;
    let title_max = area
        .width
        .saturating_sub(time_w + 3 + badge_width(chat.unread));
    let title_show = truncate_ellipsis(&title, title_max);

    let mut line1_spans = Vec::new();
    let title_style = if chat.unread > 0 {
        theme.style_text().add_modifier(Modifier::BOLD)
    } else {
        theme.style_text()
    };
    line1_spans.push(Span::styled(title_show, title_style));
    if chat.unread > 0 {
        let badge = format!(" {}", chat.unread);
        line1_spans.push(Span::styled(badge, theme.style_accent()));
    }
    line1_spans.push(Span::raw(" "));
    let pad = area
        .width
        .saturating_sub(display_width_spans(&line1_spans) + time_w);
    if pad > 0 {
        line1_spans.push(Span::raw(" ".repeat(pad as usize)));
    }
    line1_spans.push(Span::styled(time, theme.style_muted()));

    let preview = if chat.preview_from_me {
        format!("You: {}", chat.preview)
    } else {
        chat.preview.clone()
    };
    let preview = truncate_ellipsis(&preview, area.width);

    let lines = if compact || area.height == 1 {
        vec![Line::from(line1_spans)]
    } else {
        vec![
            Line::from(line1_spans),
            Line::from(Span::styled(preview, theme.style_muted())),
        ]
    };

    let p = Paragraph::new(lines);
    frame.render_widget(p, area);
}

fn badge_width(unread: u32) -> u16 {
    if unread == 0 {
        0
    } else {
        (unread.to_string().len() as u16).saturating_add(1)
    }
}

fn display_width_spans(spans: &[Span<'_>]) -> u16 {
    use unicode_width::UnicodeWidthStr;
    spans
        .iter()
        .map(|s| s.content.width())
        .sum::<usize>()
        .min(u16::MAX as usize) as u16
}
