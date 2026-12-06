//! Toast overlay (Telegram-quiet). Motion library left optional — dual ratatui
//! versions in the tachyonfx stack conflict with 0.30; static paint is intentional.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::viewmodel::ViewModel;

use super::theme::Theme;

/// Draw a top-right toast over the frame.
pub fn draw_toast(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    let Some(msg) = vm.toast.as_deref() else {
        return;
    };
    if msg.is_empty() || area.width < 10 || area.height < 3 {
        return;
    }

    let width = (msg.len() as u16 + 4).clamp(16, area.width.saturating_sub(2).min(48));
    let height = 3u16.min(area.height);
    let x = area.x + area.width.saturating_sub(width).saturating_sub(1);
    let y = area.y.saturating_add(1);
    let toast_area = Rect {
        x,
        y,
        width,
        height,
    };

    frame.render_widget(Clear, toast_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(theme.border_type())
        .border_style(theme.style_accent())
        .style(Style::default().bg(theme.surface));
    let inner = block.inner(toast_area);
    frame.render_widget(block, toast_area);
    let p = Paragraph::new(Line::from(Span::styled(
        truncate(msg, inner.width as usize),
        theme.style_text().bg(theme.surface),
    )));
    frame.render_widget(p, inner);
}

fn truncate(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for g in unicode_segmentation::UnicodeSegmentation::graphemes(s, true) {
        let gw = unicode_width::UnicodeWidthStr::width(g);
        if w + gw > width {
            break;
        }
        out.push_str(g);
        w += gw;
    }
    out
}
