//! Bind-address planning for setup and doctor.

use super::TailscaleInfo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkHostKind {
    TailscaleDns,
    TailscaleIp,
    Lan,
    Localhost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindPlan {
    pub binds: Vec<String>,
    pub warnings: Vec<String>,
    pub link_host_kind: LinkHostKind,
    /// Suggested hostname for pairing links (without port).
    pub link_host: String,
    pub use_tls_link: bool,
}

/// Pure exposure decision for tests and setup.
pub fn decide_binds(
    tailscale: Option<&TailscaleInfo>,
    lan: bool,
    port: u16,
    tls_serve: bool,
) -> BindPlan {
    let mut binds = vec!["127.0.0.1".to_string()];
    let mut warnings = Vec::new();
    let (link_host_kind, link_host, use_tls) = if tls_serve {
        if let Some(ts) = tailscale {
            if let Some(dns) = ts.dns_name.clone() {
                (LinkHostKind::TailscaleDns, dns, true)
            } else if let Some(ip) = ts.ip4 {
                (LinkHostKind::TailscaleIp, ip.to_string(), true)
            } else {
                (LinkHostKind::Localhost, "127.0.0.1".to_string(), true)
            }
        } else {
            warnings.push("Tailscale serve requested but Tailscale is not available".to_string());
            (LinkHostKind::Localhost, "127.0.0.1".to_string(), true)
        }
    } else if let Some(ts) = tailscale {
        if let Some(ip) = ts.ip4 {
            binds.push(ip.to_string());
        }
        let host = ts
            .dns_name
            .clone()
            .or_else(|| ts.ip4.map(|ip| ip.to_string()))
            .unwrap_or_else(|| "127.0.0.1".to_string());
        (
            if ts.dns_name.is_some() {
                LinkHostKind::TailscaleDns
            } else {
                LinkHostKind::TailscaleIp
            },
            host,
            false,
        )
    } else if lan {
        (LinkHostKind::Lan, lan_ipv4_or_local(), false)
    } else {
        warnings.push(
            "Remote clients cannot connect until Tailscale is set up or you re-run with --lan"
                .to_string(),
        );
        (LinkHostKind::Localhost, "127.0.0.1".to_string(), false)
    };

    let _port = port;
    // `--lan` is applied even when Tailscale (or Tailscale serve) already
    // chose the link host. It used to be skipped in that branch.
    if lan {
        if !binds.iter().any(|b| b == "0.0.0.0") {
            binds.push("0.0.0.0".to_string());
        }
        warnings
            .push("LAN exposure: traffic is not encrypted unless you use Tailscale".to_string());
    }
    BindPlan {
        binds,
        warnings,
        link_host_kind,
        link_host,
        use_tls_link: use_tls,
    }
}

/// `100.64.0.0/10` (CGNAT) or Tailscale's IPv6 ULA `fd7a:115c:a1e0::/48`.
pub fn is_tailnet_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 100 && (64..128).contains(&o[1])
        }
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

fn lan_ipv4_or_local() -> String {
    discovery_lan_ip().unwrap_or_else(|| "127.0.0.1".to_string())
}

/// Best-effort LAN IPv4 (macOS `ipconfig` / `ifconfig`).
pub fn discovery_lan_ip() -> Option<String> {
    for iface in ["en0", "en1"] {
        let out = std::process::Command::new("ipconfig")
            .args(["getifaddr", iface])
            .output();
        if let Ok(o) = out {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    if let Ok(o) = std::process::Command::new("ifconfig").output() {
        if o.status.success() {
            return parse_ifconfig_inet(&String::from_utf8_lossy(&o.stdout));
        }
    }
    None
}

fn parse_ifconfig_inet(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("inet ") && !t.contains("127.0.0.1") {
            let ip = t.split_whitespace().nth(1)?;
            if ip.parse::<std::net::Ipv4Addr>().is_ok() {
                return Some(ip.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn ts() -> TailscaleInfo {
        TailscaleInfo {
            ip4: Some("100.64.1.1".parse::<IpAddr>().unwrap()),
            dns_name: Some("mac.tailnet.ts.net".to_string()),
            online: true,
        }
    }

    #[test]
    fn tailscale_binds_loopback_and_ts_ip() {
        let plan = decide_binds(Some(&ts()), false, 7878, false);
        assert!(plan.binds.contains(&"127.0.0.1".to_string()));
        assert!(plan.binds.iter().any(|b| b.starts_with("100.")));
        assert_eq!(plan.link_host, "mac.tailnet.ts.net");
        assert_eq!(plan.link_host_kind, LinkHostKind::TailscaleDns);
    }

    #[test]
    fn localhost_only_without_tailscale_or_lan() {
        let plan = decide_binds(None, false, 7878, false);
        assert_eq!(plan.binds, vec!["127.0.0.1".to_string()]);
        assert!(!plan.warnings.is_empty());
    }

    #[test]
    fn lan_adds_wildcard_warning() {
        let plan = decide_binds(None, true, 7878, false);
        assert!(plan.binds.contains(&"0.0.0.0".to_string()));
        assert!(plan.warnings.iter().any(|w| w.contains("not encrypted")));
    }

    #[test]
    fn lan_honoured_when_tailscale_present() {
        let plan = decide_binds(Some(&ts()), true, 7878, false);
        assert!(plan.binds.contains(&"127.0.0.1".to_string()));
        assert!(plan.binds.iter().any(|b| b.starts_with("100.")));
        assert!(plan.binds.contains(&"0.0.0.0".to_string()));
        assert_eq!(plan.link_host, "mac.tailnet.ts.net");
    }

    #[test]
    fn tls_serve_uses_dns() {
        let plan = decide_binds(Some(&ts()), false, 7878, true);
        assert!(plan.use_tls_link);
        assert_eq!(plan.link_host, "mac.tailnet.ts.net");
    }
}
