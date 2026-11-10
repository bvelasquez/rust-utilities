//! Discovery, pairing, and connectivity diagnosis.

mod diagnose;
mod discover;
mod pair;
mod probe;
mod tailscale;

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
}
