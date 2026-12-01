#![forbid(unsafe_code)]
//! The Paseo wire protocol.
//!
//! Everything a client and a daemon must agree on lives here: the WebSocket envelope, the
//! handshake, the status surface, the RPC error shape, the transport limits and the binary
//! frame codecs.
//!
//! The TypeScript implementation keeps the authoritative catalog in
//! `packages/protocol/src/messages.ts` (239 inbound and 262 outbound message types). This crate
//! grows towards that catalog; what exists here is what the daemon currently serves. See
//! `guidelines/03-wire-protocol.md` and `guidelines/32-parity-harness.md`.

pub mod agent_config;
pub mod agents;
pub mod attention;
pub mod binary;
pub mod checkout;
pub mod checkout_history;
pub mod checkout_write;
pub mod close_items;
pub mod daemon;
pub mod diff;
pub mod diff_frame;
pub mod directory;
pub mod envelope;
pub mod events;
pub mod explorer;
pub mod files;
pub mod hello;
pub mod labels;
pub mod lifecycle;
pub mod limits;
pub mod page;
pub mod permissions;
pub mod project;
pub mod provider_subagents;
pub mod providers;
pub mod rpc;
pub mod session;
pub mod status;
pub mod subscriptions;
pub mod terminal;
pub mod timeline;
pub mod transfer;
pub mod transfer_frame;
pub mod workspaces;
pub mod worktrees;

/// The daemon's WebSocket session protocol version.
///
/// Independent from the relay protocol (`"1"`/`"2"`) and from the terminal worker protocol.
pub const WS_PROTOCOL_VERSION: u32 = 1;

/// Path the WebSocket upgrade must be served on. Nothing else is accepted.
pub const WS_PATH: &str = "/ws";

/// Default loopback listen address.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:6767";
