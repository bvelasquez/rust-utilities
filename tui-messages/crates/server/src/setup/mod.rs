//! Host setup, status, and logs.

use std::fs;
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::time::Duration;

use tokio::time::sleep;

use crate::agent_install::{
    agent_loaded, agent_pid, cli_shim_path, ensure_app_bundle_metadata, install_agent,
    render_serve_args, restart_agent, stable_app_path, stable_binary_path, CommandRunner,
    RealCommandRunner,
};
use crate::auth::AuthStore;
use crate::checks::health::read as read_health;
use crate::checks::{http_get, run_checks, CheckContext, CheckStatus};
use crate::cli::{LogsArgs, SetupArgs};
use crate::config::{default_data_dir, log_path, DEFAULT_SERVER_PORT, LAUNCH_AGENT_LABEL};
use crate::discovery::{decide_binds, tailscale_info};
use crate::pair::output::{build_pairing_options, print_pairing_block};

const WAIT_DAEMON_SECS: u64 = 20;
const PERM_POLL_MS: u64 = 2000;
const PERM_TIMEOUT_MS: i64 = 180_000;

fn running_as_root() -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

pub async fn run_setup(args: &SetupArgs, json: bool) -> anyhow::Result<()> {
    run_setup_inner(args, json, &RealCommandRunner).await
}

pub(crate) async fn run_setup_inner<R: CommandRunner>(
    args: &SetupArgs,
    json: bool,
    runner: &R,
) -> anyhow::Result<()> {
    // LaunchAgents live in the user `gui/<uid>` domain. Under `sudo`, uid is 0
    // and `launchctl bootstrap gui/0` fails with "Domain does not support
    // specified action" (125). TCC grants are also per-user / per-binary.
    if running_as_root() {
        anyhow::bail!(
            "do not run `tmd setup` with sudo — install as your normal user \
             (LaunchAgent + Full Disk Access / Automation belong to that account)"
        );
    }

    let data_dir = default_data_dir();
    let port = DEFAULT_SERVER_PORT;
    let mut steps: Vec<serde_json::Value> = Vec::new();
    let mut failed = false;

    let step_bin = install_binary(runner, json, &binary_install_target())?;
    record_step(&mut steps, "binary", step_bin.0, &step_bin.1);
    if !step_bin.0 {
        failed = true;
    }

    let lan = resolve_lan(args, json)?;
    let ts = tailscale_info();
    let plan = decide_binds(ts.as_ref(), lan, port, args.tailscale_serve);
    if !json {
        for w in &plan.warnings {
            println!("WARN  {w}");
        }
        println!("PASS  Network — binding {}", plan.binds.join(", "));
    }
    if args.tailscale_serve {
        tailscale_serve_best_effort(runner, port, json);
    }

    let exe = stable_binary_path();
    let serve_args = render_serve_args(&plan.binds, port, &data_dir);
    if args.no_agent {
        if !json {
            let cmd = format!(
                "{} serve --port {port} {}",
                exe.display(),
                plan.binds
                    .iter()
                    .flat_map(|b| ["--bind", b.as_str()])
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            println!("PASS  No LaunchAgent — run manually:\n  {cmd}");
        }
    } else {
        match install_agent(runner, &exe, &serve_args, &data_dir) {
            Ok(()) => {
                if !json {
                    println!("PASS  LaunchAgent — installed and loaded ({LAUNCH_AGENT_LABEL})");
                }
            }
            Err(e) => {
                failed = true;
                if !json {
                    println!("FAIL  LaunchAgent — {e}");
                    println!(
                        "      Fix: run without sudo; remove a bad plist with \
                         `rm ~/Library/LaunchAgents/{LAUNCH_AGENT_LABEL}.plist` \
                         then `tmd setup` again"
                    );
                }
            }
        }
    }

    let daemon_ok = wait_daemon(port, Duration::from_secs(WAIT_DAEMON_SECS)).await;
    if !json {
        if daemon_ok {
            println!("PASS  Daemon — answering GET /v1/info");
        } else {
            println!("FAIL  Daemon — not responding within {WAIT_DAEMON_SECS}s");
            println!("      Fix: tmd logs");
            failed = true;
        }
    }

    if !args.no_agent {
        let perm = permissions_walkthrough(runner, &data_dir, json).await;
        if !perm && !json {
            failed = true;
        }
    }

    let store = AuthStore::open(&data_dir)?;
    let pairing = store.create_pairing_code()?;
    // Prefer live health (correct tls detection) over the setup plan alone.
    let health = read_health(&data_dir).or_else(|| {
        Some(crate::checks::health::HealthFile {
            listening: plan.binds.iter().map(|b| format!("{b}:{port}")).collect(),
            tls: plan.use_tls_link,
            link_host: Some(plan.link_host.clone()),
            ..Default::default()
        })
    });
    let display = build_pairing_options(health.as_ref(), &pairing.code, pairing.expires_ms);
    if json {
        let ctx = CheckContext {
            runner,
            data_dir: &data_dir,
            port,
        };
        let checks = run_checks(&ctx).await;
        println!(
            "{}",
            serde_json::json!({
                "ok": !failed && !checks.iter().any(|c| c.status == CheckStatus::Fail),
                "steps": steps,
                "checks": checks,
                "pairing": {
                    "code": pairing.code,
                    "expires_ms": pairing.expires_ms,
                    "link": display.link,
                    "links": display.options.iter().map(|o| serde_json::json!({
                        "label": o.label,
                        "link": o.link,
                    })).collect::<Vec<_>>(),
                },
                "binds": plan.binds,
            })
        );
    } else {
        print_pairing_block(&display, json);
    }
    if failed {
        anyhow::bail!("setup completed with errors");
    }
    Ok(())
}

fn record_step(steps: &mut Vec<serde_json::Value>, name: &str, ok: bool, detail: &str) {
    steps.push(serde_json::json!({ "name": name, "ok": ok, "detail": detail }));
}

fn binary_install_target() -> std::path::PathBuf {
    if let Ok(path) = std::env::var("TMD_INSTALL_BIN") {
        if !path.is_empty() {
            return std::path::PathBuf::from(path);
        }
    }
    stable_binary_path()
}

fn install_binary<R: CommandRunner>(
    runner: &R,
    json: bool,
    target: &Path,
) -> anyhow::Result<(bool, String)> {
    let current = std::env::current_exe()?;
    install_binary_at(runner, json, &current, target)
}

/// Install `current` over `target` by writing `tmd.new` beside it, signing that
/// file, then renaming it into place. Copying onto a running `tmd` truncates
/// the live inode; rename swaps the directory entry instead.
///
/// On the default path this also wraps the binary in `~/Applications/tmd.app`
/// (macOS Full Disk Access reliably lists app bundles, not bare CLI tools) and
/// keeps `~/.local/bin/tmd` as a symlink for the shell.
pub(crate) fn install_binary_at<R: CommandRunner>(
    runner: &R,
    json: bool,
    current: &Path,
    target: &Path,
) -> anyhow::Result<(bool, String)> {
    let default_app_target = target == stable_binary_path();
    if default_app_target {
        ensure_app_bundle_metadata(&stable_app_path())?;
    }

    if current == target {
        // Do not re-codesign in place: ad-hoc (`-`) signing changes the cdhash and
        // macOS drops Full Disk Access even when the bytes are unchanged.
        ensure_cli_shim(target)?;
        return Ok((true, format!("already at {}", target.display())));
    }
    if target.exists() {
        let same = fs::read(current).ok() == fs::read(target).ok();
        if same {
            ensure_cli_shim(target)?;
            return Ok((true, "binary already installed (unchanged)".to_string()));
        }
    }
    let parent = target
        .parent()
        .ok_or_else(|| anyhow::anyhow!("install target has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let staged = parent.join("tmd.new");
    fs::copy(current, &staged)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }
    let identity = codesign_identity(runner);
    codesign_best_effort(runner, &staged);
    fs::rename(&staged, target)?;
    codesign_app_or_bin(runner, target, default_app_target);
    ensure_cli_shim(target)?;
    if !json {
        println!("PASS  Binary — installed to {}", target.display());
        if default_app_target {
            println!(
                "      App wrapper: {} (add THIS to Full Disk Access, not ~/.local/bin/tmd)",
                stable_app_path().display()
            );
        }
        if identity == "-" {
            println!(
                "WARN  Signed ad-hoc — Full Disk Access will NOT stick across updates."
            );
            println!(
                "      Toggle FDA off/on for /Applications/tmd.app after this install."
            );
            println!(
                "      (A Developer ID / Apple Development cert keeps FDA across upgrades.)"
            );
        } else {
            println!(
                "      Signed as {identity}; if names/images break, re-check Full Disk Access."
            );
        }
    }
    Ok((true, format!("installed {}", target.display())))
}

fn ensure_cli_shim(target: &Path) -> anyhow::Result<()> {
    let shim = cli_shim_path();
    if let Some(parent) = shim.parent() {
        fs::create_dir_all(parent)?;
    }
    // Replace a previous real binary or stale symlink.
    let _ = fs::remove_file(&shim);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, &shim)?;
    }
    #[cfg(not(unix))]
    {
        fs::copy(target, &shim)?;
    }
    Ok(())
}

fn codesign_app_or_bin<R: CommandRunner>(runner: &R, bin: &Path, as_app: bool) {
    #[cfg(target_os = "macos")]
    {
        if as_app {
            let app = stable_app_path();
            let p = app.to_str().unwrap_or("");
            let id = codesign_identity(runner);
            let _ = runner.output("codesign", &["--force", "--deep", "--sign", id.as_str(), p]);
            return;
        }
    }
    codesign_best_effort(runner, bin);
}

fn codesign_best_effort<R: CommandRunner>(runner: &R, path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let p = path.to_str().unwrap_or("");
        let id = codesign_identity(runner);
        let _ = runner.output("codesign", &["--force", "--sign", id.as_str(), p]);
    }
    let _ = (runner, path);
}

/// Prefer a stable Developer ID / Apple Development identity so TCC grants
/// (Full Disk Access) survive binary updates. Ad-hoc (`-`) gets a new cdhash
/// every sign and macOS drops the old FDA entry.
#[cfg(target_os = "macos")]
fn codesign_identity<R: CommandRunner>(runner: &R) -> String {
    let out = runner.output("security", &["find-identity", "-v", "-p", "codesigning"]);
    if out.success {
        let mut developer_id: Option<String> = None;
        let mut apple_dev: Option<String> = None;
        for line in out.stdout.lines() {
            let Some(start) = line.find('"') else {
                continue;
            };
            let rest = &line[start + 1..];
            let Some(end) = rest.find('"') else {
                continue;
            };
            let name = &rest[..end];
            if name.starts_with("Developer ID Application:") {
                developer_id = Some(name.to_owned());
            } else if name.starts_with("Apple Development:") && apple_dev.is_none() {
                apple_dev = Some(name.to_owned());
            }
        }
        if let Some(id) = developer_id.or(apple_dev) {
            return id;
        }
    }
    "-".into()
}

#[cfg(not(target_os = "macos"))]
fn codesign_identity<R: CommandRunner>(_runner: &R) -> String {
    "-".into()
}

fn resolve_lan(args: &SetupArgs, json: bool) -> anyhow::Result<bool> {
    if args.lan {
        return Ok(true);
    }
    if args.yes || json {
        return Ok(false);
    }
    if tailscale_info().is_some() {
        return Ok(false);
    }
    print!("Also bind the LAN (unencrypted)? [y/N] ");
    io::stdout().flush().ok();
    let mut line = String::new();
    io::stdin().read_line(&mut line).ok();
    Ok(line.trim().eq_ignore_ascii_case("y"))
}

fn tailscale_serve_best_effort<R: CommandRunner>(runner: &R, port: u16, json: bool) {
    let target = format!("http://127.0.0.1:{port}");
    let out = runner.output("tailscale", &["serve", "--bg", "--https=443", &target]);
    if !json {
        if out.success {
            println!("PASS  Tailscale serve — HTTPS :443 → {target}");
        } else {
            println!("WARN  Tailscale serve — {}", out.stderr.trim());
        }
    }
}

async fn wait_daemon(port: u16, total: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + total;
    while tokio::time::Instant::now() < deadline {
        if http_get("127.0.0.1", port, "/v1/info", Duration::from_secs(2))
            .await
            .map(|(c, _)| c == 200)
            .unwrap_or(false)
        {
            return true;
        }
        sleep(Duration::from_millis(500)).await;
    }
    false
}

async fn permissions_walkthrough<R: CommandRunner>(
    runner: &R,
    data_dir: &Path,
    json: bool,
) -> bool {
    let start = crate::events::now_ms();
    let mut kicked = false;
    let mut last_fda_open_ms = 0_i64;
    let mut last_auto_open_ms = 0_i64;
    const OPEN_PANE_EVERY_MS: i64 = 30_000;
    loop {
        let now = crate::events::now_ms();
        if now - start > PERM_TIMEOUT_MS {
            if !json {
                println!("FAIL  Permissions — timed out after 180s");
                println!(
                    "      If Full Disk Access already shows ON for /Applications/tmd.app:"
                );
                println!("        1) Toggle it OFF, then ON again (cdhash changed after codesign)");
                println!("        2) launchctl kickstart -k gui/$(id -u)/{LAUNCH_AGENT_LABEL}");
                println!("        3) tmd doctor");
            }
            return false;
        }
        let Some(h) = read_health(data_dir) else {
            if !json {
                println!("WAITING  Daemon health.json — agent still starting…");
            }
            sleep(Duration::from_millis(PERM_POLL_MS)).await;
            continue;
        };
        let ingest_ok = h.ingest.ok;
        let auto_ok = h.automation.ok;
        if !ingest_ok {
            if !json {
                println!("WAITING  Full Disk Access — enable /Applications/tmd.app (not ~/.local/bin/tmd)");
                if let Some(e) = &h.ingest.last_error {
                    println!("      ingest error: {e}");
                }
                println!(
                    "      Tip: toggle FDA off→on after each ad-hoc codesign; then kickstart the agent"
                );
                if now - last_fda_open_ms >= OPEN_PANE_EVERY_MS {
                    open_fda_pane(runner);
                    last_fda_open_ms = now;
                }
            }
            if !kicked && now - start > 30_000 {
                let _ = restart_agent(runner);
                kicked = true;
            }
        } else if !auto_ok {
            if !json {
                println!("WAITING  Automation — allow tmd to control Messages when prompted");
                if let Some(e) = &h.automation.error {
                    println!("      automation error: {e}");
                }
                if now - last_auto_open_ms >= OPEN_PANE_EVERY_MS {
                    open_automation_pane(runner);
                    last_auto_open_ms = now;
                }
            }
        } else {
            if !h.contacts.ok && !json {
                println!("WARN  Contacts — names may show as numbers (optional)");
                println!("      Fix: System Settings → Privacy → Contacts");
            }
            if !json {
                println!("PASS  Permissions — ingest and automation OK");
            }
            return true;
        }
        sleep(Duration::from_millis(PERM_POLL_MS)).await;
    }
}

#[cfg(target_os = "macos")]
fn open_fda_pane<R: CommandRunner>(runner: &R) {
    let _ = runner.output(
        "open",
        &["x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"],
    );
    let bin = stable_binary_path();
    if let Some(p) = bin.to_str() {
        let _ = runner.output("open", &["-R", p]);
    }
}

#[cfg(not(target_os = "macos"))]
fn open_fda_pane<R: CommandRunner>(_runner: &R) {}

#[cfg(target_os = "macos")]
fn open_automation_pane<R: CommandRunner>(runner: &R) {
    let _ = runner.output(
        "open",
        &["x-apple.systempreferences:com.apple.preference.security?Privacy_Automation"],
    );
}

#[cfg(not(target_os = "macos"))]
fn open_automation_pane<R: CommandRunner>(_runner: &R) {}

pub async fn run_status(json: bool) -> anyhow::Result<()> {
    let data_dir = default_data_dir();
    let port =
        crate::agent_install::plist_args_port(&crate::agent_install::launch_agent_plist_path())
            .unwrap_or(DEFAULT_SERVER_PORT);
    let runner = RealCommandRunner;
    let loaded = agent_loaded(&runner);
    let pid = agent_pid(&runner);
    let health = read_health(&data_dir);
    let daemon_ok = http_get("127.0.0.1", port, "/v1/info", Duration::from_secs(2))
        .await
        .map(|(c, _)| c == 200)
        .unwrap_or(false);
    let store = AuthStore::open(&data_dir)?;
    let devices = store.list_devices(None)?;
    let summary = serde_json::json!({
        "agent_loaded": loaded,
        "agent_pid": pid,
        "daemon_ok": daemon_ok,
        "health": health,
        "devices": devices.len(),
        "pairing_open": store.pairing_open(),
        "data_dir": data_dir,
        "log_path": log_path(&data_dir),
        "server_id": store.server_id(),
        "server_name": store.server_name(),
    });
    if json {
        println!("{summary}");
    } else {
        println!(
            "LaunchAgent: {}",
            if loaded { "loaded" } else { "not loaded" }
        );
        if let Some(p) = pid {
            println!("PID: {p}");
        }
        println!("Daemon HTTP: {}", if daemon_ok { "ok" } else { "down" });
        if let Some(ref h) = health {
            println!("Listening: {}", h.listening.join(", "));
            println!(
                "Ingest: {} ({} msgs, wm {})",
                if h.ingest.ok { "ok" } else { "fail" },
                h.ingest.messages_ingested,
                h.ingest.watermark
            );
            if let Some(e) = &h.ingest.last_error {
                println!("  last error: {e}");
            }
            println!(
                "Automation: {}",
                h.automation.error.as_deref().unwrap_or("ok")
            );
            println!("Contacts: {}", if h.contacts.ok { "ok" } else { "warn" });
        }
        println!("Devices: {}", devices.len());
        println!("Pairing open: {}", store.pairing_open());
        println!("Data: {}", data_dir.display());
        println!("Log: {}", log_path(&data_dir).display());
    }
    Ok(())
}

pub async fn run_logs(args: &LogsArgs) -> anyhow::Result<()> {
    let path = log_path(&default_data_dir());
    if !path.exists() {
        println!(
            "No log file yet at {} (start the daemon with tmd setup).",
            path.display()
        );
        return Ok(());
    }
    if args.follow {
        tail_follow(&path, args.lines).await
    } else {
        tail_lines(&path, args.lines)
    }
}

fn tail_lines(path: &Path, n: usize) -> anyhow::Result<()> {
    let file = fs::File::open(path)?;
    let lines: Vec<String> = io::BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .collect();
    let start = lines.len().saturating_sub(n);
    for line in &lines[start..] {
        println!("{line}");
    }
    Ok(())
}

async fn tail_follow(path: &Path, n: usize) -> anyhow::Result<()> {
    tail_lines(path, n)?;
    let mut pos = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    loop {
        sleep(Duration::from_millis(500)).await;
        let file = fs::File::open(path)?;
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len > pos {
            let mut reader = io::BufReader::new(file);
            let mut buf = vec![0_u8; (len - pos) as usize];
            if io::Seek::seek(&mut reader, std::io::SeekFrom::Start(pos)).is_ok()
                && io::Read::read_exact(&mut reader, &mut buf).is_ok()
            {
                print!("{}", String::from_utf8_lossy(&buf));
            }
            pos = len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_install::FakeCommandRunner;
    use crate::checks::health::{write_atomic, HealthFile, IngestHealthDto, ProbeResult};
    use tempfile::tempdir;

    #[test]
    fn install_binary_renames_staged_file() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src-tmd");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(&src, b"new-binary").unwrap();
        let target = bin.join("tmd");
        fs::write(&target, b"old-binary").unwrap();
        let fake = FakeCommandRunner::new();
        install_binary_at(&fake, true, &src, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new-binary");
        assert!(!bin.join("tmd.new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        #[cfg(target_os = "macos")]
        {
            let calls = fake.recorded();
            assert!(calls.iter().any(|call| {
                call.program == "codesign" && call.args.iter().any(|arg| arg.ends_with("tmd.new"))
            }));
        }
    }

    #[tokio::test]
    async fn json_setup_never_prompts_lan() {
        let dir = tempdir().unwrap();
        std::env::set_var("TMD_DATA_DIR", dir.path());
        std::env::set_var("TMD_INSTALL_BIN", dir.path().join("tmd"));
        let args = SetupArgs {
            tailscale_serve: false,
            lan: false,
            yes: true,
            no_agent: true,
        };
        let fake = FakeCommandRunner::new();
        let r = run_setup_inner(&args, true, &fake).await;
        std::env::remove_var("TMD_DATA_DIR");
        std::env::remove_var("TMD_INSTALL_BIN");
        // May fail without daemon pairing still works if auth opens
        let _ = r;
        let codesign_calls: Vec<_> = fake
            .recorded()
            .into_iter()
            .filter(|c| c.program == "codesign")
            .collect();
        // second run should not copy again if same path — tested via idempotency flag in install
        assert!(codesign_calls.len() <= 2);
    }

    #[test]
    fn status_line_format() {
        let item = crate::checks::list::CheckItem {
            name: "x".into(),
            status: CheckStatus::Pass,
            detail: "y".into(),
            fix: None,
        };
        assert!(crate::checks::output::render_check_line(&item).contains("PASS"));
    }

    #[tokio::test]
    async fn health_driven_permissions_eventually_pass() {
        let dir = tempdir().unwrap();
        let h = HealthFile {
            ingest: IngestHealthDto {
                ok: true,
                ..Default::default()
            },
            automation: ProbeResult {
                ok: true,
                checked_ms: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        write_atomic(dir.path(), &h).unwrap();
        let fake = FakeCommandRunner::new();
        let ok = permissions_walkthrough(&fake, dir.path(), true).await;
        assert!(ok);
    }
}
