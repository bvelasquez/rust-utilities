//! LaunchAgent install and uninstall.

mod command;
mod plist;

pub use command::{
    CommandOutput, CommandRunner, FakeCommandRunner, RealCommandRunner, RecordedCommand,
};
pub use plist::{render_plist, xml_escape};

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::cli::UninstallArgs;
use crate::config::{default_data_dir, log_path, LAUNCH_AGENT_LABEL};

const PATH_ENV: &str =
    "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/Applications/Tailscale.app/Contents/MacOS";

/// Stable install path for the `tmd` binary.
pub fn stable_binary_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local/bin/tmd")
}

pub fn launch_agent_plist_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/LaunchAgents")
        .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
}

/// Read `--port` from saved plist `ProgramArguments`, if present.
pub fn plist_args_port(plist_path: &Path) -> Option<u16> {
    let data = fs::read_to_string(plist_path).ok()?;
    parse_plist_port(&data)
}

fn parse_plist_port(xml: &str) -> Option<u16> {
    let strings: Vec<&str> = xml
        .lines()
        .filter_map(|l| {
            let t = l.trim();
            t.strip_prefix("<string>")
                .and_then(|r| r.strip_suffix("</string>"))
        })
        .collect();
    let mut it = strings.into_iter();
    while let Some(s) = it.next() {
        if s == "--port" {
            if let Some(p) = it.next() {
                return p.parse().ok();
            }
        }
    }
    None
}

pub fn render_serve_args(binds: &[String], port: u16, data_dir: &Path) -> Vec<String> {
    let mut args = vec!["serve".to_string(), "--port".to_string(), port.to_string()];
    for b in binds {
        args.push("--bind".to_string());
        args.push(b.clone());
    }
    args.push("--data-dir".to_string());
    args.push(data_dir.to_string_lossy().into_owned());
    args
}

pub fn install_agent<R: CommandRunner>(
    runner: &R,
    exe: &Path,
    serve_args: &[String],
    data_dir: &Path,
) -> io::Result<()> {
    let plist_path = launch_agent_plist_path();
    if let Some(parent) = plist_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let log = log_path(data_dir);
    let xml = render_plist(exe, serve_args, &log, LAUNCH_AGENT_LABEL, PATH_ENV);
    fs::write(&plist_path, xml)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&plist_path, fs::Permissions::from_mode(0o644))?;
    }
    let uid = unix_uid();
    let domain = format!("gui/{uid}");
    let _ = runner.output(
        "launchctl",
        &["bootout", &domain, plist_path.to_str().unwrap_or("")],
    );
    let out = runner.output(
        "launchctl",
        &["bootstrap", &domain, plist_path.to_str().unwrap_or("")],
    );
    if !out.success {
        return Err(io::Error::other(format!(
            "launchctl bootstrap failed: {}",
            out.stderr.trim()
        )));
    }
    Ok(())
}

pub fn restart_agent<R: CommandRunner>(runner: &R) -> CommandOutput {
    let uid = unix_uid();
    let target = format!("gui/{uid}/{LAUNCH_AGENT_LABEL}");
    runner.output("launchctl", &["kickstart", "-k", &target])
}

pub fn bootout_agent<R: CommandRunner>(runner: &R) -> CommandOutput {
    let plist = launch_agent_plist_path();
    let uid = unix_uid();
    let domain = format!("gui/{uid}");
    runner.output(
        "launchctl",
        &["bootout", &domain, plist.to_str().unwrap_or("")],
    )
}

pub fn agent_loaded<R: CommandRunner>(runner: &R) -> bool {
    let uid = unix_uid();
    let target = format!("gui/{uid}/{LAUNCH_AGENT_LABEL}");
    let out = runner.output("launchctl", &["print", &target]);
    out.success && out.stdout.contains("state = running")
}

pub fn agent_pid<R: CommandRunner>(runner: &R) -> Option<u32> {
    let uid = unix_uid();
    let target = format!("gui/{uid}/{LAUNCH_AGENT_LABEL}");
    let out = runner.output("launchctl", &["print", &target]);
    if !out.success {
        return None;
    }
    for line in out.stdout.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("pid = ") {
            if let Ok(p) = rest.parse::<u32>() {
                return Some(p);
            }
        }
    }
    None
}

fn unix_uid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

pub async fn run_uninstall(args: &UninstallArgs, json: bool) -> anyhow::Result<()> {
    let runner = RealCommandRunner;
    let data_dir = default_data_dir();
    let plist = launch_agent_plist_path();
    let mut removed = Vec::new();

    let _boot = bootout_agent(&runner);
    if plist.exists() {
        fs::remove_file(&plist).ok();
        removed.push(format!("LaunchAgent {}", plist.display()));
    }

    if args.purge {
        let ok = confirm_purge(json)?;
        if ok {
            if data_dir.exists() {
                fs::remove_dir_all(&data_dir).ok();
                removed.push(format!("data dir {}", data_dir.display()));
            }
        } else if json {
            println!(
                "{}",
                serde_json::json!({ "purged": false, "reason": "not confirmed" })
            );
            return Ok(());
        } else {
            anyhow::bail!("refusing to purge without confirmation");
        }
    }

    if json {
        println!(
            "{}",
            serde_json::json!({
                "removed": removed,
                "binary_kept": stable_binary_path().exists(),
            })
        );
    } else {
        if removed.is_empty() {
            println!("Nothing to uninstall (agent not found).");
        } else {
            println!("Removed:");
            for r in &removed {
                println!("  - {r}");
            }
        }
        if !args.purge {
            println!(
                "Binary left at {} (re-run with --purge to delete data).",
                stable_binary_path().display()
            );
        }
    }
    Ok(())
}

fn confirm_purge(json: bool) -> anyhow::Result<bool> {
    if json {
        if std::env::var("TMD_ASSUME_YES").as_deref() == Ok("1") {
            return Ok(true);
        }
        anyhow::bail!("purge requires TMD_ASSUME_YES=1 when using --json");
    }
    if atty::is(atty::Stream::Stdin) {
        print!("Delete all local data under the data dir? [y/N] ");
        io::stdout().flush().ok();
        let mut line = String::new();
        io::stdin().read_line(&mut line).ok();
        return Ok(line.trim().eq_ignore_ascii_case("y"));
    }
    anyhow::bail!("purge requires a TTY or --json with TMD_ASSUME_YES=1");
}

mod atty {
    pub enum Stream {
        Stdin,
    }
    pub fn is(_: Stream) -> bool {
        #[cfg(unix)]
        {
            unsafe { libc::isatty(libc::STDIN_FILENO) != 0 }
        }
        #[cfg(not(unix))]
        {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_port_from_plist_xml() {
        let xml = render_plist(
            Path::new("/bin/tmd"),
            &render_serve_args(&["127.0.0.1".into()], 9999, Path::new("/data")),
            Path::new("/data/log"),
            "lbl",
            PATH_ENV,
        );
        assert_eq!(parse_plist_port(&xml), Some(9999));
    }

    #[test]
    fn uninstall_purge_refuses_without_tty() {
        let err = confirm_purge(false);
        assert!(err.is_err());
    }

    #[test]
    fn uninstall_json_purge_needs_env() {
        let err = confirm_purge(true);
        assert!(err.is_err());
    }
}
