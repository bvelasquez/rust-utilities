//! Client error types.

use tm_proto::ApiError;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("network error: {0}")]
    Network(String),
    #[error("request timed out")]
    Timeout,
    #[error("{0}")]
    Api(#[from] ApiError),
    #[error("unauthorized")]
    Unauthorized,
    #[error("protocol mismatch: server={server}, client={client}")]
    ProtocolMismatch { server: u32, client: u32 },
    #[error("decode error: {0}")]
    Decode(String),
    #[error("config error: {0}")]
    Config(String),
    #[error("cache error: {0}")]
    Cache(String),
}

pub type Result<T> = std::result::Result<T, ClientError>;

impl ClientError {
    pub fn is_retryable(&self) -> bool {
        match self {
            ClientError::Network(_) | ClientError::Timeout => true,
            ClientError::Api(api) => {
                let status = api.http_status();
                status >= 500 || status == 429 || status == 503
            }
            ClientError::Unauthorized
            | ClientError::ProtocolMismatch { .. }
            | ClientError::Decode(_)
            | ClientError::Config(_)
            | ClientError::Cache(_) => false,
        }
    }

    pub fn user_message(&self) -> String {
        match self {
            ClientError::Network(_) => "Could not reach the server. Check your connection.".into(),
            ClientError::Timeout => "The request timed out. Try again.".into(),
            ClientError::Api(api) => api.error.message.clone(),
            ClientError::Unauthorized => "Your session is no longer valid. Pair again.".into(),
            ClientError::ProtocolMismatch { server, client } => {
                format!(
                    "This app speaks protocol v{client}, but the server uses v{server}. Update the app or server."
                )
            }
            ClientError::Decode(_) => "Received an unexpected response from the server.".into(),
            ClientError::Config(msg) => format!("Configuration problem: {msg}"),
            ClientError::Cache(_) => "A local storage error occurred.".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_proto::{ErrorBody, ErrorCode};

    fn api(code: ErrorCode) -> ClientError {
        ClientError::Api(ApiError {
            error: ErrorBody {
                code,
                message: "x".into(),
                retry_after_ms: None,
            },
        })
    }

    #[test]
    fn retryable_classification() {
        assert!(ClientError::Network("x".into()).is_retryable());
        assert!(ClientError::Timeout.is_retryable());
        assert!(api(ErrorCode::Internal).is_retryable());
        assert!(api(ErrorCode::RateLimited).is_retryable());
        assert!(api(ErrorCode::Unavailable).is_retryable());
        assert!(!api(ErrorCode::Unauthorized).is_retryable());
        assert!(!api(ErrorCode::BadRequest).is_retryable());
        assert!(!api(ErrorCode::NotFound).is_retryable());
        assert!(!api(ErrorCode::Conflict).is_retryable());
        assert!(!ClientError::ProtocolMismatch {
            server: 2,
            client: 1
        }
        .is_retryable());
    }
}
