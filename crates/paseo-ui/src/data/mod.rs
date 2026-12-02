//! Local daemon discovery and non-TLS WebSocket client.

pub mod client;
pub mod discovery;

pub use client::{ActiveTurnBehavior, ClientCommand, ClientHandle, DaemonEvent, WakeCallback};
pub use discovery::{
    DaemonEndpoint, DiscoveryError, EndpointConfig, EndpointSource, normalize_ws_url,
    resolve_endpoint,
};
