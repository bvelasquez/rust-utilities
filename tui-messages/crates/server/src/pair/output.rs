//! Pairing link and QR output.

use chrono::{TimeZone, Utc};
use qrcode::render::unicode;
use qrcode::QrCode;
use tm_proto::TmLink;

use crate::checks::health::HealthFile;
use crate::config::DEFAULT_SERVER_PORT;
use crate::discovery::is_tailnet_ip;

pub struct PairingDisplay {
    /// Recommended / primary link (used for the QR code).
    pub link: String,
    pub connect_cmd: String,
    pub expires_ms: i64,
    /// Every working option, labeled for humans.
    pub options: Vec<PairingOption>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOption {
    pub label: String,
    pub link: String,
}

pub fn build_pairing_display(
    host: &str,
    port: u16,
    tls: bool,
    code: &str,
    expires_ms: i64,
) -> PairingDisplay {
    let link_str = format_link(host, port, tls, code);
    PairingDisplay {
        connect_cmd: format!("tm connect '{link_str}'"),
        link: link_str,
        expires_ms,
        options: Vec::new(),
    }
}

/// Build a display that lists every reachable connect URL for this daemon.
pub fn build_pairing_options(
    health: Option<&HealthFile>,
    code: &str,
    expires_ms: i64,
) -> PairingDisplay {
    let listening = health.map(|h| h.listening.as_slice()).unwrap_or(&[]);
    let port = listening
        .iter()
        .filter_map(|s| s.parse::<std::net::SocketAddr>().ok())
        .map(|a| a.port())
        .next()
        .unwrap_or(DEFAULT_SERVER_PORT);

    let mut options: Vec<PairingOption> = Vec::new();

    push_unique(
        &mut options,
        "This Mac (local)",
        format_link("127.0.0.1", port, false, code),
    );

    for raw in listening {
        let Ok(addr) = raw.parse::<std::net::SocketAddr>() else {
            continue;
        };
        let ip = addr.ip();
        if ip.is_loopback() || ip.is_unspecified() {
            continue;
        }
        let host = ip.to_string();
        let label = if is_tailnet_ip(ip) {
            "Over Tailscale (IP)".to_string()
        } else {
            "Over LAN".to_string()
        };
        push_unique(
            &mut options,
            &label,
            format_link(&host, addr.port(), false, code),
        );
    }

    if let Some(h) = health {
        if let Some(dns) = h
            .link_host
            .as_deref()
            .filter(|s| !s.is_empty() && s.contains('.'))
        {
            // MagicDNS / hostname on the serve port, without assuming HTTPS.
            push_unique(
                &mut options,
                "Over Tailscale (MagicDNS)",
                format_link(dns, port, false, code),
            );
            if h.tls {
                push_unique(
                    &mut options,
                    "HTTPS via Tailscale Serve",
                    format_link(dns, 443, true, code),
                );
            }
        }
    }

    // Prefer local first for the QR when pairing on the Mac; remote clients can
    // copy the Tailscale line. If we somehow have no options, fall back.
    let primary = options
        .iter()
        .find(|o| o.label.contains("Tailscale (IP)"))
        .or_else(|| options.first())
        .cloned()
        .unwrap_or_else(|| PairingOption {
            label: "Default".into(),
            link: format_link("127.0.0.1", port, false, code),
        });

    PairingDisplay {
        connect_cmd: format!("tm connect '{}'", primary.link),
        link: primary.link.clone(),
        expires_ms,
        options,
    }
}

fn format_link(host: &str, port: u16, tls: bool, code: &str) -> String {
    let mut link = TmLink::new(host, port);
    link.tls = tls;
    link.with_code(code)
        .map(|l| l.to_string())
        .unwrap_or_else(|_| {
            let scheme = if tls { "tms" } else { "tm" };
            format!("{scheme}://{host}:{port}?code={code}")
        })
}

fn push_unique(options: &mut Vec<PairingOption>, label: &str, link: String) {
    if options.iter().any(|o| o.link == link) {
        return;
    }
    options.push(PairingOption {
        label: label.to_string(),
        link,
    });
}

pub fn print_pairing_block(display: &PairingDisplay, json: bool) {
    if json {
        return;
    }
    let exp = Utc
        .timestamp_millis_opt(display.expires_ms)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| display.expires_ms.to_string());
    println!();
    println!("Connect with one of these (same code):");
    if display.options.is_empty() {
        println!("  {}", display.connect_cmd);
    } else {
        for opt in &display.options {
            println!("  # {}", opt.label);
            println!("  tm connect '{}'", opt.link);
            println!();
        }
    }
    println!("Expires: {exp}");
    println!();
    println!("QR encodes: {}", display.link);
    print_qr(&display.link);
    println!();
    println!("More devices: tmd pair");
}

pub fn print_qr(data: &str) {
    let Ok(code) = QrCode::new(data.as_bytes()) else {
        return;
    };
    let image = code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Dark)
        .light_color(unicode::Dense1x2::Light)
        .build();
    println!("{image}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checks::health::HealthFile;

    #[test]
    fn link_and_connect_command() {
        let d = build_pairing_display("host.ts.net", 7878, false, "ABCD-EFGH", 1_700_000_000_000);
        assert!(d.link.contains("ABCD-EFGH"));
        assert!(d.connect_cmd.starts_with("tm connect "));
    }

    #[test]
    fn tls_link_uses_tms() {
        let d = build_pairing_display("h", 443, true, "0000-1111", 0);
        assert!(d.link.starts_with("tms://"));
    }

    #[test]
    fn options_list_local_and_tailnet_without_bogus_tms() {
        let health = HealthFile {
            listening: vec!["127.0.0.1:7878".into(), "100.104.12.79:7878".into()],
            tls: false,
            link_host: Some("mac.tailnet.ts.net".into()),
            ..HealthFile::default()
        };
        let d = build_pairing_options(Some(&health), "ABCD-EFGH", 0);
        let labels: Vec<_> = d.options.iter().map(|o| o.label.as_str()).collect();
        assert!(labels.iter().any(|l| l.contains("local")));
        assert!(labels.iter().any(|l| l.contains("Tailscale (IP)")));
        assert!(labels.iter().any(|l| l.contains("MagicDNS")));
        assert!(!d.options.iter().any(|o| o.link.starts_with("tms://")));
        assert!(d.options.iter().any(|o| o.link.contains("127.0.0.1:7878")));
        assert!(d
            .options
            .iter()
            .any(|o| o.link.contains("100.104.12.79:7878")));
    }

    #[test]
    fn options_include_tms_when_serve_is_ours() {
        let health = HealthFile {
            listening: vec!["127.0.0.1:7878".into()],
            tls: true,
            link_host: Some("mac.tailnet.ts.net".into()),
            ..HealthFile::default()
        };
        let d = build_pairing_options(Some(&health), "ABCD-EFGH", 0);
        assert!(d.options.iter().any(|o| o.link.starts_with("tms://")));
    }
}
