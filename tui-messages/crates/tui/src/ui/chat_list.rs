use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use crate::viewmodel::{ChatRow, Focus, ViewModel};

use super::glyphs::Glyphs;
use super::layout::UiLayout;
use super::paint::fill_rect;
use super::theme::Theme;
use super::time::format_relative;
use super::wrap::truncate_ellipsis;

const AVATAR_W: u16 = 3;
const ACCENT_BAR_W: u16 = 1;
const ROW_PAD: u16 = 1;

pub fn draw_chat_list(
    frame: &mut Frame,
    vm: &ViewModel,
    area: Rect,
    layout: &UiLayout,
    theme: &Theme,
    offset_secs: i32,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    fill_rect(frame, area, ratatui::style::Style::default().bg(theme.bg));

    let mut inner = area;
    let show_header = !layout.narrow && inner.height > 2;
    if show_header {
        let header_h = 1u16.min(inner.height);
        let header_area = Rect {
            x: inner.x,
            y: inner.y,
            width: inner.width,
            height: header_h,
        };
        fill_rect(frame, header_area, theme.style_header());
        let title = Paragraph::new(Line::from(Span::styled(
            " Chats",
            theme.style_muted().bg(theme.header_bg),
        )));
        frame.render_widget(title, header_area);
        inner.y = inner.y.saturating_add(header_h);
        inner.height = inner.height.saturating_sub(header_h);
    }

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    if vm.chats.is_empty() {
        let p = Paragraph::new("No conversations yet. Messages sync automatically.")
            .style(theme.style_muted())
            .wrap(Wrap { trim: true });
        frame.render_widget(p, inner);
        return;
    }

    let glyphs = Glyphs::new(vm.unicode);
    let row_h = theme.list_row_height().max(2);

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
            vm.focus == Focus::ChatList && vm.overlay.is_none(),
            vm,
            theme,
            offset_secs,
            &glyphs,
            row_h,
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
    pane_focused: bool,
    vm: &ViewModel,
    theme: &Theme,
    offset_secs: i32,
    glyphs: &Glyphs,
    row_h: u16,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let base_bg = if selected {
        theme.style_selected_row()
    } else {
        theme.style_list_row()
    };
    fill_rect(frame, area, base_bg);

    if selected {
        let bar = Rect {
            x: area.x,
            y: area.y,
            width: ACCENT_BAR_W.min(area.width),
            height: area.height,
        };
        fill_rect(
            frame,
            bar,
            ratatui::style::Style::default().bg(if pane_focused {
                theme.accent
            } else {
                theme.border_focused
            }),
        );
    }

    let content_x = area.x.saturating_add(ACCENT_BAR_W + ROW_PAD);
    let content_w = area.width.saturating_sub(ACCENT_BAR_W + ROW_PAD + ROW_PAD);

    let avatar_area = Rect {
        x: content_x,
        y: area.y,
        width: AVATAR_W.min(content_w),
        height: row_h.min(area.height),
    };
    let initial = avatar_initial(&chat.title);
    let avatar = Paragraph::new(Line::from(Span::styled(
        format!(" {initial}"),
        theme.style_avatar(),
    )));
    frame.render_widget(avatar, avatar_area);

    let text_x = content_x.saturating_add(AVATAR_W);
    let text_w = content_w.saturating_sub(AVATAR_W);
    if text_w == 0 {
        return;
    }

    let time = format_relative(chat.last_activity_ms, vm.now_ms, offset_secs);
    let time_w = time.len().min(text_w as usize) as u16;
    let badge_w = unread_pill_width(chat.unread);

    let mut title = chat.title.clone();
    if chat.is_group {
        title.push(' ');
        title.push_str(glyphs.group());
    }

    let title_max = text_w
        .saturating_sub(time_w + 2 + badge_w)
        .saturating_sub(1);
    let title_show = truncate_ellipsis(&title, title_max);

    let title_style = if selected {
        if theme.no_color {
            theme.style_selected_row()
        } else {
            ratatui::style::Style::default()
                .fg(theme.accent)
                .bg(theme.surface)
                .add_modifier(ratatui::style::Modifier::BOLD)
        }
    } else if chat.unread > 0 {
        theme.style_title()
    } else {
        theme.style_text()
    };

    let mut line1 = vec![Span::styled(title_show, title_style), Span::raw(" ")];
    if chat.unread > 0 {
        line1.push(Span::styled(
            unread_pill(chat.unread),
            theme.style_unread_badge(),
        ));
    }
    let used = display_width_spans(&line1);
    let pad = text_w.saturating_sub(used + time_w);
    if pad > 0 {
        line1.push(Span::raw(" ".repeat(pad as usize)));
    }
    line1.push(Span::styled(time, theme.style_muted()));

    let preview = if chat.preview_from_me {
        format!("You: {}", chat.preview)
    } else {
        chat.preview.clone()
    };
    let preview = truncate_ellipsis(&preview, text_w);

    let text_area = Rect {
        x: text_x,
        y: area.y,
        width: text_w,
        height: area.height,
    };

    let lines = if area.height >= 2 {
        vec![
            Line::from(line1),
            Line::from(Span::styled(preview, theme.style_muted())),
        ]
    } else {
        vec![Line::from(line1)]
    };

    frame.render_widget(Paragraph::new(lines), text_area);
}

fn avatar_initial(title: &str) -> char {
    title
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().next().unwrap_or('?'))
        .unwrap_or('?')
}

fn unread_pill(unread: u32) -> String {
    if unread > 99 {
        " 99+".to_string()
    } else {
        format!(" {unread} ")
    }
}

fn unread_pill_width(unread: u32) -> u16 {
    if unread == 0 {
        0
    } else {
        unread_pill(unread).len() as u16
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
