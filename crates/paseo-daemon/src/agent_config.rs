//! Changing an agent's permission mode, model, thinking level or whole config bundle from the app.
//!
//! The change is written to the record under the same lock as every other write, announced to
//! the directory subscribers and used by the next turn's `claude` process, which this daemon
//! launches with `--permission-mode`, `--model` and `--effort` fixed at start.
//!
//! A turn already running keeps the mode, model and thinking level it started with. Upstream
//! applies the change to its live session over the SDK control channel, but a live switch to
//! `bypassPermissions` would need `--allow-dangerously-skip-permissions`, which this daemon passes
//! only for an agent created in that mode.
//!
//! Unlike upstream, a bundle is validated as a whole before anything is written: a refused bundle
//! leaves the agent exactly as it was, where upstream can leave its earlier steps applied.

use std::collections::BTreeMap;
use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_proto::agent_config::{
    AgentActionPayload, AgentConfigApply, AgentConfigApplyRequest, AgentConfigApplyResponse,
    AgentProviderNotice, SetAgentFeatureRequest, SetAgentFeatureResponse, SetAgentModeRequest,
    SetAgentModeResponse, SetAgentModelRequest, SetAgentModelResponse, SetAgentThinkingRequest,
    SetAgentThinkingResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use serde_json::Value;

use crate::providers::{self, CLAUDE, CLAUDE_MODES, CODEX, CODEX_MODES};
use crate::records::update_agent;
use crate::state::{now_rfc3339, DaemonState};

/// What the app is told when a thinking change has to wait for the next turn.
const THINKING_APPLIES_NEXT_TURN: &str = "Thinking level applies next turn";

/// What the app is told when it patches provider options, which this daemon cannot enact.
const OPTIONS_NOT_SUPPORTED: &str = "Provider options are not supported by this daemon";

async fn find_agent(state: &Arc<DaemonState>, agent_id: &str) -> Option<StoredAgent> {
    state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
}

/// The body both answers share: the ids echoed back, and the error that stopped the change.
fn answer(request_id: &str, agent_id: &str, error: Option<String>) -> AgentActionPayload {
    AgentActionPayload {
        request_id: request_id.to_string(),
        agent_id: agent_id.to_string(),
        accepted: error.is_none(),
        error,
        notice: None,
    }
}

/// The checks every change of this family shares: the agent exists and this daemon drives it.
async fn check(state: &Arc<DaemonState>, agent_id: &str) -> Result<StoredAgent, String> {
    let agent = find_agent(state, agent_id)
        .await
        .ok_or_else(|| format!("Agent not found: {agent_id}"))?;
    if agent.provider != CLAUDE && agent.provider != CODEX {
        return Err(format!("Unsupported provider: {}", agent.provider));
    }
    Ok(agent)
}

/// The modes one provider accepts, and the name its errors use.
fn valid_modes(provider: &str) -> (&'static [&'static str], &'static str) {
    if provider == CODEX {
        (&CODEX_MODES, "Codex")
    } else {
        (&CLAUDE_MODES, "Claude")
    }
}

/// Why a mode id cannot be stored, or `None` when it can.
fn invalid_mode(provider: &str, mode_id: &str) -> Option<String> {
    let (valid, name) = valid_modes(provider);
    (!valid.contains(&mode_id)).then(|| {
        format!(
            "Invalid mode '{mode_id}' for {name} provider. Valid modes: {}",
            valid.join(", ")
        )
    })
}

/// Why a thinking option id cannot be stored, or `None` when it can.
///
/// Codex's catalog is dynamic and not loaded when a setting is written, so any non-empty id is
/// accepted; the provider rejects an unknown one at the next turn.
fn invalid_thinking(provider: &str, option_id: &str) -> Option<String> {
    if provider == CODEX {
        // The catalog is dynamic; an unknown id is rejected by the app-server at turn start, and a
        // blank or `default` value clears the level (upstream `codex-app-server-agent.ts:424-426`).
        return None;
    }
    let valid = providers::claude_thinking_option_ids();
    (!valid.contains(&option_id)).then(|| {
        format!(
            "Invalid thinking option '{option_id}' for Claude provider. Valid options: {}",
            valid.join(", ")
        )
    })
}

/// Writes the mode to the record, and to the last mode the app is shown. The agent was checked a
/// moment ago, so a miss means it was removed in between.
pub(crate) async fn store_mode(
    state: &Arc<DaemonState>,
    agent_id: &str,
    mode_id: &str,
) -> Result<(), String> {
    let mode = mode_id.to_string();
    let updated = update_agent(state, agent_id, |agent| {
        agent.last_mode_id = Some(mode.clone());
        agent.config.mode_id = Some(mode);
        agent.updated_at = now_rfc3339();
    })
    .await;
    updated
        .map(|_applied| ())
        .ok_or_else(|| format!("Agent not found: {agent_id}"))
}

async fn apply_mode(state: &Arc<DaemonState>, request: &SetAgentModeRequest) -> Result<(), String> {
    let agent = check(state, &request.agent_id).await?;
    if let Some(error) = invalid_mode(&agent.provider, &request.mode_id) {
        return Err(error);
    }
    store_mode(state, &request.agent_id, &request.mode_id).await
}

/// A model id that is empty or only whitespace clears the agent's model, as upstream does.
fn normalized_model(model_id: Option<&str>) -> Option<String> {
    model_id
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
}

/// A thinking id, trimmed; a blank one and Codex's literal `default` clear the level like upstream
/// (`codex-app-server-agent.ts:417-428`).
pub(crate) fn normalized_thinking(provider: &str, option_id: &str) -> Option<String> {
    let option = option_id.trim();
    if option.is_empty() || (provider == CODEX && option == "default") {
        return None;
    }
    Some(option.to_string())
}

async fn apply_model(
    state: &Arc<DaemonState>,
    request: &SetAgentModelRequest,
) -> Result<(), String> {
    check(state, &request.agent_id).await?;
    let model = normalized_model(request.model_id.as_deref());
    let updated = update_agent(state, &request.agent_id, |agent| {
        agent.config.model.clone_from(&model);
        agent.updated_at = now_rfc3339();
    })
    .await;
    updated
        .map(|_applied| ())
        .ok_or_else(|| format!("Agent not found: {}", request.agent_id))
}

/// Whether a turn is running for this agent, which is what makes a setting wait for the next one.
fn turn_active(state: &DaemonState, agent_id: &str) -> bool {
    state
        .turns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(agent_id)
}

/// The notice a change carries when a turn is already running.
fn deferred_notice(state: &DaemonState, agent_id: &str) -> Option<AgentProviderNotice> {
    turn_active(state, agent_id).then(|| AgentProviderNotice::Warning {
        message: THINKING_APPLIES_NEXT_TURN.to_string(),
    })
}

/// Answers one `set_agent_mode_request`.
pub async fn set_mode(state: &Arc<DaemonState>, request: &SetAgentModeRequest) -> SessionMessage {
    let error = apply_mode(state, request).await.err();
    SessionMessage::Known(KnownMessage::SetAgentModeResponse(SetAgentModeResponse {
        payload: answer(&request.request_id, &request.agent_id, error),
    }))
}

/// Answers one `set_agent_model_request`.
pub async fn set_model(state: &Arc<DaemonState>, request: &SetAgentModelRequest) -> SessionMessage {
    let error = apply_model(state, request).await.err();
    SessionMessage::Known(KnownMessage::SetAgentModelResponse(SetAgentModelResponse {
        payload: answer(&request.request_id, &request.agent_id, error),
    }))
}

/// Stores the thinking option, or clears it when the request sends `null`.
async fn apply_thinking(
    state: &Arc<DaemonState>,
    request: &SetAgentThinkingRequest,
) -> Result<(), String> {
    let agent = check(state, &request.agent_id).await?;
    let thinking = request.thinking_option_id.clone();
    if let Some(error) = thinking
        .as_deref()
        .and_then(|option| invalid_thinking(&agent.provider, option))
    {
        return Err(error);
    }
    let thinking = thinking.and_then(|option| normalized_thinking(&agent.provider, &option));
    let updated = update_agent(state, &request.agent_id, |agent| {
        agent.config.thinking_option_id.clone_from(&thinking);
        agent.updated_at = now_rfc3339();
    })
    .await;
    updated
        .map(|_applied| ())
        .ok_or_else(|| format!("Agent not found: {}", request.agent_id))
}

/// Answers one `set_agent_thinking_request`.
pub async fn set_thinking(
    state: &Arc<DaemonState>,
    request: &SetAgentThinkingRequest,
) -> SessionMessage {
    let error = apply_thinking(state, request).await.err();
    let mut payload = answer(&request.request_id, &request.agent_id, error);
    if payload.accepted {
        // A running turn keeps the level it started with, so the app is told when it will land.
        payload.notice = deferred_notice(state, &request.agent_id);
    }
    SessionMessage::Known(KnownMessage::SetAgentThinkingResponse(
        SetAgentThinkingResponse { payload },
    ))
}

/// Whether the bundle carries a provider-options patch of any kind.
fn patches_options(config: &AgentConfigApply) -> bool {
    let non_empty = |entries: &Option<BTreeMap<String, Value>>| {
        entries.as_ref().is_some_and(|entries| !entries.is_empty())
    };
    non_empty(&config.options) || non_empty(&config.feature_values)
}

/// Validates the whole bundle and applies it in upstream's order, or writes nothing.
///
/// Model first, then mode, then thinking: the order upstream uses, because a thinking option only
/// means something against the model that offers it.
async fn apply_bundle(
    state: &Arc<DaemonState>,
    request: &AgentConfigApplyRequest,
) -> Result<Option<AgentProviderNotice>, String> {
    let agent = check(state, &request.agent_id).await?;
    let config = &request.config;
    if patches_options(config) {
        return Err(OPTIONS_NOT_SUPPORTED.to_string());
    }
    if let Some(error) = config
        .mode_id
        .as_deref()
        .and_then(|mode| invalid_mode(&agent.provider, mode))
    {
        return Err(error);
    }
    let thinking = config.thinking_option_id.clone();
    if let Some(error) = thinking
        .as_ref()
        .and_then(Option::as_deref)
        .and_then(|option| invalid_thinking(&agent.provider, option))
    {
        return Err(error);
    }
    let thinking = thinking
        .map(|inner| inner.and_then(|option| normalized_thinking(&agent.provider, &option)));
    let model = config
        .model_id
        .as_ref()
        .map(|model| normalized_model(model.as_deref()));
    let mode = config.mode_id.clone();

    let updated = update_agent(state, &request.agent_id, |agent| {
        if let Some(model) = &model {
            agent.config.model.clone_from(model);
        }
        if let Some(mode) = &mode {
            agent.last_mode_id = Some(mode.clone());
            agent.config.mode_id = Some(mode.clone());
        }
        if let Some(thinking) = &thinking {
            agent.config.thinking_option_id.clone_from(thinking);
        }
        agent.updated_at = now_rfc3339();
    })
    .await;
    updated
        .map(|_applied| ())
        .ok_or_else(|| format!("Agent not found: {}", request.agent_id))?;

    // A running turn keeps the level it started with, so the app is told when it will land.
    Ok(thinking.and_then(|_| deferred_notice(state, &request.agent_id)))
}

/// Answers one `set_agent_feature_request` with a refusal, after the checks the family shares.
///
/// A Claude feature reaches the provider as an SDK flag setting, and this daemon starts a fresh
/// `claude` process per turn with no flag for either advertised feature. Accepting the value would
/// claim state the app cannot see, so the answer is negative but present: the client matches it by
/// request id and would otherwise wait for an answer that never comes.
pub async fn set_feature(
    state: &Arc<DaemonState>,
    request: &SetAgentFeatureRequest,
) -> SessionMessage {
    let error = match check(state, &request.agent_id).await {
        Ok(_) => Some(format!(
            "Feature '{}' is not supported by this daemon",
            request.feature_id
        )),
        Err(error) => Some(error),
    };
    SessionMessage::Known(KnownMessage::SetAgentFeatureResponse(
        SetAgentFeatureResponse {
            payload: answer(&request.request_id, &request.agent_id, error),
        },
    ))
}

/// Answers one `agent.config.apply.request`.
pub async fn apply_config(
    state: &Arc<DaemonState>,
    request: &AgentConfigApplyRequest,
) -> SessionMessage {
    let outcome = apply_bundle(state, request).await;
    let (error, notice) = match outcome {
        Ok(notice) => (None, notice),
        Err(error) => (Some(error), None),
    };
    let mut payload = answer(&request.request_id, &request.agent_id, error);
    payload.notice = notice;
    SessionMessage::Known(KnownMessage::AgentConfigApplyResponse(
        AgentConfigApplyResponse { payload },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_model_resets_to_the_provider_default() {
        assert_eq!(normalized_model(None), None);
        assert_eq!(normalized_model(Some("")), None);
        assert_eq!(normalized_model(Some("   ")), None);
    }

    #[test]
    fn a_model_is_trimmed_and_kept() {
        assert_eq!(
            normalized_model(Some(" claude-opus-5-5 ")),
            Some("claude-opus-5-5".to_string())
        );
    }

    #[test]
    fn codex_modes_are_validated_against_the_codex_catalog() {
        assert!(invalid_mode(CODEX, "auto").is_none());
        assert!(invalid_mode(CODEX, "auto-review").is_none());
        assert!(invalid_mode(CODEX, "full-access").is_none());

        let error = invalid_mode(CODEX, "plan").expect("plan is a Claude-only mode");
        assert!(error.contains("Codex"), "{error}");
        assert!(!error.contains("Claude"), "{error}");
    }

    #[test]
    fn codex_accepts_any_non_empty_thinking_option() {
        assert!(invalid_thinking(CODEX, "high").is_none());
        assert!(invalid_thinking(CODEX, "whatever-the-model-said").is_none());
        assert!(invalid_thinking(CODEX, "   ").is_none());
    }

    #[test]
    fn codex_thinking_is_trimmed_and_default_clears_it() {
        assert_eq!(
            normalized_thinking(CODEX, "  high "),
            Some("high".to_string())
        );
        assert_eq!(normalized_thinking(CODEX, "default"), None);
        assert_eq!(normalized_thinking(CODEX, "   "), None);
        assert_eq!(
            normalized_thinking(CODEX, "DEFAULT"),
            Some("DEFAULT".into())
        );
        assert_eq!(
            normalized_thinking(CLAUDE, "default"),
            Some("default".into())
        );
    }

    #[test]
    fn claude_mode_errors_keep_their_wording() {
        assert_eq!(
            invalid_mode(CLAUDE, "nope").as_deref(),
            Some(
                "Invalid mode 'nope' for Claude provider. Valid modes: plan, default, acceptEdits, auto, bypassPermissions"
            )
        );
    }
}
