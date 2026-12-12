//! Device pairing: one-time codes in, per-device bearer tokens out.

use serde::{Deserialize, Serialize};

/// Lifetime of a pairing code.
pub const PAIRING_CODE_TTL_SECS: u64 = 600;

/// Crockford base32 alphabet (no I, L, O, U). Pairing codes use it.
pub const CODE_ALPHABET: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Number of significant characters in a pairing code (displayed as `XXXX-XXXX`).
pub const CODE_LEN: usize = 8;

/// `POST /v1/pair` request (no auth header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    /// Code as typed; the server normalizes it with [`normalize_code`].
    pub code: String,
    /// Label for this device, shown in `tmd devices`.
    pub device_name: String,
    /// When true, the device receives [`crate::capabilities::FULL_TRUST_SCOPES`].
    /// Default false (read + search + send_pending only).
    #[serde(default)]
    pub full_trust: bool,
}

/// `POST /v1/pair` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResponse {
    /// Bearer token for this device; shown only once.
    pub token: String,
    pub device_id: String,
    pub server_id: String,
    pub server_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub created_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<i64>,
    /// True for the device making the request.
    #[serde(default)]
    pub current: bool,
    /// Token scopes when known (authenticated handlers only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

/// `GET /v1/devices` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesResponse {
    pub devices: Vec<Device>,
}

/// Normalize user-typed pairing code input to canonical `XXXX-XXXX`.
///
/// Case-insensitive; ignores spaces and dashes; maps the usual Crockford
/// confusions (`O`->`0`, `I`/`L`->`1`). Returns `None` if the result is not
/// exactly [`CODE_LEN`] valid characters.
pub fn normalize_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(CODE_LEN);
    for c in input.chars() {
        if c == '-' || c.is_whitespace() {
            continue;
        }
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            other => other,
        };
        if !CODE_ALPHABET.contains(c) {
            return None;
        }
        out.push(c);
    }
    if out.len() != CODE_LEN {
        return None;
    }
    out.insert(4, '-');
    Some(out)
}

/// Whether `s` looks like a device token (cheap sanity check, not auth).
pub fn looks_like_token(s: &str) -> bool {
    s.starts_with(crate::TOKEN_PREFIX) && s.len() >= crate::TOKEN_PREFIX.len() + 16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes() {
        assert_eq!(normalize_code("k7qx-92mf").as_deref(), Some("K7QX-92MF"));
        assert_eq!(normalize_code(" K7QX 92MF ").as_deref(), Some("K7QX-92MF"));
        assert_eq!(normalize_code("k7qx92mf").as_deref(), Some("K7QX-92MF"));
        // O -> 0, I/L -> 1
        assert_eq!(normalize_code("OILO-0110").as_deref(), Some("0110-0110"));
    }

    #[test]
    fn rejects_bad_codes() {
        assert_eq!(normalize_code("K7QX-92M"), None);
        assert_eq!(normalize_code("K7QX-92MFF"), None);
        assert_eq!(normalize_code("K7QX-92MU"), None); // U not in alphabet
        assert_eq!(normalize_code(""), None);
    }

    #[test]
    fn token_sanity() {
        assert!(looks_like_token("tm_0123456789abcdef0123"));
        assert!(!looks_like_token("tm_short"));
        assert!(!looks_like_token("xx_0123456789abcdef0123"));
    }
}
