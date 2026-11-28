//! Changing an agent's permission mode, model or thinking level from the app.
//!
//! The change is written to the record under the same lock as every other write, announced to
//! the directory subscribers and used by the next turn's `claude` process, which this daemon
//! launches with `--permission-mode`, `--model` and `--effort` fixed at start.
//!
//! A turn already running keeps the mode, model and thinking level it started with. Upstream
//! applies the change to its live session over the SDK control channel, but a live switch to
//! `bypassPermissions` would need `--allow-dangerously-skip-permissions`, which this daemon passes
//! only for an agent created in that mode.

use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_proto::agent_config::{
    AgentActionPayload, AgentProviderNotice, SetAgentModeRequest, SetAgentModeResponse,
    SetAgentModelRequest, SetAgentModelResponse, SetAgentThinkingRequest, SetAgentThinkingResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::providers::{CLAUDE, CLAUDE_MODES, CLAUDE_THINKING_LEVELS};
use crate::records::update_agent;
use crate::state::{now_rfc3339, DaemonState};

/// What the app is told when a thinking change has to wait for the next turn.
const THINKING_APPLIES_NEXT_TURN: &str = "Thinking level applies next turn";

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
    if agent.provider != CLAUDE {
        return Err(format!("Unsupported provider: {}", agent.provider));
    }
    Ok(agent)
}

/// Writes the mode to the record. The agent was checked a moment ago, so a miss means it was
/// removed in between.
async fn store_mode(state: &Arc<DaemonState>, agent_id: &str, mode_id: &str) -> Result<(), String> {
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
    check(state, &request.agent_id).await?;
    if !CLAUDE_MODES.contains(&request.mode_id.as_str()) {
        return Err(format!(
            "Invalid mode '{}' for Claude provider. Valid modes: {}",
            request.mode_id,
            CLAUDE_MODES.join(", ")
        ));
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
    check(state, &request.agent_id).await?;
    let thinking = request.thinking_option_id.clone();
    if let Some(id) = thinking.as_deref() {
        let valid = CLAUDE_THINKING_LEVELS
            .iter()
            .any(|(known, _, _)| *known == id);
        if !valid {
            return Err(format!(
                "Invalid thinking option '{id}' for Claude provider. Valid options: {}",
                CLAUDE_THINKING_LEVELS
                    .iter()
                    .map(|(known, _, _)| *known)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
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
}
