//! Local daemon discovery and non-TLS WebSocket client.

pub mod client;
pub mod diff;
pub mod discovery;
pub mod explorer;
pub mod files;
pub mod git;
pub mod terminal;

pub use client::{ActiveTurnBehavior, ClientCommand, ClientHandle, DaemonEvent, WakeCallback};
pub use discovery::{
    DaemonEndpoint, DiscoveryError, EndpointConfig, EndpointSource, normalize_ws_url,
    resolve_endpoint,
};
