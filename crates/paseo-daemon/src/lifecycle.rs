//! Creating an agent, messaging it and cancelling its turn.

use std::path::Path;
use std::sync::Arc;

use paseo_model::agent::{AgentConfig, AgentStatus, McpToolRef, StoredAgent, ToolPolicy};
use paseo_proto::lifecycle::{
    CancelAgentPayload, CancelAgentRequest, CancelAgentResponse, CreateAgentRequest,
    SendAgentMessagePayload, SendAgentMessageRequest, SendAgentMessageResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::status::{StatusMessage, StatusPayload};

use crate::providers::{
    self, CLAUDE, CLAUDE_DEFAULT_MODE, CLAUDE_MODES, CODEX, CODEX_DEFAULT_MODE, CODEX_MODES,
};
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

/// The validated fields needed to construct a new [`StoredAgent`].
struct ValidatedCreate {
    workspace_id: String,
    mode: String,
    tool_policy: Option<ToolPolicy>,
}

/// Validates and trims `toolPolicy.preapproved` entries, mirroring upstream
/// `packages/protocol/src/messages.ts:546-558` (`.trim().min(1)` on `server` and `tool`).
fn normalize_tool_policy(policy: Option<&ToolPolicy>) -> Result<Option<ToolPolicy>, String> {
    let Some(policy) = policy else {
        return Ok(None);
    };
    let mut preapproved = Vec::with_capacity(policy.preapproved.len());
    for grant in &policy.preapproved {
        let server = grant.server.trim();
        if server.is_empty() {
            return Err("Invalid toolPolicy: grant server must not be empty".to_string());
        }
        if !crate::tools::policy::is_valid_mcp_grant_name(server) {
            return Err(
                "Invalid toolPolicy: grant server may only contain ASCII letters, digits, '_', '-', and '.' (no commas, wildcards, whitespace, or rule syntax)"
                    .to_string(),
            );
        }
        let tool = grant.tool.trim();
        if tool.is_empty() {
            return Err("Invalid toolPolicy: grant tool must not be empty".to_string());
        }
        if !crate::tools::policy::is_valid_mcp_grant_name(tool) {
            return Err(
                "Invalid toolPolicy: grant tool may only contain ASCII letters, digits, '_', '-', and '.' (no commas, wildcards, whitespace, or rule syntax)"
                    .to_string(),
            );
        }
        preapproved.push(McpToolRef {
            kind: grant.kind,
            server: server.to_string(),
            tool: tool.to_string(),
        });
    }
    Ok(Some(ToolPolicy { preapproved }))
}

/// The default mode and the modes one provider accepts, or `None` when this daemon cannot drive
/// it.
fn mode_catalog(provider: &str) -> Option<(&'static str, &'static [&'static str])> {
    match provider {
        CLAUDE => Some((CLAUDE_DEFAULT_MODE, &CLAUDE_MODES)),
        CODEX => Some((CODEX_DEFAULT_MODE, &CODEX_MODES)),
        _ => None,
    }
}

/// What a create request must satisfy before anything is written: the workspace it belongs to,
/// the permission mode it starts in, and its normalized tool policy.
async fn validate(
    state: &Arc<DaemonState>,
    request: &CreateAgentRequest,
) -> Result<ValidatedCreate, String> {
    let config = &request.config;
    let Some((default_mode, modes)) = mode_catalog(&config.provider) else {
        return Err(format!("Unsupported provider: {}", config.provider));
    };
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
        .unwrap_or_else(|| default_mode.to_string());
    if !modes.contains(&mode.as_str()) {
        return Err(format!("Unknown mode: {mode}"));
    }
    let tool_policy = normalize_tool_policy(config.tool_policy.as_ref())?;
    if config.provider == CLAUDE {
        if providers::find_claude(state.claude_binary.as_deref()).is_none() {
            return Err(StartError::MissingBinary.to_string());
        }
    } else if providers::find_codex(state.codex_binary.as_deref()).is_none() {
        return Err(
            "The codex executable was not found. Install Codex or set PASEO_CODEX_BINARY"
                .to_string(),
        );
    }
    Ok(ValidatedCreate {
        workspace_id,
        mode,
        tool_policy,
    })
}

/// The record of a new agent: idle, with no session until Claude Code reports one.
fn new_record(
    request: &CreateAgentRequest,
    validated: ValidatedCreate,
    prompt: Option<&str>,
) -> StoredAgent {
    let config = &request.config;
    let now = now_rfc3339();
    StoredAgent {
        id: uuid::Uuid::new_v4().to_string(),
        provider: config.provider.clone(),
        cwd: config.cwd.clone(),
        workspace_id: Some(validated.workspace_id),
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
        last_mode_id: Some(validated.mode.clone()),
        config: AgentConfig {
            mode_id: Some(validated.mode),
            model: config.model.clone().filter(|model| !model.is_empty()),
            thinking_option_id: config.thinking_option_id.as_deref().and_then(|option| {
                crate::agent_config::normalized_thinking(&config.provider, option)
            }),
            tool_policy: validated.tool_policy,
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
    let validated = match validate(state, request).await {
        Ok(checked) => checked,
        Err(error) => return failed(request_id, error),
    };

    let prompt = request
        .initial_prompt
        .as_deref()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty());
    let agent = new_record(request, validated, prompt);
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use paseo_model::agent::{McpToolKind, McpToolRef, ToolPolicy};
    use paseo_model::workspace::Workspace;
    use paseo_proto::lifecycle::CreateAgentConfig;
    use paseo_store::{DaemonConfig, PaseoHome};
    use serde_json::{json, Value};

    use super::*;
    use crate::records::record_path;

    struct Scratch {
        root: PathBuf,
        state: Arc<DaemonState>,
        cwd: String,
    }

    impl Scratch {
        async fn new() -> Self {
            Self::new_configured(false).await
        }

        async fn new_with_codex() -> Self {
            Self::new_configured(true).await
        }

        async fn new_configured(codex: bool) -> Self {
            let root =
                std::env::temp_dir().join(format!("paseo-lifecycle-{}", uuid::Uuid::new_v4()));
            let home_root = root.join("home");
            let work_dir = root.join("work");
            let claude_bin = root.join("fake-claude");
            let codex_bin = root.join("fake-codex");
            std::fs::create_dir_all(&work_dir).expect("create scratch work dir");
            std::fs::write(&claude_bin, b"stub").expect("create stub binary");
            if codex {
                std::fs::write(&codex_bin, b"stub").expect("create codex stub binary");
            }

            let cwd = work_dir.to_string_lossy().into_owned();
            let state = if codex {
                DaemonState::new_with_codex(
                    PaseoHome::at(home_root),
                    DaemonConfig::default(),
                    "127.0.0.1:0".to_string(),
                    None,
                    Some(root.join("claude-config")),
                    Some(claude_bin),
                    Some(codex_bin),
                )
            } else {
                DaemonState::new(
                    PaseoHome::at(home_root),
                    DaemonConfig::default(),
                    "127.0.0.1:0".to_string(),
                    None,
                    Some(root.join("claude-config")),
                    Some(claude_bin),
                )
            };
            let workspace: Workspace = serde_json::from_value(json!({
                "workspaceId": "wks_1",
                "projectId": "prj_1",
                "cwd": cwd,
                "kind": "directory",
                "displayName": "work",
                "createdAt": "2026-11-28T00:00:00Z",
                "updatedAt": "2026-11-28T00:00:00Z",
                "archivedAt": null,
            }))
            .expect("workspace");
            state.workspaces.write().await.push(workspace);
            Self { root, state, cwd }
        }

        fn request(&self, tool_policy: Option<ToolPolicy>) -> CreateAgentRequest {
            CreateAgentRequest {
                request_id: "req-1".to_string(),
                config: CreateAgentConfig {
                    provider: CLAUDE.to_string(),
                    cwd: self.cwd.clone(),
                    mode_id: None,
                    model: None,
                    thinking_option_id: None,
                    title: Some("Policy agent".to_string()),
                    tool_policy,
                },
                workspace_id: Some("wks_1".to_string()),
                initial_prompt: None,
                client_message_id: None,
                labels: BTreeMap::new(),
                background: None,
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn create_agent_trims_and_persists_tool_policy_and_omits_it_from_snapshot() {
        let scratch = Scratch::new().await;
        let request = scratch.request(Some(ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "  paseo  ".to_string(),
                tool: "\tlist_workspaces\n".to_string(),
            }],
        }));

        let answer = create_agent(&scratch.state, &request).await;
        let (agent_id, snapshot) = match answer {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload:
                    StatusPayload::AgentCreated {
                        agent_id, agent, ..
                    },
            })) => (agent_id, agent),
            other => panic!("expected AgentCreated, got {other:?}"),
        };

        // Upstream AgentSnapshotPayloadSchema does not expose toolPolicy.
        let snapshot_json = serde_json::to_value(&snapshot).expect("serialize snapshot");
        assert!(
            snapshot_json.get("toolPolicy").is_none(),
            "snapshot must not contain toolPolicy: {snapshot_json}"
        );

        let expected = ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "paseo".to_string(),
                tool: "list_workspaces".to_string(),
            }],
        };

        let in_memory = scratch
            .state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == agent_id)
            .cloned()
            .expect("agent in memory");
        assert_eq!(in_memory.config.tool_policy, Some(expected.clone()));

        let path = record_path(&scratch.state.home, &in_memory);
        let raw = std::fs::read_to_string(&path).expect("read record");
        let on_disk_json: Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(
            on_disk_json["config"]["toolPolicy"],
            json!({
                "preapproved": [
                    { "kind": "mcp", "server": "paseo", "tool": "list_workspaces" }
                ]
            })
        );

        let reloaded: StoredAgent = serde_json::from_str(&raw).expect("reload stored agent");
        assert_eq!(reloaded.config.tool_policy, Some(expected));
    }

    #[tokio::test]
    async fn create_agent_rejects_blank_server_or_tool_in_tool_policy() {
        let scratch = Scratch::new().await;

        let blank_server = scratch.request(Some(ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "   ".to_string(),
                tool: "list_workspaces".to_string(),
            }],
        }));
        match create_agent(&scratch.state, &blank_server).await {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreateFailed { error, .. },
            })) => assert!(
                error.to_lowercase().contains("server"),
                "error should name server: {error}"
            ),
            other => panic!("expected AgentCreateFailed for blank server, got {other:?}"),
        }

        let blank_tool = scratch.request(Some(ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "paseo".to_string(),
                tool: " \t ".to_string(),
            }],
        }));
        match create_agent(&scratch.state, &blank_tool).await {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreateFailed { error, .. },
            })) => assert!(
                error.to_lowercase().contains("tool"),
                "error should name tool: {error}"
            ),
            other => panic!("expected AgentCreateFailed for blank tool, got {other:?}"),
        }

        assert!(scratch.state.agents.read().await.is_empty());
        assert!(
            !scratch.state.home.agents_path().exists(),
            "failed creates must not write any agent record on disk"
        );
    }

    #[tokio::test]
    async fn create_agent_rejects_injection_and_invalid_chars_in_tool_policy() {
        let scratch = Scratch::new().await;
        let bad_values = [
            "list_workspaces,Bash",
            "*",
            "Bash(*)",
            "list workspaces",
            "bad\nline",
        ];

        for bad in bad_values {
            let bad_server = scratch.request(Some(ToolPolicy {
                preapproved: vec![McpToolRef {
                    kind: McpToolKind::Mcp,
                    server: bad.to_string(),
                    tool: "list_workspaces".to_string(),
                }],
            }));
            match create_agent(&scratch.state, &bad_server).await {
                SessionMessage::Known(KnownMessage::Status(StatusMessage {
                    payload: StatusPayload::AgentCreateFailed { error, .. },
                })) => assert!(
                    error.to_lowercase().contains("server"),
                    "error for server {bad:?} should name server: {error}"
                ),
                other => {
                    panic!("expected AgentCreateFailed for invalid server {bad:?}, got {other:?}")
                }
            }

            let bad_tool = scratch.request(Some(ToolPolicy {
                preapproved: vec![McpToolRef {
                    kind: McpToolKind::Mcp,
                    server: "paseo".to_string(),
                    tool: bad.to_string(),
                }],
            }));
            match create_agent(&scratch.state, &bad_tool).await {
                SessionMessage::Known(KnownMessage::Status(StatusMessage {
                    payload: StatusPayload::AgentCreateFailed { error, .. },
                })) => assert!(
                    error.to_lowercase().contains("tool"),
                    "error for tool {bad:?} should name tool: {error}"
                ),
                other => {
                    panic!("expected AgentCreateFailed for invalid tool {bad:?}, got {other:?}")
                }
            }
        }

        assert!(scratch.state.agents.read().await.is_empty());
        assert!(
            !scratch.state.home.agents_path().exists(),
            "failed creates must not write any agent record on disk"
        );
    }

    #[tokio::test]
    async fn create_agent_without_tool_policy_omits_key_on_disk() {
        let scratch = Scratch::new().await;
        let request = scratch.request(None);

        let answer = create_agent(&scratch.state, &request).await;
        let agent_id = match answer {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreated { agent_id, .. },
            })) => agent_id,
            other => panic!("expected AgentCreated, got {other:?}"),
        };

        let in_memory = scratch
            .state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == agent_id)
            .cloned()
            .expect("agent in memory");
        assert_eq!(in_memory.config.tool_policy, None);

        let path = record_path(&scratch.state.home, &in_memory);
        let raw = std::fs::read_to_string(&path).expect("read record");
        assert!(
            !raw.contains("toolPolicy"),
            "record without policy should omit toolPolicy: {raw}"
        );
    }

    #[tokio::test]
    async fn create_agent_accepts_codex_and_its_manifest_default_mode() {
        let scratch = Scratch::new_with_codex().await;
        let mut request = scratch.request(None);
        request.config.provider = "codex".to_string();

        match create_agent(&scratch.state, &request).await {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreated { agent, .. },
            })) => {
                assert_eq!(agent.provider, "codex");
                assert_eq!(agent.current_mode_id.as_deref(), Some("auto-review"));
            }
            other => panic!("expected AgentCreated for codex, got {other:?}"),
        }

        let mut auto = scratch.request(None);
        auto.config.provider = "codex".to_string();
        auto.config.mode_id = Some("auto".to_string());
        match create_agent(&scratch.state, &auto).await {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreated { agent, .. },
            })) => assert_eq!(agent.current_mode_id.as_deref(), Some("auto")),
            other => panic!("expected AgentCreated for codex/auto, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn create_agent_rejects_a_claude_mode_for_codex() {
        let scratch = Scratch::new_with_codex().await;
        let mut request = scratch.request(None);
        request.config.provider = "codex".to_string();
        request.config.mode_id = Some("plan".to_string());

        match create_agent(&scratch.state, &request).await {
            SessionMessage::Known(KnownMessage::Status(StatusMessage {
                payload: StatusPayload::AgentCreateFailed { error, .. },
            })) => assert_eq!(error, "Unknown mode: plan"),
            other => panic!("expected AgentCreateFailed for codex/plan, got {other:?}"),
        }

        assert!(scratch.state.agents.read().await.is_empty());
    }
}
