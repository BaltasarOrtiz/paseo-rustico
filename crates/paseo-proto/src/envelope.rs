//! The outermost WebSocket envelope.
//!
//! Every frame is one JSON object with a `type` discriminator. Only `session` frames carry
//! protocol payloads; the rest are transport-level.

use serde::{Deserialize, Serialize};

use crate::hello::{Hello, HelloRejected};
use crate::session::SessionMessage;

/// A frame the daemon receives.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InboundFrame {
    /// Transport liveness probe. Answered with `pong`.
    Ping,
    /// The mandatory first frame.
    Hello(Box<Hello>),
    /// A tunnel data-plane handshake.
    TunnelHello(TunnelHello),
    /// Screen recording state, used by clients that capture.
    RecordingState(RecordingState),
    /// One protocol message.
    Session(SessionFrame),
}

/// A frame the daemon sends.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutboundFrame {
    /// Answer to `ping`.
    Pong,
    /// One protocol message.
    Session(SessionFrame),
    /// The handshake was refused.
    #[serde(rename = "hello.rejected")]
    HelloRejected(HelloRejected),
}

/// Carries exactly one protocol message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionFrame {
    /// The message.
    pub message: SessionMessage,
}

impl From<SessionMessage> for OutboundFrame {
    fn from(message: SessionMessage) -> Self {
        Self::Session(SessionFrame { message })
    }
}

/// Tunnel handshake, carried after the transport is established.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelHello {
    /// The one-shot ticket minted by `network.tunnel.create_ticket`.
    pub ticket: String,
}

/// Screen recording state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingState {
    /// Whether the client is currently recording.
    pub is_recording: bool,
}

impl OutboundFrame {
    /// Serializes to a single JSON text frame.
    ///
    /// # Errors
    /// Fails only if the payload cannot be represented as JSON, which would be a bug.
    pub fn to_json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

impl InboundFrame {
    /// Parses a text frame.
    ///
    /// # Errors
    /// Fails when the frame is not a valid envelope.
    pub fn from_json(text: &str) -> serde_json::Result<Self> {
        serde_json::from_str(text)
    }
}
