use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub host: String,
    pub online: bool,
}

#[derive(Debug, Deserialize)]
struct TailscaleStatus {
    #[serde(rename = "Peer")]
    peer: Option<std::collections::HashMap<String, TailscalePeer>>,
}

#[derive(Debug, Deserialize)]
struct TailscalePeer {
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
}

/// Parse `tailscale status --json` and return connectable peer hosts.
pub fn parse_tailscale_status(json: &str) -> Vec<Peer> {
    let status: TailscaleStatus = match serde_json::from_str(json) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let Some(peers) = status.peer else {
        return Vec::new();
    };
    peers
        .into_values()
        .filter_map(|p| {
            let host = peer_host(&p)?;
            Some(Peer {
                host,
                online: p.online,
            })
        })
        .collect()
}

fn peer_host(p: &TailscalePeer) -> Option<String> {
    if let Some(dns) = &p.dns_name {
        let trimmed = dns.trim_end_matches('.');
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    p.tailscale_ips.first().cloned()
}

pub fn tailscale_binaries() -> Vec<PathBuf> {
    vec![
        PathBuf::from("tailscale"),
        PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale"),
    ]
}

pub fn run_tailscale_status_json(timeout: Duration) -> Option<String> {
    for bin in tailscale_binaries() {
        let output = Command::new(&bin).args(["status", "--json"]).output();
        let Ok(output) = output else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let started = std::time::Instant::now();
        if started.elapsed() > timeout {
            continue;
        }
        return String::from_utf8(output.stdout).ok();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONLINE_WITH_DNS: &str = r#"{
        "Peer": {
            "peer1": {
                "Online": true,
                "DNSName": "my-mac.tailnet.ts.net.",
                "TailscaleIPs": ["100.64.0.2"]
            }
        }
    }"#;

    const OFFLINE_PEER: &str = r#"{
        "Peer": {
            "peer1": {
                "Online": false,
                "DNSName": "offline.ts.net.",
                "TailscaleIPs": ["100.64.0.3"]
            }
        }
    }"#;

    const NO_DNS: &str = r#"{
        "Peer": {
            "peer1": {
                "Online": true,
                "TailscaleIPs": ["100.64.0.5", "100.64.0.6"]
            }
        }
    }"#;

    #[test]
    fn parses_online_dns() {
        let peers = parse_tailscale_status(ONLINE_WITH_DNS);
        assert_eq!(peers.len(), 1);
        assert_eq!(peers[0].host, "my-mac.tailnet.ts.net");
        assert!(peers[0].online);
    }

    #[test]
    fn parses_offline() {
        let peers = parse_tailscale_status(OFFLINE_PEER);
        assert!(!peers[0].online);
    }

    #[test]
    fn falls_back_to_ip() {
        let peers = parse_tailscale_status(NO_DNS);
        assert_eq!(peers[0].host, "100.64.0.5");
    }

    #[test]
    fn bad_json_empty() {
        assert!(parse_tailscale_status("not json").is_empty());
    }
}
