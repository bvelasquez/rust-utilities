use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::viewmodel::{ConnectionStatus, Focus, ViewModel};

use super::glyphs::Glyphs;
use super::paint::fill_rect;
use super::theme::Theme;

pub fn draw_status_bar(frame: &mut Frame, vm: &ViewModel, area: Rect, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    fill_rect(frame, area, ratatui::style::Style::default().bg(theme.bg));

    let glyphs = Glyphs::new(vm.unicode);
    let conn = connection_short(&vm.connection, &glyphs, vm.now_ms);
    let hints = context_hints(vm.focus, vm.overlay.is_some());

    let mut spans = Vec::new();
    spans.push(Span::styled(conn, connection_style(&vm.connection, theme)));

    if let Some(ref label) = vm.noise_filter_label {
        spans.push(Span::raw(" · "));
        spans.push(Span::styled(label.clone(), theme.style_status()));
    }
    if vm.ai_configured {
        spans.push(Span::raw(" · "));
        let ai_label = if vm.ai_strip.is_some() {
            "AI"
        } else {
            "AI off"
        };
        spans.push(Span::styled(ai_label, theme.style_status()));
    }
    if let Some(ref banner) = vm.operate_banner {
        if banner.ready_count > 0 {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(
                format!("Ready {}", banner.ready_count),
                theme.style_accent(),
            ));
        }
        if banner.agent_pending_count > 0 {
            spans.push(Span::raw(" · "));
            spans.push(Span::styled(
                format!("Agent {}", banner.agent_pending_count),
                theme.style_warn(),
            ));
        }
    }

    if let Some(idx) = vm.selected_chat {
        if let Some(row) = vm.chats.get(idx) {
            if let Some(ref needs) = row.needs_you {
                spans.push(Span::raw(" · "));
                spans.push(Span::styled(
                    format!("{} {} · {}", needs.glyph, needs.kind_label, needs.age_label),
                    theme.style_accent(),
                ));
            }
        }
    }

    if let Some(ref toast) = vm.toast {
        spans.push(Span::raw(" · "));
        spans.push(Span::styled(
            toast.clone(),
            theme.style_warn().add_modifier(Modifier::BOLD),
        ));
    }

    let left_w: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let hint_w = hints.chars().count();
    let gap = (area.width as usize).saturating_sub(left_w + hint_w);
    if gap > 0 {
        spans.push(Span::raw(" ".repeat(gap)));
    }
    spans.push(Span::styled(hints, theme.style_status()));

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn sync_age_label(last_sync_ms: i64, now_ms: i64) -> String {
    if now_ms <= 0 || last_sync_ms <= 0 || last_sync_ms > now_ms {
        return String::new();
    }
    let secs = (now_ms - last_sync_ms) / 1000;
    match secs {
        0..=4 => String::new(),
        5..=59 => format!("synced {secs}s ago"),
        60..=3599 => format!("synced {}m ago", secs / 60),
        _ => format!("synced {}h ago", secs / 3600),
    }
}

fn connection_short(status: &ConnectionStatus, glyphs: &Glyphs, now_ms: i64) -> String {
    match status {
        ConnectionStatus::Connecting => format!("{} Connecting", glyphs.connecting()),
        ConnectionStatus::Online { last_sync_ms } => {
            let age = sync_age_label(*last_sync_ms, now_ms);
            if age.is_empty() {
                format!("{} Online", glyphs.online())
            } else {
                format!("{} {} · {}", glyphs.online(), "Online", age)
            }
        }
        ConnectionStatus::Reconnecting {
            attempt,
            retry_in_secs,
            error,
        } => {
            let mut s = format!(
                "{} Reconnecting #{attempt} in {retry_in_secs}s",
                glyphs.reconnecting()
            );
            if let Some(e) = error {
                s.push_str(": ");
                s.push_str(e);
            }
            s
        }
        ConnectionStatus::Offline { error } => {
            format!("{} Offline — {error}", glyphs.offline())
        }
        ConnectionStatus::Degraded { error } => {
            format!("{} Cache stale — {error}", glyphs.reconnecting())
        }
    }
}

fn connection_style(status: &ConnectionStatus, theme: &Theme) -> ratatui::style::Style {
    match status {
        ConnectionStatus::Online { .. } => theme.style_ok(),
        ConnectionStatus::Connecting => theme.style_warn(),
        ConnectionStatus::Reconnecting { .. } => theme.style_warn(),
        ConnectionStatus::Offline { .. } => theme.style_err(),
        ConnectionStatus::Degraded { .. } => theme.style_warn(),
    }
}

fn context_hints(focus: Focus, overlay: bool) -> String {
    if overlay {
        return "↑↓ · Enter · Esc".into();
    }
    match focus {
        Focus::ChatList => "j/k · * fav · U Needs · a AI · F facts · / · f noise · ?".into(),
        Focus::Thread => "j/k · y · a AI · wheel=AI scroll · 1-3 · Tab".into(),
        Focus::Composer => "Enter send · 1-3 chip · wheel on AI · Esc".into(),
    }
}
