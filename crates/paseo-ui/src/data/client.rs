//! Non-TLS local WebSocket client for `paseo-daemon`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use paseo_proto::WS_PROTOCOL_VERSION;
use paseo_proto::agents::{
    AgentDirectoryEntry, AgentSnapshot, AgentUpdatePayload, FetchAgentsRequest, Subscribe,
};
use paseo_proto::checkout::{CheckoutPrStatusPayload, CheckoutStatusPayload};
use paseo_proto::diff::DiffEndpoint;
use paseo_proto::envelope::{InboundFrame, OutboundFrame, SessionFrame};
use paseo_proto::events::SessionEventsSetSubscriptionRequest;
use paseo_proto::files::FileVersion;
use paseo_proto::hello::{Auth, Capabilities, ClientType, Hello, RejectReason};
use paseo_proto::lifecycle::{CancelAgentRequest, SendAgentMessageRequest};
use paseo_proto::limits::{HELLO_TIMEOUT_MS, MAX_WEBSOCKET_MESSAGE_BYTES};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::status::{ServerInfo, StatusPayload};
use paseo_proto::subscriptions::SubscriptionReleaseRequest;
use paseo_proto::terminal::{
    CaptureTerminalRequest, CreateTerminalRequest, KillTerminalRequest, ListTerminalsRequest,
    RenameTerminalRequest, ResizeIntent, RestoreMode, SubscribeTerminalRequest,
    SubscribeTerminalsRequest, TerminalClientMessage, TerminalInputRequest, TerminalRestore,
    TerminalSize, UnsubscribeTerminalRequest, UnsubscribeTerminalsRequest,
};
use paseo_proto::timeline::{
    AgentStreamPayload, FetchAgentTimelinePayload, FetchAgentTimelineRequest,
    SetTimelineSubscriptionRequest, TimelineCursor, TimelineDirection,
};
use paseo_proto::workspaces::{
    FetchWorkspacesRequest, WorkspaceDescriptor, WorkspaceUpdatePayload,
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::data::discovery::DaemonEndpoint;
use crate::data::terminal::{ReplayStep, TerminalEvent, TerminalFrame};

/// Default initial reconnect delay after a transient failure.
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Default maximum reconnect delay.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(15);

/// Failure text reported when a command arrives while the socket is down.
const OFFLINE: &str = "not connected to daemon";

/// Session broadcast events subscribed after `status.server_info` on an owned socket.
const SESSION_EVENTS: &[&str] = &[
    "agent_attention_required",
    "agent_permission_request",
    "agent_permission_resolved",
    "agent.provider_subagents.update",
    "status.daemon_config_changed",
    "workspace_update",
];

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Wake callback invoked whenever a new [`DaemonEvent`] is enqueued for the UI thread.
pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

/// Behavior requested when sending a message to an agent with an active turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTurnBehavior {
    /// Cancel the running turn and start a new one.
    Interrupt,
    /// Steer the running turn.
    Steer,
    /// Queue the message until the running turn completes.
    Queue,
}

impl ActiveTurnBehavior {
    /// Wire representation expected by `send_agent_message_request`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interrupt => "interrupt",
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}

/// Reconnect backoff settings for [`ClientHandle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    /// First retry delay.
    pub initial: Duration,
    /// Upper cap on exponential backoff.
    pub max: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial: DEFAULT_INITIAL_BACKOFF,
            max: DEFAULT_MAX_BACKOFF,
        }
    }
}

impl ReconnectPolicy {
    /// Computes the next backoff delay clamped to [`Self::max`].
    pub fn next_delay(self, current: Duration) -> Duration {
        current.saturating_mul(2).min(self.max)
    }
}

/// Commands sent from the UI thread to the background WebSocket client task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientCommand {
    /// Re-fetch workspaces and agents snapshots without duplicating subscriptions.
    RefreshDirectory,
    /// Update the set of agents whose live timeline streams are subscribed.
    SetTimelineSubscription {
        /// Agent identifiers to watch.
        agent_ids: Vec<String>,
    },
    /// Fetch one page of an agent's projected timeline.
    FetchTimeline {
        /// Target agent identifier.
        agent_id: String,
        /// Page direction (`tail`, `before`, `after`).
        direction: TimelineDirection,
        /// Optional anchor cursor.
        cursor: Option<TimelineCursor>,
        /// Optional page size limit.
        limit: Option<u64>,
    },
    /// Submit a user prompt to an agent.
    SendMessage {
        /// Target agent identifier.
        agent_id: String,
        /// Prompt text.
        text: String,
        /// Client-assigned correlation/deduplication identifier.
        client_message_id: String,
        /// Optional active-turn handling behavior.
        active_turn_behavior: Option<ActiveTurnBehavior>,
    },
    /// Cancel an agent's running turn.
    CancelAgent {
        /// Target agent identifier.
        agent_id: String,
    },
    /// Watch the terminal directory for one scope.
    SubscribeTerminals {
        /// Workspace to watch; absent watches every workspace under `cwd`.
        workspace_id: Option<String>,
        /// Root directory to watch; absent watches every terminal.
        cwd: Option<String>,
    },
    /// Release one terminal directory subscription.
    UnsubscribeTerminals {
        /// Workspace the released subscription watched.
        workspace_id: Option<String>,
        /// Root directory the released subscription watched.
        cwd: Option<String>,
    },
    /// Fetch the terminal directory once, without subscribing.
    ListTerminals {
        /// Workspace whose terminals are requested.
        workspace_id: Option<String>,
        /// Directory whose terminals are requested.
        cwd: Option<String>,
    },
    /// Create a PTY-backed terminal.
    CreateTerminal {
        /// Owning workspace.
        workspace_id: String,
        /// Directory the shell runs in.
        cwd: String,
        /// Optional display name.
        name: Option<String>,
        /// Initial viewport.
        size: TerminalSize,
    },
    /// Attach to a terminal's byte stream and request a visible-snapshot replay.
    AttachTerminal {
        /// Terminal to attach.
        terminal_id: String,
        /// Size the pane will render, claimed by the snapshot.
        size: TerminalSize,
    },
    /// Release a terminal's byte stream.
    DetachTerminal {
        /// Terminal to detach.
        terminal_id: String,
    },
    /// Write keystrokes to a terminal.
    TerminalInput {
        /// Target terminal.
        terminal_id: String,
        /// Text to write to the PTY.
        data: String,
    },
    /// Change a terminal's viewport, optionally taking ownership of it.
    ResizeTerminal {
        /// Target terminal.
        terminal_id: String,
        /// New viewport.
        size: TerminalSize,
        /// Whether this socket takes size ownership (`claim`) or only updates it.
        claim: bool,
    },
    /// Kill a terminal.
    KillTerminal {
        /// Target terminal.
        terminal_id: String,
    },
    /// Change a terminal's title.
    RenameTerminal {
        /// Target terminal.
        terminal_id: String,
        /// New title.
        title: String,
    },
    /// Read a range of a terminal's lines.
    CaptureTerminal {
        /// Target terminal.
        terminal_id: String,
        /// First line, counting from the end when negative.
        start: Option<i64>,
        /// Last line, counting from the end when negative.
        end: Option<i64>,
    },
    /// List one directory of the selected workspace.
    ReadDirectory {
        /// Correlation id the caller chose, echoed by the answer.
        request_id: String,
        /// Workspace root.
        cwd: String,
        /// Directory relative to `cwd`; the root when absent.
        path: Option<String>,
    },
    /// Read one file inline.
    ReadFile {
        /// Correlation id the caller chose, echoed by the answer.
        request_id: String,
        /// Workspace root.
        cwd: String,
        /// File relative to `cwd`.
        path: String,
        /// Refuse anything larger; clamped to the daemon's inline cap.
        max_bytes: Option<u64>,
    },
    /// Watch one file's version.
    SubscribeFile {
        /// Workspace root.
        cwd: String,
        /// File relative to `cwd`.
        path: String,
    },
    /// Release one file version stream.
    UnsubscribeFile {
        /// Stream to release.
        subscription_id: String,
    },
    /// Watch one comparison; its patch follows as binary frames.
    SubscribeDiff {
        /// Workspace root the comparison runs in.
        cwd: String,
        /// The old side.
        base: DiffEndpoint,
        /// The new side.
        head: DiffEndpoint,
        /// Compare from the merge base of the two sides.
        merge_base: bool,
        /// Ignore whitespace changes.
        ignore_whitespace: bool,
    },
    /// Release one diff stream.
    UnsubscribeDiff {
        /// Stream to release.
        subscription_id: String,
    },
    /// Read one workspace's repository status.
    CheckoutStatus {
        /// Workspace root.
        cwd: String,
    },
    /// Read one workspace's pull request and its checks.
    CheckoutPrStatus {
        /// Workspace root.
        cwd: String,
    },
    /// Gracefully close the socket and stop reconnecting.
    Disconnect,
}

/// Events emitted by the background WebSocket task to the UI thread.
#[derive(Debug, Clone)]
pub enum DaemonEvent {
    /// Dialing the daemon WebSocket endpoint.
    Connecting {
        /// Normalized WebSocket URL.
        url: String,
        /// 1-based connection attempt number since the last clean session.
        attempt: u32,
    },
    /// Handshake succeeded and `status.server_info` was received.
    Connected(Box<ServerInfo>),
    /// Daemon rejected `hello` (auth or protocol mismatch); client will not reconnect.
    AuthRejected {
        /// Machine-readable rejection reason.
        reason: RejectReason,
    },
    /// Connection closed or failed to establish.
    Disconnected {
        /// Human-readable reason.
        reason: String,
    },
    /// Workspace directory snapshot received.
    WorkspacesLoaded {
        /// Active workspace descriptors.
        entries: Vec<WorkspaceDescriptor>,
        /// Projects with no active workspaces.
        empty_projects: Vec<ProjectDescriptor>,
    },
    /// Incremental workspace upsert or removal.
    WorkspaceUpdate(Box<WorkspaceUpdatePayload>),
    /// Agent directory snapshot received.
    AgentsLoaded {
        /// Agent directory entries.
        entries: Vec<AgentDirectoryEntry>,
    },
    /// Incremental agent upsert or removal.
    AgentUpdate(Box<AgentUpdatePayload>),
    /// One page of a projected agent timeline.
    TimelineLoaded(Box<FetchAgentTimelinePayload>),
    /// Live event on a subscribed agent stream.
    AgentStream(Box<AgentStreamPayload>),
    /// Subscribed agent's timeline epoch changed; client should re-fetch tail.
    TimelineReplacement {
        /// Affected agent identifier.
        agent_id: String,
        /// New timeline epoch.
        epoch: String,
    },
    /// Outcome of a `send_agent_message_request`.
    SendMessageResult {
        /// Target agent identifier.
        agent_id: String,
        /// Client-assigned message identifier.
        client_message_id: String,
        /// Whether the daemon accepted the prompt.
        accepted: bool,
        /// Failure message when not accepted.
        error: Option<String>,
    },
    /// Outcome of a `cancel_agent_request`.
    CancelAgentResult {
        /// Target agent identifier.
        agent_id: String,
        /// Updated agent snapshot when known.
        agent: Option<Box<AgentSnapshot>>,
        /// Failure message when cancellation failed.
        error: Option<String>,
    },
    /// Daemon flagged that an agent needs human attention.
    AttentionRequired {
        /// Agent identifier.
        agent_id: String,
        /// Wire reason string (`finished`, `error`, `permission`).
        reason: Option<String>,
    },
    /// Agent requested tool permission.
    PermissionRequested {
        /// Agent identifier.
        agent_id: String,
        /// Permission request identifier.
        request_id: String,
    },
    /// Pending tool permission was answered or withdrawn.
    PermissionResolved {
        /// Agent identifier.
        agent_id: String,
        /// Permission request identifier.
        request_id: String,
    },
    /// One terminal directory, stream, lifecycle or attention event.
    Terminal(TerminalEvent),
    /// One file explorer answer: a directory listing or a file's content.
    Explorer(Box<crate::data::explorer::ExplorerAnswer>),
    /// A file version stream started.
    FileSubscribed(Box<crate::data::files::FileSubscribed>),
    /// A watched file's version changed.
    FileChanged {
        /// The stream the change belongs to.
        subscription_id: String,
        /// The file as it is now.
        version: FileVersion,
    },
    /// A file version stream was released.
    FileUnsubscribed {
        /// The stream that was released.
        subscription_id: String,
    },
    /// A diff stream started, on the slot its frames will carry.
    DiffSubscribed {
        /// The stream's id.
        subscription_id: String,
        /// The slot its frames will carry.
        slot: u8,
    },
    /// A diff subscription was refused before it started.
    DiffRefused {
        /// Request identifier that was refused.
        request_id: String,
        /// The daemon's machine code for the refusal.
        code: paseo_proto::diff_frame::DiffErrorCode,
        /// The human-readable reason.
        message: String,
    },
    /// One complete diff revision.
    DiffRevision(Box<crate::data::diff::Revision>),
    /// One workspace's repository status.
    CheckoutStatus(Box<CheckoutStatusPayload>),
    /// One workspace's pull request and its checks.
    CheckoutPrStatus(Box<CheckoutPrStatusPayload>),
    /// Unmatched RPC failure returned by the daemon.
    RpcError {
        /// Request identifier that failed.
        request_id: String,
        /// Human-readable error message.
        error: String,
    },
}

/// Handle used by the UI thread to drive the background daemon WebSocket task.
pub struct ClientHandle {
    cmd_tx: mpsc::UnboundedSender<ClientCommand>,
    event_rx: mpsc::UnboundedReceiver<DaemonEvent>,
}

impl ClientHandle {
    /// Spawns the WebSocket client task on the current Tokio runtime with default backoff.
    pub fn spawn(endpoint: DaemonEndpoint, wake_cb: WakeCallback) -> Self {
        Self::spawn_on_with_policy(
            &tokio::runtime::Handle::current(),
            endpoint,
            wake_cb,
            ReconnectPolicy::default(),
        )
    }

    /// Spawns the WebSocket client task on an explicit Tokio runtime handle.
    pub fn spawn_on(
        runtime: &tokio::runtime::Handle,
        endpoint: DaemonEndpoint,
        wake_cb: WakeCallback,
    ) -> Self {
        Self::spawn_on_with_policy(runtime, endpoint, wake_cb, ReconnectPolicy::default())
    }

    /// Spawns the WebSocket client task with a custom reconnect backoff policy.
    pub fn spawn_on_with_policy(
        runtime: &tokio::runtime::Handle,
        endpoint: DaemonEndpoint,
        wake_cb: WakeCallback,
        policy: ReconnectPolicy,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let ctx = ClientContext {
            endpoint,
            client_id: format!("paseo-ui-{}", uuid::Uuid::new_v4()),
            policy,
            event_tx,
            wake_cb,
            desired_timeline_agents: None,
            next_req_seq: 0,
        };
        runtime.spawn(run_client_loop(ctx, cmd_rx));
        Self { cmd_tx, event_rx }
    }

    /// Enqueues a command for the background WebSocket task. Returns `false` if the task stopped.
    pub fn send(&self, command: ClientCommand) -> bool {
        self.cmd_tx.send(command).is_ok()
    }

    /// Non-blocking poll for the next [`DaemonEvent`], suitable for Rune's `poll` callback.
    pub fn try_recv(&mut self) -> Option<DaemonEvent> {
        self.event_rx.try_recv().ok()
    }

    /// Async receive for the next [`DaemonEvent`].
    pub async fn recv(&mut self) -> Option<DaemonEvent> {
        self.event_rx.recv().await
    }
}

struct ClientContext {
    endpoint: DaemonEndpoint,
    client_id: String,
    policy: ReconnectPolicy,
    event_tx: mpsc::UnboundedSender<DaemonEvent>,
    wake_cb: WakeCallback,
    desired_timeline_agents: Option<Vec<String>>,
    next_req_seq: u64,
}

impl ClientContext {
    fn emit(&self, event: DaemonEvent) {
        if self.event_tx.send(event).is_ok() {
            (self.wake_cb)();
        }
    }

    fn next_request_id(&mut self, prefix: &str) -> String {
        self.next_req_seq = self.next_req_seq.saturating_add(1);
        format!("{prefix}-{}", self.next_req_seq)
    }

    fn handle_offline_command(&mut self, cmd: ClientCommand) -> bool {
        match cmd {
            ClientCommand::Disconnect => return false,
            ClientCommand::SetTimelineSubscription { agent_ids } => {
                self.desired_timeline_agents = Some(agent_ids);
            }
            ClientCommand::SendMessage {
                agent_id,
                client_message_id,
                ..
            } => {
                self.emit(DaemonEvent::SendMessageResult {
                    agent_id,
                    client_message_id,
                    accepted: false,
                    error: Some(OFFLINE.to_string()),
                });
            }
            ClientCommand::CancelAgent { agent_id } => {
                self.emit(DaemonEvent::CancelAgentResult {
                    agent_id,
                    agent: None,
                    error: Some(OFFLINE.to_string()),
                });
            }
            ClientCommand::CreateTerminal {
                workspace_id, cwd, ..
            } => {
                self.emit(DaemonEvent::Terminal(TerminalEvent::Created {
                    workspace_id: Some(workspace_id),
                    cwd: Some(cwd),
                    terminal: None,
                    error: Some(OFFLINE.to_string()),
                }));
            }
            ClientCommand::AttachTerminal { terminal_id, .. } => {
                self.emit(DaemonEvent::Terminal(TerminalEvent::AttachFailed {
                    terminal_id,
                    error: OFFLINE.to_string(),
                }));
            }
            ClientCommand::KillTerminal { terminal_id } => {
                self.emit(DaemonEvent::Terminal(TerminalEvent::Killed {
                    terminal_id,
                    success: false,
                    error: Some(OFFLINE.to_string()),
                }));
            }
            ClientCommand::RenameTerminal { terminal_id, .. } => {
                self.emit(DaemonEvent::Terminal(TerminalEvent::Renamed {
                    terminal_id,
                    success: false,
                    error: Some(OFFLINE.to_string()),
                }));
            }
            ClientCommand::RefreshDirectory
            | ClientCommand::FetchTimeline { .. }
            | ClientCommand::SubscribeTerminals { .. }
            | ClientCommand::UnsubscribeTerminals { .. }
            | ClientCommand::ListTerminals { .. }
            | ClientCommand::DetachTerminal { .. }
            | ClientCommand::TerminalInput { .. }
            | ClientCommand::ResizeTerminal { .. }
            | ClientCommand::CaptureTerminal { .. }
            | ClientCommand::ReadDirectory { .. }
            | ClientCommand::ReadFile { .. }
            | ClientCommand::SubscribeFile { .. }
            | ClientCommand::UnsubscribeFile { .. }
            | ClientCommand::SubscribeDiff { .. }
            | ClientCommand::UnsubscribeDiff { .. }
            | ClientCommand::CheckoutStatus { .. }
            | ClientCommand::CheckoutPrStatus { .. } => {}
        }
        true
    }
}

#[derive(Default)]
struct SessionState {
    pending_sends: HashMap<String, (String, String)>,
    active_timeline_sub_id: Option<String>,
    diff_frames: crate::data::diff::Assembler,
    /// Slot to terminal id, as `subscribe_terminal_response` reported them.
    terminal_slots: HashMap<u8, String>,
    /// In-flight terminal requests, so an answer carries the scope it was asked for.
    terminal_requests: HashMap<String, TerminalRequestContext>,
}

/// What one terminal request asked for, remembered until its answer or an `RpcError` arrives.
enum TerminalRequestContext {
    /// A one-shot directory read.
    List {
        /// Workspace the request named.
        workspace_id: Option<String>,
        /// Directory the request named.
        cwd: Option<String>,
    },
    /// A create, which answers with neither workspace nor directory.
    Create {
        /// Workspace the request named.
        workspace_id: Option<String>,
        /// Directory the request named.
        cwd: Option<String>,
    },
    /// A stream attach, whose failure names no scope.
    Attach {
        /// Terminal that was asked for.
        terminal_id: String,
    },
    /// A kill, whose answer carries the terminal but no failure text.
    Kill {
        /// Terminal that was asked for.
        terminal_id: String,
    },
    /// A rename, whose answer carries no terminal id at all.
    Rename {
        /// Terminal that was asked for.
        terminal_id: String,
    },
    /// A capture, whose answer carries the terminal but no failure text.
    Capture {
        /// Terminal that was asked for.
        terminal_id: String,
    },
}

impl SessionState {
    /// Starts a fresh session: no slot from the previous socket may be reused.
    fn begin_session(&mut self) {
        self.terminal_slots.clear();
        self.terminal_requests.clear();
        self.diff_frames.clear();
    }

    /// Maps an unmatched terminal `RpcError` to the failure event of the request it answers.
    ///
    /// `None` means the failed request has no event that can carry an error; the caller then falls
    /// back to a generic [`DaemonEvent::RpcError`].
    fn take_terminal_failure(&mut self, request_id: &str, error: &str) -> Option<TerminalEvent> {
        match self.terminal_requests.remove(request_id)? {
            TerminalRequestContext::Create { workspace_id, cwd } => Some(TerminalEvent::Created {
                workspace_id,
                cwd,
                terminal: None,
                error: Some(error.to_string()),
            }),
            TerminalRequestContext::Attach { terminal_id } => Some(TerminalEvent::AttachFailed {
                terminal_id,
                error: error.to_string(),
            }),
            TerminalRequestContext::Kill { terminal_id } => Some(TerminalEvent::Killed {
                terminal_id,
                success: false,
                error: Some(error.to_string()),
            }),
            TerminalRequestContext::Rename { terminal_id } => Some(TerminalEvent::Renamed {
                terminal_id,
                success: false,
                error: Some(error.to_string()),
            }),
            TerminalRequestContext::List { .. } | TerminalRequestContext::Capture { .. } => None,
        }
    }

    fn fail_pending_sends(&mut self, ctx: &ClientContext, reason: &str) {
        for (_, (agent_id, client_message_id)) in self.pending_sends.drain() {
            ctx.emit(DaemonEvent::SendMessageResult {
                agent_id,
                client_message_id,
                accepted: false,
                error: Some(reason.to_string()),
            });
        }
    }
}

enum ConnectOutcome {
    Connected(Box<WsStream>, Box<ServerInfo>),
    AuthRejected(RejectReason),
    ClientStopped,
    Failed(String),
}

enum SessionExit {
    ClientDisconnected,
    AuthRejected(RejectReason),
    Dropped(String),
}

async fn run_client_loop(
    mut ctx: ClientContext,
    mut cmd_rx: mpsc::UnboundedReceiver<ClientCommand>,
) {
    let mut attempt: u32 = 0;
    let mut backoff = ctx.policy.initial;

    loop {
        attempt = attempt.saturating_add(1);
        ctx.emit(DaemonEvent::Connecting {
            url: ctx.endpoint.ws_url.clone(),
            attempt,
        });

        match connect_and_handshake(&mut ctx, &mut cmd_rx).await {
            ConnectOutcome::Connected(mut ws, info) => {
                attempt = 0;
                backoff = ctx.policy.initial;
                ctx.emit(DaemonEvent::Connected(info));

                match drive_session(&mut ctx, &mut ws, &mut cmd_rx).await {
                    SessionExit::ClientDisconnected => {
                        ctx.emit(DaemonEvent::Disconnected {
                            reason: "client requested disconnect".to_string(),
                        });
                        return;
                    }
                    SessionExit::AuthRejected(reason) => {
                        ctx.emit(DaemonEvent::AuthRejected { reason });
                        return;
                    }
                    SessionExit::Dropped(reason) => {
                        ctx.emit(DaemonEvent::Disconnected { reason });
                    }
                }
            }
            ConnectOutcome::AuthRejected(reason) => {
                ctx.emit(DaemonEvent::AuthRejected { reason });
                return;
            }
            ConnectOutcome::ClientStopped => return,
            ConnectOutcome::Failed(reason) => {
                ctx.emit(DaemonEvent::Disconnected { reason });
            }
        }

        if !wait_backoff(&mut ctx, &mut cmd_rx, backoff).await {
            return;
        }
        backoff = ctx.policy.next_delay(backoff);
    }
}

async fn wait_backoff(
    ctx: &mut ClientContext,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
    delay: Duration,
) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            () = &mut sleep => return true,
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return false;
                };
                if !ctx.handle_offline_command(cmd) {
                    return false;
                }
            }
        }
    }
}

async fn connect_and_handshake(
    ctx: &mut ClientContext,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> ConnectOutcome {
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_WEBSOCKET_MESSAGE_BYTES));

    let url = ctx.endpoint.ws_url.clone();
    let dial = tokio_tungstenite::connect_async_with_config(url, Some(ws_config), false);
    tokio::pin!(dial);

    let mut ws = loop {
        tokio::select! {
            result = &mut dial => match result {
                Ok((stream, _)) => break stream,
                Err(error) => return ConnectOutcome::Failed(format!("connect failed: {error}")),
            },
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return ConnectOutcome::ClientStopped;
                };
                if !ctx.handle_offline_command(cmd) {
                    return ConnectOutcome::ClientStopped;
                }
            }
        }
    };

    let hello = InboundFrame::Hello(Box::new(build_hello(ctx)));
    if let Err(reason) = send_inbound(&mut ws, &hello).await {
        return ConnectOutcome::Failed(reason);
    }

    wait_for_server_info(ws, ctx, cmd_rx).await
}

fn build_hello(ctx: &ClientContext) -> Hello {
    Hello {
        client_id: ctx.client_id.clone(),
        client_type: ClientType::Browser,
        protocol_version: WS_PROTOCOL_VERSION,
        auth: ctx
            .endpoint
            .password
            .as_ref()
            .map(|password| Auth::Password {
                password: password.clone(),
            }),
        app_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        capabilities: Some(Capabilities(hello_capabilities())),
    }
}

async fn wait_for_server_info(
    mut ws: WsStream,
    ctx: &mut ClientContext,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> ConnectOutcome {
    let deadline = tokio::time::sleep(Duration::from_millis(HELLO_TIMEOUT_MS));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            () = &mut deadline => {
                return ConnectOutcome::Failed("timed out waiting for server_info".to_string());
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return ConnectOutcome::ClientStopped;
                };
                if !ctx.handle_offline_command(cmd) {
                    return ConnectOutcome::ClientStopped;
                }
            }
            maybe_msg = ws.next() => match maybe_msg {
                None => return ConnectOutcome::Failed("socket closed during handshake".to_string()),
                Some(Err(error)) => {
                    return ConnectOutcome::Failed(format!("handshake read error: {error}"));
                }
                Some(Ok(Message::Ping(payload))) => {
                    if let Err(error) = ws.send(Message::Pong(payload)).await {
                        return ConnectOutcome::Failed(format!("pong write failed: {error}"));
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame
                        .filter(|f| !f.reason.is_empty())
                        .map_or_else(|| "closed during handshake".to_string(), |f| f.reason.to_string());
                    return ConnectOutcome::Failed(reason);
                }
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<OutboundFrame>(&text) {
                    Ok(OutboundFrame::HelloRejected(rejected)) => {
                        return ConnectOutcome::AuthRejected(rejected.reason);
                    }
                    Ok(OutboundFrame::Session(SessionFrame {
                        message: SessionMessage::Known(KnownMessage::Status(status)),
                    })) => {
                        if let StatusPayload::ServerInfo(info) = status.payload {
                            return ConnectOutcome::Connected(Box::new(ws), info);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        return ConnectOutcome::Failed(format!("invalid handshake frame: {error}"));
                    }
                },
                Some(Ok(_)) => {}
            }
        }
    }
}

async fn drive_session(
    ctx: &mut ClientContext,
    ws: &mut WsStream,
    cmd_rx: &mut mpsc::UnboundedReceiver<ClientCommand>,
) -> SessionExit {
    let mut session = SessionState::default();
    session.begin_session();
    if let Err(reason) = send_bootstrap(ctx, ws).await {
        return SessionExit::Dropped(reason);
    }

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    let _ = ws.send(Message::Close(None)).await;
                    session.fail_pending_sends(ctx, "client closed");
                    return SessionExit::ClientDisconnected;
                };
                if matches!(cmd, ClientCommand::Disconnect) {
                    let _ = ws.send(Message::Close(None)).await;
                    session.fail_pending_sends(ctx, "client requested disconnect");
                    return SessionExit::ClientDisconnected;
                }
                if let Err(reason) = handle_command(ctx, &mut session, ws, cmd).await {
                    session.fail_pending_sends(ctx, &reason);
                    return SessionExit::Dropped(reason);
                }
            }
            maybe_msg = ws.next() => match maybe_msg {
                None => {
                    session.fail_pending_sends(ctx, "connection closed by daemon");
                    return SessionExit::Dropped("connection closed by daemon".to_string());
                }
                Some(Err(error)) => {
                    let reason = format!("websocket error: {error}");
                    session.fail_pending_sends(ctx, &reason);
                    return SessionExit::Dropped(reason);
                }
                Some(Ok(message)) => {
                    if let Some(exit) = handle_ws_message(ctx, &mut session, ws, message).await {
                        if !matches!(exit, SessionExit::ClientDisconnected) {
                            session.fail_pending_sends(ctx, "session ended");
                        }
                        return exit;
                    }
                }
            }
        }
    }
}

async fn send_bootstrap(ctx: &mut ClientContext, ws: &mut WsStream) -> Result<(), String> {
    let events_req =
        KnownMessage::SessionEventsSetSubscriptionRequest(SessionEventsSetSubscriptionRequest {
            request_id: ctx.next_request_id("events"),
            events: SESSION_EVENTS.iter().map(|s| (*s).to_string()).collect(),
            notifications: Some(true),
        });
    send_session(ws, events_req).await?;

    let workspaces_req = KnownMessage::FetchWorkspacesRequest(FetchWorkspacesRequest {
        request_id: ctx.next_request_id("workspaces"),
        include_background: None,
        subscribe: Some(Subscribe::default()),
        sync: None,
    });
    send_session(ws, workspaces_req).await?;

    let agents_req = KnownMessage::FetchAgentsRequest(FetchAgentsRequest {
        request_id: ctx.next_request_id("agents"),
        include_background: None,
        page: None,
        subscribe: Some(Subscribe::default()),
        sync: None,
    });
    send_session(ws, agents_req).await?;

    if let Some(agent_ids) = ctx.desired_timeline_agents.clone()
        && !agent_ids.is_empty()
    {
        let timeline_sub =
            KnownMessage::SetTimelineSubscriptionRequest(SetTimelineSubscriptionRequest {
                request_id: ctx.next_request_id("timeline-sub"),
                agent_ids,
            });
        send_session(ws, timeline_sub).await?;
    }

    Ok(())
}

async fn handle_command(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    match command {
        command @ (ClientCommand::SubscribeTerminals { .. }
        | ClientCommand::UnsubscribeTerminals { .. }
        | ClientCommand::ListTerminals { .. }
        | ClientCommand::CreateTerminal { .. }
        | ClientCommand::AttachTerminal { .. }
        | ClientCommand::DetachTerminal { .. }) => {
            handle_terminal_directory(ctx, session, ws, command).await
        }
        command @ (ClientCommand::TerminalInput { .. }
        | ClientCommand::ResizeTerminal { .. }
        | ClientCommand::KillTerminal { .. }
        | ClientCommand::RenameTerminal { .. }
        | ClientCommand::CaptureTerminal { .. }) => {
            handle_terminal_stream(ctx, session, ws, command).await
        }
        command @ (ClientCommand::ReadDirectory { .. }
        | ClientCommand::ReadFile { .. }
        | ClientCommand::SubscribeFile { .. }
        | ClientCommand::UnsubscribeFile { .. }) => handle_files(ctx, ws, command).await,
        command @ (ClientCommand::SubscribeDiff { .. } | ClientCommand::UnsubscribeDiff { .. }) => {
            handle_diff(ctx, ws, command).await
        }
        command @ (ClientCommand::CheckoutStatus { .. }
        | ClientCommand::CheckoutPrStatus { .. }) => handle_git(ctx, ws, command).await,
        command => handle_agent_command(ctx, session, ws, command).await,
    }
}

/// Sends one checkout read. Both answers echo the cwd, so no request context is kept.
async fn handle_git(
    ctx: &mut ClientContext,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    let message = match command {
        ClientCommand::CheckoutStatus { cwd } => {
            crate::data::git::status_request(ctx.next_request_id("checkout-status"), &cwd)
        }
        ClientCommand::CheckoutPrStatus { cwd } => {
            crate::data::git::pr_status_request(ctx.next_request_id("checkout-pr"), &cwd)
        }
        _ => return Ok(()),
    };
    send_session(ws, message).await
}

/// Sends one diff command. The subscription answer is mapped like any other session message.
async fn handle_diff(
    ctx: &mut ClientContext,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    let message = match command {
        ClientCommand::SubscribeDiff {
            cwd,
            base,
            head,
            merge_base,
            ignore_whitespace,
        } => crate::data::diff::subscribe_request(
            ctx.next_request_id("diff-sub"),
            &cwd,
            base,
            head,
            merge_base,
            ignore_whitespace,
        ),
        ClientCommand::UnsubscribeDiff { subscription_id } => {
            crate::data::diff::unsubscribe_request(&subscription_id)
        }
        _ => return Ok(()),
    };
    send_session(ws, message).await
}

/// Sends one explorer or file-version command. Their answers echo what they answer, so no request
/// context is kept here.
async fn handle_files(
    ctx: &mut ClientContext,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    let message = match command {
        ClientCommand::ReadDirectory {
            request_id,
            cwd,
            path,
        } => crate::data::explorer::list_request(request_id, &cwd, path.as_deref()),
        ClientCommand::ReadFile {
            request_id,
            cwd,
            path,
            max_bytes,
        } => crate::data::explorer::read_request(request_id, &cwd, &path, max_bytes),
        ClientCommand::SubscribeFile { cwd, path } => {
            crate::data::files::subscribe_request(ctx.next_request_id("file-sub"), &cwd, &path)
        }
        ClientCommand::UnsubscribeFile { subscription_id } => {
            crate::data::files::unsubscribe_request(
                ctx.next_request_id("file-unsub"),
                &subscription_id,
            )
        }
        _ => return Ok(()),
    };
    send_session(ws, message).await
}

/// Sends one agent or directory command.
async fn handle_agent_command(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    match command {
        ClientCommand::RefreshDirectory => {
            send_session(
                ws,
                KnownMessage::FetchWorkspacesRequest(FetchWorkspacesRequest {
                    request_id: ctx.next_request_id("workspaces"),
                    ..FetchWorkspacesRequest::default()
                }),
            )
            .await?;
            send_session(
                ws,
                KnownMessage::FetchAgentsRequest(FetchAgentsRequest {
                    request_id: ctx.next_request_id("agents"),
                    ..FetchAgentsRequest::default()
                }),
            )
            .await
        }
        ClientCommand::SetTimelineSubscription { agent_ids } => {
            ctx.desired_timeline_agents = Some(agent_ids.clone());
            if agent_ids.is_empty() {
                if let Some(old_id) = session.active_timeline_sub_id.take() {
                    release_subscription(ctx, ws, old_id).await?;
                }
                return Ok(());
            }
            send_session(
                ws,
                KnownMessage::SetTimelineSubscriptionRequest(SetTimelineSubscriptionRequest {
                    request_id: ctx.next_request_id("timeline-sub"),
                    agent_ids,
                }),
            )
            .await
        }
        ClientCommand::FetchTimeline {
            agent_id,
            direction,
            cursor,
            limit,
        } => {
            send_session(
                ws,
                KnownMessage::FetchAgentTimelineRequest(FetchAgentTimelineRequest {
                    request_id: ctx.next_request_id("timeline"),
                    agent_id,
                    direction: Some(direction),
                    cursor,
                    limit,
                    whole_turns: None,
                    merge_window: None,
                }),
            )
            .await
        }
        ClientCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            active_turn_behavior,
        } => {
            let request_id = ctx.next_request_id("send");
            session.pending_sends.insert(
                request_id.clone(),
                (agent_id.clone(), client_message_id.clone()),
            );
            send_session(
                ws,
                KnownMessage::SendAgentMessageRequest(SendAgentMessageRequest {
                    request_id,
                    agent_id,
                    text,
                    message_id: Some(client_message_id),
                    active_turn_behavior: active_turn_behavior.map(|b| b.as_str().to_string()),
                }),
            )
            .await
        }
        ClientCommand::CancelAgent { agent_id } => {
            send_session(
                ws,
                KnownMessage::CancelAgentRequest(CancelAgentRequest {
                    request_id: ctx.next_request_id("cancel"),
                    agent_id,
                }),
            )
            .await
        }
        _ => Ok(()),
    }
}

/// Sends one terminal directory command: the subscribe pair, a one-shot read, create, attach and
/// detach. None of these is answered by the socket loop itself.
async fn handle_terminal_directory(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    let message = match command {
        ClientCommand::SubscribeTerminals { workspace_id, cwd } => {
            KnownMessage::SubscribeTerminalsRequest(SubscribeTerminalsRequest {
                request_id: Some(ctx.next_request_id("terminals-sub")),
                cwd,
                workspace_id,
            })
        }
        ClientCommand::UnsubscribeTerminals { workspace_id, cwd } => {
            KnownMessage::UnsubscribeTerminalsRequest(UnsubscribeTerminalsRequest {
                cwd,
                workspace_id,
            })
        }
        ClientCommand::ListTerminals { workspace_id, cwd } => {
            let request_id = ctx.next_request_id("terminals");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::List {
                    workspace_id: workspace_id.clone(),
                    cwd: cwd.clone(),
                },
            );
            KnownMessage::ListTerminalsRequest(ListTerminalsRequest {
                request_id,
                cwd,
                workspace_id,
            })
        }
        ClientCommand::CreateTerminal {
            workspace_id,
            cwd,
            name,
            size,
        } => {
            let request_id = ctx.next_request_id("terminal-create");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::Create {
                    workspace_id: Some(workspace_id.clone()),
                    cwd: Some(cwd.clone()),
                },
            );
            KnownMessage::CreateTerminalRequest(CreateTerminalRequest {
                request_id,
                cwd,
                workspace_id: Some(workspace_id),
                name,
                agent_id: None,
                command: None,
                args: None,
                size: Some(size),
            })
        }
        ClientCommand::AttachTerminal { terminal_id, size } => {
            let request_id = ctx.next_request_id("terminal-attach");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::Attach {
                    terminal_id: terminal_id.clone(),
                },
            );
            terminal_attach_message(request_id, &terminal_id, size)
        }
        ClientCommand::DetachTerminal { terminal_id } => {
            remove_terminal_slots(&mut session.terminal_slots, &terminal_id);
            KnownMessage::UnsubscribeTerminalRequest(UnsubscribeTerminalRequest { terminal_id })
        }
        _ => return Ok(()),
    };
    send_session(ws, message).await
}

/// Sends one terminal stream command: keystrokes and viewport changes are fire-and-forget, while
/// kill, rename and capture are request/response pairs.
async fn handle_terminal_stream(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    command: ClientCommand,
) -> Result<(), String> {
    let message = match command {
        ClientCommand::TerminalInput { terminal_id, data } => {
            terminal_input_message(&terminal_id, &data)
        }
        ClientCommand::ResizeTerminal {
            terminal_id,
            size,
            claim,
        } => terminal_resize_message(&terminal_id, size, claim),
        ClientCommand::KillTerminal { terminal_id } => {
            let request_id = ctx.next_request_id("terminal-kill");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::Kill {
                    terminal_id: terminal_id.clone(),
                },
            );
            KnownMessage::KillTerminalRequest(KillTerminalRequest {
                terminal_id,
                request_id,
            })
        }
        ClientCommand::RenameTerminal { terminal_id, title } => {
            let request_id = ctx.next_request_id("terminal-rename");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::Rename {
                    terminal_id: terminal_id.clone(),
                },
            );
            KnownMessage::TerminalRenameRequest(RenameTerminalRequest {
                terminal_id,
                title,
                request_id,
            })
        }
        ClientCommand::CaptureTerminal {
            terminal_id,
            start,
            end,
        } => {
            let request_id = ctx.next_request_id("terminal-capture");
            session.terminal_requests.insert(
                request_id.clone(),
                TerminalRequestContext::Capture {
                    terminal_id: terminal_id.clone(),
                },
            );
            KnownMessage::CaptureTerminalRequest(CaptureTerminalRequest {
                request_id,
                terminal_id,
                start,
                end,
                strip_ansi: true,
            })
        }
        _ => return Ok(()),
    };
    send_session(ws, message).await
}

async fn handle_ws_message(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    message: Message,
) -> Option<SessionExit> {
    match message {
        Message::Ping(payload) => {
            if let Err(error) = ws.send(Message::Pong(payload)).await {
                return Some(SessionExit::Dropped(format!("pong write failed: {error}")));
            }
            None
        }
        Message::Binary(bytes) => {
            if let Some(frame) = crate::data::terminal::decode_frame(bytes.as_ref()) {
                for event in frame_events(&session.terminal_slots, frame) {
                    ctx.emit(event);
                }
            } else if let Ok(frame) = paseo_proto::diff_frame::decode(bytes.as_ref())
                && let Some(revision) = session.diff_frames.push(frame)
            {
                ctx.emit(DaemonEvent::DiffRevision(Box::new(revision)));
            }
            None
        }
        Message::Pong(_) | Message::Frame(_) => None,
        Message::Close(frame) => {
            let reason = frame.filter(|f| !f.reason.is_empty()).map_or_else(
                || "daemon closed connection".to_string(),
                |f| f.reason.to_string(),
            );
            Some(SessionExit::Dropped(reason))
        }
        Message::Text(text) => match serde_json::from_str::<OutboundFrame>(&text) {
            Ok(OutboundFrame::Pong) => None,
            Ok(OutboundFrame::HelloRejected(rejected)) => {
                Some(SessionExit::AuthRejected(rejected.reason))
            }
            Ok(OutboundFrame::Session(SessionFrame { message })) => {
                handle_session_message(ctx, session, ws, message).await
            }
            Err(error) => {
                tracing::debug!(%error, "ignoring unparseable daemon frame");
                None
            }
        },
    }
}

async fn handle_session_message(
    ctx: &mut ClientContext,
    session: &mut SessionState,
    ws: &mut WsStream,
    message: SessionMessage,
) -> Option<SessionExit> {
    let SessionMessage::Known(known) = message else {
        tracing::trace!("ignoring unrecognized session message");
        return None;
    };

    if let KnownMessage::SetTimelineSubscriptionResponse(resp) = known {
        if let Some(new_id) = resp.payload.subscription_id {
            let previous = session.active_timeline_sub_id.replace(new_id.clone());
            if let Some(old_id) = previous
                && old_id != new_id
                && let Err(reason) = release_subscription(ctx, ws, old_id).await
            {
                return Some(SessionExit::Dropped(reason));
            }
        }
        return None;
    }

    if let Some(event) = map_known_message(session, known) {
        ctx.emit(event);
    }
    None
}

fn map_known_message(session: &mut SessionState, known: KnownMessage) -> Option<DaemonEvent> {
    match known {
        known @ (KnownMessage::ListTerminalsResponse(_)
        | KnownMessage::CreateTerminalResponse(_)
        | KnownMessage::SubscribeTerminalResponse(_)
        | KnownMessage::KillTerminalResponse(_)
        | KnownMessage::TerminalRenameResponse(_)
        | KnownMessage::CaptureTerminalResponse(_)) => map_terminal_answer(session, known),
        known @ (KnownMessage::TerminalsChanged(_)
        | KnownMessage::TerminalStreamExit(_)
        | KnownMessage::TerminalAttentionRequired(_)) => map_terminal_push(session, known),
        KnownMessage::FileExplorerResponse(response) => {
            Some(crate::data::explorer::answer(response.payload))
        }
        KnownMessage::FileSubscribeResponse(response) => {
            Some(crate::data::files::subscribed(response.payload))
        }
        KnownMessage::FileUnsubscribeResponse(response) => {
            Some(crate::data::files::unsubscribed(response.payload))
        }
        KnownMessage::FileUpdate(update) => Some(crate::data::files::changed(update.payload)),
        KnownMessage::DiffSubscribeResponse(response) => {
            Some(crate::data::diff::subscribed(response.payload))
        }
        KnownMessage::CheckoutStatusResponse(response) => {
            Some(crate::data::git::status(response.payload))
        }
        KnownMessage::CheckoutPrStatusResponse(response) => {
            Some(crate::data::git::pr_status(response.payload))
        }
        other => map_agent_message(session, other),
    }
}

/// Maps the answer to one terminal request, remembering which terminal or scope it belonged to.
fn map_terminal_answer(session: &mut SessionState, known: KnownMessage) -> Option<DaemonEvent> {
    match known {
        KnownMessage::ListTerminalsResponse(resp) => {
            let (workspace_id, cwd) =
                match session.terminal_requests.remove(&resp.payload.request_id) {
                    Some(TerminalRequestContext::List { workspace_id, cwd }) => (workspace_id, cwd),
                    _ => (None, None),
                };
            Some(DaemonEvent::Terminal(TerminalEvent::Listed {
                workspace_id,
                cwd: resp.payload.cwd.or(cwd),
                terminals: resp.payload.terminals,
            }))
        }
        KnownMessage::CreateTerminalResponse(resp) => {
            let (workspace_id, cwd) = match session
                .terminal_requests
                .remove(&resp.payload.request_id)
            {
                Some(TerminalRequestContext::Create { workspace_id, cwd }) => (workspace_id, cwd),
                _ => (None, None),
            };
            Some(DaemonEvent::Terminal(TerminalEvent::Created {
                workspace_id,
                cwd,
                terminal: resp.payload.terminal.map(Box::new),
                error: resp.payload.error,
            }))
        }
        KnownMessage::SubscribeTerminalResponse(resp) => {
            session.terminal_requests.remove(&resp.payload.request_id);
            if let Some(slot) = resp.payload.slot {
                session
                    .terminal_slots
                    .insert(slot, resp.payload.terminal_id.clone());
                Some(DaemonEvent::Terminal(TerminalEvent::Attached {
                    terminal_id: resp.payload.terminal_id,
                    slot,
                }))
            } else {
                Some(DaemonEvent::Terminal(TerminalEvent::AttachFailed {
                    terminal_id: resp.payload.terminal_id,
                    error: resp
                        .payload
                        .error
                        .unwrap_or_else(|| "terminal attach failed".to_string()),
                }))
            }
        }
        KnownMessage::KillTerminalResponse(resp) => {
            session.terminal_requests.remove(&resp.payload.request_id);
            Some(DaemonEvent::Terminal(TerminalEvent::Killed {
                terminal_id: resp.payload.terminal_id,
                success: resp.payload.success,
                error: None,
            }))
        }
        KnownMessage::TerminalRenameResponse(resp) => {
            let Some(TerminalRequestContext::Rename { terminal_id }) =
                session.terminal_requests.remove(&resp.payload.request_id)
            else {
                tracing::debug!("rename answer without a remembered terminal id");
                return None;
            };
            Some(DaemonEvent::Terminal(TerminalEvent::Renamed {
                terminal_id,
                success: resp.payload.success,
                error: resp.payload.error,
            }))
        }
        KnownMessage::CaptureTerminalResponse(resp) => {
            let terminal_id = match session.terminal_requests.remove(&resp.payload.request_id) {
                Some(TerminalRequestContext::Capture { terminal_id }) => terminal_id,
                _ => resp.payload.terminal_id,
            };
            Some(DaemonEvent::Terminal(TerminalEvent::Captured {
                terminal_id,
                lines: resp.payload.lines,
                total_lines: resp.payload.total_lines,
            }))
        }
        _ => None,
    }
}

/// Maps a terminal push the daemon sends without being asked.
fn map_terminal_push(session: &mut SessionState, known: KnownMessage) -> Option<DaemonEvent> {
    match known {
        KnownMessage::TerminalsChanged(msg) => {
            Some(DaemonEvent::Terminal(TerminalEvent::Directory {
                workspace_id: msg.payload.workspace_id,
                cwd: msg.payload.cwd,
                terminals: msg.payload.terminals,
            }))
        }
        KnownMessage::TerminalStreamExit(exit) => {
            remove_terminal_slots(&mut session.terminal_slots, &exit.payload.terminal_id);
            Some(DaemonEvent::Terminal(TerminalEvent::Exit {
                terminal_id: exit.payload.terminal_id,
                error: exit.payload.error,
            }))
        }
        KnownMessage::TerminalAttentionRequired(msg) => {
            let reason = match msg.payload.reason {
                paseo_proto::terminal::TerminalAttentionReason::Finished => "finished",
                paseo_proto::terminal::TerminalAttentionReason::NeedsInput => "needs_input",
            }
            .to_string();
            Some(DaemonEvent::Terminal(TerminalEvent::Attention {
                terminal_id: msg.payload.terminal_id,
                reason,
                title: msg.payload.title,
                body: msg.payload.body,
            }))
        }
        _ => None,
    }
}

/// Maps the agent and workspace messages; terminals are handled before this point.
fn map_agent_message(session: &mut SessionState, known: KnownMessage) -> Option<DaemonEvent> {
    match known {
        KnownMessage::FetchWorkspacesResponse(resp) => Some(DaemonEvent::WorkspacesLoaded {
            entries: resp.payload.entries,
            empty_projects: resp.payload.empty_projects,
        }),
        KnownMessage::WorkspaceUpdate(upd) => {
            Some(DaemonEvent::WorkspaceUpdate(Box::new(upd.payload)))
        }
        KnownMessage::FetchAgentsResponse(resp) => Some(DaemonEvent::AgentsLoaded {
            entries: resp.payload.entries,
        }),
        KnownMessage::AgentUpdate(upd) => Some(DaemonEvent::AgentUpdate(Box::new(upd.payload))),
        KnownMessage::FetchAgentTimelineResponse(resp) => {
            Some(DaemonEvent::TimelineLoaded(Box::new(resp.payload)))
        }
        KnownMessage::AgentStream(stream) => {
            Some(DaemonEvent::AgentStream(Box::new(stream.payload)))
        }
        KnownMessage::TimelineReplacement(rep) => Some(DaemonEvent::TimelineReplacement {
            agent_id: rep.payload.agent_id,
            epoch: rep.payload.epoch,
        }),
        KnownMessage::SendAgentMessageResponse(resp) => {
            let client_message_id = session
                .pending_sends
                .remove(&resp.payload.request_id)
                .map_or_default(|(_, id)| id);
            Some(DaemonEvent::SendMessageResult {
                agent_id: resp.payload.agent_id,
                client_message_id,
                accepted: resp.payload.accepted,
                error: resp.payload.error,
            })
        }
        KnownMessage::CancelAgentResponse(resp) => Some(DaemonEvent::CancelAgentResult {
            agent_id: resp.payload.agent_id,
            agent: resp.payload.agent,
            error: resp.payload.error,
        }),
        KnownMessage::AgentAttentionRequired(msg) => {
            let reason = serde_json::to_value(msg.payload.reason)
                .ok()
                .and_then(|value| value.as_str().map(ToOwned::to_owned));
            Some(DaemonEvent::AttentionRequired {
                agent_id: msg.payload.agent_id,
                reason,
            })
        }
        KnownMessage::AgentPermissionRequest(msg) => Some(DaemonEvent::PermissionRequested {
            agent_id: msg.payload.agent_id,
            request_id: msg.payload.request.id,
        }),
        KnownMessage::AgentPermissionResolved(msg) => Some(DaemonEvent::PermissionResolved {
            agent_id: msg.payload.agent_id,
            request_id: msg.payload.request_id,
        }),
        KnownMessage::RpcError(env) => {
            if let Some((agent_id, client_message_id)) =
                session.pending_sends.remove(&env.payload.request_id)
            {
                Some(DaemonEvent::SendMessageResult {
                    agent_id,
                    client_message_id,
                    accepted: false,
                    error: Some(env.payload.error),
                })
            } else if let Some(event) =
                session.take_terminal_failure(&env.payload.request_id, &env.payload.error)
            {
                Some(DaemonEvent::Terminal(event))
            } else {
                Some(DaemonEvent::RpcError {
                    request_id: env.payload.request_id,
                    error: env.payload.error,
                })
            }
        }
        _ => {
            tracing::trace!("ignoring unhandled session message");
            None
        }
    }
}

/// The capability map advertised in `hello`.
fn hello_capabilities() -> serde_json::Map<String, serde_json::Value> {
    let mut caps = serde_json::Map::new();
    for name in [
        "owned_subscriptions",
        "timeline_notifications",
        "provider_subagents",
        "projected_subagent_timeline",
        "terminal_chunked_replay",
    ] {
        caps.insert(name.to_string(), serde_json::Value::Bool(true));
    }
    caps
}

/// Maps one decoded terminal frame to the events it produces for the UI thread.
///
/// Output and replay frames address a stream by slot only, so an unknown slot is dropped: the
/// daemon may emit a frame for a stream this socket already unsubscribed from.
fn frame_events(slots: &HashMap<u8, String>, frame: TerminalFrame) -> Vec<DaemonEvent> {
    match frame {
        TerminalFrame::Output { slot, bytes } => slots.get(&slot).map_or_else(Vec::new, |id| {
            vec![DaemonEvent::Terminal(TerminalEvent::Output {
                terminal_id: id.clone(),
                bytes,
            })]
        }),
        TerminalFrame::Restore { slot, bytes } => {
            let Some(terminal_id) = slots.get(&slot) else {
                return Vec::new();
            };
            vec![
                replay_event(terminal_id, ReplayStep::Begin { rows: 0, cols: 0 }),
                replay_event(terminal_id, ReplayStep::Data(bytes)),
                replay_event(terminal_id, ReplayStep::End),
            ]
        }
        TerminalFrame::ReplayBegin {
            slot, rows, cols, ..
        } => replay_events(slots, slot, ReplayStep::Begin { rows, cols }),
        TerminalFrame::ReplayData { slot, bytes } => {
            replay_events(slots, slot, ReplayStep::Data(bytes))
        }
        TerminalFrame::ReplayEnd { slot } => replay_events(slots, slot, ReplayStep::End),
    }
}

/// Wraps one replay step for one terminal.
fn replay_event(terminal_id: &str, step: ReplayStep) -> DaemonEvent {
    DaemonEvent::Terminal(TerminalEvent::Replay {
        terminal_id: terminal_id.to_string(),
        step,
    })
}

/// Wraps one replay step addressed by slot, dropping a slot this socket no longer owns.
fn replay_events(slots: &HashMap<u8, String>, slot: u8, step: ReplayStep) -> Vec<DaemonEvent> {
    slots
        .get(&slot)
        .map_or_else(Vec::new, |id| vec![replay_event(id, step)])
}

/// Forgets every slot that belonged to one terminal.
fn remove_terminal_slots(slots: &mut HashMap<u8, String>, terminal_id: &str) {
    slots.retain(|_, id| id != terminal_id);
}

/// Builds the `terminal_input` message for a viewport change.
fn terminal_resize_message(terminal_id: &str, size: TerminalSize, claim: bool) -> KnownMessage {
    let intent = if claim {
        ResizeIntent::Claim
    } else {
        ResizeIntent::Update
    };
    KnownMessage::TerminalInput(TerminalInputRequest {
        terminal_id: terminal_id.to_string(),
        message: TerminalClientMessage::Resize {
            rows: size.rows,
            cols: size.cols,
            intent: Some(intent),
        },
    })
}

/// Builds the `subscribe_terminal_request` that attaches with a visible-snapshot replay at
/// the grid the pane will render.
fn terminal_attach_message(
    request_id: String,
    terminal_id: &str,
    size: TerminalSize,
) -> KnownMessage {
    KnownMessage::SubscribeTerminalRequest(SubscribeTerminalRequest {
        terminal_id: terminal_id.to_string(),
        request_id,
        restore: Some(TerminalRestore {
            mode: RestoreMode::VisibleSnapshot,
            scrollback_lines: None,
            size: Some(size),
        }),
    })
}

/// Builds the `terminal_input` message for keystrokes.
fn terminal_input_message(terminal_id: &str, data: &str) -> KnownMessage {
    KnownMessage::TerminalInput(TerminalInputRequest {
        terminal_id: terminal_id.to_string(),
        message: TerminalClientMessage::Input {
            data: data.to_string(),
        },
    })
}

async fn release_subscription(
    ctx: &mut ClientContext,
    ws: &mut WsStream,
    subscription_id: String,
) -> Result<(), String> {
    send_session(
        ws,
        KnownMessage::SubscriptionReleaseRequest(SubscriptionReleaseRequest {
            request_id: ctx.next_request_id("release"),
            subscription_id,
        }),
    )
    .await
}

async fn send_session(ws: &mut WsStream, message: KnownMessage) -> Result<(), String> {
    let frame = InboundFrame::Session(SessionFrame {
        message: SessionMessage::Known(message),
    });
    send_inbound(ws, &frame).await
}

async fn send_inbound(ws: &mut WsStream, frame: &InboundFrame) -> Result<(), String> {
    let json = serde_json::to_string(frame).map_err(|error| format!("serialize error: {error}"))?;
    ws.send(Message::Text(json.into()))
        .await
        .map_err(|error| format!("websocket write failed: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_backoff_doubles_and_caps_at_fifteen_seconds() {
        let policy = ReconnectPolicy::default();
        let d1 = policy.initial;
        let d2 = policy.next_delay(d1);
        let d3 = policy.next_delay(d2);
        let d4 = policy.next_delay(d3);
        let d5 = policy.next_delay(d4);
        assert_eq!(d1, Duration::from_secs(1));
        assert_eq!(d2, Duration::from_secs(2));
        assert_eq!(d3, Duration::from_secs(4));
        assert_eq!(d4, Duration::from_secs(8));
        assert_eq!(d5, Duration::from_secs(15));
    }

    #[test]
    fn active_turn_behavior_serializes_to_wire_strings() {
        assert_eq!(ActiveTurnBehavior::Interrupt.as_str(), "interrupt");
        assert_eq!(ActiveTurnBehavior::Steer.as_str(), "steer");
        assert_eq!(ActiveTurnBehavior::Queue.as_str(), "queue");
    }

    #[test]
    fn rpc_error_correlates_pending_send_or_emits_generic_rpc_error() {
        use paseo_proto::rpc::{RpcError, RpcErrorEnvelope};

        let mut session = SessionState::default();
        session.pending_sends.insert(
            "send-1".to_string(),
            ("agt_1".to_string(), "cmid-1".to_string()),
        );

        let matched = map_known_message(
            &mut session,
            KnownMessage::RpcError(RpcErrorEnvelope::from(RpcError::new(
                "send-1",
                "handler_error",
                "provider failed",
            ))),
        );
        assert!(matches!(
            matched,
            Some(DaemonEvent::SendMessageResult {
                ref agent_id,
                ref client_message_id,
                accepted: false,
                error: Some(ref err),
            }) if agent_id == "agt_1" && client_message_id == "cmid-1" && err == "provider failed"
        ));
        assert!(session.pending_sends.is_empty());

        let unmatched = map_known_message(
            &mut session,
            KnownMessage::RpcError(RpcErrorEnvelope::from(RpcError::new(
                "other-9",
                "invalid_request",
                "bad params",
            ))),
        );
        assert!(matches!(
            unmatched,
            Some(DaemonEvent::RpcError {
                ref request_id,
                ref error,
            }) if request_id == "other-9" && error == "bad params"
        ));
    }

    fn slots() -> HashMap<u8, String> {
        HashMap::from([(0_u8, "term_a".to_string()), (4_u8, "term_b".to_string())])
    }

    fn replay_events(events: &[DaemonEvent]) -> Vec<(String, ReplayStep)> {
        events
            .iter()
            .filter_map(|event| match event {
                DaemonEvent::Terminal(TerminalEvent::Replay { terminal_id, step }) => {
                    Some((terminal_id.clone(), step.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn output_frame_routes_to_its_slot_terminal_and_unknown_slots_are_dropped() {
        let slots = slots();

        let events = frame_events(
            &slots,
            TerminalFrame::Output {
                slot: 4,
                bytes: b"ls\r".to_vec(),
            },
        );
        assert_eq!(events.len(), 1);
        assert!(
            matches!(
                &events[0],
                DaemonEvent::Terminal(TerminalEvent::Output { terminal_id, bytes })
                    if terminal_id == "term_b" && bytes == b"ls\r"
            ),
            "output must route to the terminal that owns the slot: {events:?}"
        );

        assert!(
            frame_events(
                &slots,
                TerminalFrame::Output {
                    slot: 9,
                    bytes: vec![1, 2, 3],
                },
            )
            .is_empty(),
            "a frame for a slot this socket never attached must be dropped"
        );
        assert!(
            frame_events(&slots, TerminalFrame::ReplayEnd { slot: 9 }).is_empty(),
            "a replay frame for an unknown slot must be dropped too"
        );
    }

    #[test]
    fn replay_frames_map_one_to_one() {
        let slots = slots();

        assert_eq!(
            replay_events(&frame_events(
                &slots,
                TerminalFrame::ReplayBegin {
                    slot: 0,
                    rows: 24,
                    cols: 80,
                    retained_history_lines: 0,
                },
            )),
            vec![(
                "term_a".to_string(),
                ReplayStep::Begin { rows: 24, cols: 80 }
            )]
        );
        assert_eq!(
            replay_events(&frame_events(
                &slots,
                TerminalFrame::ReplayData {
                    slot: 0,
                    bytes: b"\x1b[H".to_vec(),
                },
            )),
            vec![("term_a".to_string(), ReplayStep::Data(b"\x1b[H".to_vec()))]
        );
        assert_eq!(
            replay_events(&frame_events(&slots, TerminalFrame::ReplayEnd { slot: 0 })),
            vec![("term_a".to_string(), ReplayStep::End)]
        );
    }

    #[test]
    fn legacy_restore_expands_into_begin_data_and_end() {
        let slots = slots();

        let events = frame_events(
            &slots,
            TerminalFrame::Restore {
                slot: 0,
                bytes: b"screen".to_vec(),
            },
        );
        assert_eq!(
            replay_events(&events),
            vec![
                ("term_a".to_string(), ReplayStep::Begin { rows: 0, cols: 0 }),
                ("term_a".to_string(), ReplayStep::Data(b"screen".to_vec())),
                ("term_a".to_string(), ReplayStep::End),
            ]
        );
    }

    #[test]
    fn exit_removes_every_slot_of_that_terminal() {
        let mut slots = HashMap::from([
            (0_u8, "term_a".to_string()),
            (1_u8, "term_b".to_string()),
            (2_u8, "term_a".to_string()),
        ]);

        remove_terminal_slots(&mut slots, "term_a");

        assert_eq!(slots, HashMap::from([(1_u8, "term_b".to_string())]));
    }

    #[test]
    fn resize_serializes_the_claimed_or_updated_intent() {
        let size = TerminalSize {
            rows: 40,
            cols: 120,
        };

        let claim = serde_json::to_value(terminal_resize_message("term_a", size, true)).unwrap();
        assert_eq!(
            claim,
            serde_json::json!({
                "type": "terminal_input",
                "terminalId": "term_a",
                "message": { "type": "resize", "rows": 40, "cols": 120, "intent": "claim" }
            })
        );

        let update = serde_json::to_value(terminal_resize_message("term_a", size, false)).unwrap();
        assert_eq!(
            update,
            serde_json::json!({
                "type": "terminal_input",
                "terminalId": "term_a",
                "message": { "type": "resize", "rows": 40, "cols": 120, "intent": "update" }
            })
        );
    }

    #[test]
    fn input_serializes_as_terminal_input_data() {
        assert_eq!(
            serde_json::to_value(terminal_input_message("term_a", "ls\r")).unwrap(),
            serde_json::json!({
                "type": "terminal_input",
                "terminalId": "term_a",
                "message": { "type": "input", "data": "ls\r" }
            })
        );
    }

    #[test]
    fn hello_advertises_chunked_terminal_replay_and_keeps_the_existing_capabilities() {
        let caps = hello_capabilities();
        assert_eq!(
            caps.get("terminal_chunked_replay"),
            Some(&serde_json::Value::Bool(true))
        );
        for name in [
            "owned_subscriptions",
            "timeline_notifications",
            "provider_subagents",
            "projected_subagent_timeline",
        ] {
            assert_eq!(
                caps.get(name),
                Some(&serde_json::Value::Bool(true)),
                "{name} must stay advertised"
            );
        }
    }

    fn known(raw: serde_json::Value) -> KnownMessage {
        serde_json::from_value(raw).expect("known session message")
    }

    #[test]
    fn attach_requests_a_visible_snapshot_at_the_rendered_grid() {
        assert_eq!(
            serde_json::to_value(terminal_attach_message(
                "terminal-attach-1".to_string(),
                "term_1",
                TerminalSize {
                    rows: 40,
                    cols: 120
                }
            ))
            .unwrap(),
            serde_json::json!({
                "type": "subscribe_terminal_request",
                "terminalId": "term_1",
                "requestId": "terminal-attach-1",
                "restore": {
                    "mode": "visible-snapshot",
                    "size": { "rows": 40, "cols": 120 }
                }
            })
        );
    }

    #[test]
    fn terminals_changed_maps_to_the_directory_with_its_scope() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "terminals_changed",
                "payload": {
                    "subscriptionId": "sub-9",
                    "requestId": "terminals-sub-1",
                    "workspaceId": "wks_1",
                    "cwd": "H:/repo",
                    "terminals": []
                }
            })),
        )
        .expect("directory event");

        assert!(
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Directory {
                    workspace_id: Some(ref workspace_id),
                    cwd: Some(ref cwd),
                    ref terminals,
                }) if workspace_id == "wks_1" && cwd == "H:/repo" && terminals.is_empty()
            ),
            "unexpected event: {event:?}"
        );
    }

    #[test]
    fn attach_answer_records_the_slot_and_a_refusal_names_the_terminal() {
        let mut session = SessionState::default();
        session.terminal_requests.insert(
            "terminal-attach-1".to_string(),
            TerminalRequestContext::Attach {
                terminal_id: "term_1".to_string(),
            },
        );

        let attached = map_known_message(
            &mut session,
            known(serde_json::json!({
                "type": "subscribe_terminal_response",
                "payload": {
                    "terminalId": "term_1",
                    "slot": 3,
                    "subscriptionId": "sub-9",
                    "error": null,
                    "requestId": "terminal-attach-1"
                }
            })),
        )
        .expect("attach event");
        assert!(
            matches!(
                attached,
                DaemonEvent::Terminal(TerminalEvent::Attached { slot: 3, ref terminal_id })
                    if terminal_id == "term_1"
            ),
            "unexpected event: {attached:?}"
        );
        assert_eq!(session.terminal_slots.get(&3), Some(&"term_1".to_string()));

        let mut refused_session = SessionState::default();
        let refused = map_known_message(
            &mut refused_session,
            known(serde_json::json!({
                "type": "subscribe_terminal_response",
                "payload": {
                    "terminalId": "term_2",
                    "error": "No terminal stream slots available",
                    "requestId": "terminal-attach-2"
                }
            })),
        )
        .expect("attach failure event");
        assert!(
            matches!(
                refused,
                DaemonEvent::Terminal(TerminalEvent::AttachFailed {
                    ref terminal_id,
                    ref error,
                }) if terminal_id == "term_2" && error == "No terminal stream slots available"
            ),
            "unexpected event: {refused:?}"
        );
        assert!(
            refused_session.terminal_slots.is_empty(),
            "a refused attach must not record a slot"
        );
    }

    #[test]
    fn rename_answer_uses_the_remembered_terminal_id() {
        let mut session = SessionState::default();
        session.terminal_requests.insert(
            "terminal-rename-4".to_string(),
            TerminalRequestContext::Rename {
                terminal_id: "term_r".to_string(),
            },
        );

        let event = map_known_message(
            &mut session,
            known(serde_json::json!({
                "type": "terminal.rename.response",
                "payload": {
                    "requestId": "terminal-rename-4",
                    "success": false,
                    "error": "Title is required"
                }
            })),
        )
        .expect("rename event");
        assert!(
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Renamed {
                    ref terminal_id,
                    success: false,
                    error: Some(ref error),
                }) if terminal_id == "term_r" && error == "Title is required"
            ),
            "unexpected event: {event:?}"
        );
        assert!(session.terminal_requests.is_empty());
    }

    #[test]
    fn stream_exit_removes_every_slot_of_that_terminal() {
        let mut session = SessionState {
            terminal_slots: HashMap::from([
                (0_u8, "term_1".to_string()),
                (1_u8, "term_2".to_string()),
                (2_u8, "term_1".to_string()),
            ]),
            ..SessionState::default()
        };

        let event = map_known_message(
            &mut session,
            known(serde_json::json!({
                "type": "terminal_stream_exit",
                "payload": { "terminalId": "term_1" }
            })),
        )
        .expect("exit event");
        assert!(
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Exit { ref terminal_id, error: None })
                    if terminal_id == "term_1"
            ),
            "unexpected event: {event:?}"
        );
        assert_eq!(
            session.terminal_slots,
            HashMap::from([(1_u8, "term_2".to_string())])
        );
    }

    #[test]
    fn attention_carries_its_wire_reason() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "terminal_attention_required",
                "payload": {
                    "terminalId": "term_1",
                    "cwd": "H:/repo",
                    "reason": "needs_input",
                    "title": "Terminal needs input",
                    "body": "Terminal 1",
                    "shouldNotify": true
                }
            })),
        )
        .expect("attention event");
        assert!(
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Attention {
                    ref terminal_id,
                    ref reason,
                    ref title,
                    ref body,
                }) if terminal_id == "term_1"
                    && reason == "needs_input"
                    && title == "Terminal needs input"
                    && body == "Terminal 1"
            ),
            "unexpected event: {event:?}"
        );
    }

    #[test]
    fn rpc_error_answering_a_terminal_request_names_its_terminal() {
        use paseo_proto::rpc::{RpcError, RpcErrorEnvelope};

        let mut session = SessionState::default();
        session.terminal_requests.insert(
            "terminal-kill-7".to_string(),
            TerminalRequestContext::Kill {
                terminal_id: "term_k".to_string(),
            },
        );

        let event = map_known_message(
            &mut session,
            KnownMessage::RpcError(RpcErrorEnvelope::from(RpcError::new(
                "terminal-kill-7",
                "handler_error",
                "terminal is gone",
            ))),
        )
        .expect("kill failure event");
        assert!(
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Killed {
                    ref terminal_id,
                    success: false,
                    error: Some(ref error),
                }) if terminal_id == "term_k" && error == "terminal is gone"
            ),
            "unexpected event: {event:?}"
        );
        assert!(session.terminal_requests.is_empty());
    }

    #[test]
    fn a_new_session_clears_the_previous_sockets_slots() {
        let mut session = SessionState::default();
        session.terminal_slots.insert(0, "term_old".to_string());

        session.begin_session();

        assert!(session.terminal_slots.is_empty());
        assert!(session.terminal_requests.is_empty());
    }

    #[test]
    fn a_list_request_asks_for_list_mode_without_a_path_when_rooted() {
        assert_eq!(
            serde_json::to_value(crate::data::explorer::list_request(
                "explorer-1".to_string(),
                "H:/w",
                None
            ))
            .unwrap(),
            serde_json::json!({
                "type": "file_explorer_request",
                "requestId": "explorer-1",
                "cwd": "H:/w",
                "mode": "list"
            })
        );
    }

    #[test]
    fn a_read_request_clamps_its_budget_to_the_daemon_cap() {
        assert_eq!(
            serde_json::to_value(crate::data::explorer::read_request(
                "explorer-file-1".to_string(),
                "H:/w",
                "big.bin",
                Some(u64::MAX)
            ))
            .unwrap(),
            serde_json::json!({
                "type": "file_explorer_request",
                "requestId": "explorer-file-1",
                "cwd": "H:/w",
                "path": "big.bin",
                "mode": "file",
                "maxBytes": crate::data::explorer::MAX_INLINE_BYTES
            })
        );
    }

    #[test]
    fn a_directory_answer_maps_to_its_listing() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "file_explorer_response",
                "payload": {
                    "cwd": "H:/w", "path": ".", "mode": "list",
                    "directory": { "path": ".", "entries": [
                        { "name": "a.txt", "path": "a.txt", "kind": "file", "size": 3,
                          "modifiedAt": "2026-12-02T00:00:00Z" }
                    ] },
                    "file": null, "error": null, "requestId": "explorer-1"
                }
            })),
        )
        .expect("an explorer event");
        let DaemonEvent::Explorer(answer) = event else {
            panic!("expected an explorer event");
        };
        assert_eq!(answer.cwd, "H:/w");
        assert_eq!(answer.mode, paseo_proto::explorer::ExplorerMode::List);
        let Ok(crate::data::explorer::ExplorerOutcome::Directory(directory)) = answer.outcome
        else {
            panic!("expected a directory");
        };
        assert_eq!(directory.entries.len(), 1);
        assert_eq!(directory.entries[0].name, "a.txt");
    }

    #[test]
    fn a_file_answer_keeps_its_text() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "file_explorer_response",
                "payload": {
                    "cwd": "H:/w", "path": "a.txt", "mode": "file",
                    "directory": null,
                    "file": { "path": "a.txt", "kind": "text", "encoding": "utf-8",
                              "content": "hello", "mimeType": "text/plain", "size": 5,
                              "modifiedAt": "2026-12-02T00:00:00Z" },
                    "error": null, "requestId": "explorer-2"
                }
            })),
        )
        .expect("an explorer event");
        let DaemonEvent::Explorer(answer) = event else {
            panic!("expected an explorer event");
        };
        let Ok(crate::data::explorer::ExplorerOutcome::File(file)) = answer.outcome else {
            panic!("expected a file");
        };
        assert_eq!(file.content.as_deref(), Some("hello"));
        assert_eq!(file.encoding, paseo_proto::explorer::ContentEncoding::Utf8);
    }

    #[test]
    fn an_explorer_failure_keeps_the_daemon_message() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "file_explorer_response",
                "payload": {
                    "cwd": "H:/w", "path": "huge.bin", "mode": "file",
                    "directory": null, "file": null,
                    "error": "File is too large to display", "requestId": "explorer-3"
                }
            })),
        )
        .expect("an explorer event");
        let DaemonEvent::Explorer(answer) = event else {
            panic!("expected an explorer event");
        };
        assert_eq!(answer.outcome.unwrap_err(), "File is too large to display");
    }

    #[test]
    fn a_file_subscribe_answer_carries_its_baseline_version() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "fs.file.subscribe.response",
                "payload": {
                    "subscriptionId": "file-sub-1",
                    "initial": {
                        "status": "ready", "cwd": "H:/w", "path": "a.txt", "size": 5,
                        "modifiedAt": "2026-12-02T00:00:00Z", "revision": "5:1",
                        "kind": "text", "mimeType": "text/plain"
                    },
                    "requestId": "file-sub-req-1"
                }
            })),
        )
        .expect("a file subscription event");
        let DaemonEvent::FileSubscribed(subscribed) = event else {
            panic!("expected a file subscription event");
        };
        assert_eq!(subscribed.subscription_id, "file-sub-1");
        assert!(matches!(
            subscribed.version,
            paseo_proto::files::FileVersion::Ready { .. }
        ));
    }

    #[test]
    fn a_file_update_push_carries_its_subscription_and_new_revision() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "fs.file.update",
                "payload": {
                    "subscriptionId": "file-sub-1",
                    "version": {
                        "status": "ready", "cwd": "H:/w", "path": "a.txt", "size": 9,
                        "modifiedAt": "2026-12-02T00:01:00Z", "revision": "9:2",
                        "kind": "text", "mimeType": "text/plain"
                    }
                }
            })),
        )
        .expect("a file change event");
        let DaemonEvent::FileChanged {
            subscription_id,
            version,
        } = event
        else {
            panic!("expected a file change event");
        };
        assert_eq!(subscription_id, "file-sub-1");
        let paseo_proto::files::FileVersion::Ready { revision, .. } = version else {
            panic!("expected a ready version");
        };
        assert_eq!(revision, "9:2");
    }
    fn entry(path: &str) -> paseo_proto::diff_frame::Entry {
        paseo_proto::diff_frame::Entry {
            path: path.to_string(),
            old_path: None,
            change: paseo_proto::diff_frame::Change::Modified,
            content: paseo_proto::diff_frame::Content::Text,
            additions: 1,
            deletions: 0,
            body: true,
        }
    }

    fn body(path: &str, text: &str) -> paseo_proto::diff_frame::Body {
        paseo_proto::diff_frame::Body {
            path: path.to_string(),
            hunks: vec![paseo_proto::diff_frame::Hunk {
                old_start: 1,
                old_count: 1,
                new_start: 1,
                new_count: 2,
                lines: vec![paseo_proto::diff_frame::Line {
                    kind: paseo_proto::diff_frame::LineKind::Add,
                    content: text.to_string(),
                }],
            }],
        }
    }

    #[test]
    fn a_revision_folds_begin_bodies_and_end() {
        let mut assembler = crate::data::diff::Assembler::new();
        assert!(
            assembler
                .push(paseo_proto::diff_frame::DiffFrame::Begin {
                    slot: 3,
                    revision: 1,
                    base_revision: 0,
                    base_sha: "aaa".into(),
                    head_sha: String::new(),
                    merge_base_sha: String::new(),
                    entries: vec![entry("a.txt")],
                })
                .is_none(),
            "a Begin only opens the revision"
        );
        assert!(
            assembler
                .push(paseo_proto::diff_frame::DiffFrame::Bodies {
                    slot: 3,
                    revision: 1,
                    files: vec![body("a.txt", "+hello")],
                })
                .is_none(),
            "Bodies only accumulate"
        );
        let revision = assembler
            .push(paseo_proto::diff_frame::DiffFrame::End {
                slot: 3,
                revision: 1,
                diff_too_large: false,
                omitted: Vec::new(),
                error: None,
            })
            .expect("the End commits the revision");
        assert_eq!(revision.slot, 3);
        assert_eq!(revision.revision, 1);
        assert_eq!(revision.entries.len(), 1);
        assert_eq!(
            revision
                .hunks("a.txt")
                .map(<[paseo_proto::diff_frame::Hunk]>::len),
            Some(1)
        );
        assert!(!revision.diff_too_large);
    }

    #[test]
    fn bodies_of_another_revision_are_ignored() {
        let mut assembler = crate::data::diff::Assembler::new();
        assembler.push(paseo_proto::diff_frame::DiffFrame::Begin {
            slot: 1,
            revision: 2,
            base_revision: 0,
            base_sha: String::new(),
            head_sha: String::new(),
            merge_base_sha: String::new(),
            entries: vec![entry("a.txt")],
        });
        assembler.push(paseo_proto::diff_frame::DiffFrame::Bodies {
            slot: 1,
            revision: 1,
            files: vec![body("a.txt", "+stale")],
        });
        let revision = assembler
            .push(paseo_proto::diff_frame::DiffFrame::End {
                slot: 1,
                revision: 2,
                diff_too_large: true,
                omitted: vec!["huge.bin".into()],
                error: None,
            })
            .expect("the matching End commits the revision");
        assert!(revision.hunks("a.txt").is_none());
        assert!(revision.diff_too_large);
        assert_eq!(revision.omitted, vec!["huge.bin".to_string()]);
    }

    #[test]
    fn an_end_without_a_begin_emits_nothing() {
        let mut assembler = crate::data::diff::Assembler::new();
        assert!(
            assembler
                .push(paseo_proto::diff_frame::DiffFrame::End {
                    slot: 9,
                    revision: 1,
                    diff_too_large: false,
                    omitted: Vec::new(),
                    error: None,
                })
                .is_none()
        );
    }

    #[test]
    fn a_refused_subscribe_answer_keeps_the_code_and_message() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "diff.subscribe.response",
                "payload": {
                    "requestId": "diff-sub-1",
                    "subscriptionId": "",
                    "slot": 0,
                    "error": { "code": "NOT_GIT_REPO", "message": "not a repository" }
                }
            })),
        )
        .expect("a diff event");
        let DaemonEvent::DiffRefused {
            request_id,
            code,
            message,
        } = event
        else {
            panic!("expected a refusal");
        };
        assert_eq!(request_id, "diff-sub-1");
        assert_eq!(code, paseo_proto::diff_frame::DiffErrorCode::NotGitRepo);
        assert_eq!(message, "not a repository");
    }

    #[test]
    fn a_started_subscribe_answer_carries_its_slot() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "diff.subscribe.response",
                "payload": {
                    "requestId": "diff-sub-1",
                    "subscriptionId": "diff-sub-1",
                    "slot": 7,
                    "error": null
                }
            })),
        )
        .expect("a diff event");
        let DaemonEvent::DiffSubscribed {
            subscription_id,
            slot,
        } = event
        else {
            panic!("expected a started subscription");
        };
        assert_eq!(subscription_id, "diff-sub-1");
        assert_eq!(slot, 7);
    }

    #[test]
    fn a_diff_request_serializes_both_endpoints() {
        assert_eq!(
            serde_json::to_value(crate::data::diff::subscribe_request(
                "diff-sub-1".to_string(),
                "H:/w",
                paseo_proto::diff::DiffEndpoint::Rev { rev: "HEAD".into() },
                paseo_proto::diff::DiffEndpoint::Worktree,
                false,
                true,
            ))
            .unwrap(),
            serde_json::json!({
                "type": "diff.subscribe.request",
                "requestId": "diff-sub-1",
                "cwd": "H:/w",
                "base": { "kind": "rev", "rev": "HEAD" },
                "head": { "kind": "worktree" },
                "ignoreWhitespace": true
            })
        );
    }

    #[test]
    fn unsubscribing_a_diff_carries_no_request_id() {
        assert_eq!(
            serde_json::to_value(crate::data::diff::unsubscribe_request("diff-sub-1")).unwrap(),
            serde_json::json!({
                "type": "diff.unsubscribe.request",
                "subscriptionId": "diff-sub-1"
            })
        );
    }
    #[test]
    fn a_git_status_answer_carries_its_branch_and_dirt() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "checkout_status_response",
                "payload": {
                    "cwd": "H:/w", "requestId": "checkout-status-1", "error": null,
                    "isGit": true, "isPaseoOwnedWorktree": false, "repoRoot": "H:/w",
                    "currentBranch": "master", "isDirty": true, "baseRef": "main",
                    "aheadBehind": { "ahead": 2, "behind": 1 },
                    "aheadOfOrigin": 2, "behindOfOrigin": 1, "hasRemote": true,
                    "remoteUrl": "https://example.invalid/x.git"
                }
            })),
        )
        .expect("a checkout event");
        let DaemonEvent::CheckoutStatus(status) = event else {
            panic!("expected a checkout status");
        };
        let CheckoutStatusPayload::Git(git) = *status else {
            panic!("expected a git status");
        };
        assert_eq!(git.current_branch.as_deref(), Some("master"));
        assert!(git.is_dirty);
        assert_eq!(
            git.ahead_behind,
            Some(paseo_proto::checkout::AheadBehind {
                ahead: 2,
                behind: 1
            })
        );
    }

    #[test]
    fn a_directory_that_is_not_a_repository_is_reported_as_such() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "checkout_status_response",
                "payload": {
                    "cwd": "H:/w", "requestId": "checkout-status-2", "error": null,
                    "isGit": false, "isPaseoOwnedWorktree": false, "repoRoot": null,
                    "currentBranch": null, "isDirty": null, "baseRef": null,
                    "aheadBehind": null, "aheadOfOrigin": null, "behindOfOrigin": null,
                    "hasRemote": false, "remoteUrl": null
                }
            })),
        )
        .expect("a checkout event");
        let DaemonEvent::CheckoutStatus(status) = event else {
            panic!("expected a checkout status");
        };
        assert!(matches!(*status, CheckoutStatusPayload::NotGit(_)));
    }

    #[test]
    fn a_pr_status_answer_keeps_the_forge_gate() {
        let event = map_known_message(
            &mut SessionState::default(),
            known(serde_json::json!({
                "type": "checkout_pr_status_response",
                "payload": {
                    "cwd": "H:/w", "requestId": "checkout-pr-1",
                    "status": null, "githubFeaturesEnabled": false,
                    "authState": "cli_missing", "error": null
                }
            })),
        )
        .expect("a checkout event");
        let DaemonEvent::CheckoutPrStatus(pr) = event else {
            panic!("expected a pull request status");
        };
        assert!(!pr.github_features_enabled);
        assert!(pr.status.is_none());
    }

    #[test]
    fn checkout_reads_serialize_their_request_ids() {
        assert_eq!(
            serde_json::to_value(crate::data::git::status_request(
                "checkout-status-1".to_string(),
                "H:/w"
            ))
            .unwrap(),
            serde_json::json!({
                "type": "checkout_status_request",
                "requestId": "checkout-status-1",
                "cwd": "H:/w"
            })
        );
        assert_eq!(
            serde_json::to_value(crate::data::git::pr_status_request(
                "checkout-pr-1".to_string(),
                "H:/w"
            ))
            .unwrap(),
            serde_json::json!({
                "type": "checkout_pr_status_request",
                "requestId": "checkout-pr-1",
                "cwd": "H:/w"
            })
        );
    }
}
