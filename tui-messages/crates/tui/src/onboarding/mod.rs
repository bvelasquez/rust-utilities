//! Connect and doctor flows. Owned by the Setup-client agent.
//!
//! FROZEN INTERFACE (parent): the signatures below are called by `main.rs`
//! and `app::run`; do not change them.

mod connect_screen;
mod terminal;

use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tm_client::config::Config;
use tm_client::connect::{
    default_device_name, diagnose, discover, pair, user_message, CheckStatus, DiscoveredServer,
};
use tm_proto::pair::normalize_code;
use tm_proto::TmLink;

use crate::args::ConnectArgs;

use connect_screen::{ConnectAction, ConnectScreen, KeyAction};
use terminal::render_connect;

/// `tm connect [target] [--code] [--name]`: non-interactive when `target` and
/// `code` are given (or embedded in a `tm://` link), otherwise discovery plus
/// prompts. Saves the config on success.
pub async fn run_connect(args: &ConnectArgs, json: bool) -> anyhow::Result<()> {
    let (link, code, device_name) = resolve_connect_inputs(args, json).await?;
    let cfg = pair(&link, &code, &device_name)
        .await
        .map_err(|e| anyhow::anyhow!(user_message(&e)))?;
    if json {
        let server_name = cfg.server_name.as_deref().unwrap_or("server");
        println!(
            "{}",
            serde_json::json!({
                "connected": true,
                "server": {
                    "url": cfg.server_url,
                    "name": server_name,
                    "id": cfg.server_id,
                }
            })
        );
    } else {
        let name = cfg.server_name.as_deref().unwrap_or("server");
        println!("Connected to {name}. Run `tm` to open your messages.");
    }
    Ok(())
}

/// `tm doctor`: connectivity/auth/protocol diagnosis with plain-language fixes.
pub async fn run_doctor(json: bool) -> anyhow::Result<()> {
    let cfg = Config::load()?;
    let results = diagnose(cfg.as_ref()).await;
    let any_fail = results.iter().any(|r| r.status == CheckStatus::Fail);
    if json {
        let rows: Vec<_> = results
            .iter()
            .map(|r| {
                serde_json::json!({
                    "name": r.name,
                    "status": format!("{:?}", r.status),
                    "detail": r.detail,
                    "fix": r.fix,
                })
            })
            .collect();
        println!("{}", serde_json::to_string(&rows)?);
    } else {
        for r in &results {
            let mark = match r.status {
                CheckStatus::Pass => "PASS",
                CheckStatus::Warn => "WARN",
                CheckStatus::Fail => "FAIL",
            };
            eprintln!("[{mark}] {} — {}", r.name, r.detail);
            if let Some(fix) = &r.fix {
                eprintln!("      fix: {fix}");
            }
        }
    }
    if any_fail {
        std::process::exit(1);
    }
    Ok(())
}

/// Called by `app::run` BEFORE the main TUI starts. Returns the saved config
/// if one exists (or env overrides provide one); otherwise runs the
/// interactive connect screen (its own terminal session: setup and restore),
/// saves the result and returns it. `Ok(None)` when the user quits without
/// connecting.
pub async fn ensure_config() -> anyhow::Result<Option<Config>> {
    if let Some(cfg) = Config::load()? {
        return Ok(Some(cfg));
    }
    run_interactive_connect_screen().await
}

async fn resolve_connect_inputs(
    args: &ConnectArgs,
    json: bool,
) -> anyhow::Result<(TmLink, String, String)> {
    let device_name = args
        .name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(default_device_name);

    let mut link: Option<TmLink> = None;
    let mut code: Option<String> = None;

    if let Some(ref target) = args.target {
        let parsed = TmLink::parse(target).map_err(|e| anyhow::anyhow!("invalid target: {e}"))?;
        if parsed.code.is_some() {
            code = parsed.code.clone();
        }
        link = Some(parsed);
    }

    if let Some(ref c) = args.code {
        code = normalize_code(c);
    }

    if link.is_none() {
        if json {
            anyhow::bail!("--json requires a target and pairing code (or tm:// link with ?code=)");
        }
        if !io::stdin().is_terminal() {
            anyhow::bail!(
                "No server specified. Usage: tm connect HOST --code XXXX-XXXX  (or tm:// link)"
            );
        }
        eprintln!("Searching Tailscale and the local network...");
        let servers = discover(Duration::from_secs(4)).await;
        let picked = pick_discovered_server(&servers, json)?;
        link = Some(TmLink::new(picked.host, picked.port));
    }

    let link = link.ok_or_else(|| anyhow::anyhow!("no server target"))?;

    let code = match code {
        Some(c) => c,
        None if json => {
            anyhow::bail!("--json requires --code or ?code= in the link");
        }
        None if !io::stdin().is_terminal() => {
            anyhow::bail!("pairing code required: tm connect HOST --code XXXX-XXXX");
        }
        None => prompt_line("Pairing code: ")?,
    };

    let code = normalize_code(&code).ok_or_else(|| anyhow::anyhow!("invalid pairing code"))?;
    Ok((link, code, device_name))
}

fn pick_discovered_server(
    servers: &[DiscoveredServer],
    json: bool,
) -> anyhow::Result<DiscoveredServer> {
    match servers.len() {
        0 => anyhow::bail!("No servers found. Pass a host or tm:// link explicitly."),
        1 => Ok(servers[0].clone()),
        _ if json => anyhow::bail!("multiple servers found; specify a target with --json"),
        _ => {
            eprintln!("Found {} servers:", servers.len());
            for (i, s) in servers.iter().enumerate() {
                eprintln!("  {}) {} — {}:{}", i + 1, s.name, s.host, s.port);
            }
            let choice = prompt_line("Pick a number: ")?;
            let idx: usize = choice
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("invalid choice"))?;
            if idx == 0 || idx > servers.len() {
                anyhow::bail!("invalid choice");
            }
            Ok(servers[idx - 1].clone())
        }
    }
}

fn prompt_line(prompt: &str) -> anyhow::Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

async fn run_interactive_connect_screen() -> anyhow::Result<Option<Config>> {
    terminal::install_connect_panic_hook();
    terminal::enable_connect_terminal()?;
    let result = interactive_connect_inner().await;
    terminal::restore_connect_terminal()?;
    result
}

async fn interactive_connect_inner() -> anyhow::Result<Option<Config>> {
    let mut screen = ConnectScreen::default();
    let (disc_tx, mut disc_rx) = tokio::sync::watch::channel::<Vec<DiscoveredServer>>(vec![]);
    let discover_handle = tokio::spawn(async move {
        let servers = discover(Duration::from_secs(8)).await;
        let _ = disc_tx.send(servers);
    });

    let backend = CrosstermBackend::new(io::stdout());
    let mut term = Terminal::new(backend)?;

    loop {
        if disc_rx.has_changed().ok().unwrap_or(false) {
            let servers = disc_rx.borrow_and_update().clone();
            let searching = discover_handle.is_finished();
            screen.on_discovered(servers, !searching);
            if screen.discovered.len() == 1 && screen.server_input.is_empty() {
                screen.list_index = 0;
                if let Some(s) = screen.discovered.first() {
                    screen.server_input = format!("{}:{}", s.host, s.port);
                }
            }
        }

        term.draw(|f| render_connect(f, f.area(), &screen))?;

        if event::poll(Duration::from_millis(100))? {
            let action = match event::read()? {
                Event::Key(key) => map_key(&mut screen, key),
                Event::Paste(text) => {
                    screen.apply_paste(&text);
                    ConnectAction::None
                }
                _ => ConnectAction::None,
            };
            {
                match action {
                    ConnectAction::Quit => return Ok(None),
                    ConnectAction::ToggleDiagnostics => {
                        if screen.show_diagnostics && screen.diagnostics.is_empty() {
                            let cfg = Config::load().ok().flatten();
                            screen.diagnostics = diagnose(cfg.as_ref()).await;
                        }
                        if !screen.show_diagnostics {
                            screen.diagnostics.clear();
                        }
                    }
                    ConnectAction::Submit => {
                        let (link, code) = match screen.resolved() {
                            Ok(v) => v,
                            Err(e) => {
                                screen.set_error(e);
                                continue;
                            }
                        };
                        screen.clear_error();
                        screen.status_message = Some("Connecting...".into());
                        term.draw(|f| render_connect(f, f.area(), &screen))?;
                        let name = default_device_name();
                        match pair(&link, &code, &name).await {
                            Ok(cfg) => return Ok(Some(cfg)),
                            Err(e) => {
                                screen.status_message = None;
                                screen.set_error(user_message(&e));
                            }
                        }
                    }
                    ConnectAction::None => {}
                }
            }
        }

        if discover_handle.is_finished() && screen.discovery_searching {
            screen.discovery_searching = false;
        }
    }
}

fn map_key(screen: &mut ConnectScreen, key: KeyEvent) -> ConnectAction {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        return ConnectAction::Quit;
    }
    match key.code {
        KeyCode::Esc => ConnectAction::Quit,
        KeyCode::Char('d') if screen.error.is_some() => {
            screen.handle_key(KeyAction::ToggleDiagnostics)
        }
        KeyCode::Tab => screen.handle_key(KeyAction::Tab),
        KeyCode::Up => screen.handle_key(KeyAction::Up),
        KeyCode::Down => screen.handle_key(KeyAction::Down),
        KeyCode::Backspace => screen.handle_key(KeyAction::Backspace),
        KeyCode::Enter => screen.handle_key(KeyAction::Submit),
        KeyCode::Char(c) => screen.handle_key(KeyAction::Char(c)),
        _ => ConnectAction::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::TmLink;

    #[test]
    fn link_target_resolution() {
        let args = ConnectArgs {
            target: Some("tm://my-mac:7878?code=K7QX-92MF".into()),
            code: None,
            name: None,
        };
        let link = TmLink::parse(args.target.as_ref().unwrap()).unwrap();
        assert_eq!(link.code.as_deref(), Some("K7QX-92MF"));
        assert_eq!(link.host, "my-mac");
    }

    #[test]
    fn json_would_need_code_without_link() {
        let args = ConnectArgs {
            target: Some("my-mac".into()),
            code: None,
            name: None,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt.block_on(resolve_connect_inputs(&args, true));
        assert!(err.is_err());
    }
}
