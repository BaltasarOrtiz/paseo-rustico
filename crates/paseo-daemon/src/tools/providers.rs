//! The provider tool family: which providers this daemon drives, and what they offer.
//!
//! The catalog is the one the ws providers snapshot already publishes (`providers::entries`),
//! translated into the summaries upstream's handlers return. A call naming a provider this daemon
//! does not drive is refused with the message upstream's own snapshot manager uses for a provider
//! it does not know.

use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_proto::providers::{ProviderEntry, ProviderMode, ProviderStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::mcp::{CallError, ToolDef, ToolOutcome};
use crate::state::DaemonState;

/// The tools this family registers, in upstream's order.
#[must_use]
pub(crate) fn definitions() -> Vec<ToolDef> {
    vec![
        list_providers_def(),
        list_models_def(),
        inspect_provider_def(),
    ]
}

/// Answers a call this family owns, or `None` when the name belongs to another family.
///
/// The family's own handlers are synchronous (they only read state), so the future the seam awaits
/// is the only reason this is `async`.
#[allow(clippy::unused_async)]
pub(crate) async fn call(
    state: &Arc<DaemonState>,
    _caller: Option<&StoredAgent>,
    name: &str,
    arguments: Value,
) -> Option<Result<ToolOutcome, CallError>> {
    match name {
        "list_providers" => Some(list(state, &arguments).await),
        "list_models" => Some(models(state, arguments).await),
        "inspect_provider" => Some(inspect(state, arguments).await),
        _ => None,
    }
}

/// `list_providers`, as upstream registers it (`paseo-tools.ts:3175-3194`).
fn list_providers_def() -> ToolDef {
    ToolDef {
        name: "list_providers".to_string(),
        title: "List providers".to_string(),
        description: "List configured agent providers, availability, and their modes.".to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {},
        }),
    }
}

/// `list_models`, as upstream registers it (`paseo-tools.ts:3196-3223`).
fn list_models_def() -> ToolDef {
    ToolDef {
        name: "list_models".to_string(),
        title: "List models".to_string(),
        description: "List models for an agent provider.".to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {"provider": {"type": "string"}},
            "required": ["provider"],
        }),
    }
}

/// `inspect_provider`, as upstream registers it (`paseo-tools.ts:3249-3309`).
fn inspect_provider_def() -> ToolDef {
    ToolDef {
        name: "inspect_provider".to_string(),
        title: "Inspect provider".to_string(),
        description: "Inspect compact provider capabilities for orchestration, including modes and draft feature settings. Use list_models for the full model list."
            .to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "provider": {
                    "type": "string",
                    "minLength": 1,
                    "description": "Provider ID, optionally with a model ID (for example codex or codex/gpt-5.4)."
                },
                "cwd": {
                    "description": "Working directory used to resolve provider feature availability.",
                    "type": "string"
                },
                "settings": {
                    "description": "Draft provider settings used to compute available features.",
                    "type": "object",
                    "properties": {
                        "modeId": {"description": "Draft session mode ID.", "type": "string"},
                        "model": {"description": "Draft model ID.", "type": "string"},
                        "thinkingOptionId": {
                            "description": "Draft thinking option ID.",
                            "type": "string"
                        },
                        "features": {
                            "description": "Draft provider feature values.",
                            "type": "object",
                            "propertyNames": {"type": "string"},
                            "additionalProperties": {}
                        }
                    },
                    "additionalProperties": false
                }
            },
            "required": ["provider"],
        }),
    }
}

/// One `list_models` call, as its schema describes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListModels {
    /// The provider whose models are asked for.
    provider: String,
}

/// One `inspect_provider` call, as its schema describes it.
///
/// `cwd`, `settings.modeId`, `settings.thinkingOptionId` and `settings.features` only drive
/// a provider's draft controls, and this daemon computes none, so they are accepted and not read:
/// upstream's own validation strips the keys a schema does not name, and the answer carries an
/// empty `features` list either way.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectProvider {
    /// The provider, optionally with a model after a slash.
    provider: String,
    /// The draft settings the selected model comes from.
    settings: Option<DraftSettings>,
}

/// The part of `settings` this daemon reads.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftSettings {
    /// The model the caller would use.
    model: Option<String>,
}

/// The provider summary upstream's `toProviderSummary` builds for a list entry.
#[derive(Debug, Serialize)]
struct ProviderSummary<'a> {
    /// The provider id.
    id: &'a str,
    /// The name shown to a person.
    label: &'a str,
    /// One line about the provider.
    description: &'a str,
    /// Whether the user left it enabled.
    enabled: bool,
    /// The permission modes it offers.
    modes: &'a [ProviderMode],
    /// `available` for a ready provider, otherwise its own status.
    status: &'a str,
    /// Why it is not ready, when it is not.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

impl<'a> ProviderSummary<'a> {
    /// Summarizes one entry the way upstream's handler does.
    fn of(entry: &'a ProviderEntry) -> Self {
        Self {
            id: &entry.provider,
            label: &entry.label,
            description: &entry.description,
            enabled: entry.enabled,
            modes: &entry.modes,
            status: status_of(entry.status),
            error: entry.error.as_deref(),
        }
    }
}

/// Upstream reports a ready provider as `available` and every other status verbatim.
const fn status_of(status: ProviderStatus) -> &'static str {
    match status {
        ProviderStatus::Ready => "available",
        ProviderStatus::Loading => "loading",
        ProviderStatus::Error => "error",
        ProviderStatus::Unavailable => "unavailable",
    }
}

/// The entry for the requested provider, or `None` when this daemon has no such provider.
async fn entry(state: &Arc<DaemonState>, provider: &str) -> Option<ProviderEntry> {
    crate::providers::entries(state)
        .await
        .into_iter()
        .find(|entry| entry.provider == provider)
}

/// The refusal upstream's snapshot manager raises for a provider it cannot serve, or `None`.
fn unready(entry: &ProviderEntry, provider: &str) -> Option<String> {
    if entry.provider != provider {
        return Some(format!("Provider {provider} is not configured"));
    }
    if !entry.enabled {
        return Some(format!("Provider '{provider}' is disabled"));
    }
    if entry.status != ProviderStatus::Ready {
        // The manager's own text for a provider that is neither ready nor in error; a provider in
        // error carries the reason found while probing it.
        return Some(
            entry
                .error
                .clone()
                .unwrap_or_else(|| format!("Provider '{provider}' is not available")),
        );
    }
    None
}

/// Answers `list_providers`.
async fn list(state: &Arc<DaemonState>, arguments: &Value) -> Result<ToolOutcome, CallError> {
    if !arguments.is_object() {
        return Err(CallError::InvalidArguments(
            "arguments must be an object".to_string(),
        ));
    }
    let entries = crate::providers::entries(state).await;
    let providers: Vec<ProviderSummary<'_>> = entries.iter().map(ProviderSummary::of).collect();
    Ok(ToolOutcome::Ok {
        structured_content: json!({ "providers": providers }),
    })
}

/// Answers `list_models`.
async fn models(state: &Arc<DaemonState>, arguments: Value) -> Result<ToolOutcome, CallError> {
    let input: ListModels = serde_json::from_value(arguments)
        .map_err(|error| CallError::InvalidArguments(error.to_string()))?;
    if input.provider.trim().is_empty() {
        return Err(CallError::InvalidArguments(
            "provider must not be empty".to_string(),
        ));
    }
    let Some(entry) = entry(state, &input.provider).await else {
        return Ok(ToolOutcome::Failed(format!(
            "Provider {} is not configured",
            input.provider
        )));
    };
    if let Some(refusal) = unready(&entry, &input.provider) {
        return Ok(ToolOutcome::Failed(refusal));
    }
    Ok(ToolOutcome::Ok {
        structured_content: json!({
            "provider": input.provider,
            "models": entry.models,
        }),
    })
}

/// Answers `inspect_provider`.
async fn inspect(state: &Arc<DaemonState>, arguments: Value) -> Result<ToolOutcome, CallError> {
    let input: InspectProvider = serde_json::from_value(arguments)
        .map_err(|error| CallError::InvalidArguments(error.to_string()))?;
    if input.provider.trim().is_empty() {
        return Err(CallError::InvalidArguments(
            "provider must not be empty".to_string(),
        ));
    }
    let (provider, model) = split_provider(&input.provider)?;
    let Some(entry) = entry(state, &provider).await else {
        return Ok(ToolOutcome::Failed(format!(
            "Provider {provider} is not configured"
        )));
    };
    if let Some(refusal) = unready(&entry, &provider) {
        return Ok(ToolOutcome::Failed(refusal));
    }
    let selected = input.settings.and_then(|settings| settings.model).or(model);
    Ok(ToolOutcome::Ok {
        structured_content: json!({
            "provider": provider,
            "label": entry.label,
            "description": entry.description,
            "enabled": entry.enabled,
            "status": status_of(entry.status),
            "modes": entry.modes,
            "selectedModel": selected,
            // No draft controls exist here, so no feature is available to report. Upstream fills
            // this from its own draft-control list, which this daemon does not have.
            "features": [],
        }),
    })
}

/// Splits `<provider>` or `<provider>/<model>` the way upstream's resolver does.
fn split_provider(value: &str) -> Result<(String, Option<String>), CallError> {
    let input = value.trim();
    let Some((provider, model)) = input.split_once('/') else {
        return Ok((input.to_string(), None));
    };
    let (provider, model) = (provider.trim(), model.trim());
    if provider.is_empty() || model.is_empty() {
        return Err(CallError::InvalidArguments(
            "provider must be <provider> or <provider>/<model>".to_string(),
        ));
    }
    Ok((provider.to_string(), Some(model.to_string())))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use paseo_store::{DaemonConfig, PaseoHome};

    /// A daemon state on a scratch home the test owns, pointed at the configured binaries.
    fn state_with_codex(binary: Option<&Path>, codex: Option<&Path>) -> Arc<DaemonState> {
        let root = std::env::temp_dir().join(format!("paseo-tools-prov-{}", uuid::Uuid::new_v4()));
        DaemonState::new_with_codex(
            PaseoHome::at(root),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            Some(std::env::temp_dir()),
            binary.map(Path::to_path_buf),
            codex.map(Path::to_path_buf),
        )
    }

    /// A daemon state whose codex binary is absent, so nothing on PATH is ever probed.
    fn state(binary: Option<&Path>) -> Arc<DaemonState> {
        state_with_codex(binary, Some(&missing_codex()))
    }

    fn missing_codex() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "paseo-tools-codex-missing-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    /// A readable stand-in for the executable, so the entry probes as ready without running it.
    fn installed() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "paseo-tools-claude-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, "").expect("write the stand-in binary");
        path
    }

    /// A path nothing is installed at.
    fn missing() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "paseo-tools-missing-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    fn succeeded(outcome: Result<ToolOutcome, CallError>) -> Value {
        match outcome {
            Ok(ToolOutcome::Ok { structured_content }) => structured_content,
            Ok(ToolOutcome::Failed(message)) => panic!("expected a success: {message}"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a success, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a success, not an unknown tool"),
        }
    }

    fn refused(outcome: Result<ToolOutcome, CallError>) -> String {
        match outcome {
            Ok(ToolOutcome::Failed(message)) => message,
            Ok(ToolOutcome::Ok { .. }) => panic!("expected a refusal"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a refusal, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a refusal, not an unknown tool"),
        }
    }

    #[tokio::test]
    async fn list_providers_reports_the_entry_in_upstreams_summary_shape() {
        let installed = installed();
        let state = state(Some(&installed));

        let listed = succeeded(
            call(&state, None, "list_providers", json!({}))
                .await
                .expect("list_providers is a known tool"),
        );

        let providers = listed["providers"].as_array().expect("a list");
        assert_eq!(providers.len(), 2);
        let claude = &providers[0];
        assert_eq!(claude["id"], "claude");
        assert_eq!(claude["label"], "Claude");
        assert_eq!(claude["enabled"], true);
        assert_eq!(claude["status"], "available");
        assert!(claude.get("error").is_none());
        let modes = claude["modes"].as_array().expect("a mode list");
        assert!(modes.iter().any(|mode| mode["id"] == "plan"));
        assert!(modes
            .iter()
            .all(|mode| mode["colorTier"].is_string() && mode["icon"].is_string()));

        let codex = &providers[1];
        assert_eq!(codex["id"], "codex");
        assert_eq!(codex["label"], "Codex");
        assert_eq!(codex["status"], "unavailable");
        let codex_modes = codex["modes"].as_array().expect("a mode list");
        assert!(codex_modes.iter().any(|mode| mode["id"] == "auto-review"));
        assert!(codex_modes.iter().all(|mode| mode["id"] != "read-only"));
    }

    #[tokio::test]
    async fn list_providers_reports_an_unavailable_entry_and_refuses_non_objects() {
        let missing = missing();
        let state = state(Some(&missing));

        let listed = succeeded(
            call(&state, None, "list_providers", json!({}))
                .await
                .expect("list_providers is a known tool"),
        );
        assert_eq!(listed["providers"][0]["status"], "unavailable");
        let error = listed["providers"][0]["error"].as_str().expect("a reason");
        assert!(error.contains("does not exist"), "{error}");

        match call(&state, None, "list_providers", json!([])).await {
            Some(Err(CallError::InvalidArguments(message))) => {
                assert!(message.contains("object"), "{message}");
            }
            _ => panic!("a list is not these arguments"),
        }
    }

    #[tokio::test]
    async fn list_models_returns_the_models_of_a_ready_provider() {
        let installed = installed();
        let state = state(Some(&installed));

        let listed = succeeded(
            call(&state, None, "list_models", json!({"provider": "claude"}))
                .await
                .expect("list_models is a known tool"),
        );

        assert_eq!(listed["provider"], "claude");
        let models = listed["models"].as_array().expect("a model list");
        assert_eq!(models.len(), 4);
        let default = models
            .iter()
            .find(|model| model["isDefault"] == true)
            .expect("a default model");
        assert_eq!(default["provider"], "claude");
        assert!(default["thinkingOptions"]
            .as_array()
            .is_some_and(|thinking| thinking.iter().any(|option| option["id"] == "medium")));
        assert_eq!(default["defaultThinkingOptionId"], "medium");
    }

    #[tokio::test]
    async fn list_models_refuses_a_provider_this_daemon_does_not_drive() {
        let missing = missing();
        let state = state(Some(&missing));

        let unknown = refused(
            call(&state, None, "list_models", json!({"provider": "opencode"}))
                .await
                .expect("list_models is a known tool"),
        );
        assert_eq!(unknown, "Provider opencode is not configured");

        // Both configured providers are installed elsewhere; upstream also refuses them here.
        for provider in ["claude", "codex"] {
            let unready = refused(
                call(&state, None, "list_models", json!({"provider": provider}))
                    .await
                    .expect("list_models is a known tool"),
            );
            assert!(unready.contains("does not exist"), "{provider}: {unready}");
        }
    }

    #[tokio::test]
    async fn list_models_rejects_arguments_its_schema_forbids() {
        let installed = installed();
        let state = state(Some(&installed));

        for arguments in [json!({}), json!({"provider": 7}), json!({"provider": ""})] {
            match call(&state, None, "list_models", arguments.clone()).await {
                Some(Err(CallError::InvalidArguments(_))) => {}
                _ => panic!("expected invalid arguments for {arguments}"),
            }
        }
    }

    #[tokio::test]
    async fn inspect_provider_reports_capabilities_and_the_selected_model() {
        let installed = installed();
        let state = state(Some(&installed));

        let inspected = succeeded(
            call(
                &state,
                None,
                "inspect_provider",
                json!({"provider": "claude/sonnet-from-slash"}),
            )
            .await
            .expect("inspect_provider is a known tool"),
        );

        assert_eq!(inspected["provider"], "claude");
        assert_eq!(inspected["label"], "Claude");
        assert_eq!(inspected["enabled"], true);
        assert_eq!(inspected["status"], "available");
        assert_eq!(inspected["selectedModel"], "sonnet-from-slash");
        assert_eq!(inspected["features"], json!([]));
        assert!(inspected["modes"]
            .as_array()
            .is_some_and(|modes| modes.iter().any(|mode| mode["id"] == "bypassPermissions")));

        let drafted = succeeded(
            call(
                &state,
                None,
                "inspect_provider",
                json!({
                    "provider": "claude",
                    "settings": {"modeId": "plan", "model": "claude-opus-5-5"}
                }),
            )
            .await
            .expect("inspect_provider is a known tool"),
        );
        assert_eq!(drafted["selectedModel"], "claude-opus-5-5");
    }

    #[tokio::test]
    async fn inspect_provider_refuses_an_unknown_or_unavailable_provider() {
        let missing = missing();
        let state = state(Some(&missing));

        let unknown = refused(
            call(
                &state,
                None,
                "inspect_provider",
                json!({"provider": "opencode"}),
            )
            .await
            .expect("inspect_provider is a known tool"),
        );
        assert_eq!(unknown, "Provider opencode is not configured");

        for provider in ["claude", "codex"] {
            let unready = refused(
                call(
                    &state,
                    None,
                    "inspect_provider",
                    json!({"provider": provider}),
                )
                .await
                .expect("inspect_provider is a known tool"),
            );
            assert!(unready.contains("does not exist"), "{provider}: {unready}");
        }

        for arguments in [
            json!({}),
            json!({"provider": ""}),
            json!({"provider": "claude/"}),
            json!({"provider": 7}),
        ] {
            match call(&state, None, "inspect_provider", arguments.clone()).await {
                Some(Err(CallError::InvalidArguments(_))) => {}
                _ => panic!("expected invalid arguments for {arguments}"),
            }
        }
    }
}
