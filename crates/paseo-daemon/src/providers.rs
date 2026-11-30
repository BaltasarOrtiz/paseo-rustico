//! The providers this daemon can drive: Claude Code and Codex, both launched as subprocesses.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paseo_proto::providers::{
    GetProvidersSnapshotRequest, GetProvidersSnapshotResponse, ProviderEntry, ProviderMode,
    ProviderModel, ProviderStatus, ProvidersSnapshotPayload, ThinkingOption,
};
use serde_json::Value;

use crate::codex::{spawn_app_server, TransportConfig, TransportError};
use crate::state::DaemonState;

/// The provider id of Claude Code.
pub const CLAUDE: &str = "claude";

/// The provider id of Codex.
pub const CODEX: &str = "codex";

/// The permission modes Claude Code takes, in the order the composer lists them.
///
/// `auto` is fourth, where upstream's own catalog puts it. It is advertised because it was verified
/// against the installed CLI, not assumed: `--permission-mode=auto` runs a turn to completion on this
/// account.
pub const CLAUDE_MODES: [&str; 5] = [
    "plan",
    "default",
    "acceptEdits",
    "auto",
    "bypassPermissions",
];

/// The mode a new Claude agent starts in: every tool that needs permission asks.
pub const CLAUDE_DEFAULT_MODE: &str = "default";

/// The thinking levels Claude Code takes, in the order the composer lists them, with the label it
/// shows and whether it is the model's default.
///
/// One source of truth: the providers snapshot offers these and `set_agent_thinking_request`
/// accepts exactly these.
pub const CLAUDE_THINKING_LEVELS: [(&str, &str, bool); 5] = [
    ("low", "Low", false),
    ("medium", "Medium", true),
    ("high", "High", false),
    ("xhigh", "Extra High", false),
    ("max", "Max", false),
];

/// The ids of [`CLAUDE_THINKING_LEVELS`], for validating a request and for writing the error that
/// lists what is accepted.
pub fn claude_thinking_option_ids() -> Vec<&'static str> {
    CLAUDE_THINKING_LEVELS
        .iter()
        .map(|(id, _, _)| *id)
        .collect()
}

/// The permission modes Codex takes, in the order the manifest lists them.
///
/// This is `CODEX_MODES` from `packages/protocol/src/provider-manifest.ts:82-106`. `read-only` is
/// in upstream's `MODE_PRESETS` but the manifest does not offer it, and the manifest is what the
/// composer shows.
pub const CODEX_MODES: [&str; 3] = ["auto", "auto-review", "full-access"];

/// The mode a new Codex agent starts in, from `provider-manifest.ts:221`.
///
/// Upstream's `DEFAULT_CODEX_MODE_ID` is `auto`; that is the fallback it uses when the
/// auto-reviewer is unavailable, while the manifest's default (and the enabled path at
/// `codex-app-server-agent.ts:8491`) is `auto-review`.
pub const CODEX_DEFAULT_MODE: &str = "auto-review";

/// How long a `model/list` answer is reused, mirroring upstream's background refresh interval
/// (`provider-refresh-schedule.ts:5`, 30 minutes). The manifest has no `catalogRefresh` for Codex.
pub const CODEX_CATALOG_TTL: Duration = Duration::from_secs(30 * 60);

/// The longest a snapshot may wait for `codex app-server` to answer `model/list`.
pub const CODEX_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The `model/list` method the probe calls.
const MODEL_LIST_METHOD: &str = "model/list";

/// The context window reported for every dynamic Codex model.
///
/// `model/list` carries no context size and upstream omits `contextWindowMaxTokens`; this field is
/// required on the wire here, so the value is this daemon's choice rather than a provider fact.
const CODEX_CONTEXT_WINDOW_MAX_TOKENS: u64 = 400_000;

/// A probed `model/list` result kept for [`CODEX_CATALOG_TTL`].
#[derive(Debug, Clone)]
pub struct CachedCodexCatalog {
    /// The mapped models.
    pub models: Vec<ProviderModel>,
    /// When they were fetched.
    pub fetched_at: Instant,
}
/// Finds the `claude` executable: the configured path if there is one, else the first match on
/// `PATH`. `None` when it is not there.
#[must_use]
pub fn find_claude(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    // Windows installs `claude.exe`; a script install can be `.cmd`.
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude"]
    } else {
        &["claude"]
    };
    std::env::split_paths(&path_var)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

/// Finds the `codex` executable the same way [`find_claude`] finds Claude's: the configured path
/// if there is one, else the first match on `PATH`. `None` when it is not there.
#[must_use]
pub fn find_codex(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    // The Codex CLI installs `codex.exe`; a script install can be `.cmd`.
    let names: &[&str] = if cfg!(windows) {
        &["codex.exe", "codex.cmd", "codex"]
    } else {
        &["codex"]
    };
    std::env::split_paths(&path_var)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

fn mode(
    id: &str,
    label: &str,
    icon: &str,
    color_tier: &str,
    description: Option<&str>,
) -> ProviderMode {
    ProviderMode {
        id: id.to_string(),
        label: label.to_string(),
        description: description.map(ToString::to_string),
        icon: icon.to_string(),
        color_tier: color_tier.to_string(),
    }
}

/// The permission modes a Claude agent offers, in the order the composer lists them.
///
/// One source of truth for both catalogs: the providers snapshot and every Claude agent's
/// `availableModes`, which is where the app's mode control reads from.
#[must_use]
pub fn claude_modes() -> Vec<ProviderMode> {
    vec![
        mode("plan", "Plan Mode", "ShieldEllipsis", "planning", None),
        mode("default", "Always Ask", "Shield", "safe", None),
        mode(
            "acceptEdits",
            "Accept File Edits",
            "ShieldPlus",
            "moderate",
            None,
        ),
        mode(
            "auto",
            "Auto mode",
            "ShieldCheck",
            "moderate",
            Some("Uses a model classifier to review permission prompts automatically"),
        ),
        mode(
            "bypassPermissions",
            "Bypass",
            "ShieldOff",
            "dangerous",
            None,
        ),
    ]
}

/// The permission modes a Codex agent offers, verbatim from the manifest.
#[must_use]
pub fn codex_modes() -> Vec<ProviderMode> {
    vec![
        mode(
            "auto",
            "Default Permissions",
            "Shield",
            "moderate",
            Some("Edit files and run commands with Codex's default approval flow."),
        ),
        mode(
            "auto-review",
            "Auto-review",
            "ShieldCheck",
            "moderate",
            Some(
                "Same workspace-write permissions as Default, but eligible `on-request` approvals are routed through the auto-reviewer subagent.",
            ),
        ),
        mode(
            "full-access",
            "Full Access",
            "ShieldOff",
            "dangerous",
            Some("Edit files, run commands, and access the network without additional prompts."),
        ),
    ]
}

fn model(id: &str, label: &str, is_default: bool) -> ProviderModel {
    let thinking_options = CLAUDE_THINKING_LEVELS
        .iter()
        .map(|(option_id, option_label, option_default)| ThinkingOption {
            id: (*option_id).to_string(),
            label: (*option_label).to_string(),
            is_default: *option_default,
        })
        .collect();
    ProviderModel {
        provider: CLAUDE.to_string(),
        id: id.to_string(),
        label: label.to_string(),
        description: label.to_string(),
        is_default,
        context_window_max_tokens: 1_000_000,
        thinking_options,
        default_thinking_option_id: "medium".to_string(),
    }
}

/// The Claude entry. `ready` only when the executable can be found.
#[must_use]
pub fn claude_entry(binary: Option<&Path>) -> ProviderEntry {
    let found = find_claude(binary);
    let (status, error) = match &found {
        Some(_) => (ProviderStatus::Ready, None),
        None => (
            ProviderStatus::Unavailable,
            Some(match binary {
                Some(path) => format!("the claude executable {} does not exist", path.display()),
                None => "the claude executable was not found on PATH".to_string(),
            }),
        ),
    };
    ProviderEntry {
        provider: CLAUDE.to_string(),
        status,
        enabled: true,
        error,
        label: "Claude".to_string(),
        description: "Anthropic's Claude Code, launched from the claude executable".to_string(),
        default_mode_id: Some(CLAUDE_DEFAULT_MODE.to_string()),
        modes: claude_modes(),
        models: vec![
            model("claude-sonnet-5-5", "Sonnet 5.5", true),
            model("claude-opus-5-5", "Opus 5.5", false),
            model("claude-fable-5-2", "Fable 5.2", false),
            model("claude-haiku-4-5", "Haiku 4.5", false),
        ],
    }
}

/// The Codex entry. `ready` only when the executable can be found; a failed probe is an empty
/// catalog, not an unavailable provider.
#[must_use]
pub fn codex_entry(binary: Option<&Path>, models: Vec<ProviderModel>) -> ProviderEntry {
    let found = find_codex(binary);
    let (status, error) = match &found {
        Some(_) => (ProviderStatus::Ready, None),
        None => (
            ProviderStatus::Unavailable,
            Some(match binary {
                Some(path) => format!("the codex executable {} does not exist", path.display()),
                None => "the codex executable was not found on PATH".to_string(),
            }),
        ),
    };
    ProviderEntry {
        provider: CODEX.to_string(),
        status,
        enabled: true,
        error,
        label: "Codex".to_string(),
        description:
            "OpenAI's Codex workspace agent with sandbox controls and optional network access"
                .to_string(),
        default_mode_id: Some(CODEX_DEFAULT_MODE.to_string()),
        modes: codex_modes(),
        models,
    }
}

/// Maps a `model/list` response to the composer's model catalog.
///
/// The mapping follows upstream `codex-app-server-agent.ts:8623-8698`: `id`, `displayName` ->
/// label, `description`, `isDefault`, `defaultReasoningEffort` and `supportedReasoningEfforts`.
/// Missing or malformed fields are tolerated: a row without an id is dropped, and the rest of
/// the catalog still maps.
#[must_use]
pub fn codex_models_from_catalog(catalog: &Value) -> Vec<ProviderModel> {
    let Some(data) = catalog.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    data.iter().filter_map(codex_model).collect()
}

fn codex_model(model: &Value) -> Option<ProviderModel> {
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())?;
    let display = model
        .get("displayName")
        .and_then(Value::as_str)
        .unwrap_or("");
    let label = codex_model_label(display, id);
    let description = model
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty())
        .map_or_else(|| label.clone(), ToString::to_string);
    let default_effort = model
        .get("defaultReasoningEffort")
        .and_then(Value::as_str)
        .and_then(normalized_effort);
    let thinking_options = codex_thinking_options(model, default_effort.as_deref());
    let default_thinking_option_id = default_effort
        .or_else(|| {
            thinking_options
                .iter()
                .find(|option| option.is_default)
                .map(|option| option.id.clone())
        })
        .or_else(|| thinking_options.first().map(|option| option.id.clone()))
        .unwrap_or_default();
    Some(ProviderModel {
        provider: CODEX.to_string(),
        id: id.to_string(),
        label,
        description,
        is_default: model
            .get("isDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        context_window_max_tokens: CODEX_CONTEXT_WINDOW_MAX_TOKENS,
        thinking_options,
        default_thinking_option_id,
    })
}

/// Upstream rewrites `gpt` to `GPT` on a word boundary and leaves the rest alone. A row without
/// a display name falls back to its id, so the composer never shows an empty label.
fn codex_model_label(display: &str, id: &str) -> String {
    let source = if display.trim().is_empty() {
        id
    } else {
        display
    };
    let chars: Vec<char> = source.chars().collect();
    let mut label = String::with_capacity(source.len());
    let mut index = 0;
    while index < chars.len() {
        let starts_word = index == 0 || !is_word_char(chars[index - 1]);
        let gpt = index + 3 <= chars.len()
            && chars[index].eq_ignore_ascii_case(&'g')
            && chars[index + 1].eq_ignore_ascii_case(&'p')
            && chars[index + 2].eq_ignore_ascii_case(&'t');
        let ends_word = index + 3 >= chars.len() || !is_word_char(chars[index + 3]);
        if starts_word && gpt && ends_word {
            label.push_str("GPT");
            index += 3;
        } else {
            label.push(chars[index]);
            index += 1;
        }
    }
    label
}

fn is_word_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

fn normalized_effort(effort: &str) -> Option<String> {
    let trimmed = effort.trim();
    (!trimmed.is_empty() && trimmed != "default").then(|| trimmed.to_string())
}

fn codex_thinking_options(model: &Value, default_effort: Option<&str>) -> Vec<ThinkingOption> {
    let mut options = Vec::new();
    let mut seen = HashSet::new();
    if let Some(entries) = model
        .get("supportedReasoningEfforts")
        .and_then(Value::as_array)
    {
        for entry in entries {
            let Some(id) = entry
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .and_then(normalized_effort)
            else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            options.push(ThinkingOption {
                id: id.clone(),
                label: id,
                is_default: false,
            });
        }
    }
    if let Some(default) = default_effort {
        if seen.insert(default.to_string()) {
            options.push(ThinkingOption {
                id: default.to_string(),
                label: default.to_string(),
                is_default: false,
            });
        }
    }
    for option in &mut options {
        option.is_default = default_effort == Some(option.id.as_str());
    }
    options
}

/// The cached catalog, probing a short-lived child only when the cache is empty or older than
/// [`CODEX_CATALOG_TTL`]. The probe is bounded by [`CODEX_PROBE_TIMEOUT`], so a snapshot can never
/// hang on a wedged child.
pub async fn codex_catalog(state: &Arc<DaemonState>) -> Vec<ProviderModel> {
    let Some(binary) = find_codex(state.codex_binary.as_deref()) else {
        return Vec::new();
    };
    let mut cache = state.codex_catalog.lock().await;
    if let Some(cached) = cache
        .as_ref()
        .filter(|cached| cached.fetched_at.elapsed() < CODEX_CATALOG_TTL)
    {
        return cached.models.clone();
    }
    let models = probe_catalog(&binary).await;
    *cache = Some(CachedCodexCatalog {
        models: models.clone(),
        fetched_at: Instant::now(),
    });
    models
}

async fn probe_catalog(binary: &Path) -> Vec<ProviderModel> {
    let outcome = tokio::time::timeout(CODEX_PROBE_TIMEOUT, async {
        let (connection, _events) = spawn_app_server(binary, &[], None, TransportConfig::default())
            .map_err(TransportError::from)?;
        let transport = connection.transport();
        transport.handshake().await?;
        let catalog = transport
            .request(MODEL_LIST_METHOD, serde_json::json!({}))
            .await?;
        connection.close().await;
        Ok::<_, TransportError>(catalog)
    })
    .await;
    match outcome {
        Ok(Ok(catalog)) => codex_models_from_catalog(&catalog),
        _ => Vec::new(),
    }
}

/// Both entries: Claude first, then Codex.
pub async fn entries(state: &Arc<DaemonState>) -> Vec<ProviderEntry> {
    let models = codex_catalog(state).await;
    vec![
        claude_entry(state.claude_binary.as_deref()),
        codex_entry(state.codex_binary.as_deref(), models),
    ]
}

/// Answers one `get_providers_snapshot_request`.
#[must_use]
pub fn snapshot(
    request: &GetProvidersSnapshotRequest,
    claude_binary: Option<&Path>,
    codex_binary: Option<&Path>,
    codex_models: Vec<ProviderModel>,
    generated_at: String,
) -> GetProvidersSnapshotResponse {
    GetProvidersSnapshotResponse {
        payload: ProvidersSnapshotPayload {
            request_id: request.request_id.clone(),
            cwd: request.cwd.clone(),
            entries: vec![
                claude_entry(claude_binary),
                codex_entry(codex_binary, codex_models),
            ],
            generated_at,
        },
    }
}

/// The snapshot as the message that answers the request.
pub async fn snapshot_message(
    state: &Arc<DaemonState>,
    request: &GetProvidersSnapshotRequest,
) -> paseo_proto::session::SessionMessage {
    use paseo_proto::session::{KnownMessage, SessionMessage};
    let models = codex_catalog(state).await;
    let response = snapshot(
        request,
        state.claude_binary.as_deref(),
        state.codex_binary.as_deref(),
        models,
        crate::state::now_rfc3339(),
    );
    SessionMessage::Known(KnownMessage::GetProvidersSnapshotResponse(Box::new(
        response,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch_binary(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "paseo-providers-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, b"stub").expect("write the stub binary");
        path
    }

    fn missing_binary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "paseo-providers-missing-{name}-{}",
            uuid::Uuid::new_v4().simple()
        ))
    }

    #[test]
    fn the_codex_modes_are_the_manifests_three() {
        let modes = codex_modes();
        let ids: Vec<&str> = modes.iter().map(|mode| mode.id.as_str()).collect();
        assert_eq!(ids, ["auto", "auto-review", "full-access"]);
        assert_eq!(modes[0].label, "Default Permissions");
        assert_eq!(modes[1].label, "Auto-review");
        assert_eq!(modes[2].label, "Full Access");
        assert_eq!(modes[2].color_tier, "dangerous");
        assert_eq!(CODEX_DEFAULT_MODE, "auto-review");
    }

    #[test]
    fn a_catalog_maps_models_thinking_and_defaults() {
        let catalog = json!({
            "data": [
                {
                    "id": "gpt-5.4",
                    "displayName": "gpt-5.4",
                    "description": "Frontier model",
                    "isDefault": true,
                    "defaultReasoningEffort": "medium",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low", "description": "Fast" },
                        { "reasoningEffort": "medium" }
                    ]
                },
                {
                    "id": "gpt-5.4-mini",
                    "displayName": "",
                    "defaultReasoningEffort": "high",
                    "supportedReasoningEfforts": [{ "reasoningEffort": "low" }]
                }
            ]
        });

        let models = codex_models_from_catalog(&catalog);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].provider, CODEX);
        assert_eq!(models[0].id, "gpt-5.4");
        assert_eq!(models[0].label, "GPT-5.4");
        assert_eq!(models[0].description, "Frontier model");
        assert!(models[0].is_default);
        assert_eq!(models[0].default_thinking_option_id, "medium");
        let thinking: Vec<&str> = models[0]
            .thinking_options
            .iter()
            .map(|option| option.id.as_str())
            .collect();
        assert_eq!(thinking, ["low", "medium"]);
        assert_eq!(
            models[0]
                .thinking_options
                .iter()
                .find(|option| option.is_default)
                .map(|option| option.id.as_str()),
            Some("medium")
        );

        // A blank display name falls back to the id (still word-capitalised), and the default
        // effort is added even when the provider did not list it.
        assert_eq!(models[1].label, "GPT-5.4-mini");
        let thinking: Vec<&str> = models[1]
            .thinking_options
            .iter()
            .map(|option| option.id.as_str())
            .collect();
        assert_eq!(thinking, ["low", "high"]);
        assert_eq!(models[1].default_thinking_option_id, "high");
    }

    #[test]
    fn a_catalog_tolerates_missing_fields_and_empty_data() {
        assert_eq!(codex_models_from_catalog(&json!({})), Vec::new());
        assert_eq!(
            codex_models_from_catalog(&json!({ "data": [] })),
            Vec::new()
        );
        assert_eq!(
            codex_models_from_catalog(&json!({ "data": "nope" })),
            Vec::new()
        );

        let sparse = codex_models_from_catalog(&json!({
            "data": [{ "id": "only-an-id" }, { "displayName": "no id" }]
        }));
        assert_eq!(sparse.len(), 1);
        assert_eq!(sparse[0].id, "only-an-id");
        assert_eq!(sparse[0].label, "only-an-id");
        assert!(!sparse[0].is_default);
        assert_eq!(sparse[0].thinking_options, Vec::new());
        assert_eq!(sparse[0].default_thinking_option_id, "");
    }

    #[test]
    fn the_codex_entry_is_ready_when_the_binary_exists() {
        let binary = scratch_binary("ready");
        let models = codex_models_from_catalog(&json!({ "data": [{ "id": "gpt-5.4" }] }));
        let entry = codex_entry(Some(&binary), models);
        let _ = std::fs::remove_file(&binary);

        assert_eq!(entry.provider, CODEX);
        assert_eq!(entry.status, ProviderStatus::Ready);
        assert!(entry.error.is_none());
        assert_eq!(entry.label, "Codex");
        assert_eq!(entry.default_mode_id.as_deref(), Some("auto-review"));
        assert_eq!(entry.modes.len(), 3);
        assert_eq!(entry.models.len(), 1);
    }

    #[test]
    fn the_codex_entry_is_unavailable_without_the_binary() {
        let missing = missing_binary("absent");
        let entry = codex_entry(Some(&missing), Vec::new());
        assert_eq!(entry.status, ProviderStatus::Unavailable);
        let error = entry.error.expect("a reason");
        assert!(error.contains("does not exist"), "{error}");
        assert_eq!(entry.models, Vec::new());
    }
}
