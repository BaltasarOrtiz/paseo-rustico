#![forbid(unsafe_code)]
//! Domain types.
//!
//! These are the things Paseo has opinions about, independent of how they travel on the wire:
//! projects, workspaces, agents and their lifecycle.
//!
//! The wire shapes live in `paseo-proto`; this crate never imports it.

pub mod agent;
pub mod project;
pub mod workspace;
