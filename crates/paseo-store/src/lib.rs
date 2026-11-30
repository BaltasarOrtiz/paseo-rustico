#![forbid(unsafe_code)]
//! On-disk state.
//!
//! `PASEO_HOME` is the single persistence root (default `~/.paseo`). Everything this crate
//! writes is written atomically, because a half-written JSON file is corruption, not a retry.
//!
//! Layout, identities and the reasoning behind each file are in
//! `guidelines/09-storage-and-data-model.md`.

pub mod atomic;
pub mod config;
pub mod home;
pub mod pid;

pub use atomic::{write_file_atomic, write_json_atomic};
pub use config::{
    ConfigError, ConfigPatchError, DaemonConfig, DaemonConfigPatch, McpConfig, McpConfigPatch,
    PatchOutcome, ProviderConfig, ProviderConfigPatch, ProviderPaseoToolsPatch,
    ProviderPaseoToolsPolicy, RelayConfig,
};
pub use home::{HomeError, PaseoHome};
pub use pid::PidRecord;
