use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::viewmodel::{Focus, ImageThumbView, ThreadItem, ThreadView, ViewModel};

use super::layout::UiLayout;
use super::paint::fill_rect;
use super::theme::Theme;
use super::thread_layout::{ThreadLayoutCtx, ThreadLineKind};

/// Title row + hairline under the header.
pub const THREAD_HEADER_ROWS: u16 = 2;

/// Draw the thread pane. Returns the cell rect covering the selected image's
/// placeholder rows when a pixel-protocol overlay should paint there.
pub fn draw_thread(
    frame: &mut Frame,
    vm: &ViewModel,
    thread: &ThreadView,
    area: Rect,
    _layout: &UiLayout,
    theme: &Theme,
    offset_secs: i32,
) -> Option<Rect> {
    if area.width == 0 || area.height == 0 {
        return None;
    }

    fill_rect(frame, area, ratatui::style::Style::default().bg(theme.bg));

    let header_h = THREAD_HEADER_ROWS.min(area.height);
    let header_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: header_h,
    };
    let body_area = Rect {
        x: area.x,
        y: area.y.saturating_add(header_h),
        width: area.width,
        height: area.height.saturating_sub(header_h),
    };

    draw_thread_header(frame, thread, header_area, theme);

    if body_area.height == 0 || body_area.width == 0 {
        return None;
    }

    let ctx = ThreadLayoutCtx::new(thread, body_area.width, vm.unicode, vm.now_ms, offset_secs);
    let total = ctx.total_line_count();
    let viewport = body_area.height as usize;
    let max_scroll = total.saturating_sub(viewport);
    let scroll = thread.scroll_from_bottom.min(max_scroll);
    let start = total.saturating_sub(viewport + scroll);
    let end = total.saturating_sub(scroll);

    let selected = thread.selected_item_index;
    let visible = ctx.slice_lines(start, end);
    let mut lines: Vec<Line<'_>> = Vec::with_capacity(visible.len());
    let mut pixel_band: Option<(u16, u16)> = None; // (first_row_y, last_row_y inclusive)
    let mut pixel_is_me = false;
    let gutter = theme.bubble_side_gutter();

    for (vis_i, row) in visible.iter().enumerate() {
        let is_sel = selected == Some(row.item_index);
        let thumb = thumb_for_item(thread, row.item_index);
        let pixel_slot = is_sel
            && matches!(row.kind, ThreadLineKind::ImageRow { .. })
            && thread
                .items
                .get(row.item_index)
                .and_then(|it| match it {
                    ThreadItem::Bubble(b) => Some(b.image_pixel_slot),
                    _ => None,
                })
                .unwrap_or(false);
        let line = if pixel_slot {
            // Leave blank cells for Kitty/Sixel/iTerm to paint into.
            if let ThreadLineKind::ImageRow { is_from_me, .. } = row.kind {
                pixel_is_me = is_from_me;
            }
            let y = body_area.y.saturating_add(vis_i as u16);
            pixel_band = Some(match pixel_band {
                Some((y0, _)) => (y0, y),
                None => (y, y),
            });
            blank_image_row(body_area.width as usize, pixel_is_me, theme)
        } else {
            render_thread_line_styled(row, body_area.width, theme, is_sel, thumb)
        };
        lines.push(line);
    }

    let p = Paragraph::new(lines);
    frame.render_widget(p, body_area);

    let _focused = vm.focus == Focus::Thread && vm.overlay.is_none();

    let (y0, y1) = pixel_band?;
    let height = y1.saturating_sub(y0).saturating_add(1);
    // Match bubble horizontal alignment roughly.
    let (x, width) = if pixel_is_me {
        let w = body_area
            .width
            .saturating_sub(gutter.saturating_mul(2))
            .min(crate::media::PREVIEW_MAX_COLS);
        let x = body_area
            .x
            .saturating_add(body_area.width.saturating_sub(w.saturating_add(gutter)));
        (x, w)
    } else {
        let w = body_area
            .width
            .saturating_sub(gutter.saturating_mul(2))
            .min(crate::media::PREVIEW_MAX_COLS);
        (body_area.x.saturating_add(gutter), w)
    };
    Some(Rect {
        x,
        y: y0,
        width: width.max(1),
        height,
    })
}

fn blank_image_row(width: usize, is_from_me: bool, theme: &Theme) -> Line<'static> {
    // Transparent-ish empty line; pixel protocol draws on top.
    let _ = (width, is_from_me, theme);
    Line::from("")
}

fn draw_thread_header(frame: &mut Frame, thread: &ThreadView, area: Rect, theme: &Theme) {
    if area.height == 0 {
        return;
    }

    let title_h = 1u16.min(area.height);
    let title_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: title_h,
    };
    fill_rect(frame, title_area, theme.style_header());

    let subtitle = truncate_end(
        &thread.subtitle,
        area.width.saturating_sub(thread.title.len() as u16 + 6),
    );
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(thread.title.clone(), theme.style_title()),
    ];
    if !subtitle.is_empty() {
        spans.push(Span::styled(
            format!("  ·  {subtitle}"),
            theme.style_muted(),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), title_area);

    if area.height < 2 {
        return;
    }
    let rule = Rect {
        x: area.x,
        y: area.y.saturating_add(1),
        width: area.width,
        height: 1,
    };
    fill_rect(
        frame,
        rule,
        ratatui::style::Style::default().bg(theme.border_color),
    );
}

fn thumb_for_item(thread: &ThreadView, item_index: usize) -> Option<&ImageThumbView> {
    thread.items.get(item_index).and_then(|it| match it {
        ThreadItem::Bubble(b) => b.image_thumb.as_ref(),
        _ => None,
    })
}

pub(crate) fn render_thread_line_styled(
    row: &super::thread_layout::ThreadLine,
    width: u16,
    theme: &Theme,
    selected: bool,
    thumb: Option<&ImageThumbView>,
) -> Line<'static> {
    let w = width as usize;
    match row.kind {
        ThreadLineKind::HintOlder | ThreadLineKind::HintLoading => {
            center_line(&row.text, w, theme.style_muted())
        }
        ThreadLineKind::DaySeparator => day_pill_line(&row.text, w, theme),
        ThreadLineKind::System => center_line(&row.text, w, theme.style_muted()),
        ThreadLineKind::Gap => Line::from(""),
        ThreadLineKind::SenderLabel => Line::from(vec![
            Span::raw(" ".repeat(theme.bubble_side_gutter() as usize + 1)),
            Span::styled(
                row.text.clone(),
                theme.style_muted().add_modifier(Modifier::BOLD),
            ),
        ]),
        ThreadLineKind::BubbleReplyQuote { is_from_me } => {
            let mut style = theme
                .style_muted()
                .add_modifier(Modifier::ITALIC | Modifier::DIM);
            if selected {
                style = style
                    .add_modifier(Modifier::BOLD)
                    .bg(theme.accent)
                    .fg(theme.accent_fg);
            }
            if is_from_me {
                align_right(&row.text, w, style, theme)
            } else {
                align_left(&row.text, w, style, theme)
            }
        }
        ThreadLineKind::ImageRow {
            is_from_me,
            row_index,
        } => render_image_row(thumb, row_index, is_from_me, w, theme, selected),
        ThreadLineKind::BubbleLine { is_from_me, .. } => {
            let mut style = if row.text == "Message retracted" {
                theme.style_muted().add_modifier(Modifier::ITALIC)
            } else if is_from_me {
                theme.style_outgoing_bubble()
            } else {
                theme.style_incoming_bubble()
            };
            if selected {
                style = style
                    .add_modifier(Modifier::BOLD)
                    .bg(theme.accent)
                    .fg(theme.accent_fg);
            }
            if is_from_me {
                align_right(&row.text, w, style, theme)
            } else {
                align_left(&row.text, w, style, theme)
            }
        }
        ThreadLineKind::BubbleTime { is_from_me } => meta_line(
            &row.text,
            w,
            is_from_me,
            theme.style_muted().add_modifier(Modifier::DIM),
            theme,
        ),
        ThreadLineKind::BubbleStatus { is_from_me } => {
            let style = if row.text.contains("Failed") {
                theme.style_err()
            } else if row.text.contains("sending") {
                theme.style_warn()
            } else {
                theme.style_muted().add_modifier(Modifier::DIM)
            };
            meta_line(&row.text, w, is_from_me, style, theme)
        }
        ThreadLineKind::BubbleReactions { is_from_me } => meta_line(
            &row.text,
            w,
            is_from_me,
            theme.style_muted().add_modifier(Modifier::DIM),
            theme,
        ),
    }
}

fn day_pill_line(text: &str, width: usize, theme: &Theme) -> Line<'static> {
    let pill = format!(" {text} ");
    center_line(&pill, width, theme.style_day_pill())
}

fn render_image_row(
    thumb: Option<&ImageThumbView>,
    row_index: usize,
    is_from_me: bool,
    width: usize,
    theme: &Theme,
    selected: bool,
) -> Line<'static> {
    let Some(thumb) = thumb else {
        return Line::from("");
    };
    let Some(cells) = thumb.rows.get(row_index) else {
        return Line::from("");
    };
    let gutter = theme.bubble_side_gutter() as usize;
    let mut spans: Vec<Span<'static>> = Vec::with_capacity(cells.len() + 2);
    let content_w = cells.len();
    if is_from_me {
        let pad = width.saturating_sub(content_w.saturating_add(gutter));
        spans.push(Span::raw(" ".repeat(pad)));
    } else {
        spans.push(Span::raw(" ".repeat(gutter.min(width))));
    }
    for cell in cells {
        let mut style = Style::default()
            .fg(Color::Rgb(cell.fg[0], cell.fg[1], cell.fg[2]))
            .bg(Color::Rgb(cell.bg[0], cell.bg[1], cell.bg[2]));
        if selected {
            style = style.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(cell.ch.to_string(), style));
    }
    if is_from_me {
        spans.push(Span::raw(" ".repeat(gutter)));
    }
    Line::from(spans)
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

fn align_left(text: &str, width: usize, style: Style, theme: &Theme) -> Line<'static> {
    let gutter = theme.bubble_side_gutter() as usize;
    let bubble = bubble_padding(text, theme);
    let bw = bubble.width();
    if gutter + bw > width {
        return Line::from(vec![
            Span::raw(" ".repeat(gutter.min(width))),
            Span::styled(
                truncate_end(&bubble, width.saturating_sub(gutter) as u16),
                style,
            ),
        ]);
    }
    Line::from(vec![
        Span::raw(" ".repeat(gutter)),
        Span::styled(bubble, style),
    ])
}

fn align_right(text: &str, width: usize, style: Style, theme: &Theme) -> Line<'static> {
    let gutter = theme.bubble_side_gutter() as usize;
    let bubble = bubble_padding(text, theme);
    let bw = bubble.width();
    if bw + gutter >= width {
        return Line::from(Span::styled(truncate_end(&bubble, width as u16), style));
    }
    let pad = width - bw - gutter;
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(bubble, style),
        Span::raw(" ".repeat(gutter)),
    ])
}

fn meta_line(
    text: &str,
    width: usize,
    is_from_me: bool,
    style: Style,
    theme: &Theme,
) -> Line<'static> {
    let gutter = theme.bubble_side_gutter() as usize;
    let inner = theme.bubble_inner_pad() as usize;
    if is_from_me {
        let tw = text.width();
        if tw + gutter >= width {
            return Line::from(Span::styled(truncate_end(text, width as u16), style));
        }
        let pad = width - tw - gutter;
        Line::from(vec![
            Span::raw(" ".repeat(pad)),
            Span::styled(text.to_string(), style),
            Span::raw(" ".repeat(gutter)),
        ])
    } else {
        let lead = gutter + inner;
        Line::from(vec![
            Span::raw(" ".repeat(lead.min(width))),
            Span::styled(truncate_end(text, width.saturating_sub(lead) as u16), style),
        ])
    }
}

fn bubble_padding(text: &str, theme: &Theme) -> String {
    let pad = " ".repeat(theme.bubble_inner_pad() as usize);
    format!("{pad}{text}{pad}")
}

fn truncate_end(text: &str, max: u16) -> String {
    super::wrap::truncate_ellipsis(text, max)
}
