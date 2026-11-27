//! Request correlation and failures.
//!
//! A request carries `requestId` at the top level of its params. A response carries the same
//! id as `payload.requestId`. A failure is a separate message, never a response with an error
//! field, and the error is a string.

use serde::{Deserialize, Serialize};

/// Stable error codes a client may match on. Message text is not stable.
pub mod codes {
    /// The principal does not hold the grant this operation needs.
    pub const PERMISSION_DENIED: &str = "permission_denied";
    /// The session permissions do not cover this operation.
    pub const ACCESS_DENIED: &str = "access_denied";
    /// The handler failed. Not the client's fault, but not the daemon's either.
    pub const HANDLER_ERROR: &str = "handler_error";
    /// The daemon does not implement this message type yet.
    pub const UNSUPPORTED_REQUEST: &str = "unsupported_request";
    /// The request body is structurally invalid.
    pub const INVALID_REQUEST: &str = "invalid_request";
}

/// The body of an `rpc_error` message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RpcError {
    /// The id of the request that failed.
    pub request_id: String,
    /// The message type of the request, when the daemon could read it far enough to know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_type: Option<String>,
    /// Human-readable reason. Never parsed by a client.
    pub error: String,
    /// Stable machine code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl RpcError {
    /// Builds a failure with a machine code.
    #[must_use]
    pub fn new(request_id: impl Into<String>, code: &str, error: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            request_type: None,
            error: error.into(),
            code: Some(code.to_string()),
        }
    }

    /// Records which request type failed.
    #[must_use]
    pub fn with_request_type(mut self, request_type: impl Into<String>) -> Self {
        self.request_type = Some(request_type.into());
        self
    }
}

/// The session message that carries a failure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcErrorEnvelope {
    /// The failure.
    pub payload: RpcError,
}

impl From<RpcError> for RpcErrorEnvelope {
    fn from(payload: RpcError) -> Self {
        Self { payload }
    }
}
