//! Error envelope returned with every non-2xx response.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Malformed request or failed validation. HTTP 400.
    BadRequest,
    /// Missing, invalid or revoked token. HTTP 401.
    Unauthorized,
    /// Authenticated but not allowed. HTTP 403.
    Forbidden,
    /// Unknown chat, message, device, or outbox item. HTTP 404.
    NotFound,
    /// Request conflicts with current state (e.g. `client_id` reused with a different body). HTTP 409.
    Conflict,
    /// Pairing code wrong, expired or already used. HTTP 403.
    PairingCodeInvalid,
    /// Too many requests (pairing attempts). HTTP 429, see `retry_after_ms`.
    RateLimited,
    /// Reserved feature not implemented by this server. HTTP 501.
    NotImplemented,
    /// Server cannot currently serve the request (e.g. chat.db unreadable). HTTP 503.
    Unavailable,
    /// Unexpected server error. HTTP 500.
    Internal,
}

impl ErrorCode {
    /// The HTTP status code that carries this error.
    pub fn http_status(self) -> u16 {
        match self {
            ErrorCode::BadRequest => 400,
            ErrorCode::Unauthorized => 401,
            ErrorCode::Forbidden | ErrorCode::PairingCodeInvalid => 403,
            ErrorCode::NotFound => 404,
            ErrorCode::Conflict => 409,
            ErrorCode::RateLimited => 429,
            ErrorCode::Internal => 500,
            ErrorCode::NotImplemented => 501,
            ErrorCode::Unavailable => 503,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// Human-readable, safe to show to users.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

/// JSON body: `{"error": {"code": "...", "message": "..."}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: ErrorBody,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code,
                message: message.into(),
                retry_after_ms: None,
            },
        }
    }

    pub fn with_retry_after_ms(mut self, ms: u64) -> Self {
        self.error.retry_after_ms = Some(ms);
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.error.code
    }

    pub fn http_status(&self) -> u16 {
        self.error.code.http_status()
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.error.code, self.error.message)
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format() {
        let e = ApiError::new(ErrorCode::RateLimited, "slow down").with_retry_after_ms(5000);
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["error"]["code"], "rate_limited");
        assert_eq!(v["error"]["retry_after_ms"], 5000);
        assert_eq!(e.http_status(), 429);
        assert_eq!(serde_json::from_value::<ApiError>(v).unwrap(), e);
    }

    #[test]
    fn status_mapping() {
        assert_eq!(ErrorCode::PairingCodeInvalid.http_status(), 403);
        assert_eq!(ErrorCode::Unauthorized.http_status(), 401);
        assert_eq!(ErrorCode::NotImplemented.http_status(), 501);
        assert_eq!(ErrorCode::Unavailable.http_status(), 503);
    }
}
