//! Daemon configuration.
//!
//! Configuration is **desired state**. It never supplies a live endpoint: the endpoint comes
//! from the supervisor's published `paseo.pid` record, and only from there.

use std::collections::{BTreeMap, BTreeSet};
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

/// Per-provider policy governing which Paseo MCP tools are exposed to agents of that provider.
///
/// Mirrors upstream `ProviderPaseoToolsPolicySchema` (`packages/protocol/src/provider-config.ts:31-34`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderPaseoToolsPolicy {
    /// Whether Paseo MCP tools are enabled for this provider. `None` and `Some(true)` both mean
    /// enabled; only `Some(false)` disables them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Specific tool names hidden from agents of this provider when the policy is enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_tools: Option<Vec<String>>,
}

/// Per-provider daemon settings persisted under `providers.<providerId>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderConfig {
    /// Paseo MCP tool exposure policy for this provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paseo_tools: Option<ProviderPaseoToolsPolicy>,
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

    /// Whether this daemon installs agent hooks that report terminal activity.
    ///
    /// Off by default: installing writes into the user's own agent configuration.
    pub enable_terminal_agent_hooks: bool,
    /// Per-provider settings keyed by exact provider id (e.g. `"claude"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderConfig>,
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

/// A patch to the mutable subset of [`DaemonConfig`], as carried by
/// `set_daemon_config_request`.
///
/// Unknown keys parse and are then dropped, mirroring upstream's `.partial().passthrough()`
/// schema plus its allow-list (`pickSupportedPatchFields`). Only `mcp.injectIntoAgents`,
/// `providers.<id>.paseoTools`, `enableTerminalAgentHooks` and `removeProviders` are applied; everything else
/// (`mcp.enabled`, `relay`, `browserTools`, provider `enabled`/`additionalModels`, ...) is
/// accepted and silently ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DaemonConfigPatch {
    /// MCP fields to change.
    pub mcp: Option<McpConfigPatch>,
    /// Per-provider changes, merged per id.
    pub providers: Option<BTreeMap<String, ProviderConfigPatch>>,
    /// Provider ids to delete after the merge.
    pub remove_providers: Option<Vec<String>>,
    /// New value for [`DaemonConfig::enable_terminal_agent_hooks`].
    pub enable_terminal_agent_hooks: Option<bool>,
}

/// The mutable subset of [`McpConfig`].
///
/// `mcp.enabled` is deliberately absent: it is never mutable through this RPC, and an
/// incoming `enabled` key parses and is dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct McpConfigPatch {
    /// New value for [`McpConfig::inject_into_agents`].
    pub inject_into_agents: Option<bool>,
}

/// The mutable subset of [`ProviderConfig`].
///
/// Provider-level `enabled` and `additionalModels` are outside this daemon's model and are
/// accepted then dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderConfigPatch {
    /// Field-level merge over [`ProviderConfig::paseo_tools`].
    pub paseo_tools: Option<ProviderPaseoToolsPatch>,
}

/// A shallow merge over [`ProviderPaseoToolsPolicy`].
///
/// Each field is a double option because the three states differ: absent means "no change",
/// `Some(Some(value))` means "set", and `Some(None)` means the client sent an explicit `null`,
/// which upstream Zod's `.optional()` rejects and so must this daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProviderPaseoToolsPatch {
    /// New value for [`ProviderPaseoToolsPolicy::enabled`]; `Some(None)` is an explicit null.
    // The double option distinguishes "absent, leave as is" from "explicit null, reject".
    #[allow(clippy::option_option)]
    #[serde(default, deserialize_with = "some_or_null")]
    pub enabled: Option<Option<bool>>,
    /// New whole value for [`ProviderPaseoToolsPolicy::disabled_tools`]; `Some(None)` is an
    /// explicit null.
    // The double option distinguishes "absent, leave as is" from "explicit null, reject".
    #[allow(clippy::option_option)]
    #[serde(default, deserialize_with = "some_or_null")]
    pub disabled_tools: Option<Option<Vec<String>>>,
}

/// Deserializes a present field as `Some(value)`.
///
/// Plain `Option<Option<T>>` cannot tell an absent key from an explicit `null`: serde maps both
/// to the outer `None`. This wrapper maps `null` to `Some(None)`, so the patch can reject it.
fn some_or_null<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// A patch that cannot be applied to the current configuration.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigPatchError {
    /// A typed field carried an explicit `null`; only omission means "no change".
    #[error("invalid daemon config patch: {field} cannot be null")]
    NullField {
        /// Dotted path of the offending field.
        field: String,
    },
    /// A `removeProviders` entry was empty or whitespace only.
    #[error("invalid daemon config patch: removeProviders entry {index} must not be blank")]
    BlankProviderId {
        /// Zero-based position of the offending entry.
        index: usize,
    },
}

/// The configuration a patch produces.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct PatchOutcome {
    /// The candidate configuration: persisted and swapped in only when [`Self::changed`].
    pub config: DaemonConfig,
    /// Whether [`Self::config`] differs from the configuration the patch was applied to.
    pub changed: bool,
}

impl DaemonConfigPatch {
    /// Applies the patch to `current`, returning the candidate and whether it differs.
    ///
    /// The patch is never applied partially: every validation failure returns an error and the
    /// caller keeps `current`.
    ///
    /// # Errors
    /// Fails when a nested field carries an explicit `null` or a removal id is blank.
    pub fn apply(&self, current: &DaemonConfig) -> Result<PatchOutcome, ConfigPatchError> {
        let mut candidate = current.clone();

        if let Some(inject_into_agents) = self.mcp.as_ref().and_then(|mcp| mcp.inject_into_agents) {
            candidate.mcp.inject_into_agents = inject_into_agents;
        }

        if let Some(providers) = &self.providers {
            for (provider_id, patch) in providers {
                merge_provider(&mut candidate, provider_id, patch)?;
            }
        }

        if let Some(enable) = self.enable_terminal_agent_hooks {
            candidate.enable_terminal_agent_hooks = enable;
        }

        if let Some(remove) = &self.remove_providers {
            remove_providers(&mut candidate, remove)?;
        }

        let changed = candidate != *current;
        Ok(PatchOutcome {
            config: candidate,
            changed,
        })
    }
}

/// Merges one provider patch into `candidate`, creating the provider when it is absent.
fn merge_provider(
    candidate: &mut DaemonConfig,
    provider_id: &str,
    patch: &ProviderConfigPatch,
) -> Result<(), ConfigPatchError> {
    let Some(paseo_tools) = &patch.paseo_tools else {
        return Ok(());
    };

    let policy = candidate
        .providers
        .entry(provider_id.to_string())
        .or_default()
        .paseo_tools
        .get_or_insert_with(ProviderPaseoToolsPolicy::default);

    match paseo_tools.enabled {
        None => {}
        Some(Some(enabled)) => policy.enabled = Some(enabled),
        Some(None) => {
            return Err(ConfigPatchError::NullField {
                field: format!("providers.{provider_id}.paseoTools.enabled"),
            });
        }
    }

    match &paseo_tools.disabled_tools {
        None => {}
        Some(Some(disabled_tools)) => policy.disabled_tools = Some(disabled_tools.clone()),
        Some(None) => {
            return Err(ConfigPatchError::NullField {
                field: format!("providers.{provider_id}.paseoTools.disabledTools"),
            });
        }
    }

    Ok(())
}

/// Deletes the listed providers, rejecting blank ids and ignoring ids that are not present.
fn remove_providers(candidate: &mut DaemonConfig, ids: &[String]) -> Result<(), ConfigPatchError> {
    for (index, id) in ids.iter().enumerate() {
        if id.trim().is_empty() {
            return Err(ConfigPatchError::BlankProviderId { index });
        }
    }

    let unique: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
    for id in unique {
        candidate.providers.remove(id);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_agent_hooks_start_disabled() {
        assert!(!DaemonConfig::default().enable_terminal_agent_hooks);
    }

    #[test]
    fn the_terminal_hook_setting_survives_a_save_then_load() {
        let dir = ScratchDir::new();
        let path = dir.0.join("config.json");
        let config = DaemonConfig {
            enable_terminal_agent_hooks: true,
            ..Default::default()
        };
        config.save(&path).expect("save configuration");

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config json"))
                .expect("parse config json");
        assert_eq!(raw["enableTerminalAgentHooks"], true);

        let loaded = DaemonConfig::load(&path).expect("load configuration");
        assert!(loaded.enable_terminal_agent_hooks);
    }

    #[test]
    fn a_patch_turns_the_terminal_hook_setting_on_and_off() {
        let on = patch_from_json(r#"{"enableTerminalAgentHooks":true}"#)
            .apply(&DaemonConfig::default())
            .expect("apply patch");
        assert!(on.changed);
        assert!(on.config.enable_terminal_agent_hooks);

        let off = patch_from_json(r#"{"enableTerminalAgentHooks":false}"#)
            .apply(&on.config)
            .expect("apply patch");
        assert!(off.changed);
        assert!(!off.config.enable_terminal_agent_hooks);

        let same = patch_from_json(r#"{"enableTerminalAgentHooks":false}"#)
            .apply(&DaemonConfig::default())
            .expect("apply patch");
        assert!(!same.changed, "an unchanged value is not a change");
    }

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

    #[test]
    fn providers_start_empty_and_are_omitted_when_serialized() {
        let config = DaemonConfig::default();
        assert!(config.providers.is_empty());

        let value = serde_json::to_value(&config).expect("serialize default config");
        assert!(
            value.get("providers").is_none(),
            "empty providers map should be omitted: {value}"
        );
    }

    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("paseo-config-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).expect("create scratch directory");
            Self(path)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn provider_paseo_tools_policy_survives_a_save_then_load() {
        let dir = ScratchDir::new();
        let path = dir.0.join("config.json");

        let mut providers = std::collections::BTreeMap::new();
        providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(ProviderPaseoToolsPolicy {
                    enabled: Some(true),
                    disabled_tools: Some(vec![
                        "archive_workspace".to_string(),
                        "cancel_agent".to_string(),
                    ]),
                }),
            },
        );
        providers.insert(
            "codex".to_string(),
            ProviderConfig {
                paseo_tools: Some(ProviderPaseoToolsPolicy {
                    enabled: Some(false),
                    disabled_tools: None,
                }),
            },
        );

        let config = DaemonConfig {
            providers,
            ..Default::default()
        };
        config.save(&path).expect("save configuration");

        let raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config json"))
                .expect("parse config json");
        assert_eq!(raw["providers"]["claude"]["paseoTools"]["enabled"], true);
        assert_eq!(
            raw["providers"]["claude"]["paseoTools"]["disabledTools"],
            serde_json::json!(["archive_workspace", "cancel_agent"])
        );
        assert_eq!(raw["providers"]["codex"]["paseoTools"]["enabled"], false);
        assert!(raw["providers"]["codex"]["paseoTools"]
            .get("disabledTools")
            .is_none());

        let loaded = DaemonConfig::load(&path).expect("load configuration");
        assert_eq!(loaded, config);
    }

    fn patch_from_json(raw: &str) -> DaemonConfigPatch {
        serde_json::from_str(raw).expect("parse daemon config patch")
    }

    fn providers(ids: &[&str]) -> std::collections::BTreeMap<String, ProviderConfig> {
        ids.iter()
            .map(|id| ((*id).to_string(), ProviderConfig::default()))
            .collect()
    }

    #[test]
    fn a_patch_sets_only_the_field_it_names() {
        let current = DaemonConfig {
            listen: Some("127.0.0.1:7000".into()),
            mcp: McpConfig {
                enabled: true,
                inject_into_agents: false,
            },
            ..Default::default()
        };

        let outcome = patch_from_json(r#"{"mcp":{"injectIntoAgents":true}}"#)
            .apply(&current)
            .expect("apply patch");

        assert!(outcome.changed);
        assert!(outcome.config.mcp.inject_into_agents);
        assert!(outcome.config.mcp.enabled, "mcp.enabled must survive");
        assert_eq!(outcome.config.listen.as_deref(), Some("127.0.0.1:7000"));
    }

    #[test]
    fn a_provider_patch_keeps_sibling_providers() {
        let claude = ProviderConfig {
            paseo_tools: Some(ProviderPaseoToolsPolicy {
                enabled: Some(false),
                disabled_tools: None,
            }),
        };
        let codex = ProviderConfig {
            paseo_tools: Some(ProviderPaseoToolsPolicy {
                enabled: Some(true),
                disabled_tools: Some(vec!["cancel_agent".to_string()]),
            }),
        };
        let current = DaemonConfig {
            providers: [("claude".to_string(), claude), ("codex".to_string(), codex)]
                .into_iter()
                .collect(),
            ..Default::default()
        };

        let outcome =
            patch_from_json(r#"{"providers":{"codex":{"paseoTools":{"enabled":false}}}}"#)
                .apply(&current)
                .expect("apply patch");

        assert!(outcome.changed);
        let claude_policy = outcome.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(claude_policy.enabled, Some(false));
        let codex_policy = outcome.config.providers["codex"]
            .paseo_tools
            .as_ref()
            .expect("codex policy");
        assert_eq!(codex_policy.enabled, Some(false));
        assert_eq!(
            codex_policy.disabled_tools.as_deref(),
            Some(&["cancel_agent".to_string()][..])
        );
    }

    #[test]
    fn a_provider_patch_creates_an_absent_provider() {
        let outcome = patch_from_json(
            r#"{"providers":{"claude":{"paseoTools":{"disabledTools":["archive_workspace"]}}}}"#,
        )
        .apply(&DaemonConfig::default())
        .expect("apply patch");

        assert!(outcome.changed);
        let policy = outcome.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(policy.enabled, None);
        assert_eq!(
            policy.disabled_tools.as_deref(),
            Some(&["archive_workspace".to_string()][..])
        );
    }

    #[test]
    fn paseo_tools_merge_preserves_the_field_the_patch_omits() {
        let mut current = DaemonConfig::default();
        current.providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(ProviderPaseoToolsPolicy {
                    enabled: Some(false),
                    disabled_tools: Some(vec!["archive_workspace".to_string()]),
                }),
            },
        );

        let tools_only = patch_from_json(
            r#"{"providers":{"claude":{"paseoTools":{"disabledTools":["cancel_agent"]}}}}"#,
        )
        .apply(&current)
        .expect("apply patch");
        let policy = tools_only.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(
            policy.enabled,
            Some(false),
            "enabled survives a tools patch"
        );
        assert_eq!(
            policy.disabled_tools.as_deref(),
            Some(&["cancel_agent".to_string()][..])
        );

        let enabled_only =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"enabled":true}}}}"#)
                .apply(&current)
                .expect("apply patch");
        let policy = enabled_only.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(policy.enabled, Some(true));
        assert_eq!(
            policy.disabled_tools.as_deref(),
            Some(&["archive_workspace".to_string()][..]),
            "disabledTools survive an enabled patch"
        );
    }

    #[test]
    fn disabled_tools_is_replaced_wholesale_never_appended() {
        let first =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"disabledTools":["a"]}}}}"#)
                .apply(&DaemonConfig::default())
                .expect("apply first patch");
        let second =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"disabledTools":["b"]}}}}"#)
                .apply(&first.config)
                .expect("apply second patch");

        let policy = second.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(
            policy.disabled_tools.as_deref(),
            Some(&["b".to_string()][..]),
            "the second patch must replace, not append"
        );
    }

    #[test]
    fn an_empty_disabled_tools_array_clears_the_list() {
        let mut current = DaemonConfig::default();
        current.providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(ProviderPaseoToolsPolicy {
                    enabled: Some(true),
                    disabled_tools: Some(vec!["a".to_string(), "b".to_string()]),
                }),
            },
        );

        let outcome =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"disabledTools":[]}}}}"#)
                .apply(&current)
                .expect("apply patch");

        assert!(outcome.changed);
        let policy = outcome.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(policy.disabled_tools, Some(Vec::new()));
    }

    #[test]
    fn remove_providers_removes_present_ids_and_ignores_absent_ones() {
        let current = DaemonConfig {
            providers: providers(&["claude", "codex"]),
            ..Default::default()
        };

        let outcome = patch_from_json(r#"{"removeProviders":["claude","gemini"]}"#)
            .apply(&current)
            .expect("apply patch");
        assert!(outcome.changed);
        assert!(!outcome.config.providers.contains_key("claude"));
        assert!(outcome.config.providers.contains_key("codex"));

        let absent_only = patch_from_json(r#"{"removeProviders":["gemini"]}"#)
            .apply(&current)
            .expect("apply patch");
        assert!(!absent_only.changed, "an absent id is a silent no-op");
        assert_eq!(absent_only.config, current);
    }

    #[test]
    fn remove_providers_is_applied_after_the_merge() {
        let current = DaemonConfig {
            providers: providers(&["claude"]),
            ..Default::default()
        };

        let outcome = patch_from_json(
            r#"{"providers":{"claude":{"paseoTools":{"enabled":false}}},"removeProviders":["claude","claude"]}"#,
        )
        .apply(&current)
        .expect("apply patch");

        assert!(outcome.changed);
        assert!(outcome.config.providers.is_empty());
    }

    #[test]
    fn blank_remove_providers_entries_are_rejected() {
        for raw in [
            r#"{"removeProviders":[""]}"#,
            r#"{"removeProviders":["claude","   "]}"#,
            r#"{"removeProviders":["\u00a0"]}"#,
        ] {
            let error = patch_from_json(raw)
                .apply(&DaemonConfig::default())
                .expect_err("a blank removal id must be rejected");
            assert!(
                error.to_string().contains("removeProviders"),
                "unexpected message: {error}"
            );
        }
    }

    #[test]
    fn mcp_enabled_is_accepted_then_ignored() {
        let current = DaemonConfig::default();

        let outcome = patch_from_json(r#"{"mcp":{"enabled":true,"injectIntoAgents":true}}"#)
            .apply(&current)
            .expect("apply patch");
        assert!(
            !outcome.config.mcp.enabled,
            "mcp.enabled is never mutable through this patch"
        );
        assert!(outcome.config.mcp.inject_into_agents);

        let ignored_only = patch_from_json(r#"{"mcp":{"enabled":true}}"#)
            .apply(&current)
            .expect("apply patch");
        assert!(!ignored_only.changed, "an ignored key is not a change");
        assert_eq!(ignored_only.config, current);
    }

    #[test]
    fn unknown_keys_are_accepted_then_ignored() {
        let current = DaemonConfig::default();

        let outcome = patch_from_json(
            r#"{"relay":{"enabled":true},"browserTools":{"enabled":true},"terminalProfiles":[],"usage":{"x":1},"futureFlag":42}"#,
        )
        .apply(&current)
        .expect("apply patch");

        assert!(!outcome.changed);
        assert_eq!(outcome.config, current);
    }

    #[test]
    fn provider_keys_outside_this_daemons_model_are_dropped() {
        let outcome = patch_from_json(
            r#"{"providers":{"claude":{"enabled":false,"additionalModels":["claude-sonnet-5"],"paseoTools":{"disabledTools":[]}}}}"#,
        )
        .apply(&DaemonConfig::default())
        .expect("apply patch");

        let policy = outcome.config.providers["claude"]
            .paseo_tools
            .as_ref()
            .expect("claude policy");
        assert_eq!(policy.enabled, None, "provider-level enabled is dropped");
        assert_eq!(policy.disabled_tools, Some(Vec::new()));
    }

    #[test]
    fn an_explicit_null_patch_field_is_rejected() {
        let enabled_null =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"enabled":null}}}}"#)
                .apply(&DaemonConfig::default())
                .expect_err("null enabled must be rejected");
        assert!(
            enabled_null
                .to_string()
                .contains("providers.claude.paseoTools.enabled"),
            "unexpected message: {enabled_null}"
        );

        let tools_null =
            patch_from_json(r#"{"providers":{"claude":{"paseoTools":{"disabledTools":null}}}}"#)
                .apply(&DaemonConfig::default())
                .expect_err("null disabledTools must be rejected");
        assert!(
            tools_null
                .to_string()
                .contains("providers.claude.paseoTools.disabledTools"),
            "unexpected message: {tools_null}"
        );
    }

    #[test]
    fn a_patch_that_changes_nothing_reports_no_change() {
        let current = DaemonConfig {
            mcp: McpConfig {
                enabled: false,
                inject_into_agents: true,
            },
            ..Default::default()
        };

        let same_value = patch_from_json(r#"{"mcp":{"injectIntoAgents":true}}"#)
            .apply(&current)
            .expect("apply patch");
        assert!(!same_value.changed);
        assert_eq!(same_value.config, current);

        let empty = patch_from_json("{}")
            .apply(&current)
            .expect("apply empty patch");
        assert!(!empty.changed);
        assert_eq!(empty.config, current);
    }

    #[test]
    fn a_patched_config_survives_a_save_then_load() {
        let dir = ScratchDir::new();
        let path = dir.0.join("config.json");
        let current = DaemonConfig {
            providers: providers(&["codex"]),
            ..Default::default()
        };

        let outcome = patch_from_json(
            r#"{"mcp":{"injectIntoAgents":true},"providers":{"claude":{"paseoTools":{"enabled":false,"disabledTools":["cancel_agent"]}}},"removeProviders":["codex"]}"#,
        )
        .apply(&current)
        .expect("apply patch");
        outcome.config.save(&path).expect("save configuration");

        let loaded = DaemonConfig::load(&path).expect("load configuration");

        assert_eq!(loaded, outcome.config);
        assert!(loaded.mcp.inject_into_agents);
        assert!(!loaded.providers.contains_key("codex"));
        assert_eq!(
            loaded.providers["claude"]
                .paseo_tools
                .as_ref()
                .expect("claude policy")
                .enabled,
            Some(false)
        );
    }

    #[test]
    fn a_file_without_providers_loads_an_empty_map() {
        let dir = ScratchDir::new();
        let path = dir.0.join("config.json");

        std::fs::write(
            &path,
            r#"{"listen":"127.0.0.1:7000","mcp":{"enabled":true}}"#,
        )
        .expect("write configuration");
        let loaded = DaemonConfig::load(&path).expect("load configuration");

        assert!(loaded.providers.is_empty());
        assert!(loaded.mcp.enabled);
    }
}
