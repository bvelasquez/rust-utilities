use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::viewmodel::{Focus, ThreadView, ViewModel};

use super::layout::UiLayout;
use super::theme::Theme;
use super::thread_layout::{ThreadLayoutCtx, ThreadLineKind};

pub fn draw_thread(
    frame: &mut Frame,
    vm: &ViewModel,
    thread: &ThreadView,
    area: Rect,
    _layout: &UiLayout,
    theme: &Theme,
    offset_secs: i32,
) {
    let focused = vm.focus == Focus::Thread && vm.overlay.is_none();
    let border_style = if focused {
        theme.style_accent()
    } else {
        theme.style_dim_focus()
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(
            format!(" {} ", thread.title),
            theme.style_text().add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let header_h = 1u16.min(inner.height);
    let header_area = Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: header_h,
    };
    let body_area = Rect {
        x: inner.x,
        y: inner.y.saturating_add(header_h),
        width: inner.width,
        height: inner.height.saturating_sub(header_h),
    };

    let subtitle = truncate_end(&thread.subtitle, inner.width);
    let header = Paragraph::new(Line::from(vec![
        Span::raw(" "),
        Span::styled(subtitle, theme.style_muted()),
    ]));
    frame.render_widget(header, header_area);

    if body_area.height == 0 {
        return;
    }

    let ctx = ThreadLayoutCtx::new(thread, body_area.width, vm.unicode, vm.now_ms, offset_secs);
    let total = ctx.total_line_count();
    let viewport = body_area.height as usize;
    let max_scroll = total.saturating_sub(viewport);
    let scroll = thread.scroll_from_bottom.min(max_scroll);
    let start = total.saturating_sub(viewport + scroll);
    let end = total.saturating_sub(scroll);

    let visible = ctx.slice_lines(start, end);
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(visible.len());
    for row in visible {
        let line = render_thread_line_styled(&row, body_area.width, theme);
        lines.push(line);
    }

    let p = Paragraph::new(lines);
    frame.render_widget(p, body_area);
}

pub(crate) fn render_thread_line_styled(
    row: &super::thread_layout::ThreadLine,
    width: u16,
    theme: &Theme,
) -> Line<'static> {
    let w = width as usize;
    match row.kind {
        ThreadLineKind::HintOlder | ThreadLineKind::HintLoading => {
            center_line(&row.text, w, theme.style_muted())
        }
        ThreadLineKind::DaySeparator => center_line(&row.text, w, theme.style_muted()),
        ThreadLineKind::System => center_line(&row.text, w, theme.style_muted()),
        ThreadLineKind::SenderLabel => Line::from(vec![
            Span::raw(" "),
            Span::styled(
                row.text.clone(),
                theme.style_muted().add_modifier(Modifier::BOLD),
            ),
        ]),
        ThreadLineKind::BubbleLine { is_from_me, .. } => {
            let style = if row.text == "Message retracted" {
                theme.style_muted().add_modifier(Modifier::ITALIC)
            } else if is_from_me {
                theme.style_outgoing_bubble()
            } else {
                theme.style_incoming_bubble()
            };
            if is_from_me {
                align_right(&row.text, w, style)
            } else {
                align_left(&row.text, w, style)
            }
        }
        ThreadLineKind::BubbleTime => {
            Line::from(Span::styled(row.text.clone(), theme.style_muted()))
        }
        ThreadLineKind::BubbleStatus => {
            let style = if row.text.contains("Failed") {
                theme.style_err()
            } else {
                theme.style_muted()
            };
            Line::from(Span::styled(row.text.clone(), style))
        }
    }
}

fn center_line(text: &str, width: usize, style: Style) -> Line<'static> {
    if width == 0 {
        return Line::from("");
    }
    let tw = text.width();
    if tw >= width {
        return Line::from(Span::styled(truncate_end(text, width as u16), style));
    }
    let pad = (width - tw) / 2;
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(text.to_string(), style),
    ])
}

fn align_left(text: &str, width: usize, style: Style) -> Line<'static> {
    let bubble = format!(" {} ", text);
    if bubble.width() > width {
        return Line::from(Span::styled(truncate_end(&bubble, width as u16), style));
    }
    Line::from(Span::styled(bubble, style))
}

fn align_right(text: &str, width: usize, style: Style) -> Line<'static> {
    let bubble = format!(" {} ", text);
    let bw = bubble.width();
    if bw >= width {
        return Line::from(Span::styled(truncate_end(&bubble, width as u16), style));
    }
    let pad = width - bw;
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(bubble, style),
    ])
}

fn truncate_end(text: &str, max: u16) -> String {
    super::wrap::truncate_ellipsis(text, max)
}
