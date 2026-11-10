//! Terminal setup for the interactive connect screen.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::ExecutableCommand;

use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, Paragraph};
use ratatui::Frame;

use tm_client::connect::{CheckStatus, DiscoveredServer};

use super::connect_screen::{ConnectScreen, Field};

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn enable_connect_terminal() -> anyhow::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    stdout.execute(EnterAlternateScreen)?;
    let _ = stdout.execute(EnableBracketedPaste);
    TERMINAL_ACTIVE.store(true, Ordering::SeqCst);
    Ok(())
}

pub fn restore_connect_terminal() -> anyhow::Result<()> {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let mut stdout = io::stdout();
    let _ = stdout.execute(DisableBracketedPaste);
    let _ = stdout.execute(LeaveAlternateScreen);
    disable_raw_mode()?;
    let _ = stdout.flush();
    Ok(())
}

pub fn install_connect_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore_connect_terminal();
        previous(info);
    }));
}

pub fn render_connect(frame: &mut Frame, area: ratatui::layout::Rect, state: &ConnectScreen) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Length(2),
            Constraint::Length(3),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(state.title.as_str()).style(Style::default().add_modifier(Modifier::BOLD)),
        chunks[0],
    );

    if state.show_diagnostics {
        render_diagnostics(frame, chunks[1], &state.diagnostics);
    } else {
        render_discovery_list(frame, chunks[1], state);
    }

    let server_style = if state.focus == Field::Server {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    frame.render_widget(
        Paragraph::new(format!("Server or tm:// link\n{}", state.server_input))
            .block(Block::default().borders(Borders::ALL).title("Server"))
            .style(server_style),
        chunks[2],
    );

    let code_style = if state.focus == Field::Code {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    frame.render_widget(
        Paragraph::new(format!("Pairing code\n{}", state.code_display()))
            .block(Block::default().borders(Borders::ALL).title("Code"))
            .style(code_style),
        chunks[3],
    );

    let mut footer = vec![Line::from(state.hint.as_str())];
    if let Some(err) = &state.error {
        footer.push(Line::from(vec![
            Span::raw("Error: "),
            Span::styled(err.as_str(), Style::default().add_modifier(Modifier::BOLD)),
        ]));
        footer.push(Line::from("Press d for diagnostics"));
    }
    if let Some(msg) = &state.status_message {
        footer.push(Line::from(msg.as_str()));
    }
    footer.push(Line::from("Enter connect · Tab switch · Esc quit"));
    frame.render_widget(Paragraph::new(footer), chunks[5]);
    let _ = chunks[4];
}

fn render_discovery_list(frame: &mut Frame, area: ratatui::layout::Rect, state: &ConnectScreen) {
    let items: Vec<ListItem<'_>> = if state.discovered.is_empty() {
        let label = if state.discovery_searching {
            "searching..."
        } else {
            "(no servers found)"
        };
        vec![ListItem::new(label)]
    } else {
        state
            .discovered
            .iter()
            .enumerate()
            .map(|(i, s)| render_server_item(s, i == state.list_index))
            .collect()
    };
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Discovered servers"),
    );
    frame.render_widget(list, area);
}

fn render_server_item(s: &DiscoveredServer, selected: bool) -> ListItem<'_> {
    let via = match s.via {
        tm_client::connect::DiscoveryVia::Tailscale => "tailscale",
        tm_client::connect::DiscoveryVia::Mdns => "mdns",
    };
    let line = format!("{} — {}:{} ({via})", s.name, s.host, s.port);
    let style = if selected {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        Style::default()
    };
    ListItem::new(line).style(style)
}

fn render_diagnostics(
    frame: &mut Frame,
    area: ratatui::layout::Rect,
    checks: &[tm_client::connect::CheckResult],
) {
    let items: Vec<ListItem<'_>> = checks
        .iter()
        .map(|c| {
            let mark = match c.status {
                CheckStatus::Pass => "PASS",
                CheckStatus::Warn => "WARN",
                CheckStatus::Fail => "FAIL",
            };
            let mut line = format!("[{mark}] {} — {}", c.name, c.detail);
            if let Some(fix) = &c.fix {
                line.push_str(&format!(" (fix: {fix})"));
            }
            ListItem::new(line)
        })
        .collect();
    let list = List::new(items).block(Block::default().borders(Borders::ALL).title("Diagnostics"));
    frame.render_widget(list, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn test_backend_renders_title_and_hint() {
        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).unwrap();
        let state = ConnectScreen::default();
        term.draw(|f| render_connect(f, f.area(), &state)).unwrap();
        let buf = term.backend().buffer();
        let text: String = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| buf[(x, y)].symbol().chars().next()))
            .flatten()
            .collect();
        assert!(text.contains("Connect to your Mac"));
        assert!(text.contains("tmd pair"));
    }
}
