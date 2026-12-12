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

/// App bundle used for Full Disk Access / Automation. Plain CLI binaries in
/// `~/.local/bin` are often silently dropped from the FDA list on recent macOS;
/// an `.app` with a real `CFBundleIdentifier` shows up reliably.
///
/// Installed under `/Applications` (the folder Finder's sidebar opens), not
/// `~/Applications`, which is easy to miss.
pub fn stable_app_path() -> PathBuf {
    PathBuf::from("/Applications/tmd.app")
}

/// Stable install path for the `tmd` binary (inside the app bundle).
pub fn stable_binary_path() -> PathBuf {
    stable_app_path().join("Contents/MacOS/tmd")
}

/// Shell-facing shim so `tmd` on `PATH` still works after install.
pub fn cli_shim_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".local/bin/tmd")
}

/// Write `Contents/Info.plist`, `PkgInfo`, and `Resources/AppIcon.icns`.
pub fn ensure_app_bundle_metadata(app: &Path) -> io::Result<()> {
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    let resources = contents.join("Resources");
    fs::create_dir_all(&resources)?;
    fs::write(
        resources.join("AppIcon.icns"),
        include_bytes!("../../assets/AppIcon.icns"),
    )?;
    let info = contents.join("Info.plist");
    // Use a normal string so `\t` becomes real tabs (raw strings leave `\t` literal).
    let plist = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
\t<key>CFBundleDevelopmentRegion</key>\n\
\t<string>en</string>\n\
\t<key>CFBundleExecutable</key>\n\
\t<string>tmd</string>\n\
\t<key>CFBundleIconFile</key>\n\
\t<string>AppIcon</string>\n\
\t<key>CFBundleIdentifier</key>\n\
\t<string>com.tui-messages.tmd</string>\n\
\t<key>CFBundleInfoDictionaryVersion</key>\n\
\t<string>6.0</string>\n\
\t<key>CFBundleName</key>\n\
\t<string>tmd</string>\n\
\t<key>CFBundlePackageType</key>\n\
\t<string>APPL</string>\n\
\t<key>CFBundleShortVersionString</key>\n\
\t<string>0.1.0</string>\n\
\t<key>CFBundleVersion</key>\n\
\t<string>0.1.0</string>\n\
\t<key>LSMinimumSystemVersion</key>\n\
\t<string>13.0</string>\n\
\t<key>NSHighResolutionCapable</key>\n\
\t<true/>\n\
\t<key>NSAppleEventsUsageDescription</key>\n\
\t<string>tmd sends iMessage/SMS via Messages.app.</string>\n\
</dict>\n\
</plist>\n";
    fs::write(&info, plist)?;
    fs::write(contents.join("PkgInfo"), b"APPL????")?;
    Ok(())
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
    run_uninstall_with(&runner, args, json, &data_dir, &plist, None).await
}

/// `confirm`: `Some(true/false)` skips the prompt (tests). `None` asks.
pub(crate) async fn run_uninstall_with<R: CommandRunner>(
    runner: &R,
    args: &UninstallArgs,
    json: bool,
    data_dir: &Path,
    plist: &Path,
    confirm: Option<bool>,
) -> anyhow::Result<()> {
    let mut removed = Vec::new();

    if args.purge {
        if let Some(reason) = purge_block_reason(data_dir) {
            anyhow::bail!("{reason}");
        }
        let ok = match confirm {
            Some(value) => value,
            None => confirm_purge(json, data_dir)?,
        };
        if !ok {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "purged": false, "reason": "not confirmed" })
                );
            } else {
                println!("Purge not confirmed; nothing was changed.");
            }
            return Ok(());
        }
    }

    let _boot = bootout_plist(runner, plist);
    if plist.exists() {
        fs::remove_file(plist).ok();
        removed.push(format!("LaunchAgent {}", plist.display()));
    }

    if args.purge {
        let deleted = purge_known_files(data_dir);
        removed.extend(deleted);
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

fn bootout_plist<R: CommandRunner>(runner: &R, plist: &Path) -> CommandOutput {
    let uid = unix_uid();
    let domain = format!("gui/{uid}");
    runner.output(
        "launchctl",
        &["bootout", &domain, plist.to_str().unwrap_or("")],
    )
}

/// Known data files removed by `--purge`. The directory is removed only when
/// nothing else remains.
const PURGE_FILES: &[&str] = &[
    "auth.db",
    "auth.db-wal",
    "auth.db-shm",
    "tmd.db",
    "tmd.db-wal",
    "tmd.db-shm",
    "health.json",
    "health.json.tmp",
    "tmd.log",
];

fn purge_prompt(data_dir: &Path) -> String {
    format!("Delete all local data under {}? [y/N] ", data_dir.display())
}

/// Refuse `$HOME`, `/`, and any ancestor of the home directory. Also refuse a
/// directory that does not look like a tmd data dir.
pub(crate) fn purge_block_reason(data_dir: &Path) -> Option<String> {
    let dir = normalize_path(data_dir);
    if dir == Path::new("/") {
        return Some("refusing to purge /".into());
    }
    if let Some(home) = dirs::home_dir() {
        let home = normalize_path(&home);
        if dir == home || home.starts_with(&dir) {
            return Some(format!(
                "refusing to purge {}: path is the home directory or an ancestor of it",
                dir.display()
            ));
        }
    }
    let marked = ["auth.db", "tmd.db", "health.json"]
        .iter()
        .any(|name| data_dir.join(name).is_file());
    if !marked {
        return Some(format!(
            "refusing to purge {}: no auth.db, tmd.db, or health.json",
            data_dir.display()
        ));
    }
    None
}

fn normalize_path(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn purge_known_files(data_dir: &Path) -> Vec<String> {
    let mut removed = Vec::new();
    for name in PURGE_FILES {
        let path = data_dir.join(name);
        if path.is_file() && fs::remove_file(&path).is_ok() {
            removed.push(path.display().to_string());
        }
    }
    let logs = data_dir.join("logs");
    if logs.is_dir() {
        if let Ok(entries) = fs::read_dir(&logs) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        if fs::remove_dir(&logs).is_ok() {
            removed.push(logs.display().to_string());
        }
    }
    if dir_is_empty(data_dir) && fs::remove_dir(data_dir).is_ok() {
        removed.push(format!("data dir {}", data_dir.display()));
    }
    removed
}

fn dir_is_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut rd| rd.next().is_none())
        .unwrap_or(false)
}

fn confirm_purge(json: bool, data_dir: &Path) -> anyhow::Result<bool> {
    if json {
        if std::env::var("TMD_ASSUME_YES").as_deref() == Ok("1") {
            return Ok(true);
        }
        anyhow::bail!("purge requires TMD_ASSUME_YES=1 when using --json");
    }
    if atty::is(atty::Stream::Stdin) {
        print!("{}", purge_prompt(data_dir));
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
        let err = confirm_purge(false, Path::new("/tmp/tmd-data"));
        assert!(err.is_err());
    }

    #[test]
    fn uninstall_json_purge_needs_env() {
        let err = confirm_purge(true, Path::new("/tmp/tmd-data"));
        assert!(err.is_err());
    }

    #[test]
    fn purge_prompt_names_the_directory() {
        let prompt = purge_prompt(Path::new("/tmp/tmd-data-exact"));
        assert!(prompt.contains("/tmp/tmd-data-exact"));
    }

    #[test]
    fn purge_refuses_home_root_and_ancestors() {
        assert!(purge_block_reason(Path::new("/")).is_some());
        if let Some(home) = dirs::home_dir() {
            assert!(purge_block_reason(&home).is_some());
            if let Some(parent) = home.parent() {
                assert!(purge_block_reason(parent).is_some());
            }
        }
    }

    #[tokio::test]
    async fn refused_purge_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("auth.db"), b"db").unwrap();
        fs::write(dir.path().join("notes.txt"), b"keep").unwrap();
        let plist = dir.path().join("agent.plist");
        fs::write(&plist, b"plist").unwrap();
        let fake = FakeCommandRunner::new();
        let args = UninstallArgs { purge: true };
        run_uninstall_with(&fake, &args, false, dir.path(), &plist, Some(false))
            .await
            .unwrap();
        assert!(fake.recorded().is_empty());
        assert!(dir.path().join("auth.db").is_file());
        assert!(plist.is_file());
    }

    #[tokio::test]
    async fn confirmed_purge_deletes_known_files_only() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("auth.db"), b"db").unwrap();
        fs::write(dir.path().join("tmd.db-wal"), b"wal").unwrap();
        fs::write(dir.path().join("health.json"), b"{}").unwrap();
        fs::write(dir.path().join("tmd.log"), b"log").unwrap();
        fs::write(dir.path().join("notes.txt"), b"keep").unwrap();
        let plist = dir.path().join("agent.plist");
        fs::write(&plist, b"plist").unwrap();
        let fake = FakeCommandRunner::new();
        let args = UninstallArgs { purge: true };
        run_uninstall_with(&fake, &args, true, dir.path(), &plist, Some(true))
            .await
            .unwrap();
        assert!(fake
            .recorded()
            .iter()
            .any(|call| call.program == "launchctl"));
        assert!(!dir.path().join("auth.db").exists());
        assert!(!dir.path().join("tmd.db-wal").exists());
        assert!(!dir.path().join("health.json").exists());
        assert!(!dir.path().join("tmd.log").exists());
        assert!(dir.path().join("notes.txt").is_file());
        assert!(dir.path().exists(), "directory still holds notes.txt");
        assert!(!plist.exists());
    }

    #[tokio::test]
    async fn purge_removes_directory_when_only_known_files() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("tmd.db"), b"db").unwrap();
        let plist = dir.path().join("agent.plist");
        fs::write(&plist, b"plist").unwrap();
        let fake = FakeCommandRunner::new();
        let args = UninstallArgs { purge: true };
        run_uninstall_with(&fake, &args, false, &data, &plist, Some(true))
            .await
            .unwrap();
        assert!(!data.exists());
    }

    #[tokio::test]
    async fn unsafe_purge_does_not_bootout() {
        let fake = FakeCommandRunner::new();
        let args = UninstallArgs { purge: true };
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let err = run_uninstall_with(
            &fake,
            &args,
            false,
            &home,
            Path::new("/tmp/not-a-real-plist"),
            Some(true),
        )
        .await;
        assert!(err.is_err());
        assert!(fake.recorded().is_empty());
    }
}
