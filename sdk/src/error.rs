// GodarkError hierarchy — mirrors Python SDK errors.py

/// Unified error type for the GoDark SDK.
#[derive(Debug, thiserror::Error)]
pub enum GodarkError {
    #[error("authentication failed: {0}")]
    Authentication(String),

    #[error("session error: {0}")]
    Session(String),

    #[error("order rejected: {message}")]
    Order {
        message: String,
        error_code: Option<String>,
        /// Catalog default English when `find(code)` hits; distinct from log `message`.
        user_message: Option<String>,
    },

    #[error("connection error: {0}")]
    Connection(String),

    /// HTTP status from the edge. 408 and 5xx on place are an unknown outcome.
    /// `retry_after_ms` is set on HTTP 429 when the reply has `Retry-After`.
    #[error("http {status}: {body}")]
    Http {
        status: u16,
        body: String,
        retry_after_ms: Option<u64>,
    },

    #[error("encryption error: {0}")]
    Encryption(String),

    #[error("timeout: {0}")]
    Timeout(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// Unknown order and another account's order. The two cases are not distinct.
    #[error("order not found")]
    NotFound,

    /// Get Order confirmed the client id has no order. The caller may place again
    /// with the same `client_order_id`.
    #[error("{0}")]
    PlaceAbsent(String),

    /// The place ack was lost and Get Order could not confirm whether it landed.
    /// Do not submit the place again.
    #[error("unknown place outcome: {0}")]
    UnknownOutcome(String),

    #[error(transparent)]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),

    #[error(transparent)]
    Proto(#[from] prost::DecodeError),
}

pub type Result<T> = std::result::Result<T, GodarkError>;

#[cfg(test)]
mod tests {
    use super::{GodarkError, Result};

    #[test]
    fn test_authentication_error_display() {
        let err = GodarkError::Authentication("bad token".into());
        let s = err.to_string();
        assert!(
            s.contains("authentication failed"),
            "unexpected display: {s}"
        );
    }

    #[test]
    fn test_session_error_display() {
        let err = GodarkError::Session("handshake failed".into());
        let s = err.to_string();
        assert!(s.contains("session error"), "unexpected display: {s}");
    }

    #[test]
    fn test_order_error_with_code() {
        let err = GodarkError::Order {
            message: "insufficient balance".into(),
            error_code: Some("E001".into()),
            user_message: None,
        };
        let s = err.to_string();
        assert!(s.contains("order rejected"), "unexpected display: {s}");
        assert!(
            s.contains("insufficient balance"),
            "unexpected display: {s}"
        );
    }

    #[test]
    fn test_order_error_without_code() {
        let err = GodarkError::Order {
            message: "no liquidity".into(),
            user_message: None,
            error_code: None,
        };
        let s = err.to_string();
        assert!(s.contains("order rejected"), "unexpected display: {s}");
        assert!(s.contains("no liquidity"), "unexpected display: {s}");
    }

    #[test]
    fn test_connection_error_display() {
        let err = GodarkError::Connection("reset by peer".into());
        let s = err.to_string();
        assert!(s.contains("connection error"), "unexpected display: {s}");
    }

    #[test]
    fn test_encryption_error_display() {
        let err = GodarkError::Encryption("bad tag".into());
        let s = err.to_string();
        assert!(s.contains("encryption error"), "unexpected display: {s}");
    }

    #[test]
    fn test_timeout_error_display() {
        let err = GodarkError::Timeout("deadline exceeded".into());
        let s = err.to_string();
        assert!(s.contains("timeout"), "unexpected display: {s}");
    }

    #[test]
    fn test_config_error_display() {
        let err = GodarkError::Config("missing API URL".into());
        let s = err.to_string();
        assert!(s.contains("configuration error"), "unexpected display: {s}");
    }

    #[test]
    fn test_from_prost_decode_error() {
        let decode_err = prost::DecodeError::new("truncated message");
        let err: GodarkError = decode_err.into();
        assert!(matches!(err, GodarkError::Proto(_)));
        let s = err.to_string();
        assert!(
            s.contains("failed to decode Protobuf message"),
            "unexpected display: {s}"
        );
    }

    #[test]
    fn test_result_type_alias() {
        let ok: Result<()> = Ok(());
        assert!(ok.is_ok());

        let err: Result<()> = Err(GodarkError::Config("test".into()));
        assert!(err.is_err());
        let e = match err {
            Err(e) => e,
            Ok(()) => panic!("expected Err"),
        };
        assert_eq!(
            e.to_string(),
            GodarkError::Config("test".into()).to_string()
        );
    }
}

impl GodarkError {
    /// The non-zero `code` from the edge's JSON error envelope on an HTTP error
    /// (for example 1410 or 2003).
    pub fn edge_code(&self) -> Option<i64> {
        let GodarkError::Http { body, .. } = self else {
            return None;
        };
        serde_json::from_str::<serde_json::Value>(body)
            .ok()?
            .get("code")?
            .as_i64()
            .filter(|c| *c != 0)
    }
}

#[cfg(test)]
mod edge_code_tests {
    use super::GodarkError;

    #[test]
    fn edge_code_reads_the_envelope() {
        let http = |body: &str| GodarkError::Http {
            status: 400,
            body: body.into(),
            retry_after_ms: None,
        };
        assert_eq!(
            http(r#"{"code":1410,"message":"x"}"#).edge_code(),
            Some(1410)
        );
        assert_eq!(http(r#"{"code":0}"#).edge_code(), None);
        assert_eq!(http("gateway timeout").edge_code(), None);
    }
}
