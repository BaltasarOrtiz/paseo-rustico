//! The handshake.
//!
//! A socket is anonymous until its first frame, which must be `hello`. Anything else closes the
//! connection with `4002`.

use serde::{Deserialize, Serialize};

use crate::limits::CloseCode;

/// Who is on the other end of the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientType {
    Mobile,
    Browser,
    Cli,
    Mcp,
    Hub,
}

/// How the client proves it may speak to this daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Auth {
    /// The daemon password.
    Password { password: String },
    /// The credential written by a local daemon instance for its own CLI.
    LocalCredential { token: String },
}

/// Free-form client capability advertisement.
///
/// Keys are the client capability names (`terminal_chunked_replay`, `binary_chunking_v1`,
/// `owned_subscriptions`, …) mapped to booleans or small values.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Capabilities(pub serde_json::Map<String, serde_json::Value>);

impl Capabilities {
    /// Reads a capability as a boolean, defaulting to `false`.
    #[must_use]
    pub fn is_enabled(&self, key: &str) -> bool {
        self.0
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }

    /// Reads a capability as a string slice.
    #[must_use]
    pub fn as_str(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(serde_json::Value::as_str)
    }
}

/// The first frame on every socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// Stable per-client identifier chosen by the client.
    pub client_id: String,
    /// What kind of client this is.
    pub client_type: ClientType,
    /// The protocol version the client speaks.
    pub protocol_version: u32,
    /// Credentials. Absent on a daemon that requires none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<Auth>,
    /// Client application version, for diagnostics only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_version: Option<String>,
    /// Advertised capabilities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
}

/// Why a hello was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The daemon has a password and the client sent none.
    PasswordRequired,
    /// The daemon has a password and the client sent the wrong one.
    IncorrectPassword,
    /// `hello.protocolVersion` is below what this daemon supports.
    IncompatibleProtocol,
}

impl RejectReason {
    /// The close code that follows this rejection.
    #[must_use]
    pub const fn close_code(self) -> CloseCode {
        match self {
            Self::PasswordRequired | Self::IncorrectPassword => CloseCode::InvalidHello,
            Self::IncompatibleProtocol => CloseCode::IncompatibleProtocol,
        }
    }
}

/// The frame a daemon sends instead of accepting a hello.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloRejected {
    /// Why.
    pub reason: RejectReason,
    /// What the daemon would accept.
    pub accepts: Vec<String>,
}

impl HelloRejected {
    /// Builds the frame for a rejection reason.
    #[must_use]
    pub fn new(reason: RejectReason) -> Self {
        Self {
            reason,
            accepts: vec!["password".to_string()],
        }
    }
}
