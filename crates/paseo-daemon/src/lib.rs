#![forbid(unsafe_code)]
//! The Paseo daemon.
//!
//! One HTTP listener carries two things: the browser client and health endpoints on
//! `/api/*`, and the protocol on the `/ws` upgrade. Auth sits between them, because
//! `/api/health`, `/api/files/download` and `/mcp/agents` must be reachable before a session
//! exists while everything else must not.
//!
//! Design and rationale: `guidelines/05-daemon-core.md`.

pub mod agent_config;
pub mod agent_hooks;
pub mod attention;
pub mod checkout;
pub mod checkout_history;
pub mod checkout_pr;
pub mod checkout_write;
pub mod close_items;
pub mod codex;
pub mod explorer;
pub mod files;
pub mod forge;
pub mod gh;
pub mod git;
pub mod history;
pub mod instant;
pub mod labels;
pub mod lifecycle;
pub mod mcp;
pub mod modern_diff;
pub mod patch;
pub mod permissions;
pub mod project_icon;
pub mod provider_subagents;
pub mod providers;
pub mod records;
pub mod removal;
pub mod runner;
pub mod server;
pub mod state;
pub mod terminal;
pub mod tools;
pub mod transfer;
pub mod worktrees;
pub mod ws;

pub use server::{run, RunOptions};
pub use state::DaemonState;
