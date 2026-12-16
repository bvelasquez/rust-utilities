//! Daemon health snapshot written to `health.json`.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::time::{sleep, Instant};

use crate::agent_install::CommandRunner;
use crate::contacts::ContactsMap;
use crate::events::now_ms;
use crate::ingest::{IngestHealth, SharedHealth};

pub const HEALTH_FILE: &str = "health.json";
const HEALTH_VERSION: &str = "2";
pub const FRESH_MS: i64 = 30_000;
/// Ingest is live when the last successful tick is newer than this.
pub const INGEST_LIVE_MS: i64 = 30_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IngestHealthDto {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub messages_ingested: u64,
    pub watermark: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_kind: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmd_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_db_schema_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codesign_id: Option<String>,
    /// Previous healthy boot's macOS version, when it changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_macos_version: Option<String>,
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
            macos_version: None,
            tmd_version: None,
            chat_db_schema_profile: None,
            codesign_id: None,
            previous_macos_version: None,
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
        schema_profile: h.schema_profile.clone(),
        fail_kind: h.fail_kind.clone(),
    }
}

pub fn ingest_is_live(h: &IngestHealth, now: i64) -> bool {
    h.ok && h
        .last_sync_ms
        .is_some_and(|ms| now.saturating_sub(ms) <= INGEST_LIVE_MS)
}

fn detect_macos_version() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn detect_codesign_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let app = crate::agent_install::stable_app_path();
        let path = if app.exists() {
            app
        } else {
            return None;
        };
        let out = std::process::Command::new("codesign")
            .args(["-dv", "--verbose=2"])
            .arg(&path)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stderr);
        for line in text.lines() {
            if let Some(id) = line.strip_prefix("Authority=") {
                return Some(id.trim().to_string());
            }
        }
        for line in text.lines() {
            if let Some(id) = line.strip_prefix("Identifier=") {
                return Some(id.trim().to_string());
            }
        }
        None
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

const LAST_MACOS_FILE: &str = "last_macos_version";

fn load_previous_macos(data_dir: &Path, current: Option<&str>) -> Option<String> {
    let path = data_dir.join(LAST_MACOS_FILE);
    let prev = std::fs::read_to_string(&path).ok()?;
    let prev = prev.trim().to_string();
    if prev.is_empty() {
        return None;
    }
    match current {
        Some(cur) if cur != prev => Some(prev),
        _ => None,
    }
}

fn store_macos_if_healthy(data_dir: &Path, current: Option<&str>, ingest_ok: bool) {
    let Some(cur) = current else { return };
    if !ingest_ok {
        return;
    }
    let path = data_dir.join(LAST_MACOS_FILE);
    let _ = std::fs::write(&path, cur);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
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

/// Shared automation probe result for authenticated `/v1/info`.
pub type SharedAutomation = std::sync::Arc<std::sync::Mutex<ProbeResult>>;

/// Handle that can flush a final health snapshot on shutdown.
pub struct HealthWriter {
    stop: tokio::sync::watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl HealthWriter {
    pub async fn shutdown(self) {
        let _ = self.stop.send(true);
        let _ = self.join.await;
    }
}

/// Background writer: updates `health.json` every 5 s; runs probes on schedule.
pub fn spawn_writer(
    health: SharedHealth,
    listening: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    data_dir: PathBuf,
    tmd_version: String,
    automation_share: SharedAutomation,
) -> HealthWriter {
    let started = now_ms();
    let pid = std::process::id();
    let initial_listen = listening.lock().map(|g| g.clone()).unwrap_or_default();
    let (tls, link_host) = detect_pair_hint(&initial_listen);
    let auto_fail_interval = Duration::from_secs(10);
    let auto_ok_interval = Duration::from_secs(300);
    let macos_version = detect_macos_version();
    let codesign_id = detect_codesign_id();
    let previous_macos_version = load_previous_macos(&data_dir, macos_version.as_deref());
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);

    let join = tokio::spawn(async move {
        let mut automation = run_automation_probe().await;
        if let Ok(mut g) = automation_share.lock() {
            *g = automation.clone();
        }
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
                if let Ok(mut g) = automation_share.lock() {
                    *g = automation.clone();
                }
                contacts = run_contacts_probe();
                next_auto = Instant::now()
                    + if automation.ok {
                        auto_ok_interval
                    } else {
                        auto_fail_interval
                    };
            }

            let listen_now = listening
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|p| p.into_inner().clone());
            let ingest = snapshot_ingest(&health);
            store_macos_if_healthy(&data_dir, macos_version.as_deref(), ingest.ok);
            let file = HealthFile {
                version: HEALTH_VERSION.to_string(),
                pid,
                started_ms: started,
                updated_ms: now_ms(),
                listening: listen_now,
                tls,
                link_host: link_host.clone(),
                chat_db_schema_profile: ingest.schema_profile.clone(),
                ingest,
                automation: automation.clone(),
                contacts: contacts.clone(),
                macos_version: macos_version.clone(),
                tmd_version: Some(tmd_version.clone()),
                codesign_id: codesign_id.clone(),
                previous_macos_version: previous_macos_version.clone(),
            };
            let _ = write_atomic(&data_dir, &file);
            tokio::select! {
                _ = sleep(Duration::from_secs(5)) => {}
                changed = stop_rx.changed() => {
                    if changed.is_ok() && *stop_rx.borrow() {
                        let ingest = snapshot_ingest(&health);
                        let listen_now = listening
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_else(|p| p.into_inner().clone());
                        let file = HealthFile {
                            version: HEALTH_VERSION.to_string(),
                            pid,
                            started_ms: started,
                            updated_ms: now_ms(),
                            listening: listen_now,
                            tls,
                            link_host: link_host.clone(),
                            chat_db_schema_profile: ingest.schema_profile.clone(),
                            ingest,
                            automation: automation.clone(),
                            contacts: contacts.clone(),
                            macos_version: macos_version.clone(),
                            tmd_version: Some(tmd_version.clone()),
                            codesign_id: codesign_id.clone(),
                            previous_macos_version: previous_macos_version.clone(),
                        };
                        let _ = write_atomic(&data_dir, &file);
                        break;
                    }
                }
            }
        }
    });
    HealthWriter {
        stop: stop_tx,
        join,
    }
}

pub async fn run_automation_probe() -> ProbeResult {
    #[cfg(not(target_os = "macos"))]
    {
        ProbeResult {
            ok: false,
            error: Some("macOS only".to_string()),
            checked_ms: now_ms(),
        }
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
        let mut child = match tokio::process::Command::new("osascript")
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
    let paths = crate::contacts::addressbook_probe_paths(&base);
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
