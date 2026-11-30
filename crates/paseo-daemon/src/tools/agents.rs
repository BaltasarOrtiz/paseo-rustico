//! The agent tool family: creating an agent, messaging it, reading it, cancelling it, archiving
//! it and switching its mode.
//!
//! Every registration is upstream's own, byte for byte from
//! `packages/server/src/server/agent/tools/paseo-tools.ts`, and every mutating call goes through the
//! same free function its ws counterpart uses, so a tool never validates or writes on its own.
//!
//! A capability this daemon does not have is refused by name: remote hosts, agent steering and the
//! completion subscriptions upstream registers do not exist here, and pretending otherwise would
//! hand an agent a promise nobody keeps.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use paseo_model::agent::{AgentStatus, StoredAgent};
use paseo_model::workspace::Workspace;
use paseo_proto::agent_config::SetAgentModeRequest;
use paseo_proto::agents::AgentSnapshot;
use paseo_proto::lifecycle::{
    ArchiveAgentRequest, CancelAgentRequest, CreateAgentConfig, CreateAgentRequest,
    SendAgentMessageRequest,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::status::{StatusMessage, StatusPayload};
use paseo_proto::timeline::{TimelineEntry, TimelineItem, ToolCall};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use time::OffsetDateTime;

use crate::mcp::{CallError, ToolDef, ToolOutcome};
use crate::state::DaemonState;
use crate::tools::ToolScope;
use crate::ws::agent_snapshot;
use crate::{agent_config, history, lifecycle, removal};

/// What a caller is told when it has to observe an agent itself: this daemon registers no
/// completion subscription, so polling is the only mechanism it can honestly offer.
const OBSERVE_GUIDANCE: &str = "Creation acknowledged. Observe completion using get_agent_status/get_agent_activity or SDK/RPC subscriptions and wait APIs.";

/// What a caller is told after a prompt was dispatched, for the same reason.
const DISPATCH_GUIDANCE: &str = "Dispatch acknowledged. Observe completion using get_agent_status/get_agent_activity or SDK/RPC subscriptions and wait APIs.";

/// The name upstream gives the optional destination selector on a host-routed tool.
const SERVER_ID_DESCRIPTION: &str = "Destination server ID from list_hosts; omit for this host.";

// ------------------------------------------------------------------ caller scope wording
//
// `paseo-tools.ts` serves two variants of `create_agent` and `send_agent_prompt`, chosen once per
// request by `scope = callerAgentId ? "agent" : "top-level"` (`:629`). Every string below is
// upstream's, transcribed literally from `:1260-1345` and `:2016-2017`.

/// `create_agent`'s `notifyOnFinish` description for an agent-scoped caller (`:1263-1270`).
const AGENT_CREATE_NOTIFY_DESCRIPTION: &str = "Get notified when the created agent finishes, errors, or needs permission. Set false for explicit reporting or no completion callback.";

/// The same field for a top-level caller, which has no completion subscription to register.
const TOP_LEVEL_CREATE_NOTIFY_DESCRIPTION: &str =
    "Agent-scoped only: get notified when the created agent finishes, errors, or needs permission.";

/// `send_agent_prompt`'s `activeTurnBehavior` description for an agent-scoped caller (`:1327-1329`).
const AGENT_ACTIVE_TURN_DESCRIPTION: &str = "Leave this out unless the message cannot wait. Default \"queue\": the message waits until the agent's running turn ends. \"steer\": the message joins the running turn; a provider that cannot steer interrupts the turn instead. \"interrupt\": the running turn stops and a new turn starts with the message. A steer or interrupt carries the messages you queued before it, in order.";

/// The same field for a top-level caller, which never queues (`:1340-1342`).
const TOP_LEVEL_ACTIVE_TURN_DESCRIPTION: &str = "Default \"interrupt\": the running turn stops and a new turn starts with the prompt. \"steer\": the prompt joins the running turn; a provider that cannot steer interrupts the turn instead.";

/// `send_agent_prompt`'s `notifyOnFinish` description for an agent-scoped caller.
const AGENT_PROMPT_NOTIFY_DESCRIPTION: &str = "Get notified when the prompted agent finishes, errors, or needs permission. Set false for explicit reporting or no completion callback.";

/// The same field for a top-level caller.
const TOP_LEVEL_PROMPT_NOTIFY_DESCRIPTION: &str = "Agent-scoped only: get notified when the prompted agent finishes, errors, or needs permission.";

/// The `send_agent_prompt` tool description for an agent-scoped caller (`:2016`).
const AGENT_SEND_PROMPT_DESCRIPTION: &str = "Send a message to another agent. The response returns at once. Its guidance says whether the message waits for the running turn to end, joins it, or interrupts it, and how to deliver a waiting message now. Leave activeTurnBehavior out unless the message cannot wait. The recipient reads your messages in the order you sent them. A steer the recipient has not read is lost if its turn stops or is interrupted, along with the messages it carried. Completion reports include the target’s last response by default. Paseo supplies caller identity.";

/// The same tool description for a top-level caller (`:2017`).
const TOP_LEVEL_SEND_PROMPT_DESCRIPTION: &str =
    "Send a prompt to an agent. A running turn is interrupted unless activeTurnBehavior is steer.";

/// The label the curator gives a compaction row.
const COMPACTED: &str = "[Compacted]";

/// The longest tool summary the activity curator keeps, matching upstream's 200 characters.
const MAX_SUMMARY: usize = 200;

/// The default `list_agents` page and window, and the largest each schema accepts.
const LIST_DEFAULT_LIMIT: usize = 50;
const LIST_MAX_LIMIT: f64 = 200.0;
const LIST_DEFAULT_HOURS: usize = 48;
const LIST_MAX_HOURS: f64 = 720.0;

/// Label identifying the parent agent that created a subagent
/// (`packages/protocol/src/agent-labels.ts:3`).
const PARENT_AGENT_ID_LABEL: &str = "paseo.parent-agent-id";

/// The tools this family registers, in upstream's order, with the schemas this caller scope is
/// served (`paseo-tools.ts:629`).
#[must_use]
pub(crate) fn definitions(scope: ToolScope) -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "create_agent".to_string(),
            title: "Create agent".to_string(),
            description: "Create an agent. Agent-scoped creation defaults to your workspace and creates your subagent. Top-level creation without workspaceId creates a new local workspace. Requires provider/model (for example codex/gpt-5.4) and an initial prompt. For a different provider, set settings.modeId from inspect_provider; omission is accepted for targets with no modes and for unattended execution supported by the target. Do not guess; call list_providers and list_models first if uncertain.".to_string(),
            input_schema: create_agent_schema(scope),
        },
        ToolDef {
            name: "send_agent_prompt".to_string(),
            title: "Send agent prompt".to_string(),
            description: send_agent_prompt_description(scope).to_string(),
            input_schema: send_agent_prompt_schema(scope),
        },
        ToolDef {
            name: "get_agent_status".to_string(),
            title: "Get agent status".to_string(),
            description: "Return the latest snapshot for an agent, including lifecycle state, capabilities, and pending permissions.".to_string(),
            input_schema: get_agent_status_schema(),
        },
        ToolDef {
            name: "list_agents".to_string(),
            title: "List agents".to_string(),
            description: "List recent agents as compact metadata.".to_string(),
            input_schema: list_agents_schema(),
        },
        ToolDef {
            name: "cancel_agent".to_string(),
            title: "Cancel agent run".to_string(),
            description: "Abort the agent's current run but keep the agent alive for future tasks.".to_string(),
            input_schema: agent_id_schema(),
        },
        ToolDef {
            name: "archive_agent".to_string(),
            title: "Archive agent".to_string(),
            description: "Archive an agent (soft-delete). The agent is interrupted if running and removed from the active list.".to_string(),
            input_schema: agent_id_schema(),
        },
        ToolDef {
            name: "get_agent_activity".to_string(),
            title: "Get agent activity".to_string(),
            description: "Return recent agent timeline entries as a curated summary.".to_string(),
            input_schema: get_agent_activity_schema(),
        },
        ToolDef {
            name: "set_agent_mode".to_string(),
            title: "Set agent session mode".to_string(),
            description: "Switch the agent's session mode (plan, bypassPermissions, read-only, auto, etc.).".to_string(),
            input_schema: set_agent_mode_schema(),
        },
    ]
}

/// Answers a call this family owns, or `None` when the name belongs to another family.
pub(crate) async fn call(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    name: &str,
    arguments: Value,
) -> Option<Result<ToolOutcome, CallError>> {
    let answer = match name {
        "create_agent" => create_agent(state, caller, arguments).await,
        "send_agent_prompt" => send_agent_prompt(state, arguments).await,
        "get_agent_status" => get_agent_status(state, arguments).await,
        "list_agents" => list_agents(state, caller, arguments).await,
        "cancel_agent" => cancel_agent(state, arguments).await,
        "archive_agent" => archive_agent(state, arguments).await,
        "get_agent_activity" => get_agent_activity(state, arguments).await,
        "set_agent_mode" => set_agent_mode(state, arguments).await,
        _ => return None,
    };
    Some(answer)
}

// ------------------------------------------------------------------ schemas

/// The object root every tool schema carries.
fn schema_root(properties: &Value, required: &[&str]) -> Value {
    let mut root = json!({
        "type": "object",
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "properties": properties,
    });
    if !required.is_empty() {
        root["required"] = json!(required);
    }
    root
}

fn create_agent_schema(scope: ToolScope) -> Value {
    let notify_property = match scope {
        ToolScope::Agent => notify_on_finish(true, AGENT_CREATE_NOTIFY_DESCRIPTION),
        ToolScope::TopLevel => notify_on_finish(false, TOP_LEVEL_CREATE_NOTIFY_DESCRIPTION),
    };
    let settings = json!({
        "description": "Initial runtime settings for the new agent.",
        "type": "object",
        "properties": {
            "modeId": {
                "description": "Session mode to configure before the first run.",
                "type": "string"
            },
            "thinkingOptionId": {
                "description": "Thinking option ID.",
                "type": "string"
            },
            "features": {
                "description": "Provider-specific feature values, for example { fast_mode: true } for Codex.",
                "type": "object",
                "propertyNames": { "type": "string" },
                "additionalProperties": {}
            },
            "systemPrompt": {
                "description": "Optional system prompt applied to the new agent.",
                "type": "string"
            }
        },
        "additionalProperties": false
    });
    let properties = json!({
        "title": {
            "type": "string",
            "minLength": 1,
            "maxLength": 60,
            "description": "Short descriptive title (<= 60 chars) summarizing the agent's focus."
        },
        "provider": {
            "type": "string",
            "description": "Required provider/model pair, for example codex/gpt-5.4."
        },
        "labels": {
            "description": "Labels to set on the agent",
            "type": "object",
            "propertyNames": { "type": "string" },
            "additionalProperties": { "type": "string" }
        },
        "settings": settings,
        "initialPrompt": {
            "type": "string",
            "minLength": 1,
            "description": "Required first task to run immediately after creation."
        },
        "background": {
            "description": "Hide the agent from the UI. Inherits your visibility when omitted. Omit unless the user asks for a specific value.",
            "type": "boolean"
        },
        "workspaceId": {
            "description": "Existing workspace id. Agent-scoped calls default to the caller workspace; top-level calls create a new local workspace when omitted.",
            "type": "string",
            "minLength": 1
        },
        "notifyOnFinish": notify_property,
        "serverId": {
            "description": SERVER_ID_DESCRIPTION,
            "type": "string",
            "minLength": 1
        }
    });
    let mut root = schema_root(&properties, &["title", "provider", "initialPrompt"]);
    root["additionalProperties"] = json!({});
    root
}

fn send_agent_prompt_schema(scope: ToolScope) -> Value {
    let (active_turn_enum, active_turn_description, notify_property) = match scope {
        ToolScope::Agent => (
            json!(["interrupt", "steer", "queue"]),
            AGENT_ACTIVE_TURN_DESCRIPTION,
            notify_on_finish(true, AGENT_PROMPT_NOTIFY_DESCRIPTION),
        ),
        ToolScope::TopLevel => (
            json!(["interrupt", "steer"]),
            TOP_LEVEL_ACTIVE_TURN_DESCRIPTION,
            notify_on_finish(false, TOP_LEVEL_PROMPT_NOTIFY_DESCRIPTION),
        ),
    };
    let properties = json!({
        "agentId": { "type": "string" },
        "prompt": { "type": "string" },
        "sessionMode": {
            "description": "Optional mode to set before running the prompt.",
            "type": "string"
        },
        "activeTurnBehavior": {
            "description": active_turn_description,
            "type": "string",
            "enum": active_turn_enum
        },
        "notifyOnFinish": notify_property,
        "serverId": {
            "description": SERVER_ID_DESCRIPTION,
            "type": "string",
            "minLength": 1
        }
    });
    schema_root(&properties, &["agentId", "prompt"])
}

/// The `notifyOnFinish` property one scope is served: upstream's default and exact description.
fn notify_on_finish(default: bool, description: &str) -> Value {
    json!({
        "default": default,
        "description": description,
        "type": "boolean"
    })
}

/// The `send_agent_prompt` tool description upstream serves per scope (`:2016-2017`).
fn send_agent_prompt_description(scope: ToolScope) -> &'static str {
    match scope {
        ToolScope::Agent => AGENT_SEND_PROMPT_DESCRIPTION,
        ToolScope::TopLevel => TOP_LEVEL_SEND_PROMPT_DESCRIPTION,
    }
}

fn get_agent_status_schema() -> Value {
    let properties = json!({
        "agentId": { "type": "string" },
        "serverId": {
            "description": SERVER_ID_DESCRIPTION,
            "type": "string",
            "minLength": 1
        }
    });
    schema_root(&properties, &["agentId"])
}

fn list_agents_schema() -> Value {
    let properties = json!({
        "includeBackground": { "default": false, "type": "boolean" },
        "includeArchived": { "default": false, "type": "boolean" },
        "cwd": { "type": "string" },
        "sinceHours": {
            "default": 48,
            "type": "integer",
            "exclusiveMinimum": 0,
            "maximum": 720
        },
        "statuses": {
            "type": "array",
            "items": {
                "type": "string",
                "enum": ["initializing", "idle", "running", "error", "closed"]
            }
        },
        "limit": {
            "default": 50,
            "type": "integer",
            "exclusiveMinimum": 0,
            "maximum": 200
        },
        "serverId": {
            "description": SERVER_ID_DESCRIPTION,
            "type": "string",
            "minLength": 1
        }
    });
    schema_root(&properties, &[])
}

fn agent_id_schema() -> Value {
    schema_root(&json!({ "agentId": { "type": "string" } }), &["agentId"])
}

fn get_agent_activity_schema() -> Value {
    let properties = json!({
        "agentId": { "type": "string" },
        "limit": {
            "description": "Optional limit for number of activities to include (most recent first).",
            "type": "number"
        },
        "serverId": {
            "description": SERVER_ID_DESCRIPTION,
            "type": "string",
            "minLength": 1
        }
    });
    schema_root(&properties, &["agentId"])
}

fn set_agent_mode_schema() -> Value {
    let properties = json!({
        "agentId": { "type": "string" },
        "modeId": { "type": "string" }
    });
    schema_root(&properties, &["agentId", "modeId"])
}

// ------------------------------------------------------------------ arguments

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateSettings {
    #[serde(default)]
    mode_id: Option<String>,
    #[serde(default)]
    thinking_option_id: Option<String>,
    #[serde(default)]
    features: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    system_prompt: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateAgentArgs {
    title: String,
    provider: String,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    #[serde(default)]
    settings: CreateSettings,
    initial_prompt: String,
    #[serde(default)]
    background: Option<bool>,
    #[serde(default)]
    workspace_id: Option<String>,
    /// Accepted and ignored: this daemon has no completion subscription to register.
    #[serde(default, rename = "notifyOnFinish")]
    _notify_on_finish: Option<bool>,
    #[serde(default)]
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SendPromptArgs {
    agent_id: String,
    prompt: String,
    #[serde(default)]
    session_mode: Option<String>,
    #[serde(default)]
    active_turn_behavior: Option<String>,
    /// Accepted and ignored: this daemon has no completion subscription to register.
    #[serde(default, rename = "notifyOnFinish")]
    _notify_on_finish: Option<bool>,
    #[serde(default)]
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusArgs {
    agent_id: String,
    #[serde(default)]
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListAgentsArgs {
    #[serde(default)]
    include_background: Option<bool>,
    #[serde(default)]
    include_archived: Option<bool>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    since_hours: Option<f64>,
    #[serde(default)]
    statuses: Option<Vec<AgentStatus>>,
    #[serde(default)]
    limit: Option<f64>,
    #[serde(default)]
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActivityArgs {
    agent_id: String,
    #[serde(default)]
    limit: Option<f64>,
    #[serde(default)]
    server_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModeArgs {
    agent_id: String,
    mode_id: String,
}

// ------------------------------------------------------------------ plumbing

/// Decodes one tool's arguments, turning a schema violation into the JSON-RPC error S2 names.
fn parse<T: DeserializeOwned>(tool: &str, arguments: Value) -> Result<T, CallError> {
    serde_json::from_value(arguments).map_err(|error| {
        CallError::InvalidArguments(format!("Invalid arguments for {tool}: {error}"))
    })
}

/// A refusal the client reads as `isError: true`, never as a transport failure.
///
/// The envelope is the handler's return contract, so every refusal is built here.
#[allow(clippy::unnecessary_wraps)]
fn refused(message: impl Into<String>) -> Result<ToolOutcome, CallError> {
    Ok(ToolOutcome::Failed(message.into()))
}

/// A successful call carrying what the client reads as `structuredContent`.
///
/// The envelope is the handler's return contract, so every success is built here.
#[allow(clippy::unnecessary_wraps)]
fn succeeded(content: Value) -> Result<ToolOutcome, CallError> {
    Ok(ToolOutcome::Ok {
        structured_content: content,
    })
}

/// Refuses a destination selector: this daemon resolves no remote host.
fn refuse_remote(server_id: Option<&str>) -> Option<Result<ToolOutcome, CallError>> {
    server_id.map(|destination| {
        refused(format!(
            "Remote hosts are not supported by this daemon: cannot act on serverId {destination}"
        ))
    })
}

/// The failure text a session message carries, with the ws envelope's prefix removed.
fn failure_of(message: &SessionMessage) -> Option<String> {
    match message {
        SessionMessage::Known(KnownMessage::RpcError(envelope)) => {
            Some(strip_envelope(&envelope.payload.error))
        }
        _ => None,
    }
}

fn strip_envelope(error: &str) -> String {
    error
        .strip_prefix("Request failed: ")
        .map_or_else(|| error.to_string(), ToString::to_string)
}

/// The agent a tool names, by exact id as upstream resolves it.
async fn find_agent(state: &DaemonState, agent_id: &str) -> Option<StoredAgent> {
    state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
}

/// Splits upstream's `provider/model` pair, with its exact refusal.
fn split_provider(value: &str) -> Result<(&str, &str), String> {
    let trimmed = value.trim();
    let Some((provider, model)) = trimmed.split_once('/') else {
        return Err("provider must be provider/model, for example codex/gpt-5.4".to_string());
    };
    let (provider, model) = (provider.trim(), model.trim());
    if provider.is_empty() || model.is_empty() {
        return Err("provider must be provider/model, for example codex/gpt-5.4".to_string());
    }
    Ok((provider, model))
}

fn trimmed_title(title: &str) -> Result<String, CallError> {
    let trimmed = title.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 60 {
        return Err(CallError::InvalidArguments(
            "Invalid arguments for create_agent: title must be 1 to 60 characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn trimmed_prompt(prompt: &str) -> Result<String, CallError> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err(CallError::InvalidArguments(
            "Invalid arguments for create_agent: initialPrompt must not be empty".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// The working directory of a workspace this daemon has registered.
async fn workspace_cwd(state: &DaemonState, workspace_id: &str) -> Option<String> {
    state
        .workspaces
        .read()
        .await
        .iter()
        .find(|workspace| workspace.workspace_id == workspace_id)
        .map(|workspace| workspace.cwd.clone())
}

// ------------------------------------------------------------------ create_agent

/// Answers `create_agent`, applying caller workspace, visibility inheritance, and parent label
/// (`paseo-tools.ts:1865-1898`, `create-agent/intent.ts:15-88`).
async fn create_agent(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: CreateAgentArgs = parse("create_agent", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    let title = trimmed_title(&args.title)?;
    let prompt = trimmed_prompt(&args.initial_prompt)?;
    let (provider, model) = match split_provider(&args.provider) {
        Ok(pair) => pair,
        Err(message) => return refused(message),
    };
    if args.settings.system_prompt.is_some() {
        return refused("settings.systemPrompt is not supported by this daemon");
    }
    if args.settings.features.is_some() {
        return refused("settings.features is not supported by this daemon");
    }
    let workspace_id = match (args.workspace_id, caller) {
        (Some(id), _) => id,
        (None, Some(agent)) => match agent.workspace_id.clone() {
            Some(id) => id,
            None => {
                return refused(format!(
                    "Caller agent {} has no current workspace",
                    agent.id
                ));
            }
        },
        (None, None) => {
            return refused(
                "workspaceId is required: this daemon cannot default it to the caller's workspace",
            );
        }
    };
    let Some(cwd) = workspace_cwd(state, &workspace_id).await else {
        return refused(format!("Workspace not found: {workspace_id}"));
    };
    let background = args
        .background
        .or_else(|| caller.filter(|agent| agent.background).map(|_| true));
    let mut labels = args.labels;
    if let Some(agent) = caller {
        labels.insert(PARENT_AGENT_ID_LABEL.to_string(), agent.id.clone());
    }

    let request = CreateAgentRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        config: CreateAgentConfig {
            provider: provider.to_string(),
            cwd,
            mode_id: args.settings.mode_id,
            model: Some(model.to_string()),
            thinking_option_id: args.settings.thinking_option_id,
            title: Some(title),
            tool_policy: None,
        },
        workspace_id: Some(workspace_id),
        initial_prompt: Some(prompt),
        client_message_id: None,
        labels,
        background,
    };
    match lifecycle::create_agent(state, &request).await {
        SessionMessage::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::AgentCreated { agent, .. },
        })) => succeeded(created_content(&agent)),
        SessionMessage::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::AgentCreateFailed { error, .. },
        })) => refused(error),
        _ => refused("create_agent was answered with an unexpected message"),
    }
}

/// The `create_agent` result: the snapshot fields upstream reports, plus the guidance.
fn created_content(snapshot: &AgentSnapshot) -> Value {
    let mut content = json!({
        "agentId": snapshot.id,
        "type": snapshot.provider,
        "status": snapshot.status,
        "cwd": snapshot.cwd,
        "currentModeId": snapshot.current_mode_id,
        "availableModes": snapshot.available_modes,
        "guidance": OBSERVE_GUIDANCE,
    });
    if let Some(workspace_id) = snapshot.workspace_id.as_ref() {
        content["workspaceId"] = json!(workspace_id);
    }
    content
}

// ------------------------------------------------------------------ send_agent_prompt

async fn send_agent_prompt(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: SendPromptArgs = parse("send_agent_prompt", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    match args.active_turn_behavior.as_deref() {
        None | Some("interrupt") => {}
        Some("steer") => {
            return refused("Agent steering is not supported by this daemon: use interrupt");
        }
        Some("queue") => {
            return refused(
                "Queueing a message on a running agent is not supported by this daemon: use interrupt",
            );
        }
        Some(other) => {
            return refused(format!(
                "activeTurnBehavior '{other}' is not supported by this daemon: use interrupt"
            ));
        }
    }
    if let Some(mode_id) = args.session_mode.as_deref() {
        let mode_request = SetAgentModeRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            agent_id: args.agent_id.clone(),
            mode_id: mode_id.to_string(),
        };
        match agent_config::set_mode(state, &mode_request).await {
            SessionMessage::Known(KnownMessage::SetAgentModeResponse(response)) => {
                if let Some(error) = response.payload.error {
                    return refused(error);
                }
            }
            other => {
                return match failure_of(&other) {
                    Some(error) => refused(error),
                    None => {
                        refused("Setting the session mode was answered with an unexpected message")
                    }
                };
            }
        }
    }

    let request = SendAgentMessageRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        agent_id: args.agent_id.clone(),
        text: args.prompt,
        message_id: None,
        active_turn_behavior: args.active_turn_behavior.clone(),
    };
    match lifecycle::send_message(state, &request).await {
        SessionMessage::Known(KnownMessage::SendAgentMessageResponse(response)) => {
            if let Some(error) = response.payload.error {
                return refused(error);
            }
        }
        other => {
            return match failure_of(&other) {
                Some(error) => refused(error),
                None => refused("send_agent_prompt was answered with an unexpected message"),
            };
        }
    }
    let status = find_agent(state, &args.agent_id)
        .await
        .map_or_else(|| json!("idle"), |agent| json!(agent.last_status));
    succeeded(json!({
        "success": true,
        "disposition": "turn_started",
        "status": status,
        "guidance": DISPATCH_GUIDANCE,
    }))
}

// ------------------------------------------------------------------ get_agent_status

async fn get_agent_status(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: StatusArgs = parse("get_agent_status", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    let Some(agent) = find_agent(state, &args.agent_id).await else {
        return refused(format!("Agent {} not found", args.agent_id));
    };
    let snapshot = agent_snapshot(&agent);
    succeeded(json!({
        "status": snapshot.status,
        "snapshot": snapshot,
    }))
}

// ------------------------------------------------------------------ list_agents

/// Answers `list_agents`, defaulting omitted `cwd` to `caller.cwd` (`paseo-tools.ts:2233-2242`).
async fn list_agents(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: ListAgentsArgs = parse("list_agents", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    let since_hours = bounded_integer(args.since_hours, "sinceHours", LIST_MAX_HOURS)?
        .unwrap_or(LIST_DEFAULT_HOURS);
    let limit = bounded_integer(args.limit, "limit", LIST_MAX_LIMIT)?.unwrap_or(LIST_DEFAULT_LIMIT);
    let include_background = args.include_background.unwrap_or(false);
    let include_archived = args.include_archived.unwrap_or(false);
    let requested_cwd = args
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .map(expand_user_path)
        .or_else(|| caller.map(|agent| agent.cwd.clone()));

    let workspaces = state.workspaces.read().await.clone();
    let agents = state.agents.read().await.clone();
    let since = OffsetDateTime::now_utc()
        - time::Duration::hours(i64::try_from(since_hours).unwrap_or(i64::MAX));
    let statuses = args.statuses;

    let mut listed: Vec<Listed> = agents
        .iter()
        .filter(|agent| !agent.internal)
        .filter(|agent| include_archived || agent.archived_at.is_none())
        .filter(|agent| include_background || !is_background(agent, &workspaces))
        .map(agent_snapshot)
        .filter(|snapshot| {
            requested_cwd
                .as_deref()
                .is_none_or(|base| is_same_or_descendant(base, &snapshot.cwd))
        })
        .filter(|snapshot| {
            statuses
                .as_ref()
                .is_none_or(|wanted| wanted.contains(&snapshot.status))
        })
        .filter(|snapshot| {
            snapshot.archived_at.is_none() || activity_time(snapshot).is_some_and(|at| at >= since)
        })
        .map(|snapshot| Listed::new(&snapshot))
        .collect();
    listed.sort_by(Listed::descending);
    listed.truncate(limit);
    let agents: Vec<Value> = listed.into_iter().map(|item| item.content).collect();
    succeeded(json!({ "agents": agents }))
}

/// The number a schema constrains to an integer inside `1..=max`, or the schema refusal.
fn bounded_integer(value: Option<f64>, name: &str, max: f64) -> Result<Option<usize>, CallError> {
    let Some(value) = value else { return Ok(None) };
    if value.fract() != 0.0 || value <= 0.0 || value > max {
        return Err(CallError::InvalidArguments(format!(
            "Invalid arguments for list_agents: {name} must be an integer from 1 to {max}"
        )));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(Some(value as usize))
}

/// One agent as `list_agents` reports it, with the sort keys `selectAgentListItems` reads.
struct Listed {
    content: Value,
    requires_attention: bool,
    status: AgentStatus,
    activity: Option<OffsetDateTime>,
}

impl Listed {
    fn new(snapshot: &AgentSnapshot) -> Self {
        let content = json!({
            "id": snapshot.id,
            "shortId": short_id(&snapshot.id),
            "title": snapshot.title,
            "provider": snapshot.provider,
            "model": snapshot.model,
            "thinkingOptionId": snapshot.thinking_option_id,
            "status": snapshot.status,
            "cwd": snapshot.cwd,
            "createdAt": snapshot.created_at,
            "updatedAt": snapshot.updated_at,
            "lastUserMessageAt": snapshot.last_user_message_at,
            "archivedAt": snapshot.archived_at,
            "requiresAttention": snapshot.requires_attention,
            "attentionReason": snapshot.attention_reason,
            "attentionTimestamp": snapshot.attention_timestamp,
            "labels": snapshot.labels,
        });
        Self {
            content,
            requires_attention: snapshot.requires_attention,
            status: snapshot.status,
            activity: activity_time(snapshot),
        }
    }

    /// Attention first, then the lifecycle order the list is written in, then recency.
    fn descending(left: &Self, right: &Self) -> std::cmp::Ordering {
        right
            .requires_attention
            .cmp(&left.requires_attention)
            .then_with(|| status_rank(left.status).cmp(&status_rank(right.status)))
            .then_with(|| right.activity.cmp(&left.activity))
    }
}

fn short_id(id: &str) -> String {
    id.chars().take(7).collect()
}

fn status_rank(status: AgentStatus) -> u8 {
    match status {
        AgentStatus::Running => 0,
        AgentStatus::Initializing => 1,
        AgentStatus::Idle => 2,
        AgentStatus::Error => 3,
        AgentStatus::Closed => 4,
    }
}

/// The latest instant any field of the list item names.
fn activity_time(snapshot: &AgentSnapshot) -> Option<OffsetDateTime> {
    [
        Some(snapshot.updated_at.as_str()),
        snapshot.last_user_message_at.as_deref(),
        snapshot.attention_timestamp.as_deref(),
        snapshot.archived_at.as_deref(),
        Some(snapshot.created_at.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter_map(crate::instant::parse)
    .max()
}

/// Whether an agent is hidden from a default listing, by itself or through its workspace.
fn is_background(agent: &StoredAgent, workspaces: &[Workspace]) -> bool {
    agent.background
        || agent
            .workspace_id
            .as_ref()
            .and_then(|id| {
                workspaces
                    .iter()
                    .find(|workspace| &workspace.workspace_id == id)
            })
            .is_some_and(|workspace| workspace.background)
}

fn expand_user_path(value: &str) -> String {
    let trimmed = value.trim();
    let expanded = ["~/", "~\\"]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
        .and_then(|rest| {
            std::env::var("USERPROFILE")
                .or_else(|_| std::env::var("HOME"))
                .ok()
                .map(|home| {
                    let mut path = PathBuf::from(home);
                    path.push(rest);
                    path.to_string_lossy().into_owned()
                })
        })
        .unwrap_or_else(|| trimmed.to_string());
    std::path::absolute(&expanded).map_or(expanded, |path| path.to_string_lossy().into_owned())
}

/// Whether a candidate is inside a base directory, spelled as upstream compares them.
fn is_same_or_descendant(base: &str, candidate: &str) -> bool {
    let mut base = base.replace('\\', "/");
    let mut candidate = candidate.replace('\\', "/");
    while base.ends_with('/') {
        base.pop();
    }
    while candidate.ends_with('/') {
        candidate.pop();
    }
    if has_drive_prefix(&base) || has_drive_prefix(&candidate) {
        base = base.to_lowercase();
        candidate = candidate.to_lowercase();
    }
    candidate == base || candidate.starts_with(&format!("{base}/"))
}

fn has_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

// ------------------------------------------------------------------ cancel_agent

async fn cancel_agent(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: StatusArgs = parse("cancel_agent", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    // Read before cancelling, as upstream's own in-flight check does: an idle agent is a
    // successful call that cancelled nothing.
    let had_turn = state
        .turns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&args.agent_id);
    let request = CancelAgentRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        agent_id: args.agent_id,
    };
    match lifecycle::cancel_agent(state, &request).await {
        SessionMessage::Known(KnownMessage::CancelAgentResponse(response)) => {
            if let Some(error) = response.payload.error {
                refused(error)
            } else {
                succeeded(json!({ "success": had_turn }))
            }
        }
        other => match failure_of(&other) {
            Some(error) => refused(error),
            None => refused("cancel_agent was answered with an unexpected message"),
        },
    }
}

// ------------------------------------------------------------------ archive_agent

async fn archive_agent(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: StatusArgs = parse("archive_agent", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    let request = ArchiveAgentRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        agent_id: args.agent_id,
    };
    match removal::archive(state, &request).await {
        SessionMessage::Known(KnownMessage::AgentArchived(_)) => {
            succeeded(json!({ "success": true }))
        }
        other => match failure_of(&other) {
            Some(error) => refused(error),
            None => refused("archive_agent was answered with an unexpected message"),
        },
    }
}

// ------------------------------------------------------------------ get_agent_activity

async fn get_agent_activity(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: ActivityArgs = parse("get_agent_activity", arguments)?;
    if let Some(answer) = refuse_remote(args.server_id.as_deref()) {
        return answer;
    }
    let Some(agent) = find_agent(state, &args.agent_id).await else {
        return refused(format!("Agent not found: {}", args.agent_id));
    };
    let snapshot = agent_snapshot(&agent);
    let timeline = history::snapshot_for(state, &agent);
    let (update_count, content) = summarize_activity(&timeline.projection.entries, args.limit);
    succeeded(json!({
        "agentId": args.agent_id,
        "updateCount": update_count,
        "currentModeId": snapshot.current_mode_id,
        "content": content,
    }))
}

/// Upstream's count header and curated body for a page of projected entries.
fn summarize_activity(entries: &[TimelineEntry], limit: Option<f64>) -> (usize, String) {
    let total = entries.len();
    let take = activity_take(limit, total);
    let shown = total - take;
    let displayed = &entries[shown..];
    let noun = if total == 1 { "activity" } else { "activities" };
    let header = match limit.filter(|value| *value > 0.0) {
        Some(limit) if shown > 0 => {
            format!("Showing {take} of {total} {noun} (limited to {limit})")
        }
        _ => format!("Showing all {total} {noun}"),
    };
    let body = curate(displayed);
    (total, format!("{header}\n\n{body}"))
}

/// How many trailing entries a limit keeps. A limit of zero or less keeps them all, as upstream's
/// slice does.
fn activity_take(limit: Option<f64>, total: usize) -> usize {
    let Some(limit) = limit.filter(|value| *value > 0.0) else {
        return total;
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let asked = limit.trunc() as usize;
    asked.min(total)
}

/// One line per row, in the prefixes upstream's curator writes.
fn curate(entries: &[TimelineEntry]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for entry in entries {
        append_line(&mut lines, &entry.item);
    }
    if lines.is_empty() {
        "No activity to display.".to_string()
    } else {
        lines.join("\n")
    }
}

fn append_line(lines: &mut Vec<String>, item: &TimelineItem) {
    match item {
        TimelineItem::UserMessage { text, .. } => {
            lines.push(format!("[User] {}", text.trim()));
        }
        TimelineItem::AssistantMessage { text, .. } => push_text(lines, text),
        TimelineItem::Reasoning { text } => push_text(lines, &format!("[Thought] {}", text.trim())),
        TimelineItem::ToolCall(call) => lines.push(tool_line(call)),
        TimelineItem::Todo { items } => {
            lines.push("[Tasks]".to_string());
            for item in items {
                let checkbox = if item.completed { "[x]" } else { "[ ]" };
                lines.push(format!("- {checkbox} {}", item.text));
            }
        }
        TimelineItem::Compaction { .. } => lines.push(COMPACTED.to_string()),
        // The curator upstream writes has no case for a notification row, so it shows nothing.
        TimelineItem::Notification { .. } => {}
    }
}

/// An assistant or reasoning line is skipped when it has no text, as upstream skips it.
fn push_text(lines: &mut Vec<String>, text: &str) {
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        lines.push(trimmed.to_string());
    }
}

fn tool_line(call: &ToolCall) -> String {
    let (name, summary) = tool_display(call);
    summary.map_or_else(
        || format!("[{name}]"),
        |summary| format!("[{name}] {summary}"),
    )
}

/// The display name and summary of a tool call, for the canonical details this daemon records.
fn tool_display(call: &ToolCall) -> (String, Option<String>) {
    let detail = &call.detail;
    let field = |key: &str| detail.get(key).and_then(Value::as_str).and_then(summarize);
    match detail.get("type").and_then(Value::as_str) {
        Some("shell") => ("Shell".to_string(), field("command")),
        Some("read") => ("Read".to_string(), field("filePath")),
        Some("edit") => ("Edit".to_string(), field("filePath")),
        Some("write") => ("Write".to_string(), field("filePath")),
        Some("search") => ("Search".to_string(), field("query")),
        Some("fetch") => ("Fetch".to_string(), field("url")),
        Some("plan") => ("Plan".to_string(), None),
        Some("sub_agent") => (
            field("subAgentType").unwrap_or_else(|| "Task".to_string()),
            field("description"),
        ),
        Some("plain_text") => (humanize(&call.name), field("label")),
        _ => (humanize(&call.name), None),
    }
}

/// A tool summary collapsed to one line, cut at upstream's limit.
fn summarize(value: &str) -> Option<String> {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return None;
    }
    if normalized.chars().count() <= MAX_SUMMARY {
        return Some(normalized);
    }
    let head: String = normalized.chars().take(MAX_SUMMARY - 3).collect();
    Some(format!("{head}..."))
}

/// Upstream's label for a tool name it has no canonical detail for.
fn humanize(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return name.to_string();
    }
    if trimmed.contains([':', '.', '/']) || trimmed.contains("__") {
        return trimmed.to_string();
    }
    let joined = trimmed
        .split(['.', '_', '-'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let mut characters = joined.chars();
    let capitalised = characters
        .next()
        .map(|first| first.to_uppercase().chain(characters).collect());
    capitalised.unwrap_or(joined)
}

// ------------------------------------------------------------------ set_agent_mode

async fn set_agent_mode(
    state: &Arc<DaemonState>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let args: ModeArgs = parse("set_agent_mode", arguments)?;
    let mode_id = args.mode_id;
    let request = SetAgentModeRequest {
        request_id: uuid::Uuid::new_v4().to_string(),
        agent_id: args.agent_id,
        mode_id: mode_id.clone(),
    };
    match agent_config::set_mode(state, &request).await {
        SessionMessage::Known(KnownMessage::SetAgentModeResponse(response)) => {
            if let Some(error) = response.payload.error {
                return refused(error);
            }
            succeeded(json!({ "success": true, "newMode": mode_id }))
        }
        other => match failure_of(&other) {
            Some(error) => refused(error),
            None => refused("set_agent_mode was answered with an unexpected message"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use paseo_store::{DaemonConfig, PaseoHome};

    fn state(claude: Option<PathBuf>) -> Arc<DaemonState> {
        let root =
            std::env::temp_dir().join(format!("paseo-tools-agents-{}", uuid::Uuid::new_v4()));
        DaemonState::new(
            PaseoHome::at(root),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            Some(std::env::temp_dir()),
            claude,
        )
    }

    /// A file that exists so the daemon's binary check passes, but cannot be executed: a turn
    /// started by a test fails inside its background task instead of launching a real provider.
    fn unrunnable_binary() -> PathBuf {
        let path = std::env::temp_dir().join(format!("paseo-not-claude-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"not an executable").expect("a scratch binary");
        path
    }

    fn workspace(id: &str, cwd: &str) -> Workspace {
        serde_json::from_value(json!({
            "workspaceId": id,
            "projectId": "prj_tools",
            "cwd": cwd,
            "kind": "directory",
            "displayName": "app",
            "createdAt": "2026-11-27T09:00:00Z",
            "updatedAt": "2026-11-27T09:00:00Z",
            "archivedAt": null,
        }))
        .expect("a workspace")
    }

    #[allow(clippy::needless_pass_by_value)]
    fn agent(id: &str, fields: Value) -> StoredAgent {
        let mut base = json!({
            "id": id,
            "provider": "claude",
            "cwd": "/work/app",
            "createdAt": "2026-11-27T09:00:00Z",
            "updatedAt": "2026-11-27T10:00:00Z",
        });
        if let (Some(base), Some(fields)) = (base.as_object_mut(), fields.as_object()) {
            for (key, value) in fields {
                base.insert(key.clone(), value.clone());
            }
        }
        serde_json::from_value(base).expect("a stored agent")
    }

    fn content(outcome: ToolOutcome) -> Value {
        match outcome {
            ToolOutcome::Ok { structured_content } => structured_content,
            ToolOutcome::Failed(message) => panic!("expected a success, got: {message}"),
        }
    }

    fn failure(outcome: ToolOutcome) -> String {
        match outcome {
            ToolOutcome::Failed(message) => message,
            ToolOutcome::Ok { structured_content } => {
                panic!("expected a refusal, got: {structured_content}")
            }
        }
    }

    async fn insert(state: &Arc<DaemonState>, record: StoredAgent) {
        crate::records::insert_agent(state, record)
            .await
            .expect("the record is written");
    }

    #[test]
    fn every_registered_tool_declares_its_identity() {
        let tools = definitions(ToolScope::Agent);
        assert_eq!(tools.len(), 8);
        for tool in &tools {
            assert!(!tool.title.is_empty(), "{} has no title", tool.name);
            assert!(
                !tool.description.is_empty(),
                "{} has no description",
                tool.name
            );
            assert_eq!(
                tool.input_schema["type"], "object",
                "{} is not an object schema",
                tool.name
            );
        }
    }

    struct TempCleanup(Vec<PathBuf>);

    impl Drop for TempCleanup {
        fn drop(&mut self) {
            for path in &self.0 {
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(path);
                } else {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    #[tokio::test]
    async fn create_agent_creates_the_agent_and_reports_its_snapshot() {
        let state = state(Some(unrunnable_binary()));
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        state
            .workspaces
            .write()
            .await
            .push(workspace("wks_1", &cwd));

        let outcome = call(
            &state,
            None,
            "create_agent",
            json!({
                "title": "Fix the build",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Fix the build",
                "workspaceId": "wks_1"
            }),
        )
        .await
        .expect("create_agent is registered")
        .expect("the call is well formed");
        let content = content(outcome);

        assert_eq!(content["type"], "claude");
        assert_eq!(content["cwd"], cwd);
        assert_eq!(content["currentModeId"], "default");
        assert_eq!(content["guidance"], OBSERVE_GUIDANCE);
        let modes = content["availableModes"].as_array().expect("modes");
        assert_ne!(modes.len(), 0, "a Claude agent advertises modes");
        let created = content["agentId"].as_str().expect("an agent id");
        assert!(
            state
                .agents
                .read()
                .await
                .iter()
                .any(|agent| agent.id == created),
            "the agent is in the registry"
        );
    }

    #[tokio::test]
    async fn create_agent_refuses_a_provider_this_daemon_cannot_drive() {
        let state = state(Some(unrunnable_binary()));
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        state
            .workspaces
            .write()
            .await
            .push(workspace("wks_1", &cwd));

        let outcome = call(
            &state,
            None,
            "create_agent",
            json!({
                "title": "Fix",
                "provider": "opencode/gpt-5.4",
                "initialPrompt": "Fix",
                "workspaceId": "wks_1"
            }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(failure(outcome), "Unsupported provider: opencode");
        assert!(state.agents.read().await.is_empty());
    }

    async fn spawn_from_caller(
        state: &Arc<DaemonState>,
        caller: &StoredAgent,
        args: Value,
    ) -> StoredAgent {
        let outcome = call(state, Some(caller), "create_agent", args)
            .await
            .expect("registered")
            .expect("well formed");
        let id = content(outcome)["agentId"]
            .as_str()
            .expect("child id")
            .to_string();
        find_agent(state, &id).await.expect("child stored")
    }

    #[tokio::test]
    async fn create_agent_with_caller_defaults_workspace_sets_parent_label_and_inherits_background()
    {
        let binary = unrunnable_binary();
        let state = state(Some(binary.clone()));
        let workspace_dir =
            std::env::temp_dir().join(format!("paseo-agents-caller-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&workspace_dir).expect("create temp workspace dir");
        let _cleanup = TempCleanup(vec![
            state.home.root().to_path_buf(),
            workspace_dir.clone(),
            binary,
        ]);
        let cwd = workspace_dir.to_string_lossy().into_owned();
        state
            .workspaces
            .write()
            .await
            .push(workspace("wks_caller", &cwd));

        let bg_caller = agent(
            "agt_bg_parent",
            json!({
                "cwd": cwd,
                "workspaceId": "wks_caller",
                "background": true,
            }),
        );
        let bg_child = spawn_from_caller(
            &state,
            &bg_caller,
            json!({
                "title": "Child from background caller",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Do background work",
                "labels": {
                    "paseo.parent-agent-id": "forged-parent",
                    "custom": "kept"
                }
            }),
        )
        .await;
        assert_eq!(bg_child.workspace_id.as_deref(), Some("wks_caller"));
        assert_eq!(bg_child.cwd, cwd);
        assert_eq!(
            bg_child
                .labels
                .get("paseo.parent-agent-id")
                .map(String::as_str),
            Some("agt_bg_parent")
        );
        assert_eq!(
            bg_child.labels.get("custom").map(String::as_str),
            Some("kept")
        );
        assert!(bg_child.background);

        let visible_caller = agent(
            "agt_vis_parent",
            json!({
                "cwd": cwd,
                "workspaceId": "wks_caller",
                "background": false,
            }),
        );
        let vis_child = spawn_from_caller(
            &state,
            &visible_caller,
            json!({
                "title": "Child from visible caller",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Do visible work"
            }),
        )
        .await;
        assert!(!vis_child.background);
        assert_eq!(
            vis_child
                .labels
                .get("paseo.parent-agent-id")
                .map(String::as_str),
            Some("agt_vis_parent")
        );

        let explicit_child = spawn_from_caller(
            &state,
            &bg_caller,
            json!({
                "title": "Explicit visible child",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Stay visible",
                "background": false
            }),
        )
        .await;
        assert!(!explicit_child.background);
    }

    #[tokio::test]
    async fn create_agent_with_caller_without_workspace_refuses_when_workspace_id_omitted() {
        let state = state(None);
        let _cleanup = TempCleanup(vec![state.home.root().to_path_buf()]);
        let orphan_caller = agent("agt_orphan", json!({}));

        let outcome = call(
            &state,
            Some(&orphan_caller),
            "create_agent",
            json!({
                "title": "No workspace",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Run"
            }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(
            failure(outcome),
            "Caller agent agt_orphan has no current workspace"
        );
    }

    #[tokio::test]
    async fn create_agent_without_caller_and_omitted_workspace_id_still_refuses() {
        let state = state(None);
        let _cleanup = TempCleanup(vec![state.home.root().to_path_buf()]);

        let outcome = call(
            &state,
            None,
            "create_agent",
            json!({
                "title": "Top level without workspace",
                "provider": "claude/claude-sonnet-5-5",
                "initialPrompt": "Run"
            }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(
            failure(outcome),
            "workspaceId is required: this daemon cannot default it to the caller's workspace"
        );
    }

    #[tokio::test]
    async fn send_agent_prompt_dispatches_a_turn() {
        let state = state(Some(unrunnable_binary()));
        insert(&state, agent("agt_prompt", json!({}))).await;

        let outcome = call(
            &state,
            None,
            "send_agent_prompt",
            json!({ "agentId": "agt_prompt", "prompt": "hello" }),
        )
        .await
        .expect("registered")
        .expect("well formed");
        let content = content(outcome);

        assert_eq!(content["success"], true);
        assert_eq!(content["disposition"], "turn_started");
        assert_eq!(content["guidance"], DISPATCH_GUIDANCE);
    }

    #[tokio::test]
    async fn send_agent_prompt_refuses_steering() {
        let state = state(Some(unrunnable_binary()));
        insert(&state, agent("agt_prompt", json!({}))).await;

        let outcome = call(
            &state,
            None,
            "send_agent_prompt",
            json!({
                "agentId": "agt_prompt",
                "prompt": "hello",
                "activeTurnBehavior": "steer"
            }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert!(failure(outcome).contains("Agent steering is not supported"));
    }

    /// S12 item 7: the agent-scoped schema admits `queue`, yet the call still refuses it from
    /// either scope. Serving the schema is not a promise the runtime keeps.
    #[tokio::test]
    async fn send_agent_prompt_refuses_queue_from_both_scopes() {
        let state = state(Some(unrunnable_binary()));
        insert(&state, agent("agt_prompt", json!({}))).await;
        let caller = find_agent(&state, "agt_prompt").await.expect("the caller");

        for caller in [None, Some(&caller)] {
            let outcome = call(
                &state,
                caller,
                "send_agent_prompt",
                json!({
                    "agentId": "agt_prompt",
                    "prompt": "hello",
                    "activeTurnBehavior": "queue"
                }),
            )
            .await
            .expect("registered")
            .expect("well formed");

            assert!(
                failure(outcome).contains("Queueing a message on a running agent is not supported"),
                "queue must stay refused at call time"
            );
        }
    }

    #[tokio::test]
    async fn get_agent_status_reports_the_stored_snapshot() {
        let state = state(None);
        insert(
            &state,
            agent(
                "agt_status",
                json!({ "lastStatus": "idle", "title": "Build" }),
            ),
        )
        .await;

        let outcome = call(
            &state,
            None,
            "get_agent_status",
            json!({ "agentId": "agt_status" }),
        )
        .await
        .expect("registered")
        .expect("well formed");
        let content = content(outcome);

        assert_eq!(content["status"], "idle");
        assert_eq!(content["snapshot"]["id"], "agt_status");
        assert_eq!(content["snapshot"]["title"], "Build");
    }

    #[tokio::test]
    async fn get_agent_status_refuses_an_unknown_agent() {
        let state = state(None);

        let outcome = call(
            &state,
            None,
            "get_agent_status",
            json!({ "agentId": "nope" }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(failure(outcome), "Agent nope not found");
    }

    #[tokio::test]
    async fn list_agents_omits_archived_and_background_agents() {
        let state = state(None);
        insert(
            &state,
            agent("agent-one-idle", json!({ "lastStatus": "idle" })),
        )
        .await;
        insert(
            &state,
            agent(
                "agent-archived",
                json!({ "lastStatus": "idle", "archivedAt": "2026-11-27T10:00:00Z" }),
            ),
        )
        .await;
        insert(
            &state,
            agent(
                "agent-background",
                json!({ "lastStatus": "idle", "background": true }),
            ),
        )
        .await;

        let outcome = call(&state, None, "list_agents", json!({}))
            .await
            .expect("registered")
            .expect("well formed");
        let content = content(outcome);
        let agents = content["agents"].as_array().expect("an array");

        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0]["id"], "agent-one-idle");
        assert_eq!(agents[0]["shortId"], "agent-o");
    }

    #[tokio::test]
    async fn list_agents_without_cwd_filters_by_caller_cwd_and_keeps_all_for_top_level() {
        let state = state(None);
        let _cleanup = TempCleanup(vec![state.home.root().to_path_buf()]);
        let caller = agent("agt_root", json!({ "cwd": "/work/app" }));
        insert(&state, caller.clone()).await;
        insert(
            &state,
            agent("agt_nested", json!({ "cwd": "/work/app/packages/web" })),
        )
        .await;
        insert(
            &state,
            agent("agt_sibling", json!({ "cwd": "/work/other" })),
        )
        .await;

        let scoped = content(
            call(&state, Some(&caller), "list_agents", json!({}))
                .await
                .expect("registered")
                .expect("well formed"),
        );
        let scoped_ids: Vec<&str> = scoped["agents"]
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert_eq!(scoped_ids.len(), 2);
        assert!(scoped_ids.contains(&"agt_root"));
        assert!(scoped_ids.contains(&"agt_nested"));
        assert!(!scoped_ids.contains(&"agt_sibling"));

        let blank_cwd = content(
            call(&state, Some(&caller), "list_agents", json!({ "cwd": "  " }))
                .await
                .expect("registered")
                .expect("well formed"),
        );
        assert_eq!(blank_cwd["agents"].as_array().expect("array").len(), 2);

        let top_level = content(
            call(&state, None, "list_agents", json!({}))
                .await
                .expect("registered")
                .expect("well formed"),
        );
        assert_eq!(top_level["agents"].as_array().expect("array").len(), 3);
    }

    #[tokio::test]
    async fn list_agents_refuses_an_unknown_status() {
        let state = state(None);

        let result = call(
            &state,
            None,
            "list_agents",
            json!({ "statuses": ["bogus"] }),
        )
        .await;

        match result.expect("registered") {
            Err(CallError::InvalidArguments(message)) => {
                assert!(message.contains("bogus"), "message = {message}");
            }
            Err(CallError::UnknownTool) => panic!("the family owns the name"),
            Ok(outcome) => panic!("expected invalid arguments, got {}", failure(outcome)),
        }
    }

    #[tokio::test]
    async fn cancel_agent_succeeds_when_nothing_is_running() {
        let state = state(None);
        insert(&state, agent("agt_cancel", json!({ "lastStatus": "idle" }))).await;

        let outcome = call(
            &state,
            None,
            "cancel_agent",
            json!({ "agentId": "agt_cancel" }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(content(outcome)["success"], false);
    }

    #[tokio::test]
    async fn cancel_agent_refuses_an_unknown_agent() {
        let state = state(None);

        let outcome = call(&state, None, "cancel_agent", json!({ "agentId": "nope" }))
            .await
            .expect("registered")
            .expect("well formed");

        assert!(failure(outcome).contains("Agent not found: nope"));
    }

    #[tokio::test]
    async fn archive_agent_archives_the_record() {
        let state = state(None);
        insert(
            &state,
            agent("agt_archive", json!({ "lastStatus": "idle" })),
        )
        .await;

        let outcome = call(
            &state,
            None,
            "archive_agent",
            json!({ "agentId": "agt_archive" }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(content(outcome)["success"], true);
        let archived = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == "agt_archive")
            .cloned()
            .expect("the record stays");
        assert!(archived.archived_at.is_some());
    }

    #[tokio::test]
    async fn archive_agent_refuses_an_unknown_agent() {
        let state = state(None);

        let outcome = call(&state, None, "archive_agent", json!({ "agentId": "nope" }))
            .await
            .expect("registered")
            .expect("well formed");

        assert!(failure(outcome).contains("Agent not found: nope"));
    }

    #[tokio::test]
    async fn get_agent_activity_summarizes_an_empty_timeline() {
        let state = state(None);
        insert(
            &state,
            agent(
                "agt_activity",
                json!({ "lastStatus": "idle", "lastModeId": "plan" }),
            ),
        )
        .await;

        let outcome = call(
            &state,
            None,
            "get_agent_activity",
            json!({ "agentId": "agt_activity" }),
        )
        .await
        .expect("registered")
        .expect("well formed");
        let content = content(outcome);

        assert_eq!(content["agentId"], "agt_activity");
        assert_eq!(content["updateCount"], 0);
        assert_eq!(content["currentModeId"], "plan");
        assert_eq!(
            content["content"],
            "Showing all 0 activities\n\nNo activity to display."
        );
    }

    #[tokio::test]
    async fn get_agent_activity_refuses_an_unknown_agent() {
        let state = state(None);

        let outcome = call(
            &state,
            None,
            "get_agent_activity",
            json!({ "agentId": "nope" }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert_eq!(failure(outcome), "Agent not found: nope");
    }

    #[tokio::test]
    async fn set_agent_mode_stores_the_mode() {
        let state = state(None);
        insert(&state, agent("agt_mode", json!({ "lastStatus": "idle" }))).await;

        let outcome = call(
            &state,
            None,
            "set_agent_mode",
            json!({ "agentId": "agt_mode", "modeId": "plan" }),
        )
        .await
        .expect("registered")
        .expect("well formed");
        let content = content(outcome);

        assert_eq!(content["success"], true);
        assert_eq!(content["newMode"], "plan");
        let stored = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == "agt_mode")
            .cloned()
            .expect("the record stays");
        assert_eq!(stored.last_mode_id.as_deref(), Some("plan"));
    }

    #[tokio::test]
    async fn set_agent_mode_refuses_a_mode_this_daemon_does_not_advertise() {
        let state = state(None);
        insert(&state, agent("agt_mode", json!({ "lastStatus": "idle" }))).await;

        let outcome = call(
            &state,
            None,
            "set_agent_mode",
            json!({ "agentId": "agt_mode", "modeId": "read-only" }),
        )
        .await
        .expect("registered")
        .expect("well formed");

        assert!(failure(outcome).contains("Invalid mode 'read-only' for Claude provider"));
    }
}
