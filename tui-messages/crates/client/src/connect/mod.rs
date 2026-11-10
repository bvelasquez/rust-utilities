//! Discovery, pairing, and connectivity diagnosis.

mod diagnose;
mod discover;
mod pair;
mod probe;
mod tailscale;

use std::sync::atomic::{AtomicBool, Ordering};

use url::Url;

pub use diagnose::{diagnose, CheckResult, CheckStatus};
pub use discover::{discover, probe_hosts_for_discovery, DiscoveredServer, DiscoveryVia};
pub use pair::{default_device_name, pair};
pub use probe::{probe, ProbeResult};
pub use tailscale::{parse_tailscale_status, Peer};

use tm_proto::ErrorCode;

use crate::error::ClientError;

/// Plain-language errors for connect flows (extends [`ClientError::user_message`]).
pub fn user_message(err: &ClientError) -> String {
    match err {
        ClientError::Api(api) if api.code() == ErrorCode::PairingCodeInvalid => {
            "That code is wrong, expired or already used. Run `tmd pair` on the Mac for a new one."
                .into()
        }
        ClientError::Api(api) if api.code() == ErrorCode::RateLimited => {
            if let Some(ms) = api.error.retry_after_ms {
                let secs = ms.div_ceil(1000);
                format!("Too many pairing attempts. Wait {secs}s and try again.")
            } else {
                "Too many pairing attempts. Wait a moment and try again.".into()
            }
        }
        ClientError::ProtocolMismatch { server, client } => {
            if *server > *client {
                "This server needs a newer tm client. Update this app.".into()
            } else {
                "This server needs an older tm client, or update the Mac app.".into()
            }
        }
        other => other.user_message(),
    }
}

/// Warn once, on stderr, when `tm connect` would use plain HTTP to a host that
/// is neither loopback nor a Tailscale address. The message names the host
/// only, so a token in the query or userinfo cannot leak.
pub fn warn_plaintext_http_once(url: &str) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    let Some(message) = plaintext_http_warning(url) else {
        return;
    };
    if WARNED.swap(true, Ordering::Relaxed) {
        return;
    }
    eprintln!("{message}");
}

/// `Some(message)` when `url` is `http://` to a non-loopback, non-tailnet host.
/// Tailnet means `100.64.0.0/10` or `*.ts.net` (and Tailscale's IPv6 ULA).
pub fn plaintext_http_warning(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    if !parsed.scheme().eq_ignore_ascii_case("http") {
        return None;
    }
    let host = parsed.host()?;
    if host_is_loopback_or_tailnet(&host) {
        return None;
    }
    let name = parsed.host_str().unwrap_or("that host");
    Some(format!(
        "Warning: connecting to {name} over plain HTTP. Use Tailscale so this session is encrypted."
    ))
}

fn host_is_loopback_or_tailnet(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Domain(domain) => {
            let d = domain.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".ts.net")
        }
        url::Host::Ipv4(ip) => ip.is_loopback() || is_cgnat_v4(*ip),
        url::Host::Ipv6(ip) => ip.is_loopback() || is_tailscale_v6(*ip),
    }
}

fn is_cgnat_v4(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (64..128).contains(&o[1])
}

fn is_tailscale_v6(ip: std::net::Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::{ApiError, ErrorBody};

    #[test]
    fn connect_user_messages() {
        let err = ClientError::Api(ApiError {
            error: ErrorBody {
                code: ErrorCode::PairingCodeInvalid,
                message: "x".into(),
                retry_after_ms: None,
            },
        });
        assert!(user_message(&err).contains("tmd pair"));
        let err = ClientError::Api(
            ApiError::new(ErrorCode::RateLimited, "slow").with_retry_after_ms(5000),
        );
        assert!(user_message(&err).contains("5s"));
        let err = ClientError::ProtocolMismatch {
            server: 99,
            client: 1,
        };
        assert!(user_message(&err).contains("newer"));
        let err = ClientError::ProtocolMismatch {
            server: 1,
            client: 2,
        };
        assert!(user_message(&err).contains("older"));
    }

    #[test]
    fn plaintext_warning_skips_loopback_and_tailnet() {
        assert!(plaintext_http_warning("http://127.0.0.1:7878").is_none());
        assert!(plaintext_http_warning("http://localhost:7878").is_none());
        assert!(plaintext_http_warning("http://100.64.1.2:7878").is_none());
        assert!(plaintext_http_warning("http://100.127.255.255:7878").is_none());
        assert!(plaintext_http_warning("http://mac.tailnet.ts.net:7878").is_none());
        assert!(plaintext_http_warning("https://example.com").is_none());
        assert!(plaintext_http_warning("http://100.63.0.1:1").is_some());
        assert!(plaintext_http_warning("http://100.128.0.1:1").is_some());
        let msg = plaintext_http_warning("http://user:tm_secret@example.com/path?token=tm_secret")
            .unwrap();
        assert!(msg.contains("example.com"));
        assert!(!msg.contains("tm_secret"));
        assert!(!msg.contains("token"));
        assert!(!msg.contains("user"));
    }
}
