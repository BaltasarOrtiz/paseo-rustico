//! Transport limits.
//!
//! These are contract. A client that exceeds them is closed, not throttled.

/// Largest logical WebSocket message. Exceeding it closes with `1009`.
pub const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 100 * 1024 * 1024;

/// Largest frame accepted on the relay transport.
pub const MAX_RELAY_WEBSOCKET_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// Direct write chunk on a physical socket.
pub const DIRECT_WEBSOCKET_FRAME_BYTES: usize = 512 * 1024;

/// How long a socket may stay silent between a hello being sent and accepted.
pub const HELLO_TIMEOUT_MS: u64 = 15_000;

/// Default request timeout.
pub const DEFAULT_RPC_TIMEOUT_MS: u64 = 60_000;

/// Liveness ping interval.
pub const LIVENESS_PING_MS: u64 = 10_000;

/// Missed liveness answers tolerated before the socket is torn down.
pub const LIVENESS_MAX_MISSES: u32 = 2;

/// A request slower than this is logged.
pub const SLOW_REQUEST_MS: u64 = 500;

/// WebSocket close codes used by the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum CloseCode {
    /// Substituted for any code that cannot be sent on the wire.
    Normal = 1000,
    /// The daemon is shutting down.
    Shutdown = 1001,
    /// A message exceeded the size limit.
    TooLarge = 1009,
    /// The socket did not complete the handshake in time.
    HelloTimeout = 4001,
    /// The handshake was malformed or rejected.
    InvalidHello = 4002,
    /// The client's protocol version is not supported.
    IncompatibleProtocol = 4003,
    /// Authentication failed.
    Unauthorized = 4401,
}
