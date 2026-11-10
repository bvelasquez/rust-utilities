use std::collections::HashSet;
use std::time::Duration;

use futures_util::future::join;
use mdns_sd::{ServiceDaemon, ServiceEvent};
use tm_proto::{MDNS_SERVICE_TYPE, PROTOCOL_VERSION};

use super::probe;
use super::tailscale::{parse_tailscale_status, run_tailscale_status_json, Peer};

const TAILSCALE_CMD_TIMEOUT: Duration = Duration::from_secs(2);
const PEER_PROBE_TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredServer {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub via: DiscoveryVia,
    pub server_id: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscoveryVia {
    Tailscale,
    Mdns,
}

pub async fn discover(timeout: Duration) -> Vec<DiscoveredServer> {
    let (ts, mdns) = join(discover_tailscale(), discover_mdns(timeout)).await;
    merge_by_server_id(ts, mdns)
}

fn merge_by_server_id(
    tailscale: Vec<DiscoveredServer>,
    mdns: Vec<DiscoveredServer>,
) -> Vec<DiscoveredServer> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in tailscale.into_iter().chain(mdns) {
        if seen.insert(s.server_id.clone()) {
            out.push(s);
        }
    }
    out
}

async fn discover_tailscale() -> Vec<DiscoveredServer> {
    let json = tokio::task::spawn_blocking(|| run_tailscale_status_json(TAILSCALE_CMD_TIMEOUT))
        .await
        .ok()
        .flatten();
    let Some(json) = json else {
        return Vec::new();
    };
    let peers: Vec<Peer> = parse_tailscale_status(&json)
        .into_iter()
        .filter(|p| p.online)
        .collect();
    if peers.is_empty() {
        return Vec::new();
    }
    let futs: Vec<_> = peers
        .into_iter()
        .map(|peer| async move { probe_peer(&peer.host).await })
        .collect();
    let results = futures_util::future::join_all(futs).await;
    results.into_iter().flatten().collect()
}

async fn probe_peer(host: &str) -> Option<DiscoveredServer> {
    let link = tm_proto::TmLink::new(host, tm_proto::DEFAULT_PORT);
    let probe = tokio::time::timeout(PEER_PROBE_TIMEOUT, probe::probe(&link)).await;
    let Ok(Ok(result)) = probe else {
        return None;
    };
    Some(DiscoveredServer {
        name: result.info.name.clone(),
        host: host.to_string(),
        port: tm_proto::DEFAULT_PORT,
        via: DiscoveryVia::Tailscale,
        server_id: result.info.server_id.clone(),
        protocol: result.info.protocol,
    })
}

async fn discover_mdns(timeout: Duration) -> Vec<DiscoveredServer> {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    let receiver = match daemon.browse(MDNS_SERVICE_TYPE) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let _ = tokio::time::timeout(timeout, async {
        loop {
            match receiver.recv_async().await {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    let host = info
                        .get_addresses()
                        .iter()
                        .next()
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| info.get_hostname().trim_end_matches('.').to_string());
                    let port = info.get_port();
                    let props = info.get_properties();
                    let name = props
                        .get("name")
                        .map(|v| v.val_str().to_string())
                        .unwrap_or_else(|| "tmd".into());
                    let server_id = props
                        .get("id")
                        .map(|v| v.val_str().to_string())
                        .unwrap_or_else(|| host.clone());
                    let protocol = props
                        .get("v")
                        .and_then(|v| v.val_str().parse().ok())
                        .unwrap_or(PROTOCOL_VERSION);
                    if !seen.insert(server_id.clone()) {
                        continue;
                    }
                    out.push(DiscoveredServer {
                        name,
                        host,
                        port,
                        via: DiscoveryVia::Mdns,
                        server_id,
                        protocol,
                    });
                }
                Ok(ServiceEvent::SearchStopped(_)) => break,
                Ok(_) => {}
                Err(_) => break,
            }
        }
    })
    .await;
    let _ = daemon.shutdown();
    out
}

/// Probe specific hosts (used in tests).
pub async fn probe_hosts_for_discovery(hosts: &[&str], via: DiscoveryVia) -> Vec<DiscoveredServer> {
    let mut out = Vec::new();
    for host in hosts {
        let link = tm_proto::TmLink::parse(host)
            .unwrap_or_else(|_| tm_proto::TmLink::new(*host, tm_proto::DEFAULT_PORT));
        if let Ok(Ok(result)) = tokio::time::timeout(PEER_PROBE_TIMEOUT, probe::probe(&link)).await
        {
            out.push(DiscoveredServer {
                name: result.info.name.clone(),
                host: (*host).to_string(),
                port: tm_proto::DEFAULT_PORT,
                via,
                server_id: result.info.server_id.clone(),
                protocol: result.info.protocol,
            });
        }
    }
    out
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    fn server(id: &str, host: &str, via: DiscoveryVia) -> DiscoveredServer {
        DiscoveredServer {
            name: "Mac".into(),
            host: host.into(),
            port: 7878,
            via,
            server_id: id.into(),
            protocol: 1,
        }
    }

    #[test]
    fn dedupes_by_server_id_tailscale_first() {
        let ts = vec![server("id1", "ts-host", DiscoveryVia::Tailscale)];
        let mdns = vec![server("id1", "mdns-host", DiscoveryVia::Mdns)];
        let merged = merge_by_server_id(ts, mdns);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].host, "ts-host");
    }
}
