use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::viewmodel::ViewModel;

use super::paint::fill_rect;
use super::theme::Theme;

pub const OPERATE_ROWS: u16 = 1;

pub fn draw_operate_banner(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    let Some(banner) = vm.operate_banner.as_ref() else {
        return;
    };
    if area.width == 0 || area.height == 0 {
        return;
    }

    fill_rect(frame, area, ratatui::style::Style::default().bg(theme.surface));

    let mut spans = Vec::new();
    if banner.ready_count > 0 {
        spans.push(Span::styled(
            format!(
                "Ready {}/{}",
                banner.ready_index + 1,
                banner.ready_count
            ),
            theme.style_accent().add_modifier(Modifier::BOLD),
        ));
        if !banner.ready_chat_title.is_empty() {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(
                banner.ready_chat_title.clone(),
                theme.style_text(),
            ));
        }
        spans.push(Span::styled(
            "  [ ] Ctrl-Y send",
            theme.style_muted(),
        ));
    }
    if banner.agent_pending_count > 0 {
        if !spans.is_empty() {
            spans.push(Span::raw("  |  "));
        }
        spans.push(Span::styled(
            format!("Agent {}", banner.agent_pending_count),
            theme.style_warn().add_modifier(Modifier::BOLD),
        ));
        if let Some(ref p) = banner.agent_preview {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(p.chat_label.clone(), theme.style_text()));
            spans.push(Span::raw(": "));
            spans.push(Span::styled(p.preview.clone(), theme.style_muted()));
        }
        spans.push(Span::styled(
            "  Shift+A · Ctrl-Shift-Y/N",
            theme.style_muted(),
        ));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}