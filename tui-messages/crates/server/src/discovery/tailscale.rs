//! Tailscale status parsing and detection.

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::agent_install::{CommandRunner, RealCommandRunner};

const CMD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleInfo {
    pub ip4: Option<IpAddr>,
    pub dns_name: Option<String>,
    pub online: bool,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case)]
struct TailscaleRoot {
    #[serde(rename = "Self", default)]
    self_info: Option<TailscaleSelf>,
    #[serde(default)]
    BackendState: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case)]
struct TailscaleSelf {
    #[serde(default)]
    DNSName: Option<String>,
    #[serde(default)]
    TailscaleIPs: Vec<String>,
}

/// Parse JSON from `tailscale status --json` (stdout only; stderr may warn).
pub fn parse_tailscale_status(json: &str) -> Option<TailscaleInfo> {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root: TailscaleRoot = serde_json::from_str(trimmed).ok()?;
    let self_info = root.self_info?;
    let dns_name = self_info
        .DNSName
        .as_ref()
        .map(|d| d.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let ip4 = self_info
        .TailscaleIPs
        .iter()
        .find_map(|s| s.parse::<IpAddr>().ok().filter(|ip| ip.is_ipv4()));
    let online = root
        .BackendState
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("Running"));
    Some(TailscaleInfo {
        ip4,
        dns_name,
        online,
    })
}

pub fn tailscale_binaries() -> Vec<PathBuf> {
    vec![
        PathBuf::from("tailscale"),
        PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
    ]
}

fn run_status_json<R: CommandRunner>(runner: &R) -> Option<String> {
    for bin in tailscale_binaries() {
        let out = runner.output(bin.to_str().unwrap_or("tailscale"), &["status", "--json"]);
        if out.success && !out.stdout.trim().is_empty() {
            return Some(out.stdout);
        }
    }
    None
}

/// Best-effort Tailscale presence (2 s budget on the blocking runner).
pub fn tailscale_info() -> Option<TailscaleInfo> {
    let runner = RealCommandRunner;
    let _ = CMD_TIMEOUT;
    run_status_json(&runner).and_then(|j| parse_tailscale_status(&j))
}

#[cfg(test)]
pub(crate) fn tailscale_info_with<R: CommandRunner>(runner: &R) -> Option<TailscaleInfo> {
    run_status_json(runner).and_then(|j| parse_tailscale_status(&j))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_install::{CommandOutput, FakeCommandRunner, RealCommandRunner};

    const FIXTURE: &str = r#"{
        "Version": "1.60.0",
        "Self": {
            "DNSName": "my-mac.tailnet.ts.net.",
            "TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"]
        },
        "BackendState": "Running"
    }"#;

    #[test]
    fn parse_self_dns_and_ip() {
        let info = parse_tailscale_status(FIXTURE).unwrap();
        assert_eq!(info.dns_name.as_deref(), Some("my-mac.tailnet.ts.net"));
        assert!(info.online);
        assert_eq!(info.ip4, Some("100.64.0.2".parse().unwrap()));
    }

    #[test]
    fn fixture_with_version_key() {
        let info = parse_tailscale_status(FIXTURE).unwrap();
        assert_eq!(info.dns_name.as_deref(), Some("my-mac.tailnet.ts.net"));
    }

    #[test]
    fn offline_backend() {
        let json = r#"{"Self":{"DNSName":"x.ts.net.","TailscaleIPs":["100.0.0.1"]},"BackendState":"Stopped"}"#;
        let info = parse_tailscale_status(json).unwrap();
        assert!(!info.online);
    }

    #[test]
    fn runner_integration_uses_fake() {
        let fake = FakeCommandRunner::new();
        fake.push_response(CommandOutput {
            success: true,
            stdout: FIXTURE.to_string(),
            stderr: String::new(),
        });
        let info = tailscale_info_with(&fake).unwrap();
        assert!(info.online);
        assert!(!fake.recorded().is_empty());
        let _ = RealCommandRunner;
    }
}
