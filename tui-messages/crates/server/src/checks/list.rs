//! Shared doctor check list.

use std::path::Path;

use crate::agent_install::{
    agent_loaded, agent_pid, plist_args_port, stable_binary_path, CommandRunner,
};
use crate::config::{default_chat_db_path, LAUNCH_AGENT_LABEL};
use crate::discovery::{decide_binds, tailscale_info};

use super::health::{read as read_health, HealthFile, FRESH_MS};
use super::http::http_get;
use crate::auth::AuthStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CheckStatus {
    Pass,
    Fail,
    Warn,
    #[allow(dead_code)]
    Waiting,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

pub struct CheckContext<'a, R: CommandRunner> {
    pub runner: &'a R,
    pub data_dir: &'a Path,
    pub port: u16,
}

pub async fn run_checks<R: CommandRunner>(ctx: &CheckContext<'_, R>) -> Vec<CheckItem> {
    let runner = ctx.runner;
    let data_dir = ctx.data_dir;
    let port = ctx.port;
    let mut out = Vec::new();

    let bin = stable_binary_path();
    if bin.exists() {
        out.push(pass("Binary", &format!("installed at {}", bin.display())));
    } else {
        out.push(fail(
            "Binary",
            "tmd not installed at ~/.local/bin/tmd",
            Some("Run: tmd setup"),
        ));
    }

    let plist_port = plist_args_port(
        &dirs::home_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join(format!("Library/LaunchAgents/{LAUNCH_AGENT_LABEL}.plist")),
    );
    if plist_port.is_some() || agent_loaded(runner) {
        out.push(pass("LaunchAgent", "plist present or agent loaded"));
    } else {
        out.push(fail("LaunchAgent", "not installed", Some("Run: tmd setup")));
    }

    if agent_loaded(runner) {
        let pid = agent_pid(runner)
            .map(|p| p.to_string())
            .unwrap_or_else(|| "?".into());
        out.push(pass("LaunchAgent running", &format!("pid {pid}")));
    } else {
        out.push(fail(
            "LaunchAgent running",
            "agent not loaded",
            Some("Run: tmd setup or launchctl bootstrap"),
        ));
    }

    let daemon_ok = http_get(
        "127.0.0.1",
        port,
        "/v1/info",
        std::time::Duration::from_secs(3),
    )
    .await
    .map(|(c, _)| c == 200)
    .unwrap_or(false);
    if daemon_ok {
        out.push(pass("Daemon HTTP", "GET /v1/info OK"));
    } else {
        out.push(fail(
            "Daemon HTTP",
            "daemon not answering",
            Some("Check logs: tmd logs"),
        ));
    }

    let now = crate::events::now_ms();
    let health = read_health(data_dir);
    if let Some(ref h) = health {
        if h.is_fresh(now) {
            out.push(pass("Health file", "fresh"));
        } else {
            out.push(fail(
                "Health file",
                "stale (daemon may be hung)",
                Some("Restart agent: launchctl kickstart -k"),
            ));
        }
        ingest_checks(&mut out, h);
        probe_checks(&mut out, h);
        stamp_checks(&mut out, h);
        if !h.listening.is_empty() {
            out.push(pass("Listening", &h.listening.join(", ")));
            if h.listening.iter().any(|l| l.contains("0.0.0.0")) {
                out.push(warn(
                    "Exposure",
                    "bound to all interfaces",
                    Some("Prefer Tailscale or localhost-only binds"),
                ));
            }
        }
    } else {
        out.push(fail(
            "Health file",
            "missing",
            Some("Start daemon with tmd setup"),
        ));
    }

    if let Some(ts) = tailscale_info() {
        let detail = if ts.online {
            "Tailscale online"
        } else {
            "Tailscale installed but offline"
        };
        out.push(if ts.online {
            pass("Tailscale", detail)
        } else {
            warn("Tailscale", detail, Some("Open Tailscale app"))
        });
        if ts.online {
            if let Some(ip) = ts.ip4 {
                let needle = format!("{ip}:");
                let bound = health
                    .as_ref()
                    .is_some_and(|h| h.listening.iter().any(|l| l.starts_with(&needle)));
                if bound {
                    out.push(pass("Tailscale bind", &format!("listening on {ip}")));
                } else {
                    out.push(fail(
                        "Tailscale bind",
                        &format!("Tailscale is up at {ip} but tmd is not bound there"),
                        Some("Wait a few seconds for rebind, or launchctl kickstart -k the tmd agent"),
                    ));
                }
            }
        }
    } else {
        out.push(warn(
            "Tailscale",
            "not detected",
            Some("Install Tailscale for encrypted remote access"),
        ));
    }

    let plan = decide_binds(tailscale_info().as_ref(), false, port, false);
    if plan.link_host_kind == crate::discovery::LinkHostKind::Localhost {
        out.push(warn(
            "Remote access",
            "localhost only",
            Some("Use Tailscale or tmd setup --lan"),
        ));
    }

    if std::path::Path::new("/dev/null").exists() {
        let chat = default_chat_db_path();
        if chat.exists() {
            out.push(pass("chat.db", &format!("found at {}", chat.display())));
        } else {
            out.push(fail(
                "chat.db",
                "Messages database missing",
                Some("Sign in to Messages.app on this Mac"),
            ));
        }
    }

    if messages_running() {
        out.push(pass("Messages.app", "running"));
    } else {
        out.push(warn(
            "Messages.app",
            "not running",
            Some("Open Messages and sign in to iMessage"),
        ));
    }

    match crate::cache::migrate::peek_schema_version(&data_dir.join("tmd.db")) {
        Ok(Some(v)) if v > crate::STORE_SCHEMA_VERSION => out.push(fail(
            "tmd.db schema",
            &format!("on disk {v}, binary {}", crate::STORE_SCHEMA_VERSION),
            Some("Upgrade tmd"),
        )),
        Ok(Some(v)) => out.push(pass(
            "tmd.db schema",
            &format!("{v} (binary {})", crate::STORE_SCHEMA_VERSION),
        )),
        Ok(None) => out.push(warn("tmd.db schema", "missing or unstamped", None)),
        Err(e) => out.push(fail("tmd.db schema", &e.to_string(), Some("Upgrade tmd"))),
    }
    match crate::cache::migrate::peek_schema_version(&data_dir.join("auth.db")) {
        Ok(Some(v)) if v > crate::AUTH_SCHEMA_VERSION => out.push(fail(
            "auth.db schema",
            &format!("on disk {v}, binary {}", crate::AUTH_SCHEMA_VERSION),
            Some("Upgrade tmd"),
        )),
        Ok(Some(v)) => out.push(pass(
            "auth.db schema",
            &format!("{v} (binary {})", crate::AUTH_SCHEMA_VERSION),
        )),
        Ok(None) => out.push(warn("auth.db schema", "missing or unstamped", None)),
        Err(e) => out.push(fail("auth.db schema", &e.to_string(), Some("Upgrade tmd"))),
    }

    if let Ok(store) = AuthStore::open(data_dir) {
        let devices = store.list_devices(None).unwrap_or_default();
        let detail = format!("{} paired device(s)", devices.len());
        out.push(pass("Devices", &detail));
    }

    let _ = FRESH_MS;
    out
}

fn ingest_checks(out: &mut Vec<CheckItem>, h: &HealthFile) {
    if h.ingest.ok {
        let profile = h
            .ingest
            .schema_profile
            .as_deref()
            .or(h.chat_db_schema_profile.as_deref())
            .unwrap_or("unknown");
        out.push(pass(
            "Ingest",
            &format!(
                "{} messages, watermark {}, profile {profile}",
                h.ingest.messages_ingested, h.ingest.watermark
            ),
        ));
        return;
    }
    let err = h
        .ingest
        .last_error
        .clone()
        .unwrap_or_else(|| "cannot read chat.db".into());
    match h.ingest.fail_kind.as_deref() {
        Some("schema") => out.push(fail(
            "chat.db schema",
            &err,
            Some("Upgrade tmd (`make install-mac` / soki-ci install-mac), then `tmd doctor`"),
        )),
        Some("missing") => out.push(fail(
            "chat.db",
            &err,
            Some("Sign in to Messages.app and wait for ~/Library/Messages/chat.db"),
        )),
        Some("fda") | None => out.push(fail(
            "Full Disk Access (ingest)",
            &err,
            Some(
                "System Settings → Privacy → Full Disk Access → enable /Applications/tmd.app \
                 (the .app wrapper — bare ~/.local/bin/tmd often will not appear in the list)",
            ),
        )),
        Some(_) => out.push(fail(
            "Ingest",
            &err,
            Some("Check `tmd logs` and `tmd doctor`"),
        )),
    }
}

fn stamp_checks(out: &mut Vec<CheckItem>, h: &HealthFile) {
    if let Some(profile) = h
        .chat_db_schema_profile
        .as_deref()
        .or(h.ingest.schema_profile.as_deref())
    {
        out.push(pass("Schema profile", profile));
    }
    if let (Some(prev), Some(cur)) = (
        h.previous_macos_version.as_deref(),
        h.macos_version.as_deref(),
    ) {
        out.push(warn(
            "macOS version",
            &format!("changed from {prev} to {cur}"),
            Some(
                "After a macOS update: confirm LaunchAgent, Tailscale, and Messages; \
                 re-grant Full Disk Access for /Applications/tmd.app and Automation → Messages; \
                 then `launchctl kickstart -k gui/$(id -u)/com.tui-messages.tmd` and `tmd doctor`",
            ),
        ));
    } else if let Some(v) = h.macos_version.as_deref() {
        out.push(pass("macOS version", v));
    }
}

fn probe_checks(out: &mut Vec<CheckItem>, h: &HealthFile) {
    if h.automation.ok {
        out.push(pass("Automation", "Messages control OK"));
    } else {
        let err = h
            .automation
            .error
            .clone()
            .unwrap_or_else(|| "not authorized".into());
        out.push(fail(
            "Automation",
            &err,
            Some("System Settings → Privacy → Automation → allow tmd → Messages"),
        ));
    }
    if h.contacts.ok {
        out.push(pass("Contacts", "AddressBook readable"));
    } else {
        out.push(warn(
            "Contacts",
            "names may show as phone numbers",
            Some("Grant Contacts access or Full Disk Access to AddressBook"),
        ));
    }
}

fn messages_running() -> bool {
    let out = std::process::Command::new("pgrep")
        .args(["-x", "Messages"])
        .output();
    matches!(out, Ok(o) if o.status.success())
}

fn pass(name: &str, detail: &str) -> CheckItem {
    CheckItem {
        name: name.to_string(),
        status: CheckStatus::Pass,
        detail: detail.to_string(),
        fix: None,
    }
}

fn fail(name: &str, detail: &str, fix: Option<&str>) -> CheckItem {
    CheckItem {
        name: name.to_string(),
        status: CheckStatus::Fail,
        detail: detail.to_string(),
        fix: fix.map(str::to_string),
    }
}

fn warn(name: &str, detail: &str, fix: Option<&str>) -> CheckItem {
    CheckItem {
        name: name.to_string(),
        status: CheckStatus::Warn,
        detail: detail.to_string(),
        fix: fix.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_logic_any_fail() {
        let items = [
            pass("a", "ok"),
            CheckItem {
                name: "b".into(),
                status: CheckStatus::Fail,
                detail: "x".into(),
                fix: None,
            },
        ];
        assert!(items.iter().any(|i| i.status == CheckStatus::Fail));
    }
}
