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

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use paseo_model::agent::{PersistenceHandle, StoredAgent};
use paseo_proto::provider_subagents::ProviderSubagentStatus;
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
use crate::provider_subagents::{Event as SubagentEvent, Upsert as SubagentUpsert};
use crate::providers::CODEX;
use crate::records::update_agent;
use crate::state::{AgentNotice, DaemonState};

/// How long `turn/start` waits for its acknowledgement. Upstream uses 90 s
/// (`codex-app-server-agent.ts:175`).
pub const TURN_START_TIMEOUT: Duration = Duration::from_secs(90);

/// How long `turn/interrupt` waits for its answer. Upstream uses 2 s
/// (`codex-app-server-agent.ts:176`).
pub const INTERRUPT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long `thread/archive` and `thread/unarchive` wait before the call is abandoned.
pub const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a thread setup call (`thread/start`, `thread/loaded/list`, `thread/resume`) waits
/// before the turn fails. Upstream leaves them on the transport's 14-day default, so a wedged child
/// kept the agent busy; this bound is the daemon's own. The turn's cancel interrupts them too.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a Codex session could not be acquired.
#[derive(Debug, PartialEq, Eq)]
pub enum SessionError {
    /// The `codex` executable is not there.
    MissingBinary,
    /// The child could not be started.
    Spawn(String),
    /// The handshake with the child failed.
    Handshake(String),
    /// A request to the child failed or was refused.
    Request(String),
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
            Self::Request(message) => write!(formatter, "Codex app-server refused: {message}"),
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
    buffers: Buffers,
    /// The provider-owned children this session routes by child thread id.
    children: Children,
    _connection: Option<CodexConnection>,
}

/// The spawn card one provider-owned child belongs to
/// (`codex-app-server-agent.ts:6470-6535` keeps the same per-call state).
#[derive(Debug, Clone, PartialEq)]
struct ChildRoute {
    /// The card the client pairs with this child.
    card: ToolCall,
    /// The child thread that emitted the spawn, when the spawn itself happened inside a child.
    parent_subagent_id: Option<String>,
}

/// The provider-owned children this session has routed, by child thread id.
#[derive(Default)]
struct Children {
    /// One entry per child, created by its spawn or by its first `started` activity.
    routes: HashMap<String, ChildRoute>,
}

/// What routing one item did.
#[derive(Default)]
struct Routed {
    /// The children whose card the item changed.
    changed: Vec<String>,
    /// Whether the item was folded into an existing card instead of producing one of its own
    /// (`codex-app-server-agent.ts:6548-6589`).
    consumed: bool,
}

/// What a turn accumulates while it runs.
#[derive(Default)]
struct Buffers {
    /// Warnings already shown. Upstream drops a repeat for the life of the agent
    /// (`codex-app-server-agent.ts:7052-7059`), so this one is never cleared.
    warnings: BTreeSet<String>,
    /// Command output streamed for a call that has not completed yet.
    command_output: HashMap<String, String>,
    /// File-change output streamed for a call that has not completed yet.
    file_change_output: HashMap<String, String>,
    /// Compaction completions seen as an item and not yet matched by the notification.
    unpaired_compaction_items: usize,
    /// Compaction notifications seen and not yet matched by an item completion.
    unpaired_compaction_notifications: usize,
}

impl Buffers {
    /// Whether this warning is the first one with that text.
    fn warning_is_new(&mut self, message: &str) -> bool {
        self.warnings.insert(message.to_string())
    }

    /// Keeps a chunk of command output until the call that produced it completes.
    fn push_command(&mut self, id: &str, text: &str) {
        self.command_output
            .entry(id.to_string())
            .or_default()
            .push_str(text);
    }

    /// Keeps a chunk of file-change output until the call that produced it completes.
    fn push_file_change(&mut self, id: &str, text: &str) {
        self.file_change_output
            .entry(id.to_string())
            .or_default()
            .push_str(text);
    }

    /// The output streamed for a call, taken once the call completes.
    fn take_output(&mut self, id: &str) -> Option<String> {
        self.command_output
            .remove(id)
            .or_else(|| self.file_change_output.remove(id))
            .filter(|text| !text.is_empty())
    }

    /// Drops what a call streamed before it was announced again.
    fn forget_output(&mut self, id: &str) {
        self.command_output.remove(id);
        self.file_change_output.remove(id);
    }

    /// Drops what belongs to one turn. The warnings stay: they are the session's, not the turn's.
    fn end_turn(&mut self) {
        self.command_output.clear();
        self.file_change_output.clear();
        self.unpaired_compaction_items = 0;
        self.unpaired_compaction_notifications = 0;
    }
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
    disconnect(state, agent_id);
    super::history::forget(state, agent_id);
}

/// Drops the agent's child but keeps what the daemon knows about its thread, including the last
/// reading, so the next read can tell whether the thread was replaced.
pub fn disconnect(state: &DaemonState, agent_id: &str) {
    let session = registry_lock(state).remove(agent_id);
    if let Some(session) = session {
        session.transport.close();
    }
}

/// Archives a thread on a throwaway app-server, the way upstream does
/// (`codex-app-server-agent.ts:8552-8587`).
///
/// There is no restore branch: this daemon has no archive undo, and an unexercised one would only
/// be dead code (P4.3 advisory #23).
///
/// # Errors
/// Fails when the executable is missing or the child refuses the call.
pub async fn archive_thread(state: &Arc<DaemonState>, thread_id: &str) -> Result<(), SessionError> {
    let binary = crate::providers::find_codex(state.codex_binary.as_deref())
        .ok_or(SessionError::MissingBinary)?;
    let (connection, _events) = spawn_app_server(
        &binary,
        &app_server_extra_args(),
        None,
        TransportConfig::default(),
    )
    .map_err(|error| SessionError::Spawn(error.to_string()))?;
    let transport = connection.transport();
    let call = async {
        transport
            .handshake()
            .await
            .map_err(|error| SessionError::Handshake(error.to_string()))?;
        transport
            .request_with_timeout(
                "thread/archive",
                json!({ "threadId": thread_id }),
                ARCHIVE_TIMEOUT,
            )
            .await
            .map(|_| ())
            .map_err(|error| SessionError::Request(error.to_string()))
    }
    .await;
    connection.close().await;
    call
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
            buffers: Buffers::default(),
            children: Children::default(),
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

/// Why a thread setup call did not produce an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum SetupError {
    /// The caller cancelled the turn while the call was in flight.
    Canceled,
    /// The call failed or timed out; the message names the method.
    Failed(String),
}

impl SetupError {
    /// Prefixes a failure with what the turn was doing. A cancel stays a cancel.
    fn wrap(self, context: &str) -> Self {
        match self {
            Self::Canceled => Self::Canceled,
            Self::Failed(message) => Self::Failed(format!("{context}: {message}")),
        }
    }
}

/// Runs one thread setup call, bounded by `timeout` and interrupted by the turn's cancel.
async fn setup_request(
    transport: &CodexTransport,
    method: &str,
    params: Value,
    timeout: Duration,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<Value, SetupError> {
    let call = transport.request_with_timeout(method, params, timeout);
    tokio::pin!(call);
    tokio::select! {
        answer = &mut call => answer.map_err(|error| SetupError::Failed(error.to_string())),
        _ = &mut *cancelled => Err(SetupError::Canceled),
    }
}

/// Routes child-thread notifications queued outside a turn and throws away late root or
/// unthreaded notices so they never enter the next turn.
fn drain(session: &mut CodexSession, state: &DaemonState, agent_id: &str) {
    let root = session.thread_id.as_deref();
    while let Ok(note) = session.events.try_recv() {
        let Some(named) = note.params.get("threadId").and_then(Value::as_str) else {
            continue;
        };
        if root.is_some_and(|root| named != root) {
            route_child_note(state, agent_id, &mut session.children, &note);
        }
    }
}

/// The turn itself, with the per-turn buffers dropped around it whatever happens.
async fn drive(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    prompt: &str,
    cancelled: oneshot::Receiver<()>,
) -> TurnResult {
    let result = drive_turn(session, state, agent, prompt, cancelled).await;
    drain(session, state, &agent.id);
    session.buffers.end_turn();
    result
}

/// Thread, `turn/start`, then notifications until the turn settles.
async fn drive_turn(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    prompt: &str,
    cancelled: oneshot::Receiver<()>,
) -> TurnResult {
    let mut cancelled = cancelled;
    drain(session, state, &agent.id);
    if cancelled.try_recv().is_ok() {
        return TurnResult::Canceled;
    }
    if let Err(error) = ensure_thread(session, state, agent, &mut cancelled).await {
        return match error {
            SetupError::Canceled => {
                // A setup call nobody waits for anymore would leave the child answering a turn
                // that is over, so the session goes with the cancel.
                session.transport.close();
                TurnResult::Canceled
            }
            SetupError::Failed(message) => TurnResult::Failed(message),
        };
    }
    let Some(thread_id) = session.thread_id.clone() else {
        return TurnResult::Failed("Codex app-server did not return thread id".to_string());
    };
    let params = turn_start_params(agent, &thread_id, prompt);
    match start_native_turn(&session.transport, params, &mut cancelled).await {
        Ok(cancel_requested) => {
            event_loop(
                session,
                state,
                &agent.id,
                &thread_id,
                cancelled,
                cancel_requested,
            )
            .await
        }
        Err(SetupError::Canceled) => {
            // The turn never got its acknowledgement, so nothing is left to interrupt: the child
            // goes with the cancel, exactly as a cancelled setup call does.
            session.transport.close();
            TurnResult::Canceled
        }
        Err(SetupError::Failed(message)) => {
            TurnResult::Failed(format!("Could not start the Codex turn: {message}"))
        }
    }
}

/// Starts the native turn, honouring a cancel while the acknowledgement is in flight.
///
/// A cancel that races the acknowledgement is not a dead child: the ack normally lands at once, so
/// it gets `INTERRUPT_TIMEOUT` to arrive and the turn is interrupted from the event loop instead.
/// The returned flag tells the loop that the cancel was already asked for.
async fn start_native_turn(
    transport: &CodexTransport,
    params: Value,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<bool, SetupError> {
    let call = transport.request_with_timeout("turn/start", params, TURN_START_TIMEOUT);
    tokio::pin!(call);
    tokio::select! {
        answer = &mut call => answer
            .map(|_| false)
            .map_err(|error| SetupError::Failed(error.to_string())),
        _ = &mut *cancelled => match tokio::time::timeout(INTERRUPT_TIMEOUT, &mut call).await {
            Ok(Ok(_)) => Ok(true),
            Ok(Err(error)) => Err(SetupError::Failed(error.to_string())),
            Err(_) => Err(SetupError::Canceled),
        },
    }
}

async fn ensure_thread(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<(), SetupError> {
    if let Some(thread_id) = session.thread_id.clone() {
        return ensure_loaded(session, agent, &thread_id, cancelled).await;
    }
    // The capability token travels in this request body only: it is built here, right before the
    // call, and never reaches argv, the agent record or a log line.
    let mcp = crate::runner::codex_mcp_endpoint(state, agent).await;
    let params = thread_start_params(agent, mcp.as_ref());
    let response = setup_request(
        &session.transport,
        "thread/start",
        params,
        SETUP_TIMEOUT,
        cancelled,
    )
    .await
    .map_err(|error| error.wrap("Could not start the Codex thread"))?;
    let thread_id = response
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            SetupError::Failed("Codex app-server did not return thread id".to_string())
        })?;
    session.thread_id = Some(thread_id.to_string());
    remember_thread(state, &agent.id, thread_id).await;
    Ok(())
}

async fn ensure_loaded(
    session: &CodexSession,
    agent: &StoredAgent,
    thread_id: &str,
    cancelled: &mut oneshot::Receiver<()>,
) -> Result<(), SetupError> {
    let loaded = setup_request(
        &session.transport,
        "thread/loaded/list",
        json!({}),
        SETUP_TIMEOUT,
        cancelled,
    )
    .await
    .map_err(|error| error.wrap("Could not list Codex threads"))?;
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
    let resumed = setup_request(
        &session.transport,
        "thread/resume",
        params,
        SETUP_TIMEOUT,
        cancelled,
    )
    .await;
    match resumed {
        Ok(_) => Ok(()),
        // A thread archived outside this daemon is restored and resumed, like upstream
        // (`codex-app-server-agent.ts:162-168, 4595-4609`).
        Err(SetupError::Failed(message)) if message.contains("is archived") => {
            match setup_request(
                &session.transport,
                "thread/unarchive",
                json!({ "threadId": thread_id }),
                SETUP_TIMEOUT,
                cancelled,
            )
            .await
            {
                // Restoring a thread that holds no archived rollout is what the caller wanted
                // anyway (`codex-app-server-agent.ts:4602-4604`).
                Ok(_) => {}
                Err(SetupError::Failed(message))
                    if message.contains("no archived rollout found") => {}
                Err(error) => return Err(error.wrap("Could not unarchive the Codex thread")),
            }
            setup_request(
                &session.transport,
                "thread/resume",
                json!({ "threadId": thread_id, "cwd": agent.cwd, "excludeTurns": true }),
                SETUP_TIMEOUT,
                cancelled,
            )
            .await
            .map_err(|error| error.wrap("Could not resume the Codex thread"))?;
            Ok(())
        }
        Err(error) => Err(error.wrap("Could not resume the Codex thread")),
    }
}

pub(super) async fn remember_thread(state: &Arc<DaemonState>, agent_id: &str, thread_id: &str) {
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

/// Where the turn stands in its cancellation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelPhase {
    /// Waiting for the cancel request.
    Armed,
    /// Requested, and the interrupt waits for the native turn id (`turn/started`).
    Pending,
    /// The interrupt reached the child.
    Sent,
    /// The child holds no active turn; the queued notifications settle the turn.
    Confirmed,
}

/// Mutable turn-loop state a single notification can change.
struct TurnFlow<'a> {
    transport: &'a CodexTransport,
    state: &'a Arc<DaemonState>,
    agent_id: &'a str,
    thread_id: &'a str,
    native_turn_id: Option<String>,
    phase: CancelPhase,
    usage: Option<AgentUsage>,
}

impl TurnFlow<'_> {
    /// Interrupts the native turn.
    ///
    /// When the child answers that it holds no active turn, everything it already wrote is drained
    /// first: a completion that raced the interrupt owns the turn, so the cancel is only believed
    /// once the queue is empty (codex-app-server-agent.ts:6223-6231).
    async fn interrupt(
        &mut self,
        events: &mut UnboundedReceiver<CodexNotification>,
        pending: &mut VecDeque<CodexNotification>,
    ) {
        let Some(turn_id) = self.native_turn_id.clone() else {
            return;
        };
        match interrupt(self.transport, self.thread_id, &turn_id).await {
            Interrupt::Accepted => self.phase = CancelPhase::Sent,
            Interrupt::AlreadyIdle => {
                drain_queued(events, pending);
                self.phase = CancelPhase::Confirmed;
            }
            Interrupt::Failed(error) => tracing::warn!(%error, "codex interrupt failed"),
        }
    }
}

async fn event_loop(
    session: &mut CodexSession,
    state: &Arc<DaemonState>,
    agent_id: &str,
    thread_id: &str,
    mut cancelled: oneshot::Receiver<()>,
    cancel_requested: bool,
) -> TurnResult {
    let transport = session.transport.clone();
    let buffers = &mut session.buffers;
    let events = &mut session.events;
    let children = &mut session.children;
    let mut flow = TurnFlow {
        transport: &transport,
        state,
        agent_id,
        thread_id,
        native_turn_id: None,
        phase: if cancel_requested {
            CancelPhase::Pending
        } else {
            CancelPhase::Armed
        },
        usage: None,
    };
    let mut pending: VecDeque<CodexNotification> = VecDeque::new();
    loop {
        // A cancel the child answered as already idle is believed only once nothing it wrote is
        // still waiting.
        if flow.phase == CancelPhase::Confirmed && pending.is_empty() {
            return TurnResult::Canceled;
        }
        let note = if let Some(queued) = pending.pop_front() {
            Some(queued)
        } else {
            tokio::select! {
                // A notification already queued must be read before a close is believed: a child
                // that exited right after `turn/completed` completed the turn, not failed it.
                biased;
                _ = &mut cancelled, if flow.phase == CancelPhase::Armed => {
                    flow.phase = CancelPhase::Pending;
                    flow.interrupt(events, &mut pending).await;
                    None
                }
                note = events.recv() => note,
                // A fresh future every step: once the client is closed it answers immediately, so
                // a spent close is never polled twice, and what the child already wrote is read
                // first.
                reason = transport.closed() => match events.try_recv() {
                    // Everything the child wrote before it went away still belongs to this turn.
                    Ok(note) => Some(note),
                    // A child this daemon closed itself (archive or delete giving up on the cancel
                    // wait, a rewind, a retired session) cannot fail a turn that nobody waits for.
                    Err(_) if reason == TransportError::Closed => return TurnResult::Canceled,
                    Err(_) => return TurnResult::Failed(exit_message(&reason)),
                },
            }
        };
        // `None` means the cancel step ran, or the sender is gone, which only happens once the
        // transport is closed, so the next step fails the turn.
        let Some(note) = note else {
            continue;
        };
        // Every notification is routed by the thread it names, not only the turn boundaries
        // (codex-app-server-agent.ts:6223-6231); one without a thread belongs to this one.
        if let Some(named) = note.params.get("threadId").and_then(Value::as_str) {
            if named != thread_id {
                // A provider-owned child's rows go to the child's own timeline, never to this
                // turn's (`codex-app-server-agent.ts:6463-6468,7473-7502`).
                route_child_note(flow.state, flow.agent_id, children, &note);
                continue;
            }
        }
        if let Some(result) =
            handle_note(&mut flow, buffers, events, &mut pending, children, note).await
        {
            return result;
        }
    }
}

/// Applies one notification that belongs to this thread. Returns the result when it ends the turn.
async fn handle_note(
    flow: &mut TurnFlow<'_>,
    buffers: &mut Buffers,
    events: &mut UnboundedReceiver<CodexNotification>,
    pending: &mut VecDeque<CodexNotification>,
    children: &mut Children,
    note: CodexNotification,
) -> Option<TurnResult> {
    match note.method.as_str() {
        "thread/compacted" => {
            // The item completion is the other channel for this event; only one row is shown.
            if consume_compaction(buffers, CompactionChannel::Notification) {
                let turn_id = note.params.get("turnId").and_then(Value::as_str);
                emit(flow.state, flow.agent_id, compaction_row(turn_id));
            }
        }
        "turn/started" => {
            // The provider is running this prompt now, so no rewind may call it unacknowledged.
            flow.state.acknowledge_client_message(flow.agent_id);
            flow.native_turn_id = turn_id_of(&note.params);
            if flow.phase == CancelPhase::Pending {
                flow.interrupt(events, pending).await;
            }
        }
        "turn/completed" => return Some(settle_turn(&note.params, flow.usage.take())),
        "serverRequest/resolved" => {
            crate::codex::permissions::resolve_server_request(
                flow.state,
                flow.agent_id,
                &note.params,
            )
            .await;
        }
        "thread/tokenUsage/updated" => {
            // The live event goes out with the notification; the completed turn keeps its own
            // copy, as upstream does (codex-app-server-agent.ts:7131-7138).
            if let Some(parsed) = usage_from(&note.params) {
                emit_event(
                    flow.state,
                    flow.agent_id,
                    AgentStreamEvent::UsageUpdated {
                        provider: CODEX.to_string(),
                        usage: parsed.clone(),
                    },
                );
                flow.usage = Some(parsed);
            }
        }
        _ => emit_notification(flow.state, flow.agent_id, &note, buffers, children),
    }
    None
}

/// Moves every queued notification out of the channel so the event loop routes child notices and
/// applies any root completion before settling the cancel.
fn drain_queued(
    events: &mut UnboundedReceiver<CodexNotification>,
    pending: &mut VecDeque<CodexNotification>,
) {
    while let Ok(note) = events.try_recv() {
        pending.push_back(note);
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

fn emit_event(state: &DaemonState, agent_id: &str, event: AgentStreamEvent) {
    // Nobody connected is fine.
    let _ = state.agent_events.send(AgentNotice {
        agent_id: agent_id.to_string(),
        event,
    });
}

pub(crate) fn emit(state: &DaemonState, agent_id: &str, item: TimelineItem) {
    emit_event(
        state,
        agent_id,
        AgentStreamEvent::Timeline {
            provider: CODEX.to_string(),
            item,
        },
    );
}

/// The item id a streamed delta belongs to: the app-server names it `itemId`, and a call id is
/// accepted as the fallback upstream uses.
fn delta_item_id(params: &Value) -> Option<&str> {
    params
        .get("itemId")
        .or_else(|| params.get("callId"))
        .and_then(Value::as_str)
}

/// The text of one output delta: `delta`, or the `chunk` the command channel uses.
fn delta_text(params: &Value) -> Option<&str> {
    params
        .get("delta")
        .or_else(|| params.get("chunk"))
        .and_then(Value::as_str)
}

fn emit_notification(
    state: &DaemonState,
    agent_id: &str,
    note: &CodexNotification,
    buffers: &mut Buffers,
    children: &mut Children,
) {
    let params = &note.params;
    match note.method.as_str() {
        "item/agentMessage/delta" => {
            if let Some(item) = text_delta(params, true) {
                emit(state, agent_id, item);
            }
        }
        "item/reasoning/summaryTextDelta" => {
            if let Some(item) = text_delta(params, false) {
                emit(state, agent_id, item);
            }
        }
        "item/started" => {
            if let Some(item) = params
                .get("item")
                .and_then(|item| item.get("id"))
                .and_then(Value::as_str)
            {
                buffers.forget_output(item);
            }
            if let Some(updated) = register_root_item(state, agent_id, children, params) {
                emit(state, agent_id, updated);
            } else if let Some(item) =
                tool_item(params, true, buffers).or_else(|| subagent_item(params))
            {
                emit(state, agent_id, item);
            }
        }
        "item/completed" => {
            // The provider may spell the type in PascalCase, so it is normalized first
            // (`codex-app-server-agent.ts:7229-7234`).
            let compaction = params
                .get("item")
                .map(super::history::normalized)
                .is_some_and(|item| {
                    item.get("type").and_then(Value::as_str) == Some("contextCompaction")
                });
            if compaction {
                if consume_compaction(buffers, CompactionChannel::Item) {
                    let turn_id = params.get("turnId").and_then(Value::as_str);
                    emit(state, agent_id, compaction_row(turn_id));
                }
            } else if let Some(updated) = register_root_item(state, agent_id, children, params) {
                emit(state, agent_id, updated);
            } else if let Some(item) = tool_item(params, false, buffers)
                .or_else(|| subagent_item(params))
                .or_else(|| image_item(params))
            {
                emit(state, agent_id, item);
            }
        }
        "item/commandExecution/outputDelta" => {
            if let (Some(id), Some(text)) = (delta_item_id(params), delta_text(params)) {
                buffers.push_command(id, text);
            }
        }
        "item/fileChange/outputDelta" => {
            if let (Some(id), Some(text)) = (delta_item_id(params), delta_text(params)) {
                buffers.push_file_change(id, text);
            }
        }
        "turn/plan/updated" => emit(state, agent_id, plan_item(params)),
        "warning" => {
            // Upstream shows the first warning with a given text and drops the repeat
            // (codex-app-server-agent.ts:7052-7064).
            let Some(message) = params.get("message").and_then(Value::as_str) else {
                return;
            };
            if buffers.warning_is_new(message) {
                emit(
                    state,
                    agent_id,
                    TimelineItem::Notification {
                        level: "warning".to_string(),
                        message: message.to_string(),
                    },
                );
            }
        }
        "codex/event/item_completed" | "codex/event/item_started" => {
            // The legacy mirrored channel never renders an ordinary row; it is accepted only to
            // establish a child route, so a legacy-only announcement still reaches the store
            // (`codex-app-server-agent.ts:2086-2088,7458-7464`). Its item travels inside
            // `msg.item`, not at the top level.
            let _ = register_root_item(state, agent_id, children, params);
        }
        _ => {}
    }
}

/// The sub-agent card an item carries, at both ends of its lifecycle
/// (`codex-app-server-agent.ts:7624-7635,7487-7497` render a tool card on started and completed).
fn subagent_item(params: &Value) -> Option<TimelineItem> {
    let item = params.get("item").map(super::history::normalized)?;
    super::subagent_cards::row(&item)
}

/// The image row an item carries, when it is an image at all
/// (`codex-app-server-agent.ts:2191-2196` renders images only once the item completes).
fn image_item(params: &Value) -> Option<TimelineItem> {
    let item = params.get("item").map(super::history::normalized)?;
    super::image_output::row(&item)
}

/// The title upstream gives a child its provider never named
/// (`codex-app-server-agent.ts:6734`).
const CODEX_SUBAGENT: &str = "Codex subagent";

/// The item a notification carries.
///
/// The canonical channels put it at `item`; the legacy mirrored `codex/event` channel wraps it as
/// `msg.item` (`codex-app-server-agent.ts:3198-3238`).
fn notification_item(params: &Value) -> Option<Value> {
    let item = params
        .get("msg")
        .and_then(|msg| msg.get("item"))
        .or_else(|| params.get("item"))?;
    Some(super::history::normalized(item))
}

/// Registers the children a root item announces.
///
/// Returns the card to re-send when the item was consumed by one that already exists; a caller
/// that gets `None` renders the item itself (`codex-app-server-agent.ts:6548-6589`).
fn register_root_item(
    state: &DaemonState,
    agent_id: &str,
    children: &mut Children,
    params: &Value,
) -> Option<TimelineItem> {
    let item = notification_item(params)?;
    register_item(state, agent_id, children, &item, None)
}

/// Folds one item into the routing table, then upserts every child whose card it changed.
///
/// An item the routing already knew is consumed: it renders no card of its own, and the card it
/// changed is returned so the client replaces that row instead of gaining another
/// (`codex-app-server-agent.ts:6548-6618`).
fn register_item(
    state: &DaemonState,
    agent_id: &str,
    children: &mut Children,
    item: &Value,
    emitting_child: Option<&str>,
) -> Option<TimelineItem> {
    let routed = route_item(children, item, emitting_child);
    let mut updated = None;
    for id in &routed.changed {
        if let Some(route) = children.routes.get(id) {
            upsert_child(state, agent_id, id, route);
            if routed.consumed {
                updated = Some(TimelineItem::ToolCall(route.card.clone()));
            }
        }
    }
    updated
}

/// The children one spawn or activity item names, in the order it names them.
///
/// A spawn registers `receiverThreadIds`; only a `started` activity registers, because it is the
/// one signal that names a child when no spawn was observed
/// (`codex-app-server-agent.ts:2126-2145,6470-6535`).
fn route_item(children: &mut Children, item: &Value, emitting_child: Option<&str>) -> Routed {
    let Some(card) = card_of(item) else {
        return Routed::default();
    };
    let spawn = item.get("type").and_then(Value::as_str) == Some("collabAgentToolCall")
        && item.get("tool").and_then(Value::as_str) == Some("spawnAgent");
    if spawn {
        let ids = string_list(item.get("receiverThreadIds"));
        return Routed {
            changed: route_spawn(children, &card, &ids, emitting_child),
            consumed: false,
        };
    }
    if item.get("type").and_then(Value::as_str) == Some("subAgentActivity") {
        return route_activity(children, &card, item, emitting_child);
    }
    Routed::default()
}

/// The card one item renders as, when it renders one.
fn card_of(item: &Value) -> Option<ToolCall> {
    match super::subagent_cards::row(item)? {
        TimelineItem::ToolCall(card) => Some(card),
        _ => None,
    }
}

/// The non-empty strings of one JSON array.
fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Routes the children a spawn card named; a child another card already owns keeps its route
/// (`codex-app-server-agent.ts:6510-6527`).
fn route_spawn(
    children: &mut Children,
    card: &ToolCall,
    ids: &[String],
    emitting_child: Option<&str>,
) -> Vec<String> {
    let mut changed = Vec::new();
    for id in ids {
        match children.routes.get_mut(id) {
            Some(route) if route.card.call_id != card.call_id => continue,
            Some(route) => route.card = card.clone(),
            None => {
                children.routes.insert(
                    id.clone(),
                    ChildRoute {
                        card: card.clone(),
                        parent_subagent_id: emitting_child.map(str::to_string),
                    },
                );
            }
        }
        changed.push(id.clone());
    }
    changed
}

/// Mutates the card of one child an activity reports, or creates it from a `started` activity.
///
/// An activity a spawn already announced is consumed: it folds into that card and renders no row
/// of its own (`codex-app-server-agent.ts:6548-6589`).
fn route_activity(
    children: &mut Children,
    card: &ToolCall,
    item: &Value,
    emitting_child: Option<&str>,
) -> Routed {
    let Some(id) = item.get("agentThreadId").and_then(Value::as_str) else {
        return Routed::default();
    };
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("started");
    match children.routes.get_mut(id) {
        Some(route) => {
            // An activity names its child after its path and settles the card; it never rewrites
            // the task its spawn carried (`codex-app-server-agent.ts:6576-6590`).
            if let (Some(detail), Some(title)) = (
                route.card.detail.as_object_mut(),
                sub_agent_type(&card.detail),
            ) {
                detail.insert("subAgentType".to_string(), json!(title));
            }
            if kind == "interrupted" {
                route.card.status = ToolCallStatus::Canceled;
            } else if !is_terminal(route.card.status) {
                route.card.status = ToolCallStatus::Running;
            }
            Routed {
                changed: vec![id.to_string()],
                consumed: true,
            }
        }
        None if kind == "started" => {
            children.routes.insert(
                id.to_string(),
                ChildRoute {
                    card: card.clone(),
                    parent_subagent_id: emitting_child.map(str::to_string),
                },
            );
            Routed {
                changed: vec![id.to_string()],
                consumed: false,
            }
        }
        None => Routed::default(),
    }
}

/// The card's provider-named type, when it has one.
fn sub_agent_type(detail: &Value) -> Option<String> {
    detail
        .get("subAgentType")
        .and_then(Value::as_str)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
}

/// Whether a card already settled; no later activity reopens it
/// (`codex-app-server-agent.ts:6580-6584`).
fn is_terminal(status: ToolCallStatus) -> bool {
    status != ToolCallStatus::Running
}

/// Applies one child's card to the store and announces the result to the sockets.
fn upsert_child(state: &DaemonState, agent_id: &str, id: &str, route: &ChildRoute) {
    if let Some(payload) =
        state
            .provider_subagents
            .apply(agent_id, CODEX, SubagentEvent::Upsert(upsert_of(id, route)))
    {
        state.push_provider_subagent(payload);
    }
}

/// One child's descriptor, as its card reads (`codex-app-server-agent.ts:6711-6741`).
fn upsert_of(id: &str, route: &ChildRoute) -> SubagentUpsert {
    let detail = &route.card.detail;
    SubagentUpsert {
        id: id.to_string(),
        title: Some(Some(
            sub_agent_type(detail).unwrap_or_else(|| CODEX_SUBAGENT.to_string()),
        )),
        description: Some(
            detail
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
        ),
        status: Some(provider_status(route.card.status)),
        tool_call_id: Some(Some(route.card.call_id.clone())),
        parent_subagent_id: Some(route.parent_subagent_id.clone()),
        ..SubagentUpsert::default()
    }
}

/// The descriptor a history load rebuilds for one child its thread already announced
/// (`codex-app-server-agent.ts:4496-4570`).
pub(super) fn history_upsert(
    id: &str,
    card: &ToolCall,
    parent_subagent_id: Option<String>,
) -> SubagentUpsert {
    upsert_of(
        id,
        &ChildRoute {
            card: card.clone(),
            parent_subagent_id,
        },
    )
}

/// The provider status a card's status maps onto (`codex-app-server-agent.ts:6719-6727`).
fn provider_status(status: ToolCallStatus) -> ProviderSubagentStatus {
    match status {
        ToolCallStatus::Running => ProviderSubagentStatus::Running,
        ToolCallStatus::Completed => ProviderSubagentStatus::Completed,
        ToolCallStatus::Failed => ProviderSubagentStatus::Failed,
        ToolCallStatus::Canceled => ProviderSubagentStatus::Canceled,
    }
}

/// Appends one item a provider-owned child emitted to that child's own timeline.
///
/// Only the canonical `item/*` channel renders rows (`codex-app-server-agent.ts:7473-7502`);
/// the legacy mirrored channel stopped at the route in `emit_notification`.
fn route_child_note(
    state: &DaemonState,
    agent_id: &str,
    children: &mut Children,
    note: &CodexNotification,
) {
    let Some(thread_id) = note.params.get("threadId").and_then(Value::as_str) else {
        return;
    };
    if !children.routes.contains_key(thread_id) {
        return;
    }
    match note.method.as_str() {
        "turn/completed" => {
            // A child's own turn is the settled row its descriptor follows
            // (`codex-app-server-agent.ts:6950-6970`).
            let status = turn_status(note.params.pointer("/turn/status").and_then(Value::as_str));
            if let Some(route) = children.routes.get_mut(thread_id) {
                route.card.status = status;
            }
            if let Some(route) = children.routes.get(thread_id) {
                upsert_child(state, agent_id, thread_id, route);
            }
        }
        "item/started" | "item/completed" => {
            route_child_item(state, agent_id, children, thread_id, note);
        }
        _ => {}
    }
}

/// The status a child's own turn settles into.
fn turn_status(status: Option<&str>) -> ToolCallStatus {
    match status {
        Some("failed") => ToolCallStatus::Failed,
        Some("interrupted") => ToolCallStatus::Canceled,
        _ => ToolCallStatus::Completed,
    }
}

/// Appends one row a routed child emitted, after folding any spawn it carries.
fn route_child_item(
    state: &DaemonState,
    agent_id: &str,
    children: &mut Children,
    thread_id: &str,
    note: &CodexNotification,
) {
    let Some(item) = note.params.get("item").map(super::history::normalized) else {
        return;
    };
    // A spawn emitted by a child nests the new children under it.
    let _ = register_item(state, agent_id, children, &item, Some(thread_id));
    // Every child item also re-announces its descriptor
    // (`codex-app-server-agent.ts:6806-6819`).
    if let Some(route) = children.routes.get(thread_id) {
        upsert_child(state, agent_id, thread_id, route);
    }
    let row = match note.method.as_str() {
        "item/completed" => super::history::item_to_timeline(&item),
        // A started item shows only a tool call: a child's text arrives complete on
        // `item/completed` because this daemon does not replay child deltas.
        "item/started" => super::history::item_to_timeline(&item)
            .filter(|row| matches!(row, TimelineItem::ToolCall(_))),
        _ => None,
    };
    let Some(row) = row else {
        return;
    };
    if let Some(payload) = state.provider_subagents.apply(
        agent_id,
        CODEX,
        SubagentEvent::Timeline {
            id: thread_id.to_string(),
            item: row,
            timestamp: None,
        },
    ) {
        state.push_provider_subagent(payload);
    }
}

/// Which channel reported a compaction.
#[derive(Clone, Copy)]
enum CompactionChannel {
    /// The `contextCompaction` item completed.
    Item,
    /// The `thread/compacted` notification arrived.
    Notification,
}

/// Whether this report must become a row, or it is the pair of one already shown
/// (`codex-app-server-agent.ts:6606-6615, 7255-7260`).
fn consume_compaction(buffers: &mut Buffers, channel: CompactionChannel) -> bool {
    let other = match channel {
        CompactionChannel::Item => &mut buffers.unpaired_compaction_notifications,
        CompactionChannel::Notification => &mut buffers.unpaired_compaction_items,
    };
    if *other > 0 {
        *other -= 1;
        return false;
    }
    *match channel {
        CompactionChannel::Item => &mut buffers.unpaired_compaction_items,
        CompactionChannel::Notification => &mut buffers.unpaired_compaction_notifications,
    } += 1;
    true
}

/// The row both compaction channels produce.
pub(super) fn compaction_row(turn_id: Option<&str>) -> TimelineItem {
    TimelineItem::Compaction {
        status: "completed".to_string(),
        trigger: None,
        pre_tokens: None,
        turn_id: turn_id.map(str::to_string),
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

fn tool_item(params: &Value, running: bool, buffers: &mut Buffers) -> Option<TimelineItem> {
    let item = params.get("item")?;
    let call_id = item.get("id").and_then(Value::as_str)?.to_string();
    // What the provider streamed while the call ran belongs to the row that completes it.
    let streamed = if running {
        None
    } else {
        buffers.take_output(&call_id)
    };
    let (name, detail) = tool_parts(item, streamed.as_deref())?;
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

pub(super) fn tool_parts(item: &Value, streamed: Option<&str>) -> Option<(String, Value)> {
    match item.get("type").and_then(Value::as_str)? {
        "commandExecution" => Some(("shell".to_string(), command_detail(item, streamed))),
        "fileChange" => Some((
            "apply_patch".to_string(),
            file_change_detail(item, streamed),
        )),
        "mcpToolCall" => Some((mcp_name(item)?, mcp_detail(item))),
        "webSearch" => Some(("web_search".to_string(), web_search_detail(item))),
        _ => None,
    }
}

pub(super) fn completed_status(status: Option<&Value>) -> ToolCallStatus {
    match status.and_then(Value::as_str) {
        Some("failed") => ToolCallStatus::Failed,
        Some("canceled") => ToolCallStatus::Canceled,
        _ => ToolCallStatus::Completed,
    }
}

fn command_detail(item: &Value, streamed: Option<&str>) -> Value {
    let mut input = Map::new();
    if let Some(command) = item.get("command").and_then(command_text) {
        input.insert("command".to_string(), json!(command));
    }
    if let Some(cwd) = item.get("cwd").and_then(Value::as_str) {
        input.insert("cwd".to_string(), json!(cwd));
    }
    // The final aggregated output wins over what was streamed, as upstream resolves it
    // (codex-app-server-agent.ts:7306-7307).
    let output = item
        .get("aggregatedOutput")
        .and_then(Value::as_str)
        .filter(|output| !output.is_empty())
        .or(streamed);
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

fn file_change_detail(item: &Value, streamed: Option<&str>) -> Value {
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
    // An `edit` detail has no field for the streamed patch output, and upstream drops it there
    // too: it survives only when the detail falls back to `unknown`.
    let output = item
        .get("stdout")
        .and_then(Value::as_str)
        .filter(|output| !output.is_empty())
        .or(streamed);
    json!({
        "type": "unknown",
        "input": changes,
        "output": output.map_or(Value::Null, |output| json!(output)),
    })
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
    use paseo_proto::lifecycle::{ArchiveAgentRequest, DeleteAgentRequest};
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
                buffers: Buffers::default(),
                children: Children::default(),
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

    fn child_timeline_items(
        state: &DaemonState,
        agent_id: &str,
        child_id: &str,
    ) -> Vec<TimelineItem> {
        state
            .provider_subagents
            .timeline_page(
                &paseo_proto::provider_subagents::ProviderSubagentTimelineRequest {
                    request_id: "r".to_string(),
                    parent_agent_id: agent_id.to_string(),
                    subagent_id: child_id.to_string(),
                    direction: None,
                    cursor: None,
                    limit: None,
                },
            )
            .rows
            .into_iter()
            .map(|row| row.item)
            .collect()
    }

    #[test]
    fn the_legacy_channel_only_establishes_a_child_route() {
        let (state, _scratch) = temp_state(None);
        let mut events = state.agent_events.subscribe();
        let mut children = Children::default();
        let mut buffers = Buffers::default();
        // The real shape: the mirrored channel wraps its item inside `msg`
        // (`codex-app-server-agent.ts:3198-3238`).
        let note = CodexNotification {
            method: "codex/event/item_completed".to_string(),
            params: json!({
                "threadId": "thread-1",
                "msg": {
                    "type": "item_completed",
                    "item": {
                        "type": "subAgentActivity",
                        "id": "act-1",
                        "kind": "started",
                        "agentThreadId": "child-1",
                        "agentPath": "/root/research"
                    }
                }
            }),
        };

        emit_notification(&state, "agt_codex", &note, &mut buffers, &mut children);

        // The route is the positive control: a legacy-only announcement still reaches the store.
        assert!(children.routes.contains_key("child-1"));
        let listed = state.provider_subagents.list("agt_codex");
        assert_eq!(listed.len(), 1, "children = {listed:?}");
        assert_eq!(listed[0].tool_call_id.as_deref(), Some("act-1"));
        assert_eq!(listed[0].title.as_deref(), Some("Research"));
        assert!(
            events.try_recv().is_err(),
            "the mirrored channel must not render an ordinary row"
        );

        // The same activity on the canonical channel does render one, so the silence above is the
        // channel's and not the activity's.
        let canonical = CodexNotification {
            method: "item/completed".to_string(),
            params: json!({
                "item": {
                    "type": "subAgentActivity",
                    "id": "act-2",
                    "kind": "started",
                    "agentThreadId": "child-2",
                    "agentPath": "/root/review"
                }
            }),
        };
        emit_notification(&state, "agt_codex", &canonical, &mut buffers, &mut children);
        match events.try_recv() {
            Ok(AgentNotice {
                event:
                    AgentStreamEvent::Timeline {
                        item: TimelineItem::ToolCall(card),
                        ..
                    },
                ..
            }) => assert_eq!(card.call_id, "act-2"),
            other => panic!("expected one sub-agent row, got {other:?}"),
        }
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
    async fn a_completion_queued_while_the_interrupt_is_in_flight_beats_the_cancel() {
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
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        // The child finished the turn while the interrupt was still in flight, so its completion is
        // already queued when the interrupt answers that there is no active turn. Upstream settles
        // from the notification, never from the cancel (codex-app-server-agent.ts:6223-6231).
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        server.send(json!({
            "id": interrupt["id"].clone(),
            "error": { "code": -32600, "message": "no active turn to interrupt" },
        }));
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn already_idle_interrupt_routes_queued_child_notifications() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (cancel, handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/started",
            json!({ "threadId": "thr_1", "turn": { "id": "turn_1" } }),
        );
        server.notify(
            "item/completed",
            json!({
                "threadId": "thr_1",
                "item": {
                    "type": "subAgentActivity",
                    "id": "act_1",
                    "kind": "started",
                    "agentThreadId": "child_1",
                    "agentPath": "/root/research"
                }
            }),
        );
        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::ToolCall(card),
                ..
            } => assert_eq!(card.call_id, "act_1"),
            other => panic!("expected child registration card, got {other:?}"),
        }
        assert_eq!(
            state.provider_subagents.list(&agent.id)[0].status,
            ProviderSubagentStatus::Running
        );

        cancel.send(()).expect("cancel");
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        server.notify(
            "item/completed",
            json!({
                "threadId": "child_1",
                "item": { "type": "agentMessage", "id": "msg_1", "text": "child finished" }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "threadId": "child_1", "turn": { "status": "completed" } }),
        );
        server.send(json!({
            "id": interrupt["id"].clone(),
            "error": { "code": -32600, "message": "no active turn to interrupt" },
        }));
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);

        let listed = state.provider_subagents.list(&agent.id);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "child_1");
        assert_eq!(listed[0].status, ProviderSubagentStatus::Completed);
        let rows = child_timeline_items(&state, &agent.id, "child_1");
        assert_eq!(rows.len(), 1, "child rows = {rows:?}");
        match &rows[0] {
            TimelineItem::AssistantMessage { text, .. } => assert_eq!(text, "child finished"),
            other => panic!("expected child assistant message, got {other:?}"),
        }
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
        loop {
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
                    break;
                }
                AgentStreamEvent::Timeline { .. } => {}
                other => panic!("expected a permission resolution, got {other:?}"),
            }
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
                request: paseo_proto::permissions::PermissionRequest {
                    id: "permission-apr_2".to_string(),
                    provider: CODEX.to_string(),
                    name: "CodexBash".to_string(),
                    kind: paseo_proto::permissions::PermissionKind::Tool,
                    title: None,
                    description: None,
                    detail: None,
                    input: None,
                    suggestions: None,
                    actions: None,
                    metadata: None,
                },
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

    fn archive_request(agent_id: &str, request_id: &str) -> ArchiveAgentRequest {
        ArchiveAgentRequest {
            request_id: request_id.to_string(),
            agent_id: agent_id.to_string(),
        }
    }

    #[tokio::test]
    async fn a_warning_notification_becomes_one_row_per_message() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport, events, Some("thr_1"));
        let (_cancel, handle) = spawn_turn(&state, &agent, Arc::clone(&session), "hello");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        for _ in 0..2 {
            server.notify("warning", json!({ "message": "missing metadata" }));
        }
        server.notify("warning", json!({ "message": "another notice" }));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));

        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                provider,
                item: TimelineItem::Notification { level, message },
            } => {
                assert_eq!(provider, "codex");
                assert_eq!(level, "warning");
                assert_eq!(message, "missing metadata");
            }
            other => panic!("expected a warning row, got {other:?}"),
        }
        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::Notification { message, .. },
                ..
            } => assert_eq!(message, "another notice"),
            other => panic!("expected a warning row, got {other:?}"),
        }
        assert!(
            notices.try_recv().is_err(),
            "a repeated warning is dropped for the life of the session"
        );

        // The dedupe outlives the turn: the same message in the next turn stays silent.
        let (_cancel, second) = spawn_turn(&state, &agent, session, "again");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify("warning", json!({ "message": "missing metadata" }));
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(second.await.unwrap(), TurnResult::Completed(None));
        assert!(notices.try_recv().is_err(), "the dedupe spans turns");
    }

    #[tokio::test]
    async fn a_notification_from_another_thread_is_ignored() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport, events, Some("thr_1"));
        let (_cancel, handle) = spawn_turn(&state, &agent, Arc::clone(&session), "hello");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "warning",
            json!({ "threadId": "thr_other", "message": "elsewhere" }),
        );
        server.notify("warning", json!({ "threadId": "thr_1", "message": "here" }));
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));

        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::Notification { message, .. },
                ..
            } => assert_eq!(message, "here"),
            other => panic!("expected the warning of this thread, got {other:?}"),
        }
        assert!(
            notices.try_recv().is_err(),
            "the warning of another thread never becomes a row"
        );
    }

    #[tokio::test]
    async fn a_token_usage_update_is_emitted_live() {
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
            "thread/tokenUsage/updated",
            json!({
                "tokenUsage": {
                    "last": { "inputTokens": 10, "outputTokens": 5, "total_tokens": 17 },
                    "model_context_window": 400_000
                }
            }),
        );
        let expected = AgentUsage {
            input_tokens: Some(10),
            cached_input_tokens: None,
            output_tokens: Some(5),
            total_cost_usd: None,
            context_window_max_tokens: Some(400_000),
            context_window_used_tokens: Some(17),
        };
        match next_event(&mut notices).await {
            AgentStreamEvent::UsageUpdated { provider, usage } => {
                assert_eq!(provider, "codex");
                assert_eq!(usage, expected);
            }
            other => panic!("expected a live usage update, got {other:?}"),
        }
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(Some(expected)));
    }

    #[tokio::test]
    async fn a_completion_from_another_thread_does_not_settle_the_turn() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let (_cancel, mut handle) = spawn_turn(
            &state,
            &agent,
            shared(transport, events, Some("thr_1")),
            "hello",
        );
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_other", "turn": { "status": "completed" } }),
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut handle)
                .await
                .is_err(),
            "another thread's completion must not settle this turn"
        );
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn a_turn_started_from_another_thread_is_not_the_native_turn() {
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
        server.notify(
            "turn/started",
            json!({ "threadId": "thr_other", "turn": { "id": "turn_other" } }),
        );
        cancel.send(()).expect("cancel");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), server.requests.recv())
                .await
                .is_err(),
            "an interrupt must never target another thread's turn"
        );
        server.notify(
            "turn/started",
            json!({ "threadId": "thr_1", "turn": { "id": "turn_1" } }),
        );
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        server.respond(&interrupt, json!({}));
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "status": "interrupted" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
    }

    #[tokio::test]
    async fn notifications_queued_after_a_settle_do_not_enter_the_next_turn() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport.clone(), events, Some("thr_1"));
        let (_cancel, first) = spawn_turn(&state, &agent, Arc::clone(&session), "one");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(first.await.unwrap(), TurnResult::Completed(None));

        // The child keeps writing after the settlement: this row belongs to no turn.
        server.notify(
            "item/agentMessage/delta",
            json!({ "itemId": "stale", "delta": "late" }),
        );
        // A round trip proves the row above is already queued before the next turn starts.
        let (probe, ()) = tokio::join!(transport.request("thread/loaded/list", json!({})), async {
            let request = expect(&mut server, "thread/loaded/list").await;
            server.respond(&request, json!({}));
        });
        probe.expect("probe request");

        let (_cancel, second) = spawn_turn(&state, &agent, session, "two");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(second.await.unwrap(), TurnResult::Completed(None));
        assert!(
            notices.try_recv().is_err(),
            "a notification queued after a settle must not be processed in the next turn"
        );
    }

    #[tokio::test]
    async fn child_notifications_queued_between_turns_are_routed_by_drain() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let mut notices = state.agent_events.subscribe();
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let session = shared(transport.clone(), events, Some("thr_1"));

        let (_cancel, first) = spawn_turn(&state, &agent, Arc::clone(&session), "one");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "item/completed",
            json!({
                "threadId": "thr_1",
                "item": {
                    "type": "subAgentActivity",
                    "id": "act_1",
                    "kind": "started",
                    "agentThreadId": "child_1",
                    "agentPath": "/root/research"
                }
            }),
        );
        let _ = next_event(&mut notices).await;
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "status": "completed" } }),
        );
        assert_eq!(first.await.unwrap(), TurnResult::Completed(None));

        // Queue a late root delta (must stay dropped) alongside child notifications (must route).
        server.notify(
            "item/agentMessage/delta",
            json!({ "threadId": "thr_1", "itemId": "stale", "delta": "late root" }),
        );
        server.notify(
            "item/agentMessage/delta",
            json!({ "itemId": "stale_unthreaded", "delta": "late unthreaded" }),
        );
        server.notify(
            "item/completed",
            json!({
                "threadId": "child_1",
                "item": { "type": "agentMessage", "id": "msg_between", "text": "between turns" }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "threadId": "child_1", "turn": { "status": "completed" } }),
        );
        let (probe, ()) = tokio::join!(transport.request("thread/loaded/list", json!({})), async {
            let request = expect(&mut server, "thread/loaded/list").await;
            server.respond(&request, json!({}));
        });
        probe.expect("probe request");

        let (_cancel, second) = spawn_turn(&state, &agent, session, "two");
        start_turn_on_thread(&mut server, json!({ "data": ["thr_1"] })).await;
        server.notify(
            "turn/completed",
            json!({ "threadId": "thr_1", "turn": { "status": "completed" } }),
        );
        assert_eq!(second.await.unwrap(), TurnResult::Completed(None));

        assert!(
            notices.try_recv().is_err(),
            "late root and unthreaded deltas must stay dropped"
        );
        let listed = state.provider_subagents.list(&agent.id);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].status, ProviderSubagentStatus::Completed);
        let rows = child_timeline_items(&state, &agent.id, "child_1");
        assert_eq!(rows.len(), 1, "child rows = {rows:?}");
        match &rows[0] {
            TimelineItem::AssistantMessage { text, .. } => assert_eq!(text, "between turns"),
            other => panic!("expected child assistant message, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_cancel_during_thread_setup_closes_the_child_and_settles_canceled() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let probe = transport.clone();
        let session = shared(transport, events, None);
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), Arc::clone(&session));
        let (cancel, handle) = spawn_turn(&state, &agent, session, "hello");
        // `thread/start` is in flight and the child never answers it.
        let _start = expect(&mut server, "thread/start").await;
        cancel.send(()).expect("cancel");
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
        assert!(probe.is_closed(), "a cancelled setup must close the child");
        assert!(
            state
                .codex_sessions
                .lock()
                .unwrap()
                .get(&agent.id)
                .is_none(),
            "the closed session must not stay registered"
        );
    }

    #[tokio::test]
    async fn closing_the_child_from_the_daemon_settles_the_turn_canceled() {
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
        cancel.send(()).expect("cancel");
        // The interrupt is in flight, so the turn is already inside its event loop.
        let interrupt = expect(&mut server, "turn/interrupt").await;
        assert_eq!(interrupt["params"]["turnId"], "turn_1");
        // Archiving and deleting give up on the cancel wait and close the child themselves.
        forget(&state, &agent.id);
        assert_eq!(handle.await.unwrap(), TurnResult::Canceled);
    }

    #[tokio::test]
    async fn a_cancel_that_races_the_acknowledgement_interrupts_the_turn() {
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
        let list = expect(&mut server, "thread/loaded/list").await;
        server.respond(&list, json!({ "data": ["thr_1"] }));
        let turn = expect(&mut server, "turn/start").await;
        // The cancel arrives while the acknowledgement is in flight, and the ack lands inside the
        // grace window: the turn is interrupted, not abandoned.
        cancel.send(()).expect("cancel");
        server.respond(&turn, json!({}));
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
    async fn a_notification_queued_when_the_child_exits_still_reaches_the_turn() {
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
            "thread/tokenUsage/updated",
            json!({
                "tokenUsage": {
                    "last": { "inputTokens": 10, "outputTokens": 5, "total_tokens": 15 },
                }
            }),
        );
        // The child goes away with that notification already written to its stdout.
        server.close_stdout().await;
        match next_event(&mut notices).await {
            AgentStreamEvent::UsageUpdated { usage, .. } => {
                assert_eq!(usage.input_tokens, Some(10));
            }
            other => panic!("expected the queued usage, got {other:?}"),
        }
        match handle.await.unwrap() {
            TurnResult::Failed(message) => assert!(message.contains("exited"), "{message}"),
            other => panic!("expected the exit failure, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_cancel_while_turn_start_never_answers_closes_the_child() {
        let (state, _scratch) = temp_state(None);
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let probe = transport.clone();
        let session = shared(transport, events, Some("thr_1"));
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), Arc::clone(&session));
        let (cancel, handle) = spawn_turn(&state, &agent, session, "hello");
        let list = expect(&mut server, "thread/loaded/list").await;
        server.respond(&list, json!({ "data": ["thr_1"] }));
        // `turn/start` is in flight and the child never answers it.
        let _turn = expect(&mut server, "turn/start").await;
        cancel.send(()).expect("cancel");
        let settled = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("a cancel during turn/start must settle the turn");
        assert_eq!(settled.unwrap(), TurnResult::Canceled);
        assert!(
            probe.is_closed(),
            "a cancelled turn/start must close the child"
        );
        assert!(
            state
                .codex_sessions
                .lock()
                .unwrap()
                .get(&agent.id)
                .is_none(),
            "the closed session must not stay registered"
        );
    }

    #[tokio::test]
    async fn a_setup_call_that_never_answers_times_out_naming_the_method() {
        let (client, mut server) = FakeServer::start();
        let (transport, _events) = open(client, &mut server).await;
        let (_cancel, mut cancelled) = oneshot::channel::<()>();
        let error = setup_request(
            &transport,
            "thread/loaded/list",
            json!({}),
            Duration::from_millis(50),
            &mut cancelled,
        )
        .await
        .expect_err("an unanswered setup call must time out");
        match error {
            SetupError::Failed(message) => {
                assert!(
                    message.contains("timed out for thread/loaded/list"),
                    "{message}"
                );
            }
            SetupError::Canceled => panic!("expected a timeout, got a cancel"),
        }
        let _ = expect(&mut server, "thread/loaded/list").await;
    }

    #[tokio::test]
    async fn archiving_an_agent_closes_its_child_and_keeps_the_thread() {
        let (state, _scratch) = temp_state(None);
        let mut agent = codex_agent();
        agent.persistence = Some(PersistenceHandle {
            provider: CODEX.to_string(),
            session_id: "thr_1".to_string(),
            native_handle: None,
            metadata: None,
        });
        state.agents.write().await.push(agent.clone());
        let (client, mut server) = FakeServer::start();
        let (transport, events) = open(client, &mut server).await;
        let probe = transport.clone();
        state
            .codex_sessions
            .lock()
            .unwrap()
            .insert(agent.id.clone(), shared(transport, events, Some("thr_1")));

        let reply = crate::removal::archive(&state, &archive_request(&agent.id, "arch-1")).await;
        assert!(matches!(
            reply,
            SessionMessage::Known(KnownMessage::AgentArchived(_))
        ));
        assert!(
            probe.is_closed(),
            "the archived agent's child must be closed"
        );
        assert!(
            state
                .codex_sessions
                .lock()
                .unwrap()
                .get(&agent.id)
                .is_none(),
            "an archived agent's child must not stay registered"
        );
        let stored = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == "agt_codex")
            .cloned()
            .expect("the archived record stays");
        assert!(stored.archived_at.is_some());
        let persistence = stored.persistence.expect("the thread id stays");
        assert_eq!(persistence.provider, "codex");
        assert_eq!(persistence.session_id, "thr_1");
    }

    #[tokio::test]
    async fn command_output_deltas_attach_to_the_completed_call() {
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
            "item/started",
            json!({ "item": { "type": "commandExecution", "id": "cmd_1", "command": "cargo test" } }),
        );
        server.notify(
            "item/commandExecution/outputDelta",
            json!({ "itemId": "cmd_1", "delta": "line one\n" }),
        );
        server.notify(
            "item/commandExecution/outputDelta",
            json!({ "itemId": "cmd_1", "chunk": "line two\n" }),
        );
        server.notify(
            "item/completed",
            json!({
                "item": {
                    "type": "commandExecution",
                    "id": "cmd_1",
                    "command": "cargo test",
                    "status": "completed"
                }
            }),
        );
        // A final aggregated output wins over what was streamed.
        server.notify(
            "item/commandExecution/outputDelta",
            json!({ "itemId": "cmd_2", "delta": "streamed" }),
        );
        server.notify(
            "item/completed",
            json!({
                "item": {
                    "type": "commandExecution",
                    "id": "cmd_2",
                    "command": "true",
                    "status": "completed",
                    "aggregatedOutput": "final"
                }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );

        let mut calls = Vec::new();
        for _ in 0..3 {
            match next_event(&mut notices).await {
                AgentStreamEvent::Timeline {
                    item: TimelineItem::ToolCall(call),
                    ..
                } => calls.push(call),
                other => panic!("expected a tool call, got {other:?}"),
            }
        }
        assert_eq!(calls[0].status, ToolCallStatus::Running);
        assert!(
            calls[0].detail.get("output").is_none(),
            "nothing was streamed yet: {}",
            calls[0].detail
        );
        assert_eq!(calls[1].detail["output"], "line one\nline two\n");
        assert_eq!(calls[2].detail["output"], "final");
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn file_change_output_deltas_attach_where_the_detail_can_carry_them() {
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
        // A parseable change becomes an `edit` detail, which has no field for the stream.
        server.notify(
            "item/fileChange/outputDelta",
            json!({ "itemId": "fc_1", "delta": "applied" }),
        );
        server.notify(
            "item/completed",
            json!({
                "item": {
                    "type": "fileChange",
                    "id": "fc_1",
                    "status": "completed",
                    "changes": [{ "path": "src/lib.rs", "diff": "diff" }]
                }
            }),
        );
        // Without a path the detail falls back to `unknown`, whose `output` can carry it.
        server.notify(
            "item/fileChange/outputDelta",
            json!({ "itemId": "fc_2", "delta": "Applying patch\n" }),
        );
        server.notify(
            "item/completed",
            json!({
                "item": {
                    "type": "fileChange",
                    "id": "fc_2",
                    "status": "completed",
                    "changes": [{ "kind": "update" }]
                }
            }),
        );
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );

        let mut calls = Vec::new();
        for _ in 0..2 {
            match next_event(&mut notices).await {
                AgentStreamEvent::Timeline {
                    item: TimelineItem::ToolCall(call),
                    ..
                } => calls.push(call),
                other => panic!("expected a tool call, got {other:?}"),
            }
        }
        assert_eq!(calls[0].detail["type"], "edit");
        assert_eq!(calls[1].detail["type"], "unknown");
        assert_eq!(calls[1].detail["output"], "Applying patch\n");
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[tokio::test]
    async fn a_compaction_row_carries_the_turn_it_belongs_to() {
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
            "thread/compacted",
            json!({ "threadId": "thr_1", "turnId": "turn_1" }),
        );
        match next_event(&mut notices).await {
            AgentStreamEvent::Timeline {
                item: TimelineItem::Compaction { turn_id, .. },
                ..
            } => assert_eq!(turn_id.as_deref(), Some("turn_1")),
            other => panic!("expected a compaction row, got {other:?}"),
        }
        server.notify(
            "turn/completed",
            json!({ "turn": { "status": "completed" } }),
        );
        assert_eq!(handle.await.unwrap(), TurnResult::Completed(None));
    }

    #[test]
    fn the_two_compaction_channels_pair_into_one_row() {
        let mut buffers = Buffers::default();
        assert!(consume_compaction(&mut buffers, CompactionChannel::Item));
        assert!(!consume_compaction(
            &mut buffers,
            CompactionChannel::Notification
        ));
        let mut buffers = Buffers::default();
        assert!(consume_compaction(
            &mut buffers,
            CompactionChannel::Notification
        ));
        assert!(!consume_compaction(&mut buffers, CompactionChannel::Item));
        // A repeat on the same channel is not paired; the counters are per turn, not per item.
        let mut buffers = Buffers::default();
        assert!(consume_compaction(&mut buffers, CompactionChannel::Item));
        assert!(consume_compaction(&mut buffers, CompactionChannel::Item));
        buffers.end_turn();
        assert!(consume_compaction(
            &mut buffers,
            CompactionChannel::Notification
        ));
    }
}
