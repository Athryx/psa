//! Crate-wide errors, also suitable for persisting failed model outcomes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::providers::ProviderType;

/// Errors are normalized to owned data so they can be cloned into response
/// state and serialized. Conversions retain messages, not native error sources.
#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
pub enum Error {
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    #[error("invalid request setting {field}: {message}")]
    InvalidConfig { field: String, message: String },

    #[error("duplicate tool name: {name}")]
    DuplicateToolName { name: String },

    #[error("invalid tool definition {name}: {message}")]
    InvalidToolDefinition { name: String, message: String },

    #[error("requested tool is not defined: {name}")]
    UnknownTool { name: String },

    #[error("invalid history: {message}")]
    InvalidHistory { message: String },

    #[error("provider mismatch: expected {expected:?}, got {actual:?}")]
    ProviderMismatch {
        expected: ProviderType,
        actual: ProviderType,
    },

    #[error("unsupported feature: {feature}")]
    Unsupported { feature: String },

    #[error("transport error: {message}")]
    Transport { message: String },

    #[error("HTTP {status}: {message}")]
    Http {
        status: u16,
        message: String,
        /// Parsed Retry-After delay, when supplied by the server.
        retry_after_seconds: Option<u64>,
    },

    #[error("JSON error: {message}")]
    Json { message: String },

    #[error("stream protocol error: {message}")]
    Protocol { message: String },

    #[error("provider error: {message}")]
    Provider {
        code: Option<String>,
        message: String,
        metadata: BTreeMap<String, Value>,
    },
}

/// Provider error codes that report a transient server-side condition.
const TRANSIENT_PROVIDER_CODES: &[&str] = &[
    "server_error",
    "internal_error",
    "api_error",
    "overloaded",
    "overloaded_error",
    "rate_limit_exceeded",
    "rate_limit_error",
    "timeout",
    // Chat Completions `finish_reason=error`.
    "error",
];

impl Error {
    /// Whether the same request may succeed if sent again: connection
    /// failures, truncated streams, throttling, and server-side errors.
    /// Request, configuration, and authentication errors are not retryable.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport { .. } | Self::Protocol { .. } => true,
            Self::Http { status, .. } => is_transient_status(*status),
            Self::Provider { code, metadata, .. } => {
                let named = code
                    .as_deref()
                    .is_some_and(|code| TRANSIENT_PROVIDER_CODES.contains(&code));
                // Some gateways report an HTTP status as a numeric code.
                let numeric = metadata
                    .get("code")
                    .and_then(Value::as_u64)
                    .and_then(|status| u16::try_from(status).ok())
                    .is_some_and(is_transient_status);
                named || numeric
            }
            _ => false,
        }
    }

    /// The server-requested delay before retrying, when one was supplied.
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        match self {
            Self::Http {
                retry_after_seconds: Some(seconds),
                ..
            } => Some(std::time::Duration::from_secs(*seconds)),
            _ => None,
        }
    }
}

fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 409 | 425 | 429 | 500..=599)
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        // Avoid retaining credentials or sensitive query parameters in URLs.
        let error = error.without_url();
        let message = error.to_string();

        if let Some(status) = error.status() {
            Self::Http {
                status: status.as_u16(),
                message,
                retry_after_seconds: None,
            }
        } else {
            Self::Transport { message }
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Json {
            message: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Error;

    #[test]
    fn converts_json_errors() {
        let error = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        assert!(matches!(Error::from(error), Error::Json { .. }));
    }

    #[test]
    fn classifies_retryable_errors() {
        let http = |status| Error::Http {
            status,
            message: String::new(),
            retry_after_seconds: None,
        };
        let provider = |code: Option<&str>, metadata: serde_json::Value| Error::Provider {
            code: code.map(str::to_owned),
            message: String::new(),
            metadata: serde_json::from_value(metadata).unwrap(),
        };

        for status in [408, 429, 500, 502, 503, 529] {
            assert!(http(status).is_retryable(), "{status}");
        }
        for status in [400, 401, 403, 404, 422] {
            assert!(!http(status).is_retryable(), "{status}");
        }
        assert!(
            Error::Transport {
                message: String::new()
            }
            .is_retryable()
        );
        assert!(provider(Some("server_error"), serde_json::json!({})).is_retryable());
        assert!(provider(None, serde_json::json!({"code": 502})).is_retryable());
        assert!(!provider(Some("invalid_prompt"), serde_json::json!({})).is_retryable());
        assert!(!provider(None, serde_json::json!({"code": 400})).is_retryable());
        assert!(
            !Error::InvalidRequest {
                message: String::new()
            }
            .is_retryable()
        );
    }

    #[test]
    fn exposes_retry_after() {
        let error = Error::Http {
            status: 429,
            message: String::new(),
            retry_after_seconds: Some(7),
        };
        assert_eq!(error.retry_after(), Some(std::time::Duration::from_secs(7)));
        assert_eq!(
            Error::Transport {
                message: String::new()
            }
            .retry_after(),
            None
        );
    }

    #[test]
    fn errors_round_trip() {
        let error = Error::Http {
            status: 429,
            message: "rate limited".into(),
            retry_after_seconds: Some(10),
        };
        let json = serde_json::to_string(&error).unwrap();
        let restored: Error = serde_json::from_str(&json).unwrap();

        assert_eq!(error.to_string(), restored.to_string());
        assert!(matches!(
            restored,
            Error::Http {
                status: 429,
                retry_after_seconds: Some(10),
                ..
            }
        ));
    }
}
