use std::net::ToSocketAddrs;
use std::time::Duration;

use url::Url;

use crate::config::Config;
use crate::error::ClientError;
use crate::http::Client;

use super::tailscale::{parse_tailscale_status, run_tailscale_status_json};

const TCP_TIMEOUT: Duration = Duration::from_secs(5);
const TAILSCALE_CMD_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckResult {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

pub async fn diagnose(config: Option<&Config>) -> Vec<CheckResult> {
    let mut checks = Vec::new();

    let cfg = match config {
        Some(c) => c,
        None => {
            checks.push(fail(
                "Configuration",
                "No saved connection.",
                Some("Run `tm connect` with a pairing code from your Mac."),
            ));
            return checks;
        }
    };

    checks.push(pass("Configuration", "Saved connection found."));

    let parsed_url = match Url::parse(cfg.server_url.trim_end_matches('/')) {
        Ok(u) => {
            checks.push(pass(
                "Server URL",
                &format!("Parsed as {}", u.host_str().unwrap_or("?")),
            ));
            u
        }
        Err(e) => {
            checks.push(fail(
                "Server URL",
                &format!("Invalid URL: {e}"),
                Some("Run `tm connect` again with a valid server address."),
            ));
            return checks;
        }
    };

    let host = match parsed_url.host_str() {
        Some(h) => h.to_string(),
        None => {
            checks.push(fail(
                "Server URL",
                "Missing host.",
                Some("Run `tm connect` again with a valid server address."),
            ));
            return checks;
        }
    };

    let port = parsed_url.port_or_known_default().unwrap_or(7878);
    let addrs: Vec<_> = match (host.as_str(), port).to_socket_addrs() {
        Ok(iter) => iter.collect(),
        Err(e) => {
            checks.push(fail(
                "DNS",
                &format!("Could not resolve {host}: {e}"),
                Some("Check the hostname and your network."),
            ));
            return append_tailscale_hint(&host, checks).await;
        }
    };

    if addrs.is_empty() {
        checks.push(fail(
            "DNS",
            &format!("No addresses for {host}"),
            Some("Check the hostname and your network."),
        ));
        return append_tailscale_hint(&host, checks).await;
    }
    checks.push(pass(
        "DNS",
        &format!("Resolved {} address(es)", addrs.len()),
    ));

    let tcp_ok = tokio::time::timeout(TCP_TIMEOUT, async {
        for addr in addrs {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);

    if tcp_ok {
        checks.push(pass("TCP", &format!("Port {port} accepts connections")));
    } else {
        checks.push(fail(
            "TCP",
            &format!("Cannot reach {host}:{port}"),
            Some("Check that tmd is running on your Mac and the port is open."),
        ));
        return append_tailscale_hint(&host, checks).await;
    }

    let client = match Client::new(&cfg.server_url, None) {
        Ok(c) => c,
        Err(e) => {
            checks.push(fail("HTTP /v1/info", &e.to_string(), None));
            return append_tailscale_hint(&host, checks).await;
        }
    };

    match client.info().await {
        Ok(info) => match Client::check_protocol(&info) {
            Ok(()) => checks.push(pass(
                "Protocol",
                &format!("Server protocol v{}", info.protocol),
            )),
            Err(ClientError::ProtocolMismatch { server, client }) => {
                checks.push(fail(
                    "Protocol",
                    &format!("Server v{server}, client v{client}"),
                    Some("Update the tm client or the Mac tmd app so versions match."),
                ));
                return checks;
            }
            Err(e) => {
                checks.push(fail("Protocol", &e.to_string(), None));
                return checks;
            }
        },
        Err(e) => {
            checks.push(fail(
                "HTTP /v1/info",
                &super::user_message(&e),
                Some("Check that tmd is running on your Mac."),
            ));
            return append_tailscale_hint(&host, checks).await;
        }
    }

    let token = match cfg.resolve_token() {
        Ok(t) => t,
        Err(e) => {
            checks.push(fail(
                "Token",
                &e.to_string(),
                Some("Run `tm connect` again with a fresh code."),
            ));
            return checks;
        }
    };

    let authed = match Client::new(&cfg.server_url, Some(token)) {
        Ok(c) => c,
        Err(e) => {
            checks.push(fail("Token", &e.to_string(), None));
            return checks;
        }
    };

    match authed.info().await {
        Ok(info) if info.epoch.is_some() => {
            checks.push(pass("Authentication", "Token accepted by server"));
            if info.ready {
                if let Some(ingest) = info.ingest.as_ref() {
                    if !ingest.ok {
                        checks.push(warn(
                            "Ingest",
                            "Mac cache is stale; new Messages rows are not arriving",
                            Some("On the Mac run `tmd doctor` and restore Full Disk Access or upgrade tmd"),
                        ));
                    } else {
                        checks.push(pass("Ingest", "live"));
                    }
                }
            }
        }
        Ok(_) => {
            checks.push(warn(
                "Authentication",
                "Server responded but did not return epoch",
                None,
            ));
        }
        Err(ClientError::Unauthorized) => {
            checks.push(fail(
                "Authentication",
                "Token rejected",
                Some("Run `tm connect` again with a fresh code"),
            ));
        }
        Err(e) => {
            checks.push(fail(
                "Authentication",
                &super::user_message(&e),
                Some("Run `tm connect` again with a fresh code"),
            ));
        }
    }

    append_tailscale_hint(&host, checks).await
}

async fn append_tailscale_hint(host: &str, mut checks: Vec<CheckResult>) -> Vec<CheckResult> {
    if !looks_like_tailscale_host(host) {
        return checks;
    }
    let json = tokio::task::spawn_blocking(|| run_tailscale_status_json(TAILSCALE_CMD_TIMEOUT))
        .await
        .ok()
        .flatten();
    let Some(json) = json else {
        checks.push(warn(
            "Tailscale",
            "Could not read Tailscale status on this machine",
            Some("Open Tailscale on this machine / on the Mac"),
        ));
        return checks;
    };
    let peers = parse_tailscale_status(&json);
    let relevant = peers.iter().find(|p| host_matches_peer(host, &p.host));
    match relevant {
        Some(p) if p.online => {
            checks.push(pass("Tailscale", "Peer appears online in tailscale status"));
        }
        Some(_) => {
            checks.push(fail(
                "Tailscale",
                "Peer appears offline in tailscale status",
                Some("Open Tailscale on this machine / on the Mac"),
            ));
        }
        None => {
            checks.push(warn(
                "Tailscale",
                "Host not found in local tailscale status",
                Some("Open Tailscale on this machine / on the Mac"),
            ));
        }
    }
    checks
}

fn looks_like_tailscale_host(host: &str) -> bool {
    if host.contains(".ts.net") {
        return true;
    }
    if let Ok(std::net::IpAddr::V4(v4)) = host.parse::<std::net::IpAddr>() {
        let octets = v4.octets();
        // 100.64.0.0/10
        return octets[0] == 100 && (64..=127).contains(&octets[1]);
    }
    false
}

fn host_matches_peer(target: &str, peer_host: &str) -> bool {
    target == peer_host
        || target.strip_suffix(".ts.net") == peer_host.strip_suffix(".ts.net")
        || target.contains(peer_host)
        || peer_host.contains(target)
}

fn pass(name: &str, detail: &str) -> CheckResult {
    CheckResult {
        name: name.into(),
        status: CheckStatus::Pass,
        detail: detail.into(),
        fix: None,
    }
}

fn warn(name: &str, detail: &str, fix: Option<&str>) -> CheckResult {
    CheckResult {
        name: name.into(),
        status: CheckStatus::Warn,
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

fn fail(name: &str, detail: &str, fix: Option<&str>) -> CheckResult {
    CheckResult {
        name: name.into(),
        status: CheckStatus::Fail,
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn tailscale_host_detection() {
        assert!(looks_like_tailscale_host("x.tailnet.ts.net"));
        assert!(looks_like_tailscale_host("100.64.1.2"));
        assert!(!looks_like_tailscale_host("192.168.1.1"));
    }

    #[tokio::test]
    async fn diagnose_no_config() {
        let r = diagnose(None).await;
        assert_eq!(r[0].name, "Configuration");
        assert_eq!(r[0].status, CheckStatus::Fail);
        assert!(r[0].fix.as_ref().is_some_and(|f| f.contains("tm connect")));
    }

    #[tokio::test]
    async fn diagnose_invalid_url_stops_early() {
        let cfg = Config {
            server_url: "not a url".into(),
            token: None,
            token_cmd: None,
            server_id: None,
            server_name: None,
            device_name: None,
            theme: None,
            ui_scale: 125,
            font_size: None,
            noise_filter: crate::NoiseFilterMode::default(),
            favorite_guids: Vec::new(),
            noise_guids: Vec::new(),
            needs_you: crate::NeedsYouConfig::default(),
            ai: None,
        };
        let r = diagnose(Some(&cfg)).await;
        assert_eq!(r[0].status, CheckStatus::Pass);
        assert!(r
            .iter()
            .any(|c| c.name == "Server URL" && c.status == CheckStatus::Fail));
    }
}
