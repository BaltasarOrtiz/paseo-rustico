//! Daemon configuration.
//!
//! Configuration is **desired state**. It never supplies a live endpoint: the endpoint comes
//! from the supervisor's published `paseo.pid` record, and only from there.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Loading or saving configuration failed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error("cannot access {path}: {source}")]
    Io {
        /// The path involved.
        path: std::path::PathBuf,
        /// The underlying failure.
        #[source]
        source: io::Error,
    },
    /// The file exists but is not valid configuration.
    #[error("invalid configuration at {path}: {source}")]
    Invalid {
        /// The path involved.
        path: std::path::PathBuf,
        /// The parse failure.
        #[source]
        source: serde_json::Error,
    },
}

/// Relay transport settings.
///
/// These flags mirror the config file one-to-one, so grouping them into a state enum would
/// break the wire shape rather than simplify it.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RelayConfig {
    /// Whether an outbound relay connection should exist. A new home starts disabled until
    /// pairing consent.
    pub enabled: bool,
    /// The relay endpoint, host and port.
    pub endpoint: Option<String>,
    /// The endpoint clients use, when it differs from [`Self::endpoint`].
    pub public_endpoint: Option<String>,
    /// Whether the daemon side of the connection uses TLS.
    pub use_tls: bool,
    /// Whether the client-facing half uses TLS.
    pub public_use_tls: bool,
    /// Refuse legacy (replay-unprotected) clients.
    pub require_protected_security: bool,
}

/// MCP server settings.
///
/// Both flags are independent because the route can serve other clients while no agent
/// receives it; injection alone never enables the route.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpConfig {
    /// Whether this daemon serves its own tools over `/mcp/agents`. A new home starts disabled
    /// until an operator opts in.
    pub enabled: bool,
    /// Whether a capable agent turn is handed the MCP server natively. Has no effect unless
    /// [`Self::enabled`] is set too.
    pub inject_into_agents: bool,
}

/// Everything the daemon reads at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaemonConfig {
    /// Explicit listen target. An override wins over `PASEO_LISTEN`.
    pub listen: Option<String>,
    /// Hostnames accepted in the `Host` header.
    pub hostnames: Vec<String>,
    /// Origins accepted for CORS and WebSocket upgrades.
    pub cors_origins: Vec<String>,
    /// Proxy hops trusted for forwarded headers.
    pub trusted_proxies: Vec<String>,
    /// Whether the desktop app supervises this daemon.
    pub desktop_managed: bool,
    /// Relay settings.
    pub relay: RelayConfig,
    /// MCP server settings.
    pub mcp: McpConfig,
    /// Log level, overridden by `PASEO_LOG_LEVEL`.
    pub log_level: Option<String>,
    /// Serve the browser client from `/public` and `/`.
    pub web_ui_enabled: bool,
}

impl DaemonConfig {
    /// Reads configuration from a path, returning defaults when the file is absent.
    ///
    /// # Errors
    /// Fails on an unreadable file or invalid JSON.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(|source| ConfigError::Invalid {
                path: path.to_path_buf(),
                source,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Writes configuration atomically.
    ///
    /// # Errors
    /// Fails when the file cannot be written.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        crate::atomic::write_json_atomic(path, self).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Resolves the effective listen target.
    ///
    /// Precedence: explicit override, then `PASEO_LISTEN`, then persisted `listen`, then
    /// `127.0.0.1:6767`.
    #[must_use]
    pub fn resolve_listen(&self, override_value: Option<&str>) -> String {
        override_value
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::var("PASEO_LISTEN")
                    .ok()
                    .filter(|value| !value.is_empty())
            })
            .or_else(|| self.listen.clone().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| {
                let port = std::env::var("PASEO_PORT").unwrap_or_else(|_| "6767".to_string());
                format!("127.0.0.1:{port}")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_loopback_6767() {
        let config = DaemonConfig::default();
        assert_eq!(config.resolve_listen(None), "127.0.0.1:6767");
    }

    #[test]
    fn explicit_override_beats_persisted() {
        let config = DaemonConfig {
            listen: Some("0.0.0.0:7000".into()),
            ..Default::default()
        };
        assert_eq!(
            config.resolve_listen(Some("127.0.0.1:9000")),
            "127.0.0.1:9000"
        );
    }

    #[test]
    fn persisted_beats_the_default() {
        let config = DaemonConfig {
            listen: Some("0.0.0.0:7000".into()),
            ..Default::default()
        };
        assert_eq!(config.resolve_listen(None), "0.0.0.0:7000");
    }

    #[test]
    fn relay_starts_disabled() {
        assert!(!DaemonConfig::default().relay.enabled);
    }

    #[test]
    fn mcp_starts_disabled() {
        let config = DaemonConfig::default();
        assert!(!config.mcp.enabled);
        assert!(!config.mcp.inject_into_agents);
    }

    #[test]
    fn mcp_flags_survive_a_save_then_load() {
        let dir = std::env::temp_dir().join(format!("paseo-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create scratch directory");
        let path = dir.join("daemon.json");

        let config = DaemonConfig {
            mcp: McpConfig {
                enabled: true,
                inject_into_agents: true,
            },
            ..Default::default()
        };
        config.save(&path).expect("save configuration");
        let loaded = DaemonConfig::load(&path).expect("load configuration");

        std::fs::remove_dir_all(&dir).expect("remove scratch directory");

        assert_eq!(loaded, config);
        assert!(loaded.mcp.enabled);
        assert!(loaded.mcp.inject_into_agents);
    }

    #[test]
    fn a_file_without_an_mcp_block_loads_the_disabled_defaults() {
        let dir = std::env::temp_dir().join(format!("paseo-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create scratch directory");
        let path = dir.join("daemon.json");

        // Written before the MCP block existed, so the key is absent.
        std::fs::write(
            &path,
            r#"{"listen":"127.0.0.1:7000","relay":{"enabled":true}}"#,
        )
        .expect("write configuration");
        let loaded = DaemonConfig::load(&path).expect("load configuration");

        std::fs::remove_dir_all(&dir).expect("remove scratch directory");

        assert!(!loaded.mcp.enabled);
        assert!(!loaded.mcp.inject_into_agents);
    }
}
