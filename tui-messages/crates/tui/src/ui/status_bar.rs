use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::viewmodel::{ConnectionStatus, Focus, ViewModel};

use super::glyphs::Glyphs;
use super::theme::Theme;

pub fn draw_status_bar(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let glyphs = Glyphs::new(vm.unicode);
    let left = connection_line(&vm.connection, &glyphs, vm.now_ms);
    let hints = context_hints(vm.focus, vm.overlay.is_some());

    let mut spans = Vec::new();
    spans.push(Span::styled(left, connection_style(&vm.connection, theme)));

    if let Some(ref toast) = vm.toast {
        spans.push(Span::styled(
            format!("  {}  ", toast),
            theme.style_warn().add_modifier(Modifier::BOLD),
        ));
    }

    let left_w: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let hint_w = hints.chars().count();
    let gap = (area.width as usize).saturating_sub(left_w + hint_w);
    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
    }
    spans.push(Span::styled(hints, theme.style_muted()));

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// "synced 5s ago" style age; empty when the clock is unknown or in the future.
fn sync_age_label(last_sync_ms: i64, now_ms: i64) -> String {
    if now_ms <= 0 || last_sync_ms <= 0 || last_sync_ms > now_ms {
        return String::new();
    }
    let secs = (now_ms - last_sync_ms) / 1000;
    match secs {
        0..=4 => String::new(),
        5..=59 => format!(" (synced {secs}s ago)"),
        60..=3599 => format!(" (synced {}m ago)", secs / 60),
        _ => format!(" (synced {}h ago)", secs / 3600),
    }
}

fn connection_line(status: &ConnectionStatus, glyphs: &Glyphs, now_ms: i64) -> String {
    match status {
        ConnectionStatus::Connecting => format!("{} Connecting…", glyphs.connecting()),
        ConnectionStatus::Online { last_sync_ms } => format!(
            "{} Online{}",
            glyphs.online(),
            sync_age_label(*last_sync_ms, now_ms)
        ),
        ConnectionStatus::Reconnecting {
            attempt,
            retry_in_secs,
            error,
        } => {
            let mut s = format!(
                "{} Reconnecting (attempt {}, retry in {}s)",
                glyphs.reconnecting(),
                attempt,
                retry_in_secs
            );
            if let Some(e) = error {
                s.push_str(": ");
                s.push_str(e);
            }
            s
        }
        ConnectionStatus::Offline { error } => {
            format!("{} Offline: {} — run `tm doctor`", glyphs.offline(), error)
        }
    }
}

fn connection_style(status: &ConnectionStatus, theme: &Theme) -> ratatui::style::Style {
    match status {
        ConnectionStatus::Online { .. } => theme.style_ok(),
        ConnectionStatus::Connecting => theme.style_warn(),
        ConnectionStatus::Reconnecting { .. } => theme.style_warn(),
        ConnectionStatus::Offline { .. } => theme.style_err(),
    }
}

fn context_hints(focus: Focus, overlay: bool) -> String {
    if overlay {
        return "Type  ↑↓  Enter  Esc".into();
    }
    match focus {
        Focus::ChatList => "Enter open  n new  ^K search  ? help  q quit".into(),
        Focus::Thread => "j/k  PgUp/PgDn  Home/End  Tab  Esc  r".into(),
        Focus::Composer => "Enter send  Shift-Enter newline  Esc  ^C".into(),
    }
}
