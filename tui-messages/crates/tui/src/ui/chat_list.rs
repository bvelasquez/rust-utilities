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
        let count = vm.chats.len();
        let mut title = format!(" Chats ({count})");
        if let Some(ref nf) = vm.noise_filter_label {
            title.push_str(" · ");
            title.push_str(nf);
        }
        let title_w = title.chars().count().min(inner.width as usize);
        let title_para = Paragraph::new(Line::from(Span::styled(
            truncate_ellipsis(&title, title_w as u16),
            theme.style_muted().bg(theme.header_bg),
        )));
        frame.render_widget(title_para, header_area);
        // Hairline under header
        if inner.height > 2 {
            let rule = Rect {
                x: inner.x,
                y: inner.y.saturating_add(header_h),
                width: inner.width,
                height: 1,
            };
            fill_rect(
                frame,
                rule,
                ratatui::style::Style::default().bg(theme.border_color),
            );
            inner.y = inner.y.saturating_add(header_h + 1);
            inner.height = inner.height.saturating_sub(header_h + 1);
        } else {
            inner.y = inner.y.saturating_add(header_h);
            inner.height = inner.height.saturating_sub(header_h);
        }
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
    let visual = build_visual_rows(vm);

    let selected = vm
        .selected_chat
        .unwrap_or(0)
        .min(vm.chats.len().saturating_sub(1));
    let selected_visual = visual
        .iter()
        .position(|v| matches!(v, VisualRow::Chat(i) if *i == selected))
        .unwrap_or(0);

    let visible_rows = (inner.height / row_h).max(1) as usize;
    // Approximate scroll in visual-row units (section headers count as one row_h).
    let scroll_row = selected_visual.saturating_sub(visible_rows.saturating_sub(1));

    let mut y = inner.y;
    for (vi, item) in visual.iter().enumerate().skip(scroll_row) {
        if y + row_h > inner.y + inner.height && !matches!(item, VisualRow::Section(_)) {
            // Section headers are 1 row; chats are row_h.
            if y >= inner.y + inner.height {
                break;
            }
        }
        match item {
            VisualRow::Section(label) => {
                if y >= inner.y + inner.height {
                    break;
                }
                let sec = Rect {
                    x: inner.x,
                    y,
                    width: inner.width,
                    height: 1,
                };
                fill_rect(frame, sec, theme.style_header());
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(" {label}"),
                        theme.style_muted().bg(theme.header_bg),
                    ))),
                    sec,
                );
                y = y.saturating_add(1);
            }
            VisualRow::Chat(i) => {
                if y + row_h > inner.y + inner.height {
                    break;
                }
                let chat = &vm.chats[*i];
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
                    *i == selected,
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
        let _ = vi;
    }
}

enum VisualRow {
    Section(&'static str),
    Chat(usize),
}

fn build_visual_rows(vm: &ViewModel) -> Vec<VisualRow> {
    let mut out = Vec::new();
    let fav = vm.favorite_count.min(vm.chats.len());
    if fav > 0 {
        out.push(VisualRow::Section("Favorites"));
        for i in 0..fav {
            out.push(VisualRow::Chat(i));
        }
        if fav < vm.chats.len() {
            out.push(VisualRow::Section("Recent"));
            for i in fav..vm.chats.len() {
                out.push(VisualRow::Chat(i));
            }
        }
    } else {
        for i in 0..vm.chats.len() {
            out.push(VisualRow::Chat(i));
        }
    }
    out
}

/// Map a screen row within the list body to a chat index (after header).
pub fn chat_index_at_y(
    vm: &ViewModel,
    list_body: Rect,
    row: u16,
    theme: &Theme,
    narrow: bool,
) -> Option<usize> {
    let mut inner = list_body;
    let show_header = !narrow && inner.height > 2;
    if show_header {
        let header_h = 1u16;
        // header + hairline
        let skip = if inner.height > 2 {
            header_h + 1
        } else {
            header_h
        };
        inner.y = inner.y.saturating_add(skip);
        inner.height = inner.height.saturating_sub(skip);
    }
    if row < inner.y || row >= inner.y + inner.height {
        return None;
    }
    let row_h = theme.list_row_height().max(2);
    let visual = build_visual_rows(vm);
    let selected = vm
        .selected_chat
        .unwrap_or(0)
        .min(vm.chats.len().saturating_sub(1));
    let selected_visual = visual
        .iter()
        .position(|v| matches!(v, VisualRow::Chat(i) if *i == selected))
        .unwrap_or(0);
    let visible_rows = (inner.height / row_h).max(1) as usize;
    let scroll_row = selected_visual.saturating_sub(visible_rows.saturating_sub(1));

    let mut y = inner.y;
    for item in visual.iter().skip(scroll_row) {
        match item {
            VisualRow::Section(_) => {
                if row == y {
                    return None;
                }
                y = y.saturating_add(1);
            }
            VisualRow::Chat(i) => {
                if row >= y && row < y + row_h {
                    return Some(*i);
                }
                y = y.saturating_add(row_h);
            }
        }
        if y >= inner.y + inner.height {
            break;
        }
    }
    None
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
    let star = if chat.favorited {
        format!("{} ", glyphs.favorite())
    } else {
        String::new()
    };
    let star_w = star.chars().count() as u16;
    let noise = if chat.noise_marked {
        "# ".to_string()
    } else {
        String::new()
    };
    let noise_w = noise.chars().count() as u16;
    let needs = chat
        .needs_you
        .as_ref()
        .map(|n| format!("{} ", n.glyph))
        .unwrap_or_default();
    let needs_w = needs.chars().count() as u16;

    let mut title = chat.title.clone();
    if chat.is_group {
        title.push(' ');
        title.push_str(glyphs.group());
    }

    let title_max = text_w
        .saturating_sub(time_w + 2 + badge_w + star_w + noise_w + needs_w)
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
        theme
            .style_title()
            .add_modifier(ratatui::style::Modifier::BOLD)
    } else {
        theme.style_text()
    };

    let mut line1 = Vec::new();
    if chat.favorited {
        line1.push(Span::styled(
            star,
            theme
                .style_favorite()
                .bg(if selected { theme.surface } else { theme.bg }),
        ));
    }
    if chat.noise_marked {
        line1.push(Span::styled(
            noise,
            theme
                .style_warn()
                .bg(if selected { theme.surface } else { theme.bg }),
        ));
    }
    if let Some(ref status) = chat.needs_you {
        let needs_style = if status.glyph == "!" {
            theme.style_accent()
        } else {
            theme.style_muted()
        };
        line1.push(Span::styled(
            needs,
            needs_style.bg(if selected { theme.surface } else { theme.bg }),
        ));
    }
    line1.push(Span::styled(title_show, title_style));
    line1.push(Span::raw(" "));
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
