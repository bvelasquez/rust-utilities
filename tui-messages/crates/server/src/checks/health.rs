//! Daemon health snapshot written to `health.json`.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::{sleep, Instant};

use crate::agent_install::CommandRunner;
use crate::contacts::ContactsMap;
use crate::events::now_ms;
use crate::ingest::{IngestHealth, SharedHealth};

pub const HEALTH_FILE: &str = "health.json";
const HEALTH_VERSION: &str = "1";
pub const FRESH_MS: i64 = 30_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IngestHealthDto {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub messages_ingested: u64,
    pub watermark: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProbeResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub checked_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthFile {
    pub version: String,
    pub pid: u32,
    pub started_ms: i64,
    pub updated_ms: i64,
    pub listening: Vec<String>,
    /// Fronted by TLS, e.g. `tailscale serve` on port 443.
    #[serde(default)]
    pub tls: bool,
    /// Preferred pairing hostname when the daemon knows one (Tailscale DNS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_host: Option<String>,
    pub ingest: IngestHealthDto,
    pub automation: ProbeResult,
    pub contacts: ProbeResult,
}

impl Default for HealthFile {
    fn default() -> Self {
        Self {
            version: HEALTH_VERSION.to_string(),
            pid: 0,
            started_ms: now_ms(),
            updated_ms: now_ms(),
            listening: Vec::new(),
            tls: false,
            link_host: None,
            ingest: IngestHealthDto::default(),
            automation: ProbeResult::default(),
            contacts: ProbeResult::default(),
        }
    }
}

impl HealthFile {
    pub fn is_fresh(&self, now: i64) -> bool {
        is_fresh(self, now)
    }
}

pub fn is_fresh(health: &HealthFile, now_ms: i64) -> bool {
    now_ms.saturating_sub(health.updated_ms) <= FRESH_MS
}

pub fn read(data_dir: &Path) -> Option<HealthFile> {
    let path = data_dir.join(HEALTH_FILE);
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

pub fn write_atomic(data_dir: &Path, health: &HealthFile) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(HEALTH_FILE);
    let tmp = data_dir.join(format!("{HEALTH_FILE}.tmp"));
    let json = serde_json::to_string_pretty(health)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, path)
}

/// Live pairing target from `health.json`.
///
/// Prefers `link_host` when set, otherwise the best listen address (tailnet,
/// then LAN, then loopback). `tls` means `tms://` on port 443 (`tailscale serve`).
/// Returns `None` when the file has no listen addresses and no link host, so
/// callers can fall back to the LaunchAgent plist.
pub fn pairing_endpoint(health: &HealthFile) -> Option<PairingEndpoint> {
    if health.listening.is_empty() && health.link_host.as_deref().unwrap_or("").is_empty() {
        return None;
    }
    let listen = best_listen(&health.listening);
    let host = health
        .link_host
        .as_deref()
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .or_else(|| listen.map(display_ip))?;
    let port = if health.tls {
        443
    } else {
        listen
            .map(|addr| addr.port())
            .unwrap_or(crate::config::DEFAULT_SERVER_PORT)
    };
    Some(PairingEndpoint {
        host,
        port,
        tls: health.tls,
    })
}

/// Host, port, and TLS for a `tm://` or `tms://` link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingEndpoint {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

fn display_ip(addr: SocketAddr) -> String {
    if addr.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else {
        addr.ip().to_string()
    }
}

fn best_listen(listening: &[String]) -> Option<SocketAddr> {
    let addrs: Vec<SocketAddr> = listening.iter().filter_map(|s| s.parse().ok()).collect();
    addrs
        .iter()
        .copied()
        .find(|addr| crate::discovery::is_tailnet_ip(addr.ip()))
        .or_else(|| {
            addrs
                .iter()
                .copied()
                .find(|addr| !addr.ip().is_loopback() && !addr.ip().is_unspecified())
        })
        .or_else(|| addrs.first().copied())
}

/// One-shot Tailscale hint for the health file. Failures stay quiet.
/// Bounded so a stuck `tailscale` binary cannot stall the writer.
///
/// `tls` is true only when `tailscale serve` / Funnel actually proxies **this**
/// daemon's port. A Serve config aimed at another local service (e.g. soki-ci
/// on :9847) must not produce a `tms://…:443` pairing link.
fn detect_pair_hint(listening: &[String]) -> (bool, Option<String>) {
    let port = best_listen(listening)
        .map(|a| a.port())
        .unwrap_or(crate::config::DEFAULT_SERVER_PORT);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let tls = tailscale_serve_proxies_port(port);
        let host = crate::discovery::tailscale_info()
            .and_then(|info| info.dns_name.or_else(|| info.ip4.map(|ip| ip.to_string())));
        let _ = tx.send((tls, host));
    });
    rx.recv_timeout(Duration::from_secs(2))
        .unwrap_or((false, None))
}

/// True when `tailscale serve status` shows an https/443 handler proxying
/// `http://127.0.0.1:<port>` (or localhost / [::1]).
fn tailscale_serve_proxies_port(port: u16) -> bool {
    let runner = crate::agent_install::RealCommandRunner;
    let needles = [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
        format!("http://[::1]:{port}"),
    ];
    for bin in [
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ] {
        let out = runner.output(bin, &["serve", "status"]);
        if !out.success {
            continue;
        }
        let text = out.stdout.to_ascii_lowercase();
        if needles
            .iter()
            .any(|n| text.contains(&n.to_ascii_lowercase()))
        {
            return true;
        }
    }
    false
}

fn ingest_to_dto(h: &IngestHealth) -> IngestHealthDto {
    IngestHealthDto {
        ok: h.ok,
        last_error: h.last_error.clone(),
        messages_ingested: h.messages_ingested,
        watermark: h.watermark,
        last_sync_ms: h.last_sync_ms,
    }
}

fn snapshot_ingest(shared: &SharedHealth) -> IngestHealthDto {
    let guard = shared.lock();
    let h = match guard {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    ingest_to_dto(&h)
}

/// Background writer: updates `health.json` every 5 s; runs probes on schedule.
pub fn spawn_writer(
    health: SharedHealth,
    listening: Vec<String>,
    data_dir: PathBuf,
) -> tokio::task::JoinHandle<()> {
    let started = now_ms();
    let pid = std::process::id();
    let (tls, link_host) = detect_pair_hint(&listening);
    let auto_fail_interval = Duration::from_secs(10);
    let auto_ok_interval = Duration::from_secs(300);

    tokio::spawn(async move {
        let mut automation = run_automation_probe().await;
        let mut contacts = run_contacts_probe();
        let mut next_auto = Instant::now()
            + if automation.ok {
                auto_ok_interval
            } else {
                auto_fail_interval
            };

        loop {
            if Instant::now() >= next_auto {
                automation = run_automation_probe().await;
                contacts = run_contacts_probe();
                next_auto = Instant::now()
                    + if automation.ok {
                        auto_ok_interval
                    } else {
                        auto_fail_interval
                    };
            }

            let file = HealthFile {
                version: HEALTH_VERSION.to_string(),
                pid,
                started_ms: started,
                updated_ms: now_ms(),
                listening: listening.clone(),
                tls,
                link_host: link_host.clone(),
                ingest: snapshot_ingest(&health),
                automation: automation.clone(),
                contacts: contacts.clone(),
            };
            let _ = write_atomic(&data_dir, &file);
            sleep(Duration::from_secs(5)).await;
        }
    })
}

pub async fn run_automation_probe() -> ProbeResult {
    #[cfg(not(target_os = "macos"))]
    {
        return ProbeResult {
            ok: false,
            error: Some("macOS only".to_string()),
            checked_ms: now_ms(),
        };
    }
    #[cfg(target_os = "macos")]
    {
        let checked = now_ms();
        if !messages_running() {
            return ProbeResult {
                ok: false,
                error: Some("Messages is not running".to_string()),
                checked_ms: checked,
            };
        }
        let script = r#"tell application "Messages" to count of services"#;
        let mut child = match Command::new("osascript")
            .args(["-e", script])
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return ProbeResult {
                    ok: false,
                    error: Some(e.to_string()),
                    checked_ms: checked,
                };
            }
        };
        let wait = tokio::time::timeout(Duration::from_secs(15), child.wait()).await;
        match wait {
            Ok(Ok(status)) if status.success() => ProbeResult {
                ok: true,
                error: None,
                checked_ms: checked,
            },
            Ok(Ok(status)) => {
                let denied = status.code() == Some(1);
                ProbeResult {
                    ok: false,
                    error: Some(if denied {
                        "Automation permission denied".to_string()
                    } else {
                        format!("osascript exit {:?}", status.code())
                    }),
                    checked_ms: checked,
                }
            }
            Ok(Err(e)) => ProbeResult {
                ok: false,
                error: Some(e.to_string()),
                checked_ms: checked,
            },
            Err(_) => {
                let _ = child.kill().await;
                ProbeResult {
                    ok: false,
                    error: Some("waiting for macOS permission prompt".to_string()),
                    checked_ms: checked,
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn messages_running() -> bool {
    let out = std::process::Command::new("pgrep")
        .args(["-x", "Messages"])
        .output();
    match out {
        Ok(o) => o.status.success(),
        Err(_) => false,
    }
}

pub fn run_contacts_probe() -> ProbeResult {
    let checked = now_ms();
    let _map = ContactsMap::load();
    if contacts_db_readable() {
        ProbeResult {
            ok: true,
            error: None,
            checked_ms: checked,
        }
    } else {
        ProbeResult {
            ok: false,
            error: Some("Contacts / AddressBook not readable".to_string()),
            checked_ms: checked,
        }
    }
}

fn contacts_db_readable() -> bool {
    let base = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/Application Support/AddressBook");
    let mut paths = vec![base.join("AddressBook-v22.abcddb")];
    if let Ok(rd) = std::fs::read_dir(base.join("Sources")) {
        for e in rd.flatten() {
            paths.push(e.path().join("AddressBook-v22.abcddb"));
        }
    }
    for p in paths {
        if !p.exists() {
            continue;
        }
        if rusqlite::Connection::open_with_flags(
            &p,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .is_ok()
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn roundtrip_and_atomic_write() {
        let dir = tempdir().unwrap();
        let h = HealthFile {
            pid: 42,
            listening: vec!["127.0.0.1:7878".into()],
            ..Default::default()
        };
        write_atomic(dir.path(), &h).unwrap();
        let read_back = read(dir.path()).unwrap();
        assert_eq!(read_back.pid, 42);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(HEALTH_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn pairing_endpoint_prefers_tls_link_host() {
        let health = HealthFile {
            listening: vec!["127.0.0.1:7878".into(), "100.64.1.5:7878".into()],
            tls: true,
            link_host: Some("mac.tailnet.ts.net".into()),
            ..HealthFile::default()
        };
        let ep = pairing_endpoint(&health).unwrap();
        assert_eq!(ep.host, "mac.tailnet.ts.net");
        assert_eq!(ep.port, 443);
        assert!(ep.tls);
        let display =
            crate::pair::output::build_pairing_display(&ep.host, ep.port, ep.tls, "ABCD-EFGH", 0);
        assert!(display.link.starts_with("tms://mac.tailnet.ts.net:443"));
    }

    #[test]
    fn pairing_endpoint_uses_listen_address_without_tls() {
        let health = HealthFile {
            listening: vec!["127.0.0.1:7878".into(), "192.168.1.9:9090".into()],
            ..HealthFile::default()
        };
        let ep = pairing_endpoint(&health).unwrap();
        assert_eq!(ep.host, "192.168.1.9");
        assert_eq!(ep.port, 9090);
        assert!(!ep.tls);
    }

    #[test]
    fn pairing_endpoint_prefers_tailnet_ip() {
        let health = HealthFile {
            listening: vec!["192.168.1.9:7878".into(), "100.80.1.2:7878".into()],
            ..HealthFile::default()
        };
        let ep = pairing_endpoint(&health).unwrap();
        assert_eq!(ep.host, "100.80.1.2");
        assert_eq!(ep.port, 7878);
    }

    #[test]
    fn empty_health_has_no_pairing_endpoint() {
        assert!(pairing_endpoint(&HealthFile::default()).is_none());
    }

    #[test]
    fn staleness() {
        let now = 1_700_000_000_000_i64;
        let h = HealthFile {
            updated_ms: now - 5_000,
            ..HealthFile::default()
        };
        assert!(is_fresh(&h, now));
        assert!(!is_fresh(&h, now + 60_000));
    }
}
