//! Non-TLS local WebSocket client for `paseo-daemon`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use paseo_proto::WS_PROTOCOL_VERSION;
use paseo_proto::agents::{
    AgentDirectoryEntry, AgentSnapshot, AgentUpdatePayload, FetchAgentsRequest, Subscribe,
};
use paseo_proto::envelope::{InboundFrame, OutboundFrame, SessionFrame};
use paseo_proto::events::SessionEventsSetSubscriptionRequest;
use paseo_proto::hello::{Auth, Capabilities, ClientType, Hello, RejectReason};
use paseo_proto::lifecycle::{CancelAgentRequest, SendAgentMessageRequest};
use paseo_proto::limits::{HELLO_TIMEOUT_MS, MAX_WEBSOCKET_MESSAGE_BYTES};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::status::{ServerInfo, StatusPayload};
use paseo_proto::subscriptions::SubscriptionReleaseRequest;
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

/// Default initial reconnect delay after a transient failure.
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Default maximum reconnect delay.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(15);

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
                    error: Some("not connected to daemon".to_string()),
                });
            }
            ClientCommand::CancelAgent { agent_id } => {
                self.emit(DaemonEvent::CancelAgentResult {
                    agent_id,
                    agent: None,
                    error: Some("not connected to daemon".to_string()),
                });
            }
            ClientCommand::RefreshDirectory | ClientCommand::FetchTimeline { .. } => {}
        }
        true
    }
}

#[derive(Default)]
struct SessionState {
    pending_sends: HashMap<String, (String, String)>,
    active_timeline_sub_id: Option<String>,
}

impl SessionState {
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
    let mut caps = serde_json::Map::new();
    caps.insert(
        "owned_subscriptions".to_string(),
        serde_json::Value::Bool(true),
    );
    caps.insert(
        "timeline_notifications".to_string(),
        serde_json::Value::Bool(true),
    );
    caps.insert(
        "provider_subagents".to_string(),
        serde_json::Value::Bool(true),
    );
    caps.insert(
        "projected_subagent_timeline".to_string(),
        serde_json::Value::Bool(true),
    );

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
        capabilities: Some(Capabilities(caps)),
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
        ClientCommand::Disconnect => Ok(()),
    }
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
        Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => None,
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
}
