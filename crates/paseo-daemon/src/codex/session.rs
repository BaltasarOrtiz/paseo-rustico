//! Turns on a long-lived `codex app-server` child, one per agent.
//!
//! The first prompt starts the thread (`thread/start`) and records its id in the agent's
//! persistence handle; every later prompt reuses it, and `thread/resume` runs only when the child
//! does not report the thread as loaded. `turn/start` is an acknowledgement: the native turn id
//! arrives with `turn/started` and the turn ends with `turn/completed`.
//!
//! Notifications become the timeline items this daemon already has. A notification whose item has
//! no Rust variant is dropped rather than invented here (see the S10 notes in the feature
//! document), and `turn/diff/updated` is dropped on purpose, as upstream does.
//!
//! The transport and the turn logic are separate: [`AgentSession`] owns the acquired child and
//! the notification receiver, so a unit test can drive a scripted app-server over
//! `tokio::io::duplex` without a process.

use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use paseo_model::agent::{PersistenceHandle, StoredAgent};
use paseo_proto::timeline::{
    AgentStreamEvent, AgentUsage, TimelineItem, TodoItem, ToolCall, ToolCallStatus,
};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::{oneshot, Mutex};

use crate::codex::policy::{thread_config, McpEndpoint};
use crate::codex::transport::{
    spawn_app_server, CodexConnection, CodexNotification, CodexTransport, TransportConfig,
    TransportError,
};
use crate::providers::CODEX;
use crate::records::update_agent;
use crate::state::{AgentNotice, DaemonState};

/// How long `turn/start` waits for its acknowledgement. Upstream uses 90 s
/// (`codex-app-server-agent.ts:175`).
pub const TURN_START_TIMEOUT: Duration = Duration::from_secs(90);

/// How long `turn/interrupt` waits for its answer. Upstream uses 2 s
/// (`codex-app-server-agent.ts:176`).
pub const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);

/// Why a Codex session could not be acquired.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionError {
    /// The `codex` executable is not there.
    MissingBinary,
    /// The child could not be started.
    Spawn(String),
    /// The handshake with the child failed.
    Handshake(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingBinary => formatter.write_str(
                "The codex executable was not found. Install Codex or set PASEO_CODEX_BINARY",
            ),
            Self::Spawn(message) => {
                write!(formatter, "Could not start codex app-server: {message}")
            }
            Self::Handshake(message) => {
                write!(
                    formatter,
                    "Could not initialize codex app-server: {message}"
                )
            }
        }
    }
}

/// The approval policy, sandbox and reviewer one mode runs with.
///
/// Mirrors `MODE_PRESETS` (`codex-app-server-agent.ts:371-392`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModePreset {
    /// The `approvalPolicy` the thread starts with.
    pub approval_policy: &'static str,
    /// The `sandbox` the thread starts with.
    pub sandbox: &'static str,
    /// The `approvalsReviewer` the thread starts with.
    pub approvals_reviewer: &'static str,
}

/// The preset of one mode. An unknown mode falls back to the daemon's default mode.
#[must_use]
pub fn preset_for_mode(mode: Option<&str>) -> ModePreset {
    match mode {
        Some("auto") => ModePreset {
            approval_policy: "on-request",
            sandbox: "workspace-write",
            approvals_reviewer: "user",
        },
        Some("full-access") => ModePreset {
            approval_policy: "never",
            sandbox: "danger-full-access",
            approvals_reviewer: "user",
        },
        _ => ModePreset {
            approval_policy: "on-request",
            sandbox: "workspace-write",
            approvals_reviewer: "auto_review",
        },
    }
}

fn agent_mode(agent: &StoredAgent) -> Option<&str> {
    agent
        .config
        .mode_id
        .as_deref()
        .or(agent.last_mode_id.as_deref())
}

/// The `thread/start` params of a new Codex thread.
///
/// `mcp` is this turn's injected Paseo server when the daemon's MCP gate let it through. The
/// capability token it carries travels in this request body, never in argv.
#[must_use]
pub fn thread_start_params(agent: &StoredAgent, mcp: Option<&McpEndpoint>) -> Value {
    let preset = preset_for_mode(agent_mode(agent));
    let mut params = Map::new();
    if let Some(model) = agent
        .config
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
    {
        params.insert("model".to_string(), json!(model));
    }
    params.insert("cwd".to_string(), json!(agent.cwd));
    params.insert("approvalPolicy".to_string(), json!(preset.approval_policy));
    params.insert("sandbox".to_string(), json!(preset.sandbox));
    params.insert(
        "approvalsReviewer".to_string(),
        json!(preset.approvals_reviewer),
    );
    params.insert(
        "config".to_string(),
        thread_config(mcp, agent.config.tool_policy.as_ref()),
    );
    Value::Object(params)
}

/// The `turn/start` params of one prompt.
#[must_use]
pub fn turn_start_params(agent: &StoredAgent, thread_id: &str, prompt: &str) -> Value {
    let mut params = Map::new();
    params.insert("threadId".to_string(), json!(thread_id));
    params.insert(
        "input".to_string(),
        json!([{ "type": "text", "text": prompt, "text_elements": [] }]),
    );
    if let Some(model) = agent
        .config
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
    {
        params.insert("model".to_string(), json!(model));
    }
    if let Some(effort) = agent
        .config
        .thinking_option_id
        .as_deref()
        .filter(|effort| !effort.is_empty())
    {
        params.insert("effort".to_string(), json!(effort));
    }
    params.insert("serviceTier".to_string(), json!("default"));
    if !agent.cwd.is_empty() {
        params.insert("cwd".to_string(), json!(agent.cwd));
    }
    Value::Object(params)
}

/// The turn logic of one Codex session.
pub struct CodexSession {
    transport: CodexTransport,
    events: UnboundedReceiver<CodexNotification>,
    thread_id: Option<String>,
    _connection: Option<CodexConnection>,
}

/// One agent's long-lived child, shared between the runner and later units.
pub struct AgentSession {
    transport: CodexTransport,
    session: Mutex<CodexSession>,
}

/// A shared handle to one agent's child.
pub type SharedSession = Arc<AgentSession>;

impl AgentSession {
    /// The transport, for a unit that needs to answer child-initiated requests (T5).
    #[must_use]
    pub fn transport(&self) -> CodexTransport {
        self.transport.clone()
    }

    /// Whether the child is gone. A closed session is replaced on the next turn.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.transport.is_closed()
    }
}

/// Why a turn ended.
#[derive(Debug, PartialEq)]
pub enum TurnResult {
    /// The provider completed the turn, with the usage it reported if any.
    Completed(Option<AgentUsage>),
    /// The turn failed; the message explains why.
    Failed(String),
    /// The turn was interrupted.
    Canceled,
}

fn registry_lock(
    state: &DaemonState,
) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, SharedSession>> {
    state
        .codex_sessions
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn registered(state: &DaemonState, agent_id: &str) -> Option<SharedSession> {
    registry_lock(state).get(agent_id).cloned()
}

fn unregister(state: &DaemonState, agent_id: &str) {
    registry_lock(state).remove(agent_id);
}

/// Drops the agent's child: closes its transport and removes its registry entry.
///
/// The close wakes any turn still reading the session, and the last handle drops the connection,
/// which kills the child. A second call finds nothing and does nothing.
pub fn forget(state: &DaemonState, agent_id: &str) {
    let session = registry_lock(state).remove(agent_id);
    if let Some(session) = session {
        session.transport.close();
    }
}

/// Returns the agent's live child, starting one when there is none.
///
/// # Errors
/// Fails when the executable is missing or the child cannot be started or handshaken.
pub async fn acquire(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Result<SharedSession, SessionError> {
    if let Some(existing) = registered(state, &agent.id) {
        if !existing.is_closed() {
            return Ok(existing);
        }
        unregister(state, &agent.id);
    }
    let created = create(state, agent).await?;
    registry_lock(state).insert(agent.id.clone(), Arc::clone(&created));
    Ok(created)
}

/// Extra arguments of the app-server child, after the `app-server` subcommand.
///
/// Empty on purpose: everything a turn needs travels over the protocol, so the capability token
/// never reaches argv, where the process table would expose it.
fn app_server_extra_args() -> Vec<String> {
    Vec::new()
}

async fn create(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Result<SharedSession, SessionError> {
    let binary = crate::providers::find_codex(state.codex_binary.as_deref())
        .ok_or(SessionError::MissingBinary)?;
    let (connection, events) = spawn_app_server(
        &binary,
        &app_server_extra_args(),
        Some(Path::new(&agent.cwd)),
        TransportConfig::default(),
    )
    .map_err(|error| SessionError::Spawn(error.to_string()))?;
    let transport = connection.transport();
    transport
        .handshake()
        .await
        .map_err(|error| SessionError::Handshake(error.to_string()))?;
    // A child may ask for permission at any point after the handshake, so its handlers are in
    // place before the first turn and they answer through the Codex registry only.
    crate::codex::permissions::install(&transport, state, &agent.id);
    let thread_id = agent
        .persistence
        .as_ref()
        .filter(|handle| handle.provider == CODEX)
        .map(|handle| handle.session_id.clone());
    Ok(Arc::new(AgentSession {
        transport: transport.clone(),
        session: Mutex::new(CodexSession {
            transport,
            events,
            thread_id,
            _connection: Some(connection),
        }),
    }))
}

/// Runs one prompt on an acquired session and settles it when the provider reports completion.
///
/// A turn whose child went away drops the session, so the next turn starts a fresh child.
pub async fn run_turn(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    session: SharedSession,
    prompt: &str,
    cancelled: oneshot::Receiver<()>,
) -> TurnResult {
    let mut guard = session.session.lock().await;
    let result = drive(&mut guard, state, agent, prompt, cancelled).await;
    let closed = guard.transport.is_closed();
    drop(guard);
    if closed {
        unregister(state, &agent.id);
    }
    result
}

/// The turn itself: thread, `turn/start`, then notifications until it settles.
async fn drive(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    prompt: &str,
    cancelled: oneshot::Receiver<()>,
) -> TurnResult {
    let mut cancelled = cancelled;
    if cancelled.try_recv().is_ok() {
        return TurnResult::Canceled;
    }
    if let Err(error) = ensure_thread(session, state, agent).await {
        return TurnResult::Failed(error);
    }
    let Some(thread_id) = session.thread_id.clone() else {
        return TurnResult::Failed("Codex app-server did not return thread id".to_string());
    };
    let params = turn_start_params(agent, &thread_id, prompt);
    if let Err(error) = session
        .transport
        .request_with_timeout("turn/start", params, TURN_START_TIMEOUT)
        .await
    {
        return TurnResult::Failed(format!("Could not start the Codex turn: {error}"));
    }
    event_loop(session, state, &agent.id, &thread_id, cancelled).await
}

async fn ensure_thread(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Result<(), String> {
    if let Some(thread_id) = session.thread_id.clone() {
        return ensure_loaded(session, agent, &thread_id).await;
    }
    // The capability token travels in this request body only: it is built here, right before the
    // call, and never reaches argv, the agent record or a log line.
    let mcp = crate::runner::codex_mcp_endpoint(state, agent).await;
    let response = session
        .transport
        .request("thread/start", thread_start_params(agent, mcp.as_ref()))
        .await
        .map_err(|error| format!("Could not start the Codex thread: {error}"))?;
    let thread_id = response
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Codex app-server did not return thread id".to_string())?;
    session.thread_id = Some(thread_id.to_string());
    remember_thread(state, &agent.id, thread_id).await;
    Ok(())
}

async fn ensure_loaded(
    session: &CodexSession,
    agent: &StoredAgent,
    thread_id: &str,
) -> Result<(), String> {
    let loaded = session
        .transport
        .request("thread/loaded/list", json!({}))
        .await
        .map_err(|error| format!("Could not list Codex threads: {error}"))?;
    let present = loaded
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|id| id.as_str() == Some(thread_id)));
    if present {
        return Ok(());
    }
    let params = json!({
        "threadId": thread_id,
        "cwd": agent.cwd,
        "excludeTurns": true,
    });
    session
        .transport
        .request("thread/resume", params)
        .await
        .map_err(|error| format!("Could not resume the Codex thread: {error}"))?;
    Ok(())
}

async fn remember_thread(state: &Arc<DaemonState>, agent_id: &str, thread_id: &str) {
    let thread_id = thread_id.trim();
    if thread_id.is_empty() {
        return;
    }
    update_agent(state, agent_id, |agent| {
        let same = agent
            .persistence
            .as_ref()
            .is_some_and(|handle| handle.provider == CODEX && handle.session_id == thread_id);
        if !same {
            agent.persistence = Some(PersistenceHandle {
                provider: CODEX.to_string(),
                session_id: thread_id.to_string(),
                native_handle: None,
                metadata: None,
            });
        }
    })
    .await;
}

async fn event_loop(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent_id: &str,
    thread_id: &str,
    mut cancelled: oneshot::Receiver<()>,
) -> TurnResult {
    let events = &mut session.events;
    let transport = session.transport.clone();
    let mut native_turn_id: Option<String> = None;
    let mut cancel_armed = true;
    let mut cancel_pending = false;
    let mut interrupt_sent = false;
    let mut usage = None;
    let close = transport.closed();
    tokio::pin!(close);
    loop {
        let note = tokio::select! {
            // A notification already queued must be read before a close is believed: a child that
            // exited right after `turn/completed` completed the turn, not failed it.
            biased;
            _ = &mut cancelled, if cancel_armed => {
                cancel_armed = false;
                cancel_pending = true;
                if let Some(turn_id) = native_turn_id.as_deref() {
                    match interrupt(&transport, thread_id, turn_id).await {
                        Interrupt::Accepted => interrupt_sent = true,
                        Interrupt::AlreadyIdle => return TurnResult::Canceled,
                        Interrupt::Failed(error) => tracing::warn!(%error, "codex interrupt failed"),
                    }
                }
                None
            }
            note = events.recv() => note,
            reason = &mut close => match events.try_recv() {
                // Everything the child wrote before it went away still belongs to this turn.
                Ok(note) => Some(note),
                Err(_) => return TurnResult::Failed(exit_message(&reason)),
            },
        };
        // `None` means the cancel step ran, or the sender is gone, which only happens once the
        // transport is closed, so the next step fails the turn.
        let Some(note) = note else {
            continue;
        };
        match note.method.as_str() {
            "turn/started" => {
                native_turn_id = turn_id_of(&note.params);
                if cancel_pending && !interrupt_sent {
                    if let Some(turn_id) = native_turn_id.as_deref() {
                        match interrupt(&transport, thread_id, turn_id).await {
                            Interrupt::Accepted => interrupt_sent = true,
                            Interrupt::AlreadyIdle => return TurnResult::Canceled,
                            Interrupt::Failed(error) => {
                                tracing::warn!(%error, "codex interrupt failed");
                            }
                        }
                    }
                }
            }
            "turn/completed" => return settle_turn(&note.params, usage),
            "serverRequest/resolved" => {
                crate::codex::permissions::resolve_server_request(state, agent_id, &note.params)
                    .await;
            }
            "thread/tokenUsage/updated" => {
                if let Some(parsed) = usage_from(&note.params) {
                    usage = Some(parsed);
                }
            }
            _ => emit_notification(state, agent_id, &note),
        }
    }
}

enum Interrupt {
    Accepted,
    AlreadyIdle,
    Failed(String),
}

async fn interrupt(transport: &CodexTransport, thread_id: &str, turn_id: &str) -> Interrupt {
    let params = json!({ "threadId": thread_id, "turnId": turn_id });
    match transport
        .request_with_timeout("turn/interrupt", params, INTERRUPT_TIMEOUT)
        .await
    {
        Ok(_) => Interrupt::Accepted,
        Err(error) if is_already_idle(&error) => Interrupt::AlreadyIdle,
        Err(error) => Interrupt::Failed(error.to_string()),
    }
}

fn is_already_idle(error: &TransportError) -> bool {
    matches!(
        error,
        TransportError::Rpc { message, code: Some(Value::Number(code)), .. }
            if code.as_i64() == Some(-32600) && message == "no active turn to interrupt"
    )
}

fn exit_message(error: &TransportError) -> String {
    match error {
        TransportError::Exited {
            code: Some(code),
            stderr,
        } => format!(
            "Codex app-server exited with code {code}{}",
            stderr_tail(stderr)
        ),
        TransportError::Exited { code: None, stderr } => {
            format!("Codex app-server exited{}", stderr_tail(stderr))
        }
        other => format!("Codex app-server stopped: {other}"),
    }
}

fn stderr_tail(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!(": {trimmed}")
    }
}

fn turn_id_of(params: &Value) -> Option<String> {
    params
        .get("turn")
        .and_then(|turn| turn.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn settle_turn(params: &Value, usage: Option<AgentUsage>) -> TurnResult {
    let turn = params.get("turn");
    match turn
        .and_then(|turn| turn.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("completed")
    {
        "failed" => TurnResult::Failed(
            turn.and_then(|turn| turn.get("error"))
                .and_then(|error| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Codex turn failed")
                .to_string(),
        ),
        "interrupted" => TurnResult::Canceled,
        _ => TurnResult::Completed(usage),
    }
}

fn emit(state: &DaemonState, agent_id: &str, item: TimelineItem) {
    // Nobody connected is fine.
    let _ = state.agent_events.send(AgentNotice {
        agent_id: agent_id.to_string(),
        event: AgentStreamEvent::Timeline {
            provider: CODEX.to_string(),
            item,
        },
    });
}

fn emit_notification(state: &DaemonState, agent_id: &str, note: &CodexNotification) {
    match note.method.as_str() {
        "item/agentMessage/delta" => {
            if let Some(item) = text_delta(&note.params, true) {
                emit(state, agent_id, item);
            }
        }
        "item/reasoning/summaryTextDelta" => {
            if let Some(item) = text_delta(&note.params, false) {
                emit(state, agent_id, item);
            }
        }
        "item/started" => {
            if let Some(item) = tool_item(&note.params, true) {
                emit(state, agent_id, item);
            }
        }
        "item/completed" => {
            if let Some(item) = tool_item(&note.params, false) {
                emit(state, agent_id, item);
            }
        }
        "turn/plan/updated" => emit(state, agent_id, plan_item(&note.params)),
        "warning" => {
            // `TimelineItem` has no notification variant; the text reaches the log only.
            let message = note.params.get("message").and_then(Value::as_str);
            tracing::debug!(message = message.unwrap_or(""), "codex warning");
        }
        _ => {}
    }
}

fn text_delta(params: &Value, assistant: bool) -> Option<TimelineItem> {
    let text = params.get("delta").and_then(Value::as_str)?;
    if assistant {
        let message_id = params
            .get("itemId")
            .and_then(Value::as_str)
            .map(str::to_string);
        return Some(TimelineItem::AssistantMessage {
            text: text.to_string(),
            message_id,
        });
    }
    Some(TimelineItem::Reasoning {
        text: text.to_string(),
    })
}

fn tool_item(params: &Value, running: bool) -> Option<TimelineItem> {
    let item = params.get("item")?;
    let call_id = item.get("id").and_then(Value::as_str)?.to_string();
    let (name, detail) = tool_parts(item)?;
    let status = if running {
        ToolCallStatus::Running
    } else {
        completed_status(item.get("status"))
    };
    let error = (status == ToolCallStatus::Failed).then(|| {
        item.get("error")
            .cloned()
            .unwrap_or_else(|| json!({ "message": "Tool call failed" }))
    });
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name,
        detail,
        status,
        error,
    }))
}

fn tool_parts(item: &Value) -> Option<(String, Value)> {
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => Some(("shell".to_string(), command_detail(item))),
        "fileChange" => Some(("apply_patch".to_string(), file_change_detail(item))),
        "mcpToolCall" => Some((mcp_name(item)?, mcp_detail(item))),
        "webSearch" => Some(("web_search".to_string(), web_search_detail(item))),
        _ => None,
    }
}

fn completed_status(status: Option<&Value>) -> ToolCallStatus {
    match status.and_then(Value::as_str) {
        Some("failed") => ToolCallStatus::Failed,
        Some("canceled") => ToolCallStatus::Canceled,
        _ => ToolCallStatus::Completed,
    }
}

fn command_detail(item: &Value) -> Value {
    let mut input = Map::new();
    if let Some(command) = item.get("command").and_then(command_text) {
        input.insert("command".to_string(), json!(command));
    }
    if let Some(cwd) = item.get("cwd").and_then(Value::as_str) {
        input.insert("cwd".to_string(), json!(cwd));
    }
    let output = item
        .get("aggregatedOutput")
        .and_then(Value::as_str)
        .filter(|output| !output.is_empty());
    crate::history::claude::tool_detail("shell", &Value::Object(input), output)
}

fn command_text(value: &Value) -> Option<String> {
    match value {
        Value::String(command) => Some(command.clone()),
        Value::Array(parts) => {
            let words: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            (!words.is_empty()).then(|| words.join(" "))
        }
        _ => None,
    }
}

fn file_change_detail(item: &Value) -> Value {
    let changes = item.get("changes").cloned().unwrap_or(Value::Null);
    if let Some(first) = changes.as_array().and_then(|changes| changes.first()) {
        let mut input = Map::new();
        if let Some(path) = first
            .get("path")
            .or_else(|| first.get("filePath"))
            .and_then(Value::as_str)
        {
            input.insert("filePath".to_string(), json!(path));
        }
        if let Some(diff) = first
            .get("diff")
            .or_else(|| first.get("patch"))
            .and_then(Value::as_str)
        {
            input.insert("patch".to_string(), json!(diff));
        }
        if !input.is_empty() {
            return crate::history::claude::tool_detail("apply_patch", &Value::Object(input), None);
        }
    }
    json!({ "type": "unknown", "input": changes, "output": Value::Null })
}

fn mcp_name(item: &Value) -> Option<String> {
    let tool = item.get("tool").and_then(Value::as_str)?;
    let server = item.get("server").and_then(Value::as_str).unwrap_or("");
    if server.is_empty() {
        Some(tool.to_string())
    } else {
        Some(format!("{server}.{tool}"))
    }
}

fn mcp_detail(item: &Value) -> Value {
    json!({
        "type": "unknown",
        "input": item.get("arguments").cloned().unwrap_or(Value::Null),
        "output": item.get("result").cloned().unwrap_or(Value::Null),
    })
}

fn web_search_detail(item: &Value) -> Value {
    let mut input = Map::new();
    if let Some(query) = item.get("query").and_then(Value::as_str) {
        input.insert("query".to_string(), json!(query));
    }
    crate::history::claude::tool_detail("web_search", &Value::Object(input), None)
}

fn plan_item(params: &Value) -> TimelineItem {
    let plan = params
        .get("plan")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let items = plan
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let text = entry.get("step").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let status = match entry.get("status").and_then(Value::as_str) {
                Some("completed") => "completed",
                Some("inProgress" | "in_progress") => "in_progress",
                _ => "pending",
            };
            Some(TodoItem {
                text: text.to_string(),
                completed: status == "completed",
                id: Some(index.to_string()),
                status: Some(status.to_string()),
                active_form: None,
            })
        })
        .collect();
    TimelineItem::Todo { items }
}

fn usage_from(params: &Value) -> Option<AgentUsage> {
    let usage = params.get("tokenUsage")?;
    let last = usage.get("last");
    let number = |value: Option<&Value>| value.and_then(Value::as_u64);
    let positive = |value: Option<&Value>| value.and_then(Value::as_u64).filter(|value| *value > 0);
    let max = positive(usage.get("model_context_window"))
        .or_else(|| positive(usage.get("modelContextWindow")));
    let used = positive(last.and_then(|last| last.get("total_tokens")))
        .or_else(|| positive(last.and_then(|last| last.get("totalTokens"))));
    Some(AgentUsage {
        input_tokens: number(last.and_then(|last| last.get("inputTokens"))),
        cached_input_tokens: number(last.and_then(|last| last.get("cachedInputTokens"))),
        output_tokens: number(last.and_then(|last| last.get("outputTokens"))),
        total_cost_usd: None,
        context_window_max_tokens: max,
        context_window_used_tokens: used,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use paseo_model::agent::{AgentStatus, McpToolKind, McpToolRef, ToolPolicy};
    use paseo_proto::lifecycle::DeleteAgentRequest;
    use paseo_proto::session::{KnownMessage, SessionMessage};
    use paseo_store::{DaemonConfig, McpConfig, PaseoHome};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::sync::{broadcast, mpsc};
    use tokio::task::JoinHandle;

    use super::*;

    struct FakeServer {
        requests: mpsc::UnboundedReceiver<Value>,
        outbound: mpsc::UnboundedSender<String>,
        read: JoinHandle<()>,
        write: JoinHandle<()>,
    }

    impl FakeServer {
        fn start() -> (DuplexStream, Self) {
            let (client, server) = tokio::io::duplex(256 * 1024);
            let (requests, request_rx) = mpsc::unbounded_channel();
            let (outbound, mut outbound_rx) = mpsc::unbounded_channel::<String>();
            let (read_half, write_half) = tokio::io::split(server);
            let read = tokio::spawn(async move {
                let mut lines = BufReader::new(read_half).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(value) = serde_json::from_str::<Value>(&line) {
                        let _ = requests.send(value);
                    }
                }
            });
            let write = tokio::spawn(async move {
                let mut writer = write_half;
                while let Some(line) = outbound_rx.recv().await {
                    if line.is_empty() {
                        break;
                    }
                    if writer.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
                // Closing the write half is what the client sees as the child's stdout ending.
                let _ = writer.shutdown().await;
            });
            (
                client,
                Self {
                    requests: request_rx,
                    outbound,
                    read,
                    write,
                },
            )
        }

        async fn next(&mut self) -> Value {
            tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
                .await
                .expect("fake server request within 5 s")
                .expect("fake server request")
        }

        // The helpers mirror the JSON the transport sends; taking ownership reads better here,
        // and every call site builds a fresh literal.
        #[allow(clippy::needless_pass_by_value)]
        fn send(&self, value: Value) {
            self.outbound
                .send(format!("{value}\n"))
                .expect("fake server write");
        }

        #[allow(clippy::needless_pass_by_value)]
        fn respond(&self, request: &Value, result: Value) {
            self.send(json!({
                "id": request.get("id").cloned().unwrap_or(Value::Null),
                "result": result,
            }));
        }

        #[allow(clippy::needless_pass_by_value)]
        fn notify(&self, method: &str, params: Value) {
            self.send(json!({ "method": method, "params": params }));
        }

        /// Writes everything already queued, then closes the child's stdout.
        async fn close_stdout(&mut self) {
            self.outbound
                .send(String::new())
                .expect("fake server close");
            let _ = (&mut self.write).await;
        }

        async fn shutdown(mut self) {
            self.read.abort();
            self.write.abort();
            let _ = (&mut self.write).await;
            let _ = (&mut self.read).await;
        }
    }

    impl Drop for FakeServer {
        fn drop(&mut self) {
            self.read.abort();
            self.write.abort();
        }
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("paseo-codex-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_state(codex_binary: Option<PathBuf>) -> (Arc<DaemonState>, Scratch) {
        let scratch = Scratch::new();
        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home).expect("home directory");
        let state = DaemonState::new_with_codex(
            PaseoHome::at(home),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
            codex_binary,
        );
        (state, scratch)
    }

    fn codex_agent() -> StoredAgent {
        serde_json::from_value(json!({
            "id": "agt_codex",
            "provider": "codex",
            "cwd": "/tmp/project",
            "createdAt": "2026-11-30T00:00:00Z",
            "updatedAt": "2026-11-30T00:00:00Z",
            "config": {
                "modeId": "auto",
                "model": "gpt-5.4",
                "thinkingOptionId": "high"
            }
        }))
        .expect("codex agent")
    }

    async fn open(
        client: DuplexStream,
        server: &mut FakeServer,
    ) -> (CodexTransport, UnboundedReceiver<CodexNotification>) {
        let (read, write) = tokio::io::split(client);
        let (transport, events) = CodexTransport::start(read, write, TransportConfig::default());
        let handshaking = transport.clone();
        let handshake = tokio::spawn(async move { handshaking.handshake().await });
        let init = server.next().await;
        assert_eq!(init["method"], "initialize");
        server.respond(&init, json!({}));
        let initialized = server.next().await;
        assert_eq!(initialized["method"], "initialized");
        handshake.await.expect("handshake task").expect("handshake");
        (transport, events)
    }

    fn shared(
        transport: CodexTransport,
        events: UnboundedReceiver<CodexNotification>,
        thread_id: Option<&str>,
    ) -> SharedSession {
        Arc::new(AgentSession {
            transport: transport.clone(),
            session: Mutex::new(CodexSession {
                transport,
                events,
                thread_id: thread_id.map(str::to_string),
                _connection: None,
            }),
        })
    }

    fn spawn_turn(
        state: &Arc<DaemonState>,
        agent: &StoredAgent,
        session: SharedSession,
        prompt: &str,
    ) -> (oneshot::Sender<()>, JoinHandle<TurnResult>) {
        let (cancel, cancelled) = oneshot::channel();
        let state = Arc::clone(state);
        let agent = agent.clone();
        let prompt = prompt.to_string();
        let handle =
            tokio::spawn(
                async move { run_turn(&state, &agent, session, &prompt, cancelled).await },
            );
        (cancel, handle)
    }

    async fn expect(server: &mut FakeServer, method: &str) -> Value {
        let request = server.next().await;
        assert_eq!(request["method"], method, "unexpected request: {request}");
        request
    }

    async fn next_event(receiver: &mut broadcast::Receiver<AgentNotice>) -> AgentStreamEvent {
        let notice = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("event within 5 s")
            .expect("event");
        notice.event
    }

    async fn start_turn_on_thread(server: &mut FakeServer, loaded: Value) -> Value {
        let list = expect(server, "thread/loaded/list").await;
        server.respond(&list, loaded);
        let turn = expect(server, "turn/start").await;
        server.respond(&turn, json!({}));
        turn
    }

    #[test]
    fn mode_presets_match_upstream() {
        let auto = preset_for_mode(Some("auto"));
        assert_eq!(
            (auto.approval_policy, auto.sandbox, auto.approvals_reviewer),
            ("on-request", "workspace-write", "user")
        );
        let review = preset_for_mode(Some("auto-review"));
        assert_eq!(
            (
                review.approval_policy,
                review.sandbox,
                review.approvals_reviewer
            ),
            ("on-request", "workspace-write", "auto_review")
        );
        let full = preset_for_mode(Some("full-access"));
        assert_eq!(
            (full.approval_policy, full.sandbox, full.approvals_reviewer),
            ("never", "danger-full-access", "user")
        );
        assert_eq!(preset_for_mode(None), review);
    }

    #[test]
    fn turn_params_omit_unset_model_and_effort() {
        let mut agent = codex_agent();
        agent.config.model = None;
        agent.config.thinking_option_id = None;
        let params = turn_start_params(&agent, "thr_1", "hi");
        assert!(params.get("model").is_none(), "{params}");
        assert!(params.get("effort").is_none(), "{params}");
        assert_eq!(params["serviceTier"], "default");
    }

    #[tokio::test]
    async fn thread_start_injects_the_paseo_server_when_the_gate_is_on() {
        let (state, _scratch) = temp_state(None);
        state.config.write().await.mcp = McpConfig {
            enabled: true,
            inject_into_agents: true,
        };
        let mut agent = codex_agent();
        agent.config.tool_policy = Some(ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "paseo".to_string(),
                tool: "list_agents".to_string(),
            }],
        });
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(&state, &agent, shared(transport, events, None), "hi");

        let start = expect(&mut server, "thread/start").await;
        let paseo = &start["params"]["config"]["mcp_servers"]["paseo"];
        assert_eq!(
            paseo["url"],
            "http://127.0.0.1:0/mcp/agents?callerAgentId=agt_codex"
        );
        assert_eq!(
            paseo["http_headers"]["Authorization"],
            format!("Bearer {}", state.mcp_token())
        );
        assert_eq!(paseo["enabled_tools"], json!(["list_agents"]));
        assert_eq!(paseo["default_tools_approval_mode"], "prompt");
        server.respond(&start, json!({ "thread": { "id": "thr_1" } }));
        let turn = expect(&mut server, "turn/start").await;
        server.respond(&turn, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[test]
    fn capability_token_never_reaches_the_child_argv() {
        const TOKEN: &str = "capability-token-that-must-not-leak";
        let endpoint = McpEndpoint::new(
            "http://127.0.0.1:6767/mcp/agents?callerAgentId=agt_codex".to_string(),
            TOKEN,
        );
        let params = thread_start_params(&codex_agent(), Some(&endpoint));
        assert!(
            params.to_string().contains(TOKEN),
            "the bearer belongs in the request body: {params}"
        );
        // The child is launched as `<binary> app-server` plus these extra arguments.
        let argv: Vec<String> = std::iter::once("app-server".to_string())
            .chain(app_server_extra_args())
            .collect();
        assert!(
            !argv.iter().any(|arg| arg.contains(TOKEN)),
            "the token must never reach argv: {argv:?}"
        );
    }

    #[test]
    fn exit_message_carries_the_stderr_tail() {
        let message = exit_message(&TransportError::Exited {
            code: Some(3),
            stderr: "boom".to_string(),
        });
        assert!(message.contains("code 3"), "{message}");
        assert!(message.contains("boom"), "{message}");
    }

    #[tokio::test]
    async fn first_turn_starts_thread_then_turn_and_emits_running() {
        let binary = std::env::temp_dir().join(format!("paseo-codex-bin-{}", uuid::Uuid::new_v4()));
        std::fs::write(&binary, b"").expect("dummy binary");
        let (state, _scratch) = temp_state(Some(binary));
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());

        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), shared(transport, events, None));

        let mut notices = state.agent_events.subscribe();
        let turn_id = crate::runner::start_turn(&state, &agent.id, "hello")
            .await
            .expect("turn starts");
        match next_event(&mut notices).await {
            AgentStreamEvent::TurnStarted {
                provider,
                turn_id: started,
            } => {
                assert_eq!(provider, "codex");
                assert_eq!(started, turn_id);
            }
            other => panic!("expected turn_started, got {other:?}"),
        }
        {
            let agents = state.agents.read().await;
            let stored = agents.iter().find(|agent| agent.id == "agt_codex").unwrap();
            assert_eq!(stored.last_status, AgentStatus::Running);
            assert_eq!(stored.active_turn.as_ref().unwrap().turn_id, turn_id);
        }

        let start = expect(&mut server, "thread/start").await;
        assert_eq!(start["params"]["model"], "gpt-5.4");
        assert_eq!(start["params"]["cwd"], "/tmp/project");
        assert_eq!(start["params"]["approvalPolicy"], "on-request");
        assert_eq!(start["params"]["sandbox"], "workspace-write");
        assert_eq!(start["params"]["approvalsReviewer"], "user");
        assert_eq!(start["params"]["config"], json!({}));
        server.respond(&start, json!({ "thread": { "id": "thr_1" } }));

        let turn = expect(&mut server, "turn/start").await;
        assert_eq!(turn["params"]["threadId"], "thr_1");
        assert_eq!(
            turn["params"]["input"],
            json!([{ "type": "text", "text": "hello", "text_elements": [] }])
        );
        assert_eq!(turn["params"]["model"], "gpt-5.4");
        assert_eq!(turn["params"]["effort"], "high");
        assert_eq!(turn["params"]["serviceTier"], "default");
        assert_eq!(turn["params"]["cwd"], "/tmp/project");
        server.respond(&turn, json!({}));
        server.notify("turn/started", json!({ "turn": { "id": "turn_1" } }));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );

        match next_event(&mut notices).await {
            AgentStreamEvent::TurnCompleted {
                provider,
                turn_id: done,
                usage,
            } => {
                assert_eq!(provider, "codex");
                assert_eq!(done, turn_id);
                assert!(usage.is_none());
            }
            other => panic!("expected turn_completed, got {other:?}"),
        }
        let stored = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == "agt_codex")
            .cloned()
            .unwrap();
        let persistence = stored.persistence.expect("thread persisted");
        assert_eq!(persistence.provider, "codex");
        assert_eq!(persistence.session_id, "thr_1");
        assert_eq!(stored.last_status, AgentStatus::Idle);
    }

    #[tokio::test]
    async fn deltas_become_assistant_and_reasoning_items() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );

        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "item/agentMessage/delta",
            json!({ "itemId": "msg_1", "delta": "hi" }),
        );
        server.notify(
            "item/reasoning/summaryTextDelta",
            json!({ "itemId": "rs_1", "delta": "thinking" }),
        );
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::AssistantMessage { text, message_id },
                ..
            } => {
                assert_eq!(text, "hi");
                assert_eq!(message_id.as_deref(), Some("msg_1"));
            }
            other => panic!("expected assistant message, got {other:?}"),
        }
        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::Reasoning { text },
                ..
            } => assert_eq!(text, "thinking"),
            other => panic!("expected reasoning, got {other:?}"),
        }
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn tool_items_map_to_expected_names() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;

        for item in [
            json!({ "type": "commandExecution", "id": "cmd_1", "command": ["git", "status"] }),
            json!({ "type": "fileChange", "id": "fc_1", "changes": [{ "path": "src/lib.rs", "diff": "diff" }] }),
            json!({ "type": "mcpToolCall", "id": "mcp_1", "server": "paseo", "tool": "list_workspaces", "arguments": {} }),
            json!({ "type": "webSearch", "id": "web_1", "query": "rust" }),
        ] {
            server.notify("item/started", json!({ "item": item }));
        }
        server.notify(
            "item/completed",
            json!({
                "item": {
                    "type": "commandExecution",
                    "id": "cmd_1",
                    "command": "git status",
                    "status": "completed",
                    "aggregatedOutput": "clean"
                }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );

        let mut calls = Vec::new();
        for _ in 0..5 {
            match next_event(&mut notices).await {
                AgentStreamEvent::Timeline {
                    item: TimelineItem::ToolCall(call),
                    ..
                } => calls.push(call),
                other => panic!("expected tool call, got {other:?}"),
            }
        }
        let names: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "shell",
                "apply_patch",
                "paseo.list_workspaces",
                "web_search",
                "shell"
            ]
        );
        assert_eq!(calls[0].status, ToolCallStatus::Running);
        assert_eq!(calls[4].status, ToolCallStatus::Completed);
        assert_eq!(calls[4].detail["type"], "shell");
        assert_eq!(calls[4].detail["output"], "clean");
        assert_eq!(calls[1].detail["type"], "edit");
        assert_eq!(calls[3].detail["type"], "search");
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn turn_completed_carries_usage() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "thread/tokenUsage/updated",
            json!({
                "tokenUsage": {
                    "last": {
                        "inputTokens": 10,
                        "cachedInputTokens": 2,
                        "outputTokens": 5,
                        "total_tokens": 17
                    },
                    "model_context_window": 400_000
                }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        let expected = AgentUsage {
            input_tokens: Some(10),
            cached_input_tokens: Some(2),
            output_tokens: Some(5),
            total_cost_usd: None,
            context_window_max_tokens: Some(400_000),
            context_window_used_tokens: Some(17),
        };
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(Some(expected)));
    }

    #[tokio::test]
    async fn failed_turn_settles_failed() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "failed", "error": { "message": "boom" } } }),
        );
        assert_eq!(
            handle.await.unwrap(),
            TurnResult::Failed("boom".to_string())
        );
    }

    #[tokio::test]
    async fn interrupted_turn_settles_canceled() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "interrupted" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
    }

    #[tokio::test]
    async fn second_turn_reuses_the_thread() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport, events, None);

        let (_cancel, first) = spawn_turn(&state, &agent, Arc::clone(&session), "one");
        let start = expect(&mut server, "thread/start").await;
        server.respond(&start, json!({ "thread": { "id": "thr_1" } }));
        let turn = expect(&mut server, "turn/start").await;
        server.respond(&turn, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(first.await.unwrap(), TurnResult::Completed(None));

        let (_cancel, second) = spawn_turn(&state, &agent, session, "two");
        let list = expect(&mut server, "thread/loaded/list").await;
        server.respond(&list, json!({ "data": ["thr_1"] }));
        let turn = expect(&mut server, "turn/start").await;
        assert_eq!(turn["params"]["threadId"], "thr_1");
        server.respond(&turn, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(second.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn missing_loaded_thread_resumes() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        let list = expect(&mut server, "thread/loaded/list").await;
        server.respond(&list, json!({ "data": [] }));
        let resume = expect(&mut server, "thread/resume").await;
        assert_eq!(resume["params"]["threadId"], "thr_1");
        assert_eq!(resume["params"]["cwd"], "/tmp/project");
        assert_eq!(resume["params"]["excludeTurns"], true);
        server.respond(&resume, json!({}));
        let turn = expect(&mut server, "turn/start").await;
        server.respond(&turn, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn cancel_sends_interrupt_with_the_native_id() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify("turn/started", json!({ "turn": { "id": "turn_1" } }));
        cancel.send(()).expect("cancel");
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["threadId"], "thr_1");
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        server.respond(&interrupt, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "interrupted" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
    }

    #[tokio::test]
    async fn cancel_before_started_waits_for_the_native_id() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        cancel.send(()).expect("cancel");
        assert!(
            tokio::time::timeout(Duration::from_millis(50), server.requests.recv())
                .await
                .is_err(),
            "the interrupt must wait for turn/started"
        );
        server.notify("turn/started", json!({ "turn": { "id": "turn_1" } }));
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        server.respond(&interrupt, json!({}));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "interrupted" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
    }

    #[tokio::test]
    async fn a_server_request_resolution_cancels_the_pending_elicitation() {
        use paseo_proto::permissions::{PermissionRequest, PermissionResponse};

        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        crate::codex::permissions::install(&transport, &state, &agent.id);
        let (_cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;

        server.send(json!({
            "id": 9,
            "method": "mcpServer/elicitation/request",
            "params": {
                "threadId": "thr_1",
                "turnId": "turn_1",
                "serverName": "paseo",
                "mode": "form",
                "message": "Approve the tool",
                "requestedSchema": {}
            }
        }));
        let request: PermissionRequest = match next_event(&mut notices).await {
            AgentStreamEvent::PermissionRequested { request, .. } => *request,
            other => panic!("expected a permission request, got {other:?}"),
        };
        assert_eq!(request.name, "CodexMcpElicitation");

        server.notify("serverRequest/resolved", json!({ "requestId": 9 }));
        let response = server.next().await;
        assert_eq!(response["id"], 9);
        assert_eq!(
            response["result"],
            json!({ "action": "cancel", "content": null, "_meta": null })
        );
        match next_event(&mut notices).await {
            AgentStreamEvent::PermissionResolved {
                provider,
                request_id,
                resolution,
            } => {
                assert_eq!(provider, "codex");
                assert_eq!(request_id, request.id);
                assert_eq!(
                    resolution,
                    PermissionResponse::Deny {
                        selected_action_id: None,
                        message: None,
                        interrupt: Some(true)
                    }
                );
            }
            other => panic!("expected a permission resolution, got {other:?}"),
        }
        assert!(state.codex_permissions.lock().unwrap().is_empty());
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn child_exit_fails_the_turn_and_drops_the_session() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport, events, Some("thr_1"));
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), Arc::clone(&session));
        let (_cancel, handle) = spawn_turn(&state, &agent, session, "hello");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.shutdown().await;
        match handle.await.unwrap() {
            TurnResult::Failed(message) => {
                assert!(message.contains("exited"), "{message}");
            }
            other => panic!("expected failure, got {other:?}"),
        }
        assert!(
            state
                .codex_sessions
                .lock()
                .unwrap()
                .get(&agent.id)
                .is_none(),
            "a closed session must be dropped"
        );
    }

    #[tokio::test]
    async fn a_completed_turn_survives_the_child_exiting_right_after_it() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport, events, Some("thr_1"));
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), Arc::clone(&session));
        let (cancel, handle) = spawn_turn(&state, &agent, session, "hello");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify("turn/started", json!({ "turn": { "id": "turn_1" } }));
        // The turn is held inside the interrupt request while the child completes and goes away,
        // so the completion is queued before the close is observed.
        cancel.send(()).expect("cancel");
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        server.close_stdout().await;
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    fn delete_request(agent_id: &str, request_id: &str) -> DeleteAgentRequest {
        DeleteAgentRequest {
            request_id: request_id.to_string(),
            agent_id: agent_id.to_string(),
        }
    }

    #[tokio::test]
    async fn deleting_an_agent_closes_its_child_and_forgets_the_session() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let probe = transport.clone();
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), shared(transport, events, Some("thr_1")));
        let (decide, decided) = oneshot::channel();
        state.codex_permissions.lock().unwrap().insert(
            (agent.id.clone(), "permission-apr_2".to_string()),
            crate::codex::permissions::PendingCodexPermission {
                agent_id: agent.id.clone(),
                provider: CODEX.to_string(),
                request_id: 4,
                kind: crate::codex::permissions::PendingKind::Tool,
                decide,
            },
        );

        let reply = crate::removal::delete(&state, &delete_request(&agent.id, "del-1")).await;
        assert!(matches!(
            reply,
            SessionMessage::Known(KnownMessage::AgentDeleted(_))
        ));
        assert!(
            state
                .codex_sessions
                .lock()
                .unwrap()
                .get(&agent.id)
                .is_none(),
            "the deleted agent's child must not stay registered"
        );
        assert!(probe.is_closed(), "the child's transport must be closed");
        assert_eq!(
            decided.await.expect("the child is answered"),
            json!({ "decision": "cancel" })
        );
        assert!(
            state.codex_permissions.lock().unwrap().is_empty(),
            "the deleted agent's pending questions must go"
        );

        // A second delete finds nothing and is refused, never a panic or a second notice.
        let again = crate::removal::delete(&state, &delete_request(&agent.id, "del-2")).await;
        assert!(matches!(
            again,
            SessionMessage::Known(KnownMessage::RpcError(_))
        ));
    }
}
