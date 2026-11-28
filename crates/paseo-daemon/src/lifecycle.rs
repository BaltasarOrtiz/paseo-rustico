//! Creating an agent, messaging it and cancelling its turn.

use std::path::Path;
use std::sync::Arc;

use paseo_model::agent::{AgentConfig, AgentStatus, StoredAgent};
use paseo_proto::lifecycle::{
    CancelAgentPayload, CancelAgentRequest, CancelAgentResponse, CreateAgentRequest,
    SendAgentMessagePayload, SendAgentMessageRequest, SendAgentMessageResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::status::{StatusMessage, StatusPayload};

use crate::providers::{self, CLAUDE, CLAUDE_DEFAULT_MODE, CLAUDE_MODES};
use crate::records::{discard_agent, insert_agent};
use crate::runner::{cancel_turn, start_turn, StartError};
use crate::state::{now_rfc3339, DaemonState};
use crate::ws::agent_snapshot;

/// The longest provisional title, in characters.
const TITLE_LIMIT: usize = 60;

fn failed(request_id: &str, error: impl Into<String>) -> SessionMessage {
    SessionMessage::Known(KnownMessage::Status(StatusMessage {
        payload: StatusPayload::AgentCreateFailed {
            request_id: request_id.to_string(),
            error: error.into(),
        },
    }))
}

/// The title an agent gets from its first prompt: the first non-empty line, whitespace
/// collapsed, cut to [`TITLE_LIMIT`] characters.
fn provisional_title(prompt: &str) -> Option<String> {
    let line = prompt.lines().find(|line| !line.trim().is_empty())?;
    let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(collapsed.chars().take(TITLE_LIMIT).collect())
}

/// What a create request must satisfy before anything is written: the workspace it belongs to
/// and the permission mode it starts in.
async fn validate(
    state: &Arc<DaemonState>,
    request: &CreateAgentRequest,
) -> Result<(String, String), String> {
    let config = &request.config;
    if config.provider != CLAUDE {
        return Err(format!("Unsupported provider: {}", config.provider));
    }
    if !Path::new(&config.cwd).is_dir() {
        return Err(format!("Working directory does not exist: {}", config.cwd));
    }
    let workspace_id = {
        let workspaces = state.workspaces.read().await;
        let found = match request.workspace_id.as_deref() {
            Some(id) => workspaces
                .iter()
                .find(|workspace| workspace.workspace_id == id)
                .ok_or_else(|| format!("Workspace not found: {id}"))?,
            None => workspaces
                .iter()
                .find(|workspace| workspace.cwd == config.cwd)
                .ok_or_else(|| "A workspaceId is required".to_string())?,
        };
        found.workspace_id.clone()
    };
    let mode = config
        .mode_id
        .clone()
        .unwrap_or_else(|| CLAUDE_DEFAULT_MODE.to_string());
    if !CLAUDE_MODES.contains(&mode.as_str()) {
        return Err(format!("Unknown mode: {mode}"));
    }
    if providers::find_claude(state.claude_binary.as_deref()).is_none() {
        return Err(StartError::MissingBinary.to_string());
    }
    Ok((workspace_id, mode))
}

/// The record of a new agent: idle, with no session until Claude Code reports one.
fn new_record(
    request: &CreateAgentRequest,
    workspace_id: String,
    mode: String,
    prompt: Option<&str>,
) -> StoredAgent {
    let config = &request.config;
    let now = now_rfc3339();
    StoredAgent {
        id: uuid::Uuid::new_v4().to_string(),
        provider: CLAUDE.to_string(),
        cwd: config.cwd.clone(),
        workspace_id: Some(workspace_id),
        created_at: now.clone(),
        updated_at: now.clone(),
        last_activity_at: Some(now),
        last_user_message_at: None,
        title: config
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .or_else(|| prompt.and_then(provisional_title)),
        labels: request.labels.clone(),
        metadata: serde_json::Map::new(),
        last_status: AgentStatus::Idle,
        resume_on_startup: None,
        last_mode_id: Some(mode.clone()),
        config: AgentConfig {
            mode_id: Some(mode),
            model: config.model.clone().filter(|model| !model.is_empty()),
            thinking_option_id: config.thinking_option_id.clone(),
        },
        launch_env: None,
        runtime_info: None,
        controls: None,
        features: None,
        persistence: None,
        session_metrics: None,
        last_error: None,
        requires_attention: false,
        attention_reason: None,
        attention_timestamp: None,
        internal: false,
        background: request.background == Some(true),
        archived_at: None,
        owner: None,
        active_turn: None,
        pending_permissions: Vec::new(),
    }
}

/// Answers `create_agent_request`: validates, writes the record, lists the agent and, with a
/// first prompt, starts its first turn before answering.
pub async fn create_agent(
    state: &Arc<DaemonState>,
    request: &CreateAgentRequest,
) -> SessionMessage {
    let request_id = request.request_id.as_str();
    let (workspace_id, mode) = match validate(state, request).await {
        Ok(checked) => checked,
        Err(error) => return failed(request_id, error),
    };

    let prompt = request
        .initial_prompt
        .as_deref()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty());
    let agent = new_record(request, workspace_id, mode, prompt);
    let agent_id = agent.id.clone();
    if let Err(error) = insert_agent(state, agent).await {
        return failed(request_id, format!("Could not store the agent: {error}"));
    }

    if let Some(prompt) = prompt {
        if let Err(error) = start_turn(state, &agent_id, prompt).await {
            // An agent that never ran is not worth keeping.
            discard_agent(state, &agent_id).await;
            return failed(request_id, error.to_string());
        }
        state.remember_client_message(&agent_id, prompt, request.client_message_id.as_deref());
    }

    let Some(created) = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
    else {
        return failed(
            request_id,
            "The agent disappeared while it was being created",
        );
    };
    SessionMessage::Known(KnownMessage::Status(StatusMessage {
        payload: StatusPayload::AgentCreated {
            agent_id,
            request_id: request_id.to_string(),
            agent: Box::new(agent_snapshot(&created)),
        },
    }))
}

fn send_answer(request: &SendAgentMessageRequest, error: Option<String>) -> SessionMessage {
    SessionMessage::Known(KnownMessage::SendAgentMessageResponse(
        SendAgentMessageResponse {
            payload: SendAgentMessagePayload {
                request_id: request.request_id.clone(),
                agent_id: request.agent_id.clone(),
                accepted: error.is_none(),
                error,
            },
        },
    ))
}

/// Answers `send_agent_message_request`: starts a turn, once per message id.
pub async fn send_message(
    state: &Arc<DaemonState>,
    request: &SendAgentMessageRequest,
) -> SessionMessage {
    let receipt = request
        .message_id
        .as_ref()
        .map(|message_id| format!("{}:{message_id}", request.agent_id));
    if let Some(receipt) = &receipt {
        let first = state
            .message_receipts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(receipt.clone());
        if !first {
            // The same message again: acknowledged, never run twice.
            return send_answer(request, None);
        }
    }

    let mut started = start_turn(state, &request.agent_id, request.text.trim()).await;
    if started == Err(StartError::Busy)
        && request.active_turn_behavior.as_deref() == Some("interrupt")
    {
        cancel_turn(state, &request.agent_id).await;
        started = start_turn(state, &request.agent_id, request.text.trim()).await;
    }

    match started {
        Ok(_) => {
            state.remember_client_message(
                &request.agent_id,
                request.text.trim(),
                request.message_id.as_deref(),
            );
            send_answer(request, None)
        }
        Err(error) => {
            // A message that did not start can be sent again.
            if let Some(receipt) = &receipt {
                state
                    .message_receipts
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(receipt);
            }
            let text = match error {
                StartError::UnknownAgent => format!("Agent not found: {}", request.agent_id),
                other => other.to_string(),
            };
            send_answer(request, Some(text))
        }
    }
}

/// Answers `cancel_agent_request`: ends the turn if there is one and reports the agent.
pub async fn cancel_agent(
    state: &Arc<DaemonState>,
    request: &CancelAgentRequest,
) -> SessionMessage {
    cancel_turn(state, &request.agent_id).await;
    let agent = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == request.agent_id)
        .cloned();
    let error = agent
        .is_none()
        .then(|| format!("Agent not found: {}", request.agent_id));
    SessionMessage::Known(KnownMessage::CancelAgentResponse(Box::new(
        CancelAgentResponse {
            payload: CancelAgentPayload {
                request_id: request.request_id.clone(),
                agent_id: request.agent_id.clone(),
                agent: agent.as_ref().map(|agent| Box::new(agent_snapshot(agent))),
                error,
            },
        },
    )))
}
