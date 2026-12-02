//! The protocol socket.
//!
//! Lifecycle of one physical socket:
//!
//! 1. exactly one `hello` within 15 s, or `4001`;
//! 2. protocol version and credentials validated, or `hello.rejected` then `4002`/`4003`;
//! 3. `status.server_info` sent;
//! 4. request/response and event traffic until the socket closes or liveness fails.
//!
//! Liveness uses transport-level WebSocket pings. The envelope has no outbound `ping`, so the
//! daemon never sends one as a protocol message. A message larger than
//! [`MAX_WEBSOCKET_MESSAGE_BYTES`] closes the socket with `1009`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use paseo_proto::agents::{
    ActiveTurn, AgentCapabilities, AgentDirectoryEntry, AgentPersistenceHandle, AgentSnapshot,
    AgentUpdateMessage, CheckoutLite, FetchAgentRequest, FetchAgentResponse, FetchAgentsRequest,
    FetchAgentsResponse, ProjectPlacement,
};
use paseo_proto::binary::TerminalFrame;
use paseo_proto::daemon::{
    BrowserToolsPayload, CorsPayload, DaemonConfigPayload, DaemonGetStatusPayload,
    DaemonGetStatusRequest, DaemonGetStatusResponse, GetDaemonConfigPayload,
    GetDaemonConfigRequest, GetDaemonConfigResponse, McpPayload, MetadataGenerationPayload,
    RelayPayload, SetDaemonConfigPayload, SetDaemonConfigRequest, SetDaemonConfigResponse,
};
use paseo_proto::directory::{
    DirectorySyncMetadata, DirectorySyncMode, DirectorySyncReason, DirectorySyncRequest,
};
use paseo_proto::envelope::{InboundFrame, OutboundFrame};
use paseo_proto::hello::{Hello, HelloRejected, RejectReason};
use paseo_proto::limits::{
    CloseCode, HELLO_TIMEOUT_MS, LIVENESS_MAX_MISSES, LIVENESS_PING_MS, MAX_WEBSOCKET_MESSAGE_BYTES,
};
use paseo_proto::project::{ProjectDescriptor, ProjectListRequest, ProjectListResponse};
use paseo_proto::rpc::{codes, RpcError};
use paseo_proto::session::{KnownMessage, PingMessage, PongMessage, PongPayload, SessionMessage};
use paseo_proto::status::{DaemonConfigChanged, StatusMessage, StatusPayload};
use paseo_proto::terminal::{
    CaptureTerminalPayload, CaptureTerminalRequest, CaptureTerminalResponse, CreateTerminalPayload,
    CreateTerminalRequest, CreateTerminalResponse, KillTerminalPayload, KillTerminalRequest,
    KillTerminalResponse, ListTerminalsResponse, RenameTerminalPayload, RenameTerminalRequest,
    RenameTerminalResponse, ReplayBeginPayload, ResizeIntent, RestoreMode,
    SubscribeTerminalPayload, SubscribeTerminalRequest, SubscribeTerminalResponse,
    SubscribeTerminalsRequest, TerminalClientMessage, TerminalInputRequest, TerminalRestore,
    TerminalSize, TerminalStreamExit, TerminalStreamExitPayload, TerminalsChanged,
    TerminalsChangedPayload, UnsubscribeTerminalRequest,
};
use paseo_proto::timeline::{
    AgentStreamEvent, AgentStreamMessage, FetchAgentTimelinePayload, FetchAgentTimelineRequest,
    FetchAgentTimelineResponse, SetTimelineSubscriptionResponse, TimelineCursor, TimelineDirection,
    TimelineEntry, TimelineItem, TimelineReplacementMessage, TimelineReplacementPayload,
    TimelineWindow,
};

use crate::history::{self, projection::PageRequest};
use crate::state::{AgentChanged, AgentNotice};
use crate::{
    agent_config, attention, checkout, checkout_history, checkout_pr, checkout_write, close_items,
    explorer, files, labels, lifecycle, modern_diff, permissions, project_icon, providers, removal,
    transfer, worktrees,
};
use tokio::sync::broadcast;

/// How many entries a timeline page holds when the request does not say.
const DEFAULT_TIMELINE_LIMIT: u64 = 200;

/// The most agents the directory serves at once, which is also what it serves when the request
/// asks for no page: upstream's `page.limit` is `positive().max(200)`.
const DIRECTORY_MAX_LIMIT: u32 = 200;

/// How often a transcript watched by a socket is checked for new rows.
const STREAM_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The capability a client advertises when it understands `notification` timeline rows.
const TIMELINE_NOTIFICATIONS: &str = "timeline_notifications";

/// The capability a client advertises when it understands the provider-subagent stream.
const PROVIDER_SUBAGENTS: &str = "provider_subagents";

/// The capability a client advertises when it understands the projected child timeline
/// (`client-capabilities.ts:32-33`).
const PROJECTED_SUBAGENT_TIMELINE: &str = "projected_subagent_timeline";

/// What an older client is told instead of a child's conversation
/// (`session.ts:9135-9160`).
const UPGRADE_TEXT: &str = "Please upgrade the Paseo app to view this subagent conversation.";
use paseo_proto::workspaces::{
    FetchWorkspacesRequest, FetchWorkspacesResponse, WorkspaceDescriptor,
};
use paseo_proto::WS_PROTOCOL_VERSION;

use paseo_model::agent::{AgentStatus, AttentionReason, StoredAgent};
use paseo_model::project::{PersistedProjectKind, Project};
use paseo_model::workspace::{Workspace, WorkspaceBucket};
use paseo_store::{DaemonConfig, DaemonConfigPatch};

use crate::state::DaemonState;
use tokio::sync::broadcast::error::RecvError;

/// How the handshake ended when it did not succeed.
enum HandshakeFailure {
    /// Close without a protocol answer.
    Close(CloseCode, &'static str),
}

impl HandshakeFailure {
    const fn malformed() -> Self {
        Self::Close(CloseCode::InvalidHello, "invalid hello")
    }
}

/// Serves one socket to completion.
pub async fn handle(mut socket: WebSocket, state: Arc<DaemonState>) {
    let outcome = tokio::time::timeout(
        Duration::from_millis(HELLO_TIMEOUT_MS),
        wait_for_hello(&mut socket),
    )
    .await;

    let hello = match outcome {
        Err(_elapsed) => {
            close(&mut socket, CloseCode::HelloTimeout, "hello timeout").await;
            return;
        }
        Ok(Err(HandshakeFailure::Close(code, reason))) => {
            close(&mut socket, code, reason).await;
            return;
        }
        Ok(Ok(hello)) => hello,
    };

    if hello.protocol_version < WS_PROTOCOL_VERSION {
        let rejected = HelloRejected::new(RejectReason::IncompatibleProtocol);
        let _ = send(&mut socket, &OutboundFrame::HelloRejected(rejected)).await;
        close(
            &mut socket,
            CloseCode::IncompatibleProtocol,
            "incompatible protocol",
        )
        .await;
        return;
    }

    if let Err(reason) = authenticate(&state, &hello) {
        let rejected = HelloRejected::new(reason);
        let _ = send(&mut socket, &OutboundFrame::HelloRejected(rejected)).await;
        close(
            &mut socket,
            CloseCode::InvalidHello,
            "authentication failed",
        )
        .await;
        return;
    }

    tracing::info!(
        client_id = %hello.client_id,
        client_type = ?hello.client_type,
        protocol_version = hello.protocol_version,
        "socket accepted"
    );

    let info = state.server_info().await;
    if !send(&mut socket, &SessionMessage::server_info(info).into()).await {
        return;
    }

    let owned = hello
        .capabilities
        .as_ref()
        .is_some_and(|capabilities| capabilities.is_enabled("owned_subscriptions"));
    // Older clients reject a notification timeline row, so the daemon must not send one
    // (`client-capabilities.ts:42-45`, `session.ts:1584-1590`).
    let notifications = hello
        .capabilities
        .as_ref()
        .is_some_and(|capabilities| capabilities.is_enabled(TIMELINE_NOTIFICATIONS));
    // The provider-subagent family reaches only a client that says it understands it
    // (`client-capabilities.ts:27-29`, `session.ts:2200-2230`).
    let provider_subagents = hello
        .capabilities
        .as_ref()
        .is_some_and(|capabilities| capabilities.is_enabled(PROVIDER_SUBAGENTS));
    // The projected child rows are a second, later capability: a client that understands the
    // family but not the projection gets one upgrade row instead (`session.ts:9135-9160`).
    let projected_subagent_timeline = hello
        .capabilities
        .as_ref()
        .is_some_and(|capabilities| capabilities.is_enabled(PROJECTED_SUBAGENT_TIMELINE));
    // A client that decodes begin/data/end gets a chunked replay; an older one gets one Restore frame
    // (`terminal-restore.ts:24-34`).
    let chunked_replay = hello
        .capabilities
        .as_ref()
        .is_some_and(|capabilities| capabilities.is_enabled("terminal_chunked_replay"));
    let subscriptions = SocketState {
        owned,
        notifications,
        provider_subagents,
        projected_subagent_timeline,
        chunked_replay,
        socket_key: format!("socket:{}", uuid::Uuid::new_v4()),
        ..SocketState::default()
    };
    serve_messages(&mut socket, state, subscriptions).await;
}

fn authenticate(state: &DaemonState, hello: &Hello) -> Result<(), RejectReason> {
    let Some(expected) = state.password.as_deref() else {
        return Ok(());
    };
    match hello.auth.as_ref() {
        None => Err(RejectReason::PasswordRequired),
        Some(paseo_proto::hello::Auth::Password { password })
            if constant_time_eq(password.as_bytes(), expected.as_bytes()) =>
        {
            Ok(())
        }
        Some(_) => Err(RejectReason::IncorrectPassword),
    }
}

async fn wait_for_hello(socket: &mut WebSocket) -> Result<Hello, HandshakeFailure> {
    loop {
        let message = match socket.recv().await {
            Some(Ok(message)) => message,
            Some(Err(error)) => {
                if is_message_too_large(error) {
                    return Err(HandshakeFailure::Close(
                        CloseCode::TooLarge,
                        "message too large",
                    ));
                }
                tracing::debug!("socket failed during the handshake");
                return Err(HandshakeFailure::Close(
                    CloseCode::InvalidHello,
                    "read failed",
                ));
            }
            None => return Err(HandshakeFailure::Close(CloseCode::Normal, "closed")),
        };

        match message {
            Message::Text(text) => match InboundFrame::from_json(text.as_str()) {
                Ok(InboundFrame::Hello(hello)) => return Ok(*hello),
                // A transport ping before the hello is tolerated and ignored.
                Ok(InboundFrame::Ping) => {}
                Ok(_) => return Err(HandshakeFailure::malformed()),
                Err(error) => {
                    tracing::debug!(%error, "unparsable first frame");
                    return Err(HandshakeFailure::malformed());
                }
            },
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Binary(_) => return Err(HandshakeFailure::malformed()),
            Message::Close(_) => return Err(HandshakeFailure::Close(CloseCode::Normal, "closed")),
        }
    }
}

/// The channels a socket listens to besides its own requests.
struct Feeds {
    /// Changes to the agent directory.
    changes: broadcast::Receiver<AgentChanged>,
    /// Events of an agent that are not transcript rows.
    notices: broadcast::Receiver<AgentNotice>,
    /// Messages every socket receives.
    pushes: broadcast::Receiver<SessionMessage>,
    /// What the terminal registry does.
    terminals: broadcast::Receiver<crate::terminal::TerminalEvent>,
}

/// One thing a feed delivered.
enum Feed {
    Change(Result<AgentChanged, RecvError>),
    Notice(Result<AgentNotice, RecvError>),
    Push(Result<SessionMessage, RecvError>),
    Terminal(Result<crate::terminal::TerminalEvent, RecvError>),
}

impl Feeds {
    async fn next(&mut self) -> Feed {
        tokio::select! {
            change = self.changes.recv() => Feed::Change(change),
            notice = self.notices.recv() => Feed::Notice(notice),
            pushed = self.pushes.recv() => Feed::Push(pushed),
            terminal = self.terminals.recv() => Feed::Terminal(terminal),
        }
    }
}

/// Sends what a feed delivered to the socket, when the socket asked for it. `false` when the
/// socket can no longer be written or a feed has closed.
async fn forward_feed(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscriptions: &SocketState,
    feed: Feed,
) -> bool {
    let message = match feed {
        // Everyone hears these: upstream's legacy feed has no subscription.
        Feed::Push(Ok(message)) => pushed_to(subscriptions, message),
        // Turn and permission events reach the sockets that watch the agent's timeline.
        Feed::Notice(Ok(notice)) => turn_messages(subscriptions, &notice),
        Feed::Change(Ok(change)) => {
            let mut updates = Vec::new();
            for subscription in &subscriptions.directories {
                updates.extend(agent_update(state, &change, subscription).await);
            }
            updates
        }
        Feed::Terminal(_) => unreachable!("terminal feeds are handled by the socket loop"),
        Feed::Push(Err(RecvError::Lagged(skipped)))
        | Feed::Notice(Err(RecvError::Lagged(skipped)))
        | Feed::Change(Err(RecvError::Lagged(skipped))) => {
            // The directory refreshes on the next reconnect; a resync needs a change log.
            tracing::warn!(skipped, "a socket fell behind a feed");
            Vec::new()
        }
        Feed::Push(Err(RecvError::Closed))
        | Feed::Notice(Err(RecvError::Closed))
        | Feed::Change(Err(RecvError::Closed)) => return false,
    };
    send_all(socket, message).await
}

/// The current directory for every subscription this socket holds.
fn terminal_directory_updates(
    state: &Arc<DaemonState>,
    subscriptions: &SocketState,
) -> Vec<SessionMessage> {
    let mut keys: Vec<&String> = subscriptions.terminal_directories.keys().collect();
    keys.sort();
    keys.into_iter()
        .filter_map(|key| subscriptions.terminal_directories.get(key))
        .map(|directory| {
            SessionMessage::Known(KnownMessage::TerminalsChanged(terminals_changed(
                state, directory, None,
            )))
        })
        .collect()
}

/// The whole directory for one subscription, with the request id on the first answer.
fn terminals_changed(
    state: &Arc<DaemonState>,
    directory: &TerminalDirectory,
    request_id: Option<String>,
) -> TerminalsChanged {
    TerminalsChanged {
        payload: TerminalsChangedPayload {
            subscription_id: directory.id.clone(),
            request_id,
            workspace_id: directory.workspace_id.clone(),
            cwd: directory.cwd.clone(),
            terminals: state
                .terminals
                .list(directory.cwd.as_deref(), directory.workspace_id.as_deref()),
        },
    }
}

/// Records one directory subscription and answers its first snapshot.
fn subscribe_terminals(
    state: &Arc<DaemonState>,
    request: &SubscribeTerminalsRequest,
    subscription_id: &str,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let key = terminal_subscription_key(request.cwd.as_deref(), request.workspace_id.as_deref());
    let directory = TerminalDirectory {
        id: subscriptions.owned.then(|| subscription_id.to_string()),
        cwd: request.cwd.clone(),
        workspace_id: request.workspace_id.clone(),
    };
    let answer = terminals_changed(state, &directory, request.request_id.clone());
    subscriptions.terminal_directories.insert(key, directory);
    SessionMessage::Known(KnownMessage::TerminalsChanged(answer))
}

/// The workspace a create request belongs to, resolved the way upstream resolves it.
async fn resolve_terminal_workspace(
    state: &Arc<DaemonState>,
    cwd: &str,
    requested: Option<&str>,
) -> Result<String, String> {
    let workspaces = state.workspaces.read().await;
    if let Some(id) = requested {
        return workspaces
            .iter()
            .find(|workspace| workspace.workspace_id == id && workspace.archived_at.is_none())
            .map(|workspace| workspace.workspace_id.clone())
            .ok_or_else(|| format!("Workspace {id} is not active or does not exist"));
    }
    // An exact match wins; otherwise the longest active workspace whose directory contains the
    // requested one, skipping the user's home, as upstream resolves a path
    // (`packages/server/src/server/resolve-workspace-id-for-path.ts:17-60`).
    let resolved = crate::terminal::normalize_path(cwd);
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .map(|home| crate::terminal::normalize_path(&home));
    let mut exact_archived: Option<&paseo_model::workspace::Workspace> = None;
    let mut best: Option<(&paseo_model::workspace::Workspace, usize)> = None;
    for workspace in workspaces.iter() {
        let workspace_cwd = crate::terminal::normalize_path(&workspace.cwd);
        let same = crate::terminal::is_within(&workspace_cwd, &resolved)
            && crate::terminal::is_within(&resolved, &workspace_cwd);
        if same {
            if workspace.archived_at.is_none() {
                return Ok(workspace.workspace_id.clone());
            }
            exact_archived = exact_archived.or(Some(workspace));
            continue;
        }
        if workspace.archived_at.is_some() {
            continue;
        }
        let is_home = home.as_deref().is_some_and(|home| {
            crate::terminal::is_within(home, &workspace_cwd)
                && crate::terminal::is_within(&workspace_cwd, home)
        });
        if is_home || !crate::terminal::is_within(&workspace_cwd, &resolved) {
            continue;
        }
        if best.is_none_or(|(_, length)| workspace_cwd.len() > length) {
            best = Some((workspace, workspace_cwd.len()));
        }
    }
    exact_archived
        .map(|workspace| workspace.workspace_id.clone())
        .or_else(|| best.map(|(workspace, _)| workspace.workspace_id.clone()))
        .ok_or_else(|| "workspaceId is required".to_string())
}

/// Answers one create request: the terminal, or the reason it was refused.
async fn create_terminal(
    state: &Arc<DaemonState>,
    request: &CreateTerminalRequest,
) -> SessionMessage {
    let refused = |error: String| {
        SessionMessage::Known(KnownMessage::CreateTerminalResponse(
            CreateTerminalResponse {
                payload: CreateTerminalPayload {
                    terminal: None,
                    error: Some(error),
                    request_id: request.request_id.clone(),
                },
            },
        ))
    };
    if let Some(agent_id) = &request.agent_id {
        return refused(format!(
            "Agent-backed terminals are no longer supported for agent {agent_id}"
        ));
    }
    let workspace_id = match resolve_terminal_workspace(
        state,
        &request.cwd,
        request.workspace_id.as_deref(),
    )
    .await
    {
        Ok(id) => id,
        Err(error) => return refused(error),
    };
    if !std::path::Path::new(&request.cwd).is_absolute() {
        return refused("cwd must be absolute path".to_string());
    }
    let spec = crate::terminal::CreateSpec {
        cwd: request.cwd.clone(),
        workspace_id: Some(workspace_id),
        name: request.name.clone(),
        command: request.command.clone(),
        args: request.args.clone().unwrap_or_default(),
        size: request.size.unwrap_or(TerminalSize {
            rows: crate::terminal::DEFAULT_ROWS,
            cols: crate::terminal::DEFAULT_COLS,
        }),
        activity_url: crate::terminal::activity::activity_url(&state.listen),
    };
    match state.terminals.create(&spec) {
        Ok(terminal) => SessionMessage::Known(KnownMessage::CreateTerminalResponse(
            CreateTerminalResponse {
                payload: CreateTerminalPayload {
                    terminal: Some(terminal.info()),
                    error: None,
                    request_id: request.request_id.clone(),
                },
            },
        )),
        Err(error) => refused(error.to_string()),
    }
}

/// Answers one kill request.
fn kill_terminal(state: &Arc<DaemonState>, request: &KillTerminalRequest) -> SessionMessage {
    SessionMessage::Known(KnownMessage::KillTerminalResponse(KillTerminalResponse {
        payload: KillTerminalPayload {
            terminal_id: request.terminal_id.clone(),
            success: state.terminals.kill(&request.terminal_id),
            request_id: request.request_id.clone(),
        },
    }))
}

/// Answers one capture request. An unknown terminal is empty, never an error.
fn capture_terminal(state: &Arc<DaemonState>, request: &CaptureTerminalRequest) -> SessionMessage {
    let (lines, total_lines) = state.terminals.get(&request.terminal_id).map_or_else(
        || (Vec::new(), 0),
        |terminal| terminal.capture_lines(request.start, request.end),
    );
    SessionMessage::Known(KnownMessage::CaptureTerminalResponse(
        CaptureTerminalResponse {
            payload: CaptureTerminalPayload {
                terminal_id: request.terminal_id.clone(),
                lines,
                total_lines,
                request_id: request.request_id.clone(),
            },
        },
    ))
}

/// Answers one rename request, announcing the new title to the directory.
fn rename_terminal(state: &Arc<DaemonState>, request: &RenameTerminalRequest) -> SessionMessage {
    let respond = |success: bool, error: Option<&str>| {
        SessionMessage::Known(KnownMessage::TerminalRenameResponse(
            RenameTerminalResponse {
                payload: RenameTerminalPayload {
                    request_id: request.request_id.clone(),
                    success,
                    error: error.map(ToString::to_string),
                },
            },
        ))
    };
    let title = request.title.trim();
    if title.is_empty() {
        return respond(false, Some("Title is required"));
    }
    if title.chars().count() > 200 {
        return respond(false, Some("Title is too long"));
    }
    let Some(terminal) = state.terminals.get(&request.terminal_id) else {
        return respond(false, Some("Terminal not found"));
    };
    terminal.set_title(title);
    state.terminals.announce(&request.terminal_id);
    respond(true, None)
}

/// Attaches a socket to one terminal, answering the slot and queueing the restore.
fn subscribe_terminal(
    state: &Arc<DaemonState>,
    request: &SubscribeTerminalRequest,
    request_subscription: &str,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let refused = |error: &str| {
        SessionMessage::Known(KnownMessage::SubscribeTerminalResponse(
            SubscribeTerminalResponse {
                payload: SubscribeTerminalPayload::refused(
                    request.terminal_id.clone(),
                    error,
                    request.request_id.clone(),
                ),
            },
        ))
    };
    let Some(terminal) = state.terminals.get(&request.terminal_id) else {
        return refused("Terminal not found");
    };
    let Some(slot) = free_terminal_slot(subscriptions) else {
        return refused("No terminal stream slots available");
    };
    let subscription_id = subscriptions
        .owned
        .then(|| request_subscription.to_string());
    subscriptions.terminal_streams.insert(
        slot,
        TerminalStream {
            terminal_id: request.terminal_id.clone(),
            id: subscription_id.clone(),
        },
    );
    // A legacy client may claim the viewport as part of attaching (`terminal-session-controller.ts:750-756`).
    if !subscriptions.owned {
        if let Some(size) = request.restore.as_ref().and_then(|restore| restore.size) {
            terminal.resize_claim(&subscriptions.socket_key, size.rows, size.cols);
        }
    }
    let frames = restore_frames(
        &terminal,
        slot,
        request.restore.as_ref(),
        subscriptions.chunked_replay,
    );
    subscriptions.outbox.extend(frames);
    SessionMessage::Known(KnownMessage::SubscribeTerminalResponse(
        SubscribeTerminalResponse {
            payload: SubscribeTerminalPayload::attached(
                request.terminal_id.clone(),
                slot,
                subscription_id,
                request.request_id.clone(),
            ),
        },
    ))
}

/// The lowest slot the socket is not using.
fn free_terminal_slot(subscriptions: &SocketState) -> Option<u8> {
    (0..=u8::MAX).find(|slot| !subscriptions.terminal_streams.contains_key(slot))
}

/// Releases every stream of one terminal on this socket.
fn release_terminal_stream(request: &UnsubscribeTerminalRequest, subscriptions: &mut SocketState) {
    subscriptions
        .terminal_streams
        .retain(|_, stream| stream.terminal_id != request.terminal_id);
}

/// Writes keystrokes, or applies a viewport change, from a JSON `terminal_input`.
fn apply_terminal_input(
    state: &Arc<DaemonState>,
    request: &TerminalInputRequest,
    socket_key: &str,
) {
    let Some(terminal) = state.terminals.get(&request.terminal_id) else {
        return;
    };
    if apply_client_message(&terminal, socket_key, &request.message) {
        state.terminals.announce(&request.terminal_id);
    }
}

/// Clears a working terminal when the user interrupts it with Ctrl-C or Escape.
///
/// Upstream treats exactly those two keystrokes as the interrupt that ends a working state without
/// announcing a finish (`packages/server/src/terminal/terminal.ts:188, 1093-1095`).
fn note_interrupt(terminal: &crate::terminal::Terminal, data: &str) -> bool {
    (data == "\u{3}" || data == "\u{1b}") && terminal.interrupt_activity()
}

/// Applies one client message to a terminal.
fn apply_client_message(
    terminal: &crate::terminal::Terminal,
    socket_key: &str,
    message: &TerminalClientMessage,
) -> bool {
    match message {
        TerminalClientMessage::Input { data } => {
            terminal.write(data.as_bytes());
            note_interrupt(terminal, data)
        }
        TerminalClientMessage::Resize { rows, cols, intent } => {
            apply_resize(terminal, socket_key, *rows, *cols, *intent);
            false
        }
        TerminalClientMessage::Other => false,
    }
}

/// Applies a viewport change with upstream's ownership rule.
fn apply_resize(
    terminal: &crate::terminal::Terminal,
    socket_key: &str,
    rows: u16,
    cols: u16,
    intent: Option<ResizeIntent>,
) {
    match intent.unwrap_or(ResizeIntent::Claim) {
        ResizeIntent::Claim => terminal.resize_claim(socket_key, rows, cols),
        ResizeIntent::Update => terminal.resize_update(socket_key, rows, cols),
    }
}

/// The frames a fresh attachment receives for the requested restore mode.
///
/// Only the visible screen is replayed: `vt100` exposes no formatted history, which the feature
/// document records as a divergence from upstream's 10 000-row replay.
fn restore_frames(
    terminal: &crate::terminal::Terminal,
    slot: u8,
    restore: Option<&TerminalRestore>,
    chunked: bool,
) -> Vec<Vec<u8>> {
    let mode = restore.map_or(RestoreMode::Live, |restore| restore.mode);
    if mode == RestoreMode::Live {
        return Vec::new();
    }
    let data = terminal.screen_ansi().into_bytes();
    if !chunked {
        return vec![TerminalFrame::restore(slot, data).encode().to_vec()];
    }
    let size = terminal.size();
    let metadata = ReplayBeginPayload {
        rows: size.rows,
        cols: size.cols,
        retained_history_lines: 0,
    };
    let begin = serde_json::to_vec(&metadata).unwrap_or_default();
    let mut frames = vec![TerminalFrame::replay_begin(slot, begin).encode().to_vec()];
    for chunk in data.chunks(64 * 1024) {
        frames.push(
            TerminalFrame::replay_data(slot, chunk.to_vec())
                .encode()
                .to_vec(),
        );
    }
    frames.push(TerminalFrame::replay_end(slot).encode().to_vec());
    frames
}

/// Sends one terminal event to the socket: its messages first, then its binary frames.
async fn deliver_terminal_feed(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
    event: Result<crate::terminal::TerminalEvent, broadcast::error::RecvError>,
) -> bool {
    let Some((messages, frames)) = terminal_feed(state, subscriptions, event) else {
        return false;
    };
    send_all(socket, messages).await && send_binary_all(socket, frames).await
}

/// The messages and frames one terminal event produces for this socket.
///
/// `None` means the terminal feed closed, which ends the socket.
fn terminal_feed(
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
    event: Result<crate::terminal::TerminalEvent, broadcast::error::RecvError>,
) -> Option<(Vec<SessionMessage>, Vec<Vec<u8>>)> {
    match event {
        Ok(crate::terminal::TerminalEvent::Output { terminal_id, data }) => {
            let frames = subscriptions
                .terminal_streams
                .iter()
                .filter(|(_, stream)| stream.terminal_id == terminal_id)
                .map(|(slot, _)| {
                    TerminalFrame::output(*slot, data.to_vec())
                        .encode()
                        .to_vec()
                })
                .collect();
            Some((Vec::new(), frames))
        }
        Ok(crate::terminal::TerminalEvent::Exited { terminal_id }) => {
            Some((terminal_exits(subscriptions, &terminal_id), Vec::new()))
        }
        Ok(crate::terminal::TerminalEvent::Changed { .. }) => {
            Some((terminal_directory_updates(state, subscriptions), Vec::new()))
        }
        Err(broadcast::error::RecvError::Lagged(skipped)) => {
            tracing::warn!(skipped, "a socket fell behind terminal output");
            Some(terminal_resync(state, subscriptions))
        }
        Err(broadcast::error::RecvError::Closed) => None,
    }
}

/// The stream exits one terminal's death earns, removing the streams as it goes.
fn terminal_exits(subscriptions: &mut SocketState, terminal_id: &str) -> Vec<SessionMessage> {
    let ended: Vec<TerminalStream> = subscriptions
        .terminal_streams
        .iter()
        .filter(|(_, stream)| stream.terminal_id == terminal_id)
        .map(|(_, stream)| stream.clone())
        .collect();
    subscriptions
        .terminal_streams
        .retain(|_, stream| stream.terminal_id != terminal_id);
    ended
        .into_iter()
        .map(|stream| {
            SessionMessage::Known(KnownMessage::TerminalStreamExit(TerminalStreamExit {
                payload: TerminalStreamExitPayload {
                    subscription_id: stream.id,
                    terminal_id: stream.terminal_id,
                    error: None,
                },
            }))
        })
        .collect()
}

/// Re-sends every directory and every attached screen after the socket fell behind.
fn terminal_resync(
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
) -> (Vec<SessionMessage>, Vec<Vec<u8>>) {
    let messages = terminal_directory_updates(state, subscriptions);
    let mut frames = Vec::new();
    let streams: Vec<(u8, String)> = subscriptions
        .terminal_streams
        .iter()
        .map(|(slot, stream)| (*slot, stream.terminal_id.clone()))
        .collect();
    for (slot, terminal_id) in streams {
        if let Some(terminal) = state.terminals.get(&terminal_id) {
            let restore = TerminalRestore {
                mode: RestoreMode::VisibleSnapshot,
                scrollback_lines: None,
                size: None,
            };
            frames.extend(restore_frames(
                &terminal,
                slot,
                Some(&restore),
                subscriptions.chunked_replay,
            ));
        }
    }
    (messages, frames)
}

async fn serve_messages(
    socket: &mut WebSocket,
    state: Arc<DaemonState>,
    mut subscriptions: SocketState,
) {
    // One subscription id per accepted socket, so a subscribe-less fetch can echo a stable id
    // for the socket's lifetime without claiming `ownedSubscriptions`.
    let subscription_id = format!("legacy:{}", uuid::Uuid::new_v4());
    let mut ticker = tokio::time::interval(Duration::from_millis(LIVENESS_PING_MS));
    let mut awaiting_pong = false;
    let mut misses: u32 = 0;
    // Subscribed before the first request, so a change that lands between a snapshot and the
    // subscription is replayed rather than lost.
    let mut feeds = Feeds {
        changes: state.agent_changes.subscribe(),
        notices: state.agent_events.subscribe(),
        pushes: state.push_events.subscribe(),
        terminals: state.terminals.subscribe(),
    };
    // Answers computed off this task come back here, so a slow provider read or worktree archive
    // never stops the loop.
    let (deferred_tx, mut deferred_rx) = tokio::sync::mpsc::unbounded_channel::<DeferredReply>();
    let mut stream_ticker = tokio::time::interval(STREAM_POLL_INTERVAL);
    stream_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut diff_ticker = tokio::time::interval(STREAM_POLL_INTERVAL);
    diff_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut file_ticker = tokio::time::interval(STREAM_POLL_INTERVAL);
    file_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = file_ticker.tick(), if !subscriptions.files.is_empty() => {
                // Files change under the daemon's feet, and there is no watcher to say so.
                let updates = file_updates(&state, &mut subscriptions.files).await;
                if !send_all(socket, updates).await {
                    break;
                }
            }
            _ = diff_ticker.tick(), if subscriptions.watches_diffs() => {
                // git's state lives outside this daemon, so a watched comparison is recomputed
                // rather than watched on disk.
                if !push_diffs(socket, &state, &mut subscriptions).await {
                    break;
                }
            }
            _ = stream_ticker.tick(), if subscriptions.watches_timelines() => {
                // Claude Code appends to the transcript from outside this daemon.
                let updates = timeline_updates(&state, &mut subscriptions).await;
                if !send_all(socket, updates).await {
                    break;
                }
            }
            Some(reply) = deferred_rx.recv() => {
                if !deliver_deferred(socket, reply).await {
                    break;
                }
            }
            feed = feeds.next() => {
                let delivered = match feed {
                    Feed::Terminal(event) => {
                        deliver_terminal_feed(socket, &state, &mut subscriptions, event).await
                    }
                    other => forward_feed(socket, &state, &subscriptions, other).await,
                };
                if !delivered {
                    break;
                }
            }
            _ = ticker.tick() => {
                subscriptions.uploads.sweep();
                if awaiting_pong {
                    misses += 1;
                    if misses >= LIVENESS_MAX_MISSES {
                        tracing::info!("liveness failed; closing the socket");
                        break;
                    }
                }
                awaiting_pong = true;
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                let message = match incoming {
                    Some(Ok(message)) => message,
                    Some(Err(error)) => {
                        if is_message_too_large(error) {
                            tracing::info!("message exceeded the size limit; closing the socket");
                            close(socket, CloseCode::TooLarge, "message too large").await;
                            return;
                        }
                        break;
                    }
                    None => break,
                };
                awaiting_pong = false;
                misses = 0;

                if !handle_incoming(
                    socket,
                    &state,
                    &subscription_id,
                    &mut subscriptions,
                    &deferred_tx,
                    message,
                )
                .await
                {
                    break;
                }
            }
        }
    }

    close(socket, CloseCode::Normal, "closing").await;
}

/// Who hears a broadcast. A legacy socket hears it as sent; an owned one only through a subscription that
/// named it, tagged with that subscription's id.
fn pushed_to(subscriptions: &SocketState, message: SessionMessage) -> Vec<SessionMessage> {
    // The provider-subagent family is opt-in: a client that did not advertise it would read the
    // update as an unknown message (`session.ts:2200-2230`).
    if !subscriptions.provider_subagents
        && matches!(
            &message,
            SessionMessage::Known(KnownMessage::ProviderSubagentUpdate(_))
        )
    {
        return Vec::new();
    }
    if !subscriptions.owned {
        return vec![message];
    }
    let name = event_name(&message);
    subscriptions
        .event_subscriptions
        .iter()
        .filter(|(_, wanted)| wanted.contains(name))
        .map(|(id, _)| tagged(&message, id))
        .collect()
}

/// The name a client subscribes to for one broadcast event.
///
/// A status push is named after its payload, the way the client spells it
/// (`status.daemon_config_changed`), not after the envelope tag every status shares.
fn event_name(message: &SessionMessage) -> &str {
    match message {
        SessionMessage::Known(KnownMessage::Status(status)) => match &status.payload {
            StatusPayload::DaemonConfigChanged(_) => "status.daemon_config_changed",
            _ => message.message_type(),
        },
        _ => message.message_type(),
    }
}

/// A copy of a broadcast addressed to one owned subscription.
fn tagged(message: &SessionMessage, id: &str) -> SessionMessage {
    let mut message = message.clone();
    let id = Some(id.to_string());
    match &mut message {
        SessionMessage::Known(KnownMessage::AgentAttentionRequired(found)) => {
            found.payload.subscription_id = id;
        }
        SessionMessage::Known(KnownMessage::AgentPermissionRequest(found)) => {
            found.payload.subscription_id = id;
        }
        SessionMessage::Known(KnownMessage::ProviderSubagentUpdate(update)) => {
            update.payload.set_subscription(id);
        }
        SessionMessage::Known(KnownMessage::AgentPermissionResolved(found)) => {
            found.payload.subscription_id = id;
        }
        SessionMessage::Known(KnownMessage::TerminalAttentionRequired(found)) => {
            found.payload.subscription_id = id;
        }
        SessionMessage::Known(KnownMessage::Status(status)) => {
            if let StatusPayload::DaemonConfigChanged(changed) = &mut status.payload {
                changed.subscription_id = id;
            }
        }
        _ => {}
    }
    message
}

impl SocketState {
    /// Whether any diff is being watched, in either protocol.
    fn watches_diffs(&self) -> bool {
        !self.checkout_diffs.is_empty() || !self.modern_diffs.is_empty()
    }

    /// Whether any timeline is being watched, which is what the poll serves.
    fn watches_timelines(&self) -> bool {
        !self.timelines.is_empty() || self.owned_timelines.values().any(|held| !held.is_empty())
    }
}

/// What the watched timelines did since the last look, for every subscription the socket holds.
async fn timeline_updates(
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
) -> Vec<SessionMessage> {
    let allow = subscriptions.notifications;
    let mut updates = stream_updates(state, &mut subscriptions.timelines, None, allow).await;
    for (id, watched) in &mut subscriptions.owned_timelines {
        updates.extend(stream_updates(state, watched, Some(id), allow).await);
    }
    updates
}

/// One terminal directory a socket watches.
struct TerminalDirectory {
    /// The owned subscription id, when the socket is owned.
    id: Option<String>,
    /// The root it watches, or none for the whole host.
    cwd: Option<String>,
    /// The workspace it watches, when it named one.
    workspace_id: Option<String>,
}

/// One terminal a socket is attached to.
#[derive(Clone)]
struct TerminalStream {
    /// The terminal whose bytes this slot carries.
    terminal_id: String,
    /// The owned subscription id, when the socket is owned.
    id: Option<String>,
}

/// The name upstream gives one directory subscription (`terminal-subscription-key.ts:6-13`).
fn terminal_subscription_key(cwd: Option<&str>, workspace_id: Option<&str>) -> String {
    if cwd.is_none() && workspace_id.is_none() {
        return "terminal-host".to_string();
    }
    format!(
        "{}::{}",
        workspace_id.unwrap_or_default(),
        cwd.unwrap_or_default()
    )
}

/// What one socket asked to be pushed.
///
/// The flags are client capabilities the hello advertised, each independently negotiated, so a state
/// enum would have to enumerate their combinations.
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
struct SocketState {
    /// Whether the client's hello asked for owned subscriptions, for the life of the socket.
    owned: bool,
    /// Whether the client accepts `notification` timeline rows (`timeline_notifications`).
    notifications: bool,
    /// Whether the client accepts the provider-subagent stream (`provider_subagents`).
    provider_subagents: bool,
    /// Whether the client accepts projected child rows (`projected_subagent_timeline`).
    projected_subagent_timeline: bool,
    /// Set by subscribing `fetch_agents_request`s: the latest one on a legacy socket, all of them on an
    /// owned one, where each holds its own scope.
    directories: Vec<AgentSubscription>,
    /// Set by `agent.timeline.set_subscription.request`, keyed by agent id.
    timelines: HashMap<String, WatchedTimeline>,
    /// Set by the same request on an owned socket: one entry per subscription, keyed by its id, each
    /// holding its own agents.
    owned_timelines: HashMap<String, HashMap<String, WatchedTimeline>>,
    /// Set by `session.events.set_subscription.request` on an owned socket: the broadcast events each
    /// subscription wants, keyed by its id.
    event_subscriptions: HashMap<String, HashSet<String>>,
    /// Set by `subscribe_terminals_request`, keyed by the scope's subscription key.
    terminal_directories: HashMap<String, TerminalDirectory>,
    /// Set by `subscribe_terminal_request`, keyed by the slot its frames carry.
    terminal_streams: HashMap<u8, TerminalStream>,
    /// Whether the client decodes chunked replays (`terminal_chunked_replay`).
    chunked_replay: bool,
    /// This socket's stable identity, used for viewport ownership.
    socket_key: String,
    /// Set by `subscribe_checkout_diff_request`, keyed by subscription id.
    checkout_diffs: HashMap<String, WatchedDiff>,
    /// Set by `fs.file.subscribe.request`, keyed by subscription id.
    files: HashMap<String, WatchedFile>,
    /// Set by `diff.subscribe.request`, keyed by subscription id.
    modern_diffs: HashMap<String, WatchedModernDiff>,
    /// Set by `file.upload.request`, keyed by the request id its frames carry.
    uploads: transfer::Uploads,
    /// Messages a request earned besides its answer, sent right after it: a created workspace is announced
    /// with a `workspace_update`, and the answer comes first.
    notices: Vec<SessionMessage>,
    /// Binary frames a request earned, sent right after its answer: the client learns a stream's slot from
    /// the answer, so a frame that arrived before it would be dropped.
    outbox: Vec<Vec<u8>>,
}

/// One modern diff stream a socket watches.
struct WatchedModernDiff {
    /// The slot its frames carry.
    slot: u8,
    /// The directory the app asked about.
    cwd: String,
    /// What it compares.
    spec: modern_diff::Spec,
    /// The revision last sent.
    revision: u64,
    /// What that revision said, so an unchanged comparison sends nothing.
    last: Result<modern_diff::Computed, paseo_proto::diff::DiffError>,
}

/// One file stream a socket watches, and the version it was last told.
struct WatchedFile {
    /// The directory the app asked about.
    cwd: String,
    /// The file, relative to `cwd`.
    path: String,
    /// What the socket already knows, so an unchanged file pushes nothing.
    last: paseo_proto::files::FileVersion,
}

/// One diff stream a socket watches, and the payload it was last sent for it.
struct WatchedDiff {
    /// The directory the app asked about.
    cwd: String,
    /// What to compare.
    compare: paseo_proto::checkout::CheckoutDiffCompare,
    /// The payload it already has, so an unchanged comparison pushes nothing.
    last: String,
}

/// Where a socket stands in one agent's timeline.
struct WatchedTimeline {
    /// The epoch the socket last heard of.
    epoch: String,
    /// How many source rows it has been told about, either by subscribing or by the stream.
    sent_rows: usize,
}

/// Pushes what the watched diffs earned since the last poll, in both protocols.
async fn push_diffs(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
) -> bool {
    let updates = diff_updates(state, &mut subscriptions.checkout_diffs).await;
    if !send_all(socket, updates).await {
        return false;
    }
    let frames = modern_diff_updates(state, &mut subscriptions.modern_diffs).await;
    send_binary_all(socket, frames).await
}

/// Applies one inbound binary frame. `false` when the socket can no longer be written.
///
/// An upload's answer is sent from here, because the request that opened it is answered only when its last
/// frame arrives.
async fn handle_binary(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscriptions: &mut SocketState,
    bytes: &[u8],
) -> bool {
    if let Some(answer) = subscriptions.uploads.receive(bytes) {
        return send(socket, &answer.into()).await;
    }
    apply_terminal_frame(state, subscriptions, bytes);
    true
}

/// Applies one binary terminal frame: keystrokes or a viewport change.
fn apply_terminal_frame(state: &Arc<DaemonState>, subscriptions: &SocketState, bytes: &[u8]) {
    let Ok(frame) = TerminalFrame::decode(bytes) else {
        return;
    };
    let Some(stream) = subscriptions.terminal_streams.get(&frame.slot) else {
        return;
    };
    let Some(terminal) = state.terminals.get(&stream.terminal_id) else {
        return;
    };
    match frame.opcode {
        paseo_proto::binary::TerminalOpcode::Input => {
            let text = String::from_utf8_lossy(&frame.payload);
            if !text.is_empty() {
                terminal.write(text.as_bytes());
                if note_interrupt(&terminal, &text) {
                    state.terminals.announce(terminal.id());
                }
            }
        }
        paseo_proto::binary::TerminalOpcode::Resize => {
            if let Ok((rows, cols, intent)) =
                paseo_proto::binary::decode_resize_intent(&frame.payload)
            {
                apply_resize(&terminal, &subscriptions.socket_key, rows, cols, intent);
            }
        }
        _ => {}
    }
}

/// Sends binary frames in order. `false` when the socket can no longer be written.
async fn send_binary_all(socket: &mut WebSocket, frames: Vec<Vec<u8>>) -> bool {
    for frame in frames {
        if socket.send(Message::Binary(frame.into())).await.is_err() {
            return false;
        }
    }
    true
}

/// Sends messages in order. `false` when the socket can no longer be written.
async fn send_all(socket: &mut WebSocket, messages: Vec<SessionMessage>) -> bool {
    for message in messages {
        if !send(socket, &message.into()).await {
            return false;
        }
    }
    true
}

/// Whether a live event is a timeline row only a capable client accepts.
fn hides_notification(event: &AgentStreamEvent) -> bool {
    matches!(
        event,
        AgentStreamEvent::Timeline {
            item: TimelineItem::Notification { .. },
            ..
        }
    )
}

/// The `agent_stream` for a turn event, when the socket watches that agent.
fn turn_messages(subscriptions: &SocketState, notice: &AgentNotice) -> Vec<SessionMessage> {
    if !subscriptions.notifications && hides_notification(&notice.event) {
        return Vec::new();
    }
    let message = |tag: Option<&str>| {
        SessionMessage::Known(KnownMessage::AgentStream(Box::new(
            AgentStreamMessage::turn(
                notice.agent_id.clone(),
                notice.event.clone(),
                crate::state::now_rfc3339(),
            )
            .tagged(tag),
        )))
    };
    let mut messages = Vec::new();
    if subscriptions.timelines.contains_key(&notice.agent_id) {
        messages.push(message(None));
    }
    for (id, watched) in &subscriptions.owned_timelines {
        if watched.contains_key(&notice.agent_id) {
            messages.push(message(Some(id)));
        }
    }
    messages
}

/// Reads an agent's transcript off the async threads.
async fn read_snapshot(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Arc<history::TimelineSnapshot> {
    // Codex history lives behind its app-server child, so it is read on the async side.
    if agent.provider == crate::providers::CODEX {
        return crate::codex::history::snapshot_for(state, agent).await;
    }
    tokio::task::spawn_blocking({
        let state = Arc::clone(state);
        let agent = agent.clone();
        move || history::snapshot_for(&state, &agent)
    })
    .await
    .unwrap_or_else(|_| {
        Arc::new(history::TimelineSnapshot::empty(
            state.timeline_epoch.clone(),
            &agent.provider,
        ))
    })
}

/// Replaces the agents a socket watches. An agent kept in the list keeps its position; a new one
/// starts at the end of its current rows, because history is fetched, never streamed.
async fn watch_timelines(
    state: &Arc<DaemonState>,
    agent_ids: &[String],
    watched: &mut HashMap<String, WatchedTimeline>,
) {
    let mut next = HashMap::new();
    for id in agent_ids {
        if next.contains_key(id) {
            continue;
        }
        if let Some(existing) = watched.remove(id) {
            next.insert(id.clone(), existing);
            continue;
        }
        let agent = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| &agent.id == id)
            .cloned();
        let Some(agent) = agent else { continue };
        let snapshot = read_snapshot(state, &agent).await;
        next.insert(
            id.clone(),
            WatchedTimeline {
                epoch: snapshot.epoch.clone(),
                sent_rows: snapshot.rows.len(),
            },
        );
    }
    *watched = next;
}

/// What the watched agents did since the last look: a replacement notice when the transcript was
/// replaced, else one `agent_stream` per row appended.
async fn stream_updates(
    state: &Arc<DaemonState>,
    watched: &mut HashMap<String, WatchedTimeline>,
    tag: Option<&str>,
    notifications: bool,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for (id, position) in watched.iter_mut() {
        let agent = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| &agent.id == id)
            .cloned();
        let Some(agent) = agent else { continue };
        let snapshot = if agent.provider == crate::providers::CODEX {
            // The poll must not wait for the app-server: a cold cache skips this tick, and the
            // client's own fetch populates it.
            let Some(snapshot) = crate::codex::history::cached_snapshot(state, id) else {
                continue;
            };
            snapshot
        } else {
            read_snapshot(state, &agent).await
        };

        if snapshot.epoch != position.epoch {
            messages.push(SessionMessage::Known(KnownMessage::TimelineReplacement(
                TimelineReplacementMessage {
                    payload: TimelineReplacementPayload {
                        agent_id: id.clone(),
                        epoch: snapshot.epoch.clone(),
                        subscription_id: tag.map(str::to_string),
                    },
                },
            )));
            position.epoch.clone_from(&snapshot.epoch);
            position.sent_rows = snapshot.rows.len();
            continue;
        }
        // A Codex row reaches a watching socket as a live event when it happens; this tick only
        // reports a new reading, which is what tells a rewound client to fetch again.
        if agent.provider == crate::providers::CODEX {
            position.sent_rows = snapshot.rows.len();
            continue;
        }
        for row in snapshot.rows.iter().skip(position.sent_rows) {
            if !notifications && matches!(row.item, TimelineItem::Notification { .. }) {
                continue;
            }
            messages.push(SessionMessage::Known(KnownMessage::AgentStream(Box::new(
                AgentStreamMessage::timeline(
                    id.clone(),
                    agent.provider.clone(),
                    row.item.clone(),
                    row.timestamp.clone(),
                    row.seq,
                    snapshot.epoch.clone(),
                )
                .tagged(tag),
            ))));
        }
        position.sent_rows = position.sent_rows.max(snapshot.rows.len());
    }
    messages
}

/// Broadcasts queued behind a deferred reply so they reach other sockets right after the asking
/// socket sends its answer and notices, and still fire if the asking socket disconnects first.
struct BroadcastOnDrop {
    state: Arc<DaemonState>,
    messages: Vec<SessionMessage>,
}

impl BroadcastOnDrop {
    fn flush(&mut self) {
        for message in self.messages.drain(..) {
            let _ = self.state.push_events.send(message);
        }
    }
}

impl Drop for BroadcastOnDrop {
    fn drop(&mut self) {
        self.flush();
    }
}

/// Frames computed off the socket's read loop, delivered in order before any follow-up broadcasts
/// are published.
struct DeferredReply {
    messages: Vec<SessionMessage>,
    after_send: Option<BroadcastOnDrop>,
}

impl DeferredReply {
    fn single(message: SessionMessage) -> Self {
        Self {
            messages: vec![message],
            after_send: None,
        }
    }

    fn from_archive(state: Arc<DaemonState>, archived: worktrees::ArchiveAnswered) -> Self {
        let mut messages = Vec::with_capacity(1 + archived.notices.len());
        messages.push(archived.answer);
        messages.extend(archived.notices);
        let after_send = (!archived.broadcasts.is_empty()).then_some(BroadcastOnDrop {
            state,
            messages: archived.broadcasts,
        });
        Self {
            messages,
            after_send,
        }
    }
}

/// Sends a deferred reply's frames in order, then publishes any follow-up broadcasts even if the
/// asking socket failed mid-write.
async fn deliver_deferred(socket: &mut WebSocket, mut reply: DeferredReply) -> bool {
    let ok = send_all(socket, reply.messages).await;
    if let Some(mut after) = reply.after_send.take() {
        after.flush();
    }
    ok
}

/// Hands a worktree or workspace archive to a background task so git and filesystem teardown never
/// stall this socket's frame loop or liveness pings.
fn spawn_archive(
    state: &Arc<DaemonState>,
    message: &SessionMessage,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
) -> bool {
    match message {
        SessionMessage::Known(KnownMessage::PaseoWorktreeArchiveRequest(request)) => {
            let state = Arc::clone(state);
            let request = request.clone();
            let deferred = deferred.clone();
            tokio::spawn(async move {
                let archived = worktrees::archive(&state, &request).await;
                let _ = deferred.send(DeferredReply::from_archive(state, archived));
            });
            true
        }
        SessionMessage::Known(KnownMessage::ArchiveWorkspaceRequest(request)) => {
            let state = Arc::clone(state);
            let request = request.clone();
            let deferred = deferred.clone();
            tokio::spawn(async move {
                let archived = worktrees::archive_workspace(&state, &request).await;
                let _ = deferred.send(DeferredReply::from_archive(state, archived));
            });
            true
        }
        _ => false,
    }
}

/// Answers a timeline fetch, or hands it to a task when the provider read can be slow.
///
/// A Codex read may wait for the app-server, so it runs off the socket's task and answers through
/// the deferred queue; any other provider reads on the socket task, as it always did.
async fn fetch_timeline(
    state: &Arc<DaemonState>,
    request: &FetchAgentTimelineRequest,
    notifications: bool,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
) -> Option<SessionMessage> {
    let is_codex = {
        let agents = state.agents.read().await;
        agents
            .iter()
            .any(|agent| agent.id == request.agent_id && agent.provider == crate::providers::CODEX)
    };
    if !is_codex {
        return Some(timeline_response(state, request, notifications).await);
    }
    let state = Arc::clone(state);
    let request = request.clone();
    let deferred = deferred.clone();
    tokio::spawn(async move {
        let answer = timeline_response(&state, &request, notifications).await;
        let _ = deferred.send(DeferredReply::single(answer));
    });
    None
}

/// Applies one inbound frame of an accepted socket. `false` when the socket can no longer be written.
async fn handle_incoming(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscription_id: &str,
    subscriptions: &mut SocketState,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
    message: Message,
) -> bool {
    match message {
        Message::Text(text) => {
            handle_text(
                socket,
                state,
                subscription_id,
                subscriptions,
                deferred,
                text.as_str(),
            )
            .await
        }
        Message::Binary(bytes) => handle_binary(socket, state, subscriptions, &bytes).await,
        Message::Ping(_) | Message::Pong(_) => true,
        Message::Close(_) => false,
    }
}

/// Handles one text frame. Returns `false` when the socket can no longer be written.
async fn handle_text(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    subscription_id: &str,
    subscriptions: &mut SocketState,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
    text: &str,
) -> bool {
    let frame = match InboundFrame::from_json(text) {
        Ok(frame) => frame,
        Err(error) => {
            // One bad frame is the sender's problem, not a reason to drop the whole session.
            tracing::debug!(%error, "ignoring an unparsable frame");
            return true;
        }
    };

    match frame {
        InboundFrame::Ping => send(socket, &OutboundFrame::Pong).await,
        InboundFrame::RecordingState(_) | InboundFrame::TunnelHello(_) => true,
        InboundFrame::Hello(_) => {
            // A second hello is a protocol violation.
            tracing::debug!("ignoring a repeated hello");
            true
        }
        InboundFrame::Session(frame) => {
            // An owned socket's subscription is named per request, by the host.
            let request_subscription = if subscriptions.owned {
                format!("sub-{}", uuid::Uuid::new_v4())
            } else {
                subscription_id.to_string()
            };
            match &frame.message {
                SessionMessage::Known(KnownMessage::FetchAgentsRequest(request)) => {
                    if let Some(subscription) = AgentSubscription::from_request(
                        request,
                        &request_subscription,
                        subscriptions.owned,
                    ) {
                        // On a legacy socket the latest subscribing fetch decides what is pushed; an
                        // owned socket keeps each one until it is released.
                        if !subscriptions.owned {
                            subscriptions.directories.clear();
                        }
                        subscriptions.directories.push(subscription);
                    }
                }
                SessionMessage::Known(KnownMessage::SetTimelineSubscriptionRequest(request)) => {
                    if subscriptions.owned {
                        // Its own subscription: it replaces nothing, and is released by id.
                        let mut watched = HashMap::new();
                        watch_timelines(state, &request.agent_ids, &mut watched).await;
                        subscriptions
                            .owned_timelines
                            .insert(request_subscription.clone(), watched);
                    } else {
                        watch_timelines(state, &request.agent_ids, &mut subscriptions.timelines)
                            .await;
                    }
                }
                _ => {}
            }
            let answered = match dispatch(
                state,
                &frame.message,
                &request_subscription,
                subscriptions,
                deferred,
            )
            .await
            {
                Some(response) => send(socket, &response.into()).await,
                None => true,
            };
            answered
                && send_all(socket, std::mem::take(&mut subscriptions.notices)).await
                && send_binary_all(socket, std::mem::take(&mut subscriptions.outbox)).await
        }
    }
}

/// The provider-owned children of one agent, oldest first.
fn provider_subagent_list(
    state: &DaemonState,
    request: &paseo_proto::provider_subagents::ProviderSubagentListRequest,
) -> SessionMessage {
    use paseo_proto::provider_subagents::{
        ProviderSubagentListPayload, ProviderSubagentListResponse,
    };
    SessionMessage::Known(KnownMessage::ProviderSubagentListResponse(
        ProviderSubagentListResponse {
            payload: ProviderSubagentListPayload {
                request_id: request.request_id.clone(),
                parent_agent_id: request.parent_agent_id.clone(),
                subagents: state.provider_subagents.list(&request.parent_agent_id),
                error: None,
            },
        },
    ))
}

/// One page of one provider-owned child's own conversation.
///
/// A child this daemon never saw is answered rather than dropped: the pane needs the failure to
/// settle, and upstream answers the same way (`session.ts:9168-9184`). A client that never
/// advertised the projected timeline gets one row telling it to upgrade (`session.ts:9135-9160`).
fn provider_subagent_timeline(
    state: &DaemonState,
    request: &paseo_proto::provider_subagents::ProviderSubagentTimelineRequest,
    projected: bool,
) -> SessionMessage {
    use paseo_proto::provider_subagents::ProviderSubagentTimelineResponse;
    let payload = state.provider_subagents.timeline_page(request);
    let payload = if projected || payload.error.is_some() {
        payload
    } else {
        upgrade_row(payload)
    };
    SessionMessage::Known(KnownMessage::ProviderSubagentTimelineResponse(Box::new(
        ProviderSubagentTimelineResponse { payload },
    )))
}

/// The single row an older client gets instead of the projection
/// (`session.ts:9135-9160`).
fn upgrade_row(
    payload: paseo_proto::provider_subagents::ProviderSubagentTimelinePayload,
) -> paseo_proto::provider_subagents::ProviderSubagentTimelinePayload {
    use paseo_proto::provider_subagents::ProviderSubagentTimelineRow;
    let seq = payload.window.max_seq;
    paseo_proto::provider_subagents::ProviderSubagentTimelinePayload {
        rows: vec![ProviderSubagentTimelineRow {
            item: TimelineItem::AssistantMessage {
                text: UPGRADE_TEXT.to_string(),
                message_id: None,
            },
            timestamp: crate::state::now_rfc3339(),
            seq,
            seq_start: None,
            seq_end: None,
            source_seq_ranges: None,
        }],
        has_older: false,
        has_newer: false,
        ..payload
    }
}

/// The registered projects, archived ones left out as upstream does though the registry keeps them.
async fn project_list_response(
    state: &DaemonState,
    request: &ProjectListRequest,
) -> SessionMessage {
    let mut projects = state
        .projects
        .read()
        .await
        .iter()
        .filter(|project| project.archived_at.is_none())
        .cloned()
        .collect::<Vec<_>>();
    projects.sort_by_cached_key(|project| project.display_name.to_lowercase());
    let mut response = ProjectListResponse::new(request.request_id.clone(), &projects);
    response.payload.sync = sync_metadata(state, request.sync.as_ref());
    SessionMessage::Known(KnownMessage::ProjectListResponse(response))
}

/// The directory sync metadata one answer carries: this daemon always answers a whole snapshot.
///
/// It keeps no delta log, so a cursor can never be resumed: an absent generation is `no_cursor`,
/// one from another process is `generation_changed`, and this process's own generation is
/// `cursor_expired`. Every case snaps with `headSeq: 0` and no removals.
fn sync_metadata(
    state: &DaemonState,
    request: Option<&DirectorySyncRequest>,
) -> Option<DirectorySyncMetadata> {
    let request = request?;
    let reason = match request.generation.as_deref() {
        None => DirectorySyncReason::NoCursor,
        Some(generation) if generation == state.directory_generation.as_str() => {
            DirectorySyncReason::CursorExpired
        }
        Some(_) => DirectorySyncReason::GenerationChanged,
    };
    Some(DirectorySyncMetadata {
        generation: state.directory_generation.clone(),
        head_seq: 0,
        mode: DirectorySyncMode::Snapshot,
        reason: Some(reason),
        removals: Vec::new(),
    })
}

/// Answers a terminal message, or says it is not one.
///
/// Split out of `dispatch` so the whole terminal surface stays in one place and the dispatch
/// match stays readable.
async fn terminal_reply(
    state: &Arc<DaemonState>,
    message: &SessionMessage,
    subscription_id: &str,
    subscriptions: &mut SocketState,
) -> Option<Option<SessionMessage>> {
    let reply = match message {
        SessionMessage::Known(KnownMessage::ListTerminalsRequest(request)) => {
            Some(SessionMessage::Known(KnownMessage::ListTerminalsResponse(
                ListTerminalsResponse::new(
                    request.request_id.clone(),
                    request.cwd.clone(),
                    state
                        .terminals
                        .list(request.cwd.as_deref(), request.workspace_id.as_deref()),
                ),
            )))
        }
        SessionMessage::Known(KnownMessage::SubscribeTerminalsRequest(request)) => Some(
            subscribe_terminals(state, request, subscription_id, subscriptions),
        ),
        SessionMessage::Known(KnownMessage::UnsubscribeTerminalsRequest(request)) => {
            subscriptions
                .terminal_directories
                .remove(&terminal_subscription_key(
                    request.cwd.as_deref(),
                    request.workspace_id.as_deref(),
                ));
            None
        }
        SessionMessage::Known(KnownMessage::CreateTerminalRequest(request)) => {
            Some(create_terminal(state, request).await)
        }
        SessionMessage::Known(KnownMessage::KillTerminalRequest(request)) => {
            Some(kill_terminal(state, request))
        }
        SessionMessage::Known(KnownMessage::SubscribeTerminalRequest(request)) => Some(
            subscribe_terminal(state, request, subscription_id, subscriptions),
        ),
        SessionMessage::Known(KnownMessage::UnsubscribeTerminalRequest(request)) => {
            release_terminal_stream(request, subscriptions);
            None
        }
        SessionMessage::Known(KnownMessage::TerminalInput(request)) => {
            apply_terminal_input(state, request, &subscriptions.socket_key);
            None
        }
        SessionMessage::Known(KnownMessage::CaptureTerminalRequest(request)) => {
            Some(capture_terminal(state, request))
        }
        SessionMessage::Known(KnownMessage::TerminalRenameRequest(request)) => {
            Some(rename_terminal(state, request))
        }
        _ => return None,
    };
    Some(reply)
}

async fn dispatch(
    state: &Arc<DaemonState>,
    message: &SessionMessage,
    subscription_id: &str,
    subscriptions: &mut SocketState,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
) -> Option<SessionMessage> {
    if let Some(reply) = terminal_reply(state, message, subscription_id, subscriptions).await {
        return reply;
    }
    match message {
        SessionMessage::Known(KnownMessage::ProjectListRequest(request)) => {
            Some(project_list_response(state, request).await)
        }
        SessionMessage::Known(KnownMessage::ProviderSubagentListRequest(request)) => {
            Some(provider_subagent_list(state, request))
        }
        SessionMessage::Known(KnownMessage::ProviderSubagentTimelineRequest(request)) => Some(
            provider_subagent_timeline(state, request, subscriptions.projected_subagent_timeline),
        ),
        SessionMessage::Known(KnownMessage::FetchAgentsRequest(request)) => {
            Some(agents_response(state, request, subscription_id, subscriptions.owned).await)
        }
        SessionMessage::Known(KnownMessage::FetchWorkspacesRequest(request)) => {
            Some(workspaces_response(state, request, subscription_id, subscriptions.owned).await)
        }
        SessionMessage::Known(KnownMessage::AgentPermissionResponse(message)) => {
            // Its `requestId` names the question, so the answer is `agent_permission_resolved`.
            permissions::answer(state, message).await;
            None
        }
        SessionMessage::Known(KnownMessage::CreateAgentRequest(request)) => {
            Some(lifecycle::create_agent(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SendAgentMessageRequest(request)) => {
            Some(lifecycle::send_message(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CancelAgentRequest(request)) => {
            Some(lifecycle::cancel_agent(state, request).await)
        }
        SessionMessage::Known(KnownMessage::ArchiveAgentRequest(request)) => {
            Some(removal::archive(state, request).await)
        }
        SessionMessage::Known(KnownMessage::AgentRewindRequest(request)) => {
            Some(SessionMessage::Known(KnownMessage::AgentRewindResponse(
                Box::new(crate::codex::rewind::response(state, request).await),
            )))
        }
        SessionMessage::Known(KnownMessage::DeleteAgentRequest(request)) => {
            Some(removal::delete(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetAgentModeRequest(request)) => {
            Some(agent_config::set_mode(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetAgentModelRequest(request)) => {
            Some(agent_config::set_model(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetAgentThinkingRequest(request)) => {
            Some(agent_config::set_thinking(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetAgentFeatureRequest(request)) => {
            Some(agent_config::set_feature(state, request).await)
        }
        SessionMessage::Known(KnownMessage::AgentConfigApplyRequest(request)) => {
            Some(agent_config::apply_config(state, request).await)
        }
        SessionMessage::Known(KnownMessage::GetProvidersSnapshotRequest(request)) => {
            Some(providers::snapshot_message(state, request).await)
        }
        SessionMessage::Known(KnownMessage::FetchAgentRequest(request)) => {
            Some(agent_response(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetTimelineSubscriptionRequest(request)) => {
            // No stream exists yet, so there is nothing to attach; the answer only has to
            // unblock the screen that waits on it.
            Some(SessionMessage::Known(
                KnownMessage::SetTimelineSubscriptionResponse(
                    SetTimelineSubscriptionResponse::echo(
                        request,
                        subscriptions.owned.then(|| subscription_id.to_string()),
                    ),
                ),
            ))
        }
        SessionMessage::Known(KnownMessage::FetchAgentTimelineRequest(request)) => {
            fetch_timeline(state, request, subscriptions.notifications, deferred).await
        }
        SessionMessage::Known(KnownMessage::DaemonGetStatusRequest(request)) => {
            Some(daemon_status_response(state, request))
        }
        SessionMessage::Known(KnownMessage::GetDaemonConfigRequest(request)) => {
            Some(daemon_config_response(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SetDaemonConfigRequest(request)) => {
            Some(set_daemon_config_response(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutStatusRequest(request)) => {
            Some(checkout::status(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutDiffGetRequest(request)) => {
            Some(checkout::diff(state, request).await)
        }
        SessionMessage::Known(KnownMessage::Ping(ping)) => Some(pong_response(ping)),
        other => dispatch_streams(state, other, subscription_id, subscriptions, deferred).await,
    }
}

/// The requests that open, close or release a stream, and the fallback for everything unserved.
async fn dispatch_streams(
    state: &Arc<DaemonState>,
    message: &SessionMessage,
    subscription_id: &str,
    subscriptions: &mut SocketState,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
) -> Option<SessionMessage> {
    match message {
        SessionMessage::Known(KnownMessage::SubscribeCheckoutDiffRequest(request)) => {
            Some(subscribe_checkout_diff(state, request, subscriptions).await)
        }
        SessionMessage::Known(KnownMessage::UnsubscribeCheckoutDiffRequest(request)) => {
            // Its type ends in `_request` but it carries no id, so nothing answers it: releasing a
            // stream is fire-and-forget, and an unknown id is not an error either.
            subscriptions
                .checkout_diffs
                .remove(&request.subscription_id);
            None
        }
        SessionMessage::Known(KnownMessage::DiffSubscribeRequest(request)) => {
            Some(subscribe_modern_diff(state, request, subscriptions).await)
        }
        SessionMessage::Known(KnownMessage::DiffUnsubscribeRequest(request)) => {
            // It carries no id, so nothing answers it, and an unknown stream is not an error.
            subscriptions.modern_diffs.remove(&request.subscription_id);
            None
        }
        SessionMessage::Known(KnownMessage::FileSubscribeRequest(request)) => {
            Some(subscribe_file(state, request, subscriptions).await)
        }
        SessionMessage::Known(KnownMessage::FileUnsubscribeRequest(request)) => {
            Some(unsubscribe_file(request, subscriptions))
        }
        SessionMessage::Known(KnownMessage::WorkspaceLabelListRequest(request)) => {
            Some(labels::list(state, request).await)
        }
        SessionMessage::Known(KnownMessage::SessionEventsSetSubscriptionRequest(request)) => {
            Some(set_events(request, subscription_id, subscriptions))
        }
        SessionMessage::Known(KnownMessage::SubscriptionReleaseRequest(request)) => {
            Some(release(request, subscriptions))
        }
        SessionMessage::Known(KnownMessage::FileUploadRequest(request)) => {
            // The answer waits for the last frame, so nothing is sent here.
            subscriptions.uploads.begin(&state.home, request);
            None
        }
        other => dispatch_reads(state, other, subscriptions, deferred).await,
    }
}

/// The request-and-answer families that read the filesystem or git, then the fallback for the rest.
async fn dispatch_reads(
    state: &Arc<DaemonState>,
    message: &SessionMessage,
    subscriptions: &mut SocketState,
    deferred: &tokio::sync::mpsc::UnboundedSender<DeferredReply>,
) -> Option<SessionMessage> {
    if let Some(served) = explorer::serve(state, message).await {
        return match served {
            explorer::Served::Answer(answer) => Some(answer),
            explorer::Served::Frames(frames) => {
                // A binary read answers with frames only: the client assembles them by request id.
                subscriptions.outbox.extend(frames);
                None
            }
        };
    }
    if let Some(answer) = checkout_history::serve(state, message).await {
        return Some(answer);
    }
    if let Some(answer) = transfer::serve(state, message).await {
        return Some(answer);
    }
    if let Some(answer) = attention::serve(state, message).await {
        return Some(answer);
    }
    if let Some(answer) = project_icon::serve(state, message).await {
        return Some(answer);
    }
    if let Some(answer) = close_items::serve(state, message).await {
        return Some(answer);
    }
    if spawn_archive(state, message, deferred) {
        return None;
    }
    if let Some(answered) = worktrees::serve(state, message).await {
        subscriptions.notices.extend(answered.notices);
        return Some(answered.answer);
    }
    if let Some(answered) = checkout_write::serve(state, message).await {
        subscriptions.notices.extend(answered.notices);
        return Some(answered.answer);
    }
    if let Some(answered) = checkout_pr::serve(state, message, &crate::gh::Gh::default()).await {
        return Some(answered);
    }
    unanswered(message)
}

/// Records which broadcast events an owned subscription wants. A legacy socket is answered without an
/// id and keeps hearing everything.
fn set_events(
    request: &paseo_proto::events::SessionEventsSetSubscriptionRequest,
    subscription_id: &str,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let id = subscriptions.owned.then(|| subscription_id.to_string());
    if let Some(id) = &id {
        subscriptions
            .event_subscriptions
            .insert(id.clone(), request.events.iter().cloned().collect());
    }
    SessionMessage::Known(KnownMessage::SessionEventsSetSubscriptionResponse(
        paseo_proto::events::SessionEventsSetSubscriptionResponse {
            payload: paseo_proto::events::SessionEventsSetSubscriptionPayload {
                request_id: request.request_id.clone(),
                subscription_id: id,
            },
        },
    ))
}

/// Releases whatever this socket holds under `request.subscription_id`, in any family.
///
/// An unknown id is answered all the same: a release can race the stream's own teardown, and the
/// client reads an error here as a broken transport.
fn release(
    request: &paseo_proto::subscriptions::SubscriptionReleaseRequest,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let id = &request.subscription_id;
    subscriptions.directories.retain(|held| &held.id != id);
    subscriptions.owned_timelines.remove(id);
    subscriptions.event_subscriptions.remove(id);
    subscriptions.checkout_diffs.remove(id);
    subscriptions.files.remove(id);
    subscriptions.modern_diffs.remove(id);
    subscriptions
        .terminal_streams
        .retain(|_, stream| stream.id.as_deref() != Some(id.as_str()));
    subscriptions
        .terminal_directories
        .retain(|_, directory| directory.id.as_deref() != Some(id.as_str()));
    SessionMessage::Known(KnownMessage::SubscriptionReleaseResponse(
        paseo_proto::subscriptions::SubscriptionReleaseResponse::to(request),
    ))
}

/// The id a subscription answers with: the client's when it sent one, unless this socket is owned, where
/// the host alone names its subscriptions.
fn named(requested: Option<&String>, fallback: &str, owned: bool) -> String {
    match requested {
        Some(id) if !owned => id.clone(),
        _ => fallback.to_string(),
    }
}

/// The id of a new stream: the client's when it sent one, unless this socket is owned, where the host
/// alone names its subscriptions.
fn stream_id(owned: bool, requested: Option<&String>, prefix: &str) -> String {
    match requested {
        Some(id) if !owned => id.clone(),
        _ => format!("{prefix}-{}", uuid::Uuid::new_v4()),
    }
}

/// The answer for a message no arm above serves: a malformed request is corrected, a client event
/// is ignored, and anything else is refused as unimplemented.
fn unanswered(message: &SessionMessage) -> Option<SessionMessage> {
    // Only a malformed request is answered; a malformed event is still an event.
    if message.is_malformed_known() && message.is_request() {
        let message_type = message.message_type().to_string();
        let request_id = message.request_id().unwrap_or_default().to_string();
        tracing::debug!(%message_type, "malformed request");
        return Some(SessionMessage::rpc_error(
            RpcError::new(
                request_id,
                codes::INVALID_REQUEST,
                format!("{message_type} does not match its schema"),
            )
            .with_request_type(message_type),
        ));
    }
    if !message.is_request() {
        // Events from the client get no answer.
        tracing::debug!(message_type = %message.message_type(), "ignoring a client event");
        return None;
    }
    let message_type = message.message_type().to_string();
    let request_id = message.request_id().unwrap_or_default().to_string();
    tracing::debug!(%message_type, "unimplemented message type");
    Some(SessionMessage::rpc_error(
        RpcError::new(
            request_id,
            codes::UNSUPPORTED_REQUEST,
            format!("{message_type} is not implemented yet"),
        )
        .with_request_type(message_type),
    ))
}

/// The answer to the session-level latency probe. This is not the envelope
/// `{"type":"ping"}`, which `handle_text` answers with a bare `pong`.
fn pong_response(ping: &PingMessage) -> SessionMessage {
    let server_received_at = epoch_millis();
    let server_sent_at = epoch_millis();
    SessionMessage::Known(KnownMessage::Pong(PongMessage {
        payload: PongPayload {
            request_id: ping.request_id.clone(),
            client_sent_at: ping.client_sent_at,
            server_received_at,
            server_sent_at,
        },
    }))
}

/// Builds the process description for one `daemon.get_status.request`.
fn daemon_status_response(state: &DaemonState, request: &DaemonGetStatusRequest) -> SessionMessage {
    let node_path = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    SessionMessage::Known(KnownMessage::DaemonGetStatusResponse(
        DaemonGetStatusResponse {
            payload: DaemonGetStatusPayload {
                request_id: request.request_id.clone(),
                server_id: state.server_id.clone(),
                version: Some(state.version.clone()),
                pid: std::process::id(),
                node_path,
                started_at: Some(state.started_at.clone()),
                listen: Some(state.listen.clone()),
                providers: Vec::new(),
            },
        },
    ))
}

/// Builds the effective configuration for one `get_daemon_config_request`.
async fn daemon_config_response(
    state: &DaemonState,
    request: &GetDaemonConfigRequest,
) -> SessionMessage {
    let config = state.config_snapshot().await;
    SessionMessage::Known(KnownMessage::GetDaemonConfigResponse(
        GetDaemonConfigResponse {
            payload: GetDaemonConfigPayload {
                request_id: request.request_id.clone(),
                config: config_payload(&config),
            },
        },
    ))
}

/// Projects a stored configuration into the wire shape every config message carries.
///
/// `get_daemon_config_response`, `set_daemon_config_response` and the `daemon_config_changed`
/// broadcast must never disagree, so they all go through this one projection.
fn config_payload(config: &DaemonConfig) -> DaemonConfigPayload {
    let mut providers = serde_json::Map::new();
    for (provider_id, provider_config) in &config.providers {
        if let Ok(value) = serde_json::to_value(provider_config) {
            providers.insert(provider_id.clone(), value);
        }
    }
    DaemonConfigPayload {
        relay: RelayPayload {
            enabled: config.relay.enabled,
            require_protected_security: config.relay.require_protected_security,
            endpoint: config.relay.endpoint.clone(),
            public_endpoint: config.relay.public_endpoint.clone(),
            use_tls: config.relay.use_tls,
            public_use_tls: config.relay.public_use_tls,
        },
        mcp: McpPayload {
            enabled: config.mcp.enabled,
            inject_into_agents: config.mcp.inject_into_agents,
        },
        providers,
        browser_tools: BrowserToolsPayload { enabled: false },
        metadata_generation: MetadataGenerationPayload {
            providers: Vec::new(),
        },
        auto_archive_after_merge: false,
        enable_terminal_agent_hooks: config.enable_terminal_agent_hooks,
        append_system_prompt: String::new(),
        hostnames: (!config.hostnames.is_empty()).then(|| config.hostnames.clone()),
        cors: (!config.cors_origins.is_empty()).then(|| CorsPayload {
            allowed_origins: config.cors_origins.clone(),
        }),
    }
}

/// The request type every `set_daemon_config_request` failure echoes.
const SET_CONFIG_REQUEST_TYPE: &str = "set_daemon_config_request";

/// Applies one `set_daemon_config_request`: validate, merge, persist, swap, announce, answer.
///
/// The answer always carries the complete effective configuration. A failure is a generic
/// `handler_error`, because the response envelope has no error field.
async fn set_daemon_config_response(
    state: &DaemonState,
    request: &SetDaemonConfigRequest,
) -> SessionMessage {
    let patch = match serde_json::from_value::<DaemonConfigPatch>(request.config.clone()) {
        Ok(patch) => patch,
        Err(error) => return config_patch_failure(&request.request_id, &error.to_string()),
    };
    // Built inside the write lock from the value this patch committed, so a later patch that
    // commits meanwhile cannot leak into this answer or this announcement.
    let (config, changed) = match commit_config_patch(state, &patch).await {
        Ok(committed) => committed,
        Err(message) => return config_patch_failure(&request.request_id, &message),
    };
    if changed {
        announce_config_changed(state, config.clone());
    }
    SessionMessage::Known(KnownMessage::SetDaemonConfigResponse(
        SetDaemonConfigResponse {
            payload: SetDaemonConfigPayload {
                request_id: request.request_id.clone(),
                config,
            },
        },
    ))
}

/// Merges, persists and swaps one patch, reporting whether the configuration changed.
///
/// The write lock is held from the read through the swap, so two patches cannot interleave.
/// The order is merge, persist, swap: a failed write leaves memory as it was, because nothing
/// has been swapped yet.
async fn commit_config_patch(
    state: &DaemonState,
    patch: &DaemonConfigPatch,
) -> Result<(DaemonConfigPayload, bool), String> {
    let _guard = state.config_write.lock().await;
    // Read, clone and drop the guard: the write lock alone serializes the transaction, and no
    // read guard may live longer than the copy it exists for.
    let current = state.config.read().await.clone();
    let outcome = patch.apply(&current).map_err(|error| error.to_string())?;
    if !outcome.changed {
        return Ok((config_payload(&current), false));
    }
    outcome
        .config
        .save(&state.home.config_path())
        .map_err(|error| error.to_string())?;
    let hooks_changed =
        current.enable_terminal_agent_hooks != outcome.config.enable_terminal_agent_hooks;
    let hooks_enabled = outcome.config.enable_terminal_agent_hooks;
    let committed = config_payload(&outcome.config);
    *state.config.write().await = outcome.config;
    if hooks_changed {
        crate::agent_hooks::reconcile_and_log(hooks_enabled);
    }
    Ok((committed, true))
}

/// Tells every socket the effective configuration changed.
///
/// It goes on the broadcast feed rather than the caller's socket alone, so a live change reaches
/// every connection before the correlated response resolves. Nobody connected is fine.
fn announce_config_changed(state: &DaemonState, config: DaemonConfigPayload) {
    let _ = state
        .push_events
        .send(SessionMessage::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::DaemonConfigChanged(DaemonConfigChanged {
                config,
                subscription_id: None,
            }),
        })));
}

/// Builds the generic failure a `set_daemon_config_request` reports.
fn config_patch_failure(request_id: &str, message: &str) -> SessionMessage {
    SessionMessage::rpc_error(
        RpcError::new(
            request_id,
            codes::HANDLER_ERROR,
            format!("Request failed: {message}"),
        )
        .with_request_type(SET_CONFIG_REQUEST_TYPE),
    )
}

/// What a socket asked to be pushed when it sent a subscribing `fetch_agents_request`.
struct AgentSubscription {
    /// The id echoed on every pushed event.
    id: String,
    /// Whether background agents are in scope, as the subscribing request set it.
    include_background: bool,
}

impl AgentSubscription {
    /// `None` unless the request subscribes. An absent client id falls back to the socket's.
    fn from_request(
        request: &FetchAgentsRequest,
        socket_subscription_id: &str,
        owned: bool,
    ) -> Option<Self> {
        let subscribe = request.subscribe.as_ref()?;
        Some(Self {
            id: named(
                subscribe.subscription_id.as_ref(),
                socket_subscription_id,
                owned,
            ),
            include_background: request.include_background == Some(true),
        })
    }
}

/// The directory entry for one stored agent, or `None` when the directory does not list it.
///
/// Hidden and unresolvable agents never reach the directory.
fn directory_entry(
    agent: &StoredAgent,
    workspaces: &[Workspace],
    projects: &[Project],
    include_background: bool,
) -> Option<AgentDirectoryEntry> {
    if agent.internal || agent.archived_at.is_some() {
        return None;
    }
    let workspace_id = agent.workspace_id.as_ref()?;
    let workspace = workspaces
        .iter()
        .find(|workspace| &workspace.workspace_id == workspace_id)?;
    // Effective background includes the workspace's own flag.
    if !include_background && (agent.background || workspace.background) {
        return None;
    }
    let project = projects
        .iter()
        .find(|project| project.project_id == workspace.project_id)?;
    Some(AgentDirectoryEntry {
        agent: agent_snapshot(agent),
        project: project_placement(workspace, project),
    })
}

/// The `agent_update` that brings a subscriber up to date on one agent: an upsert while the
/// directory lists it, a remove when it stopped being listed, and nothing for an agent the
/// subscriber was never shown.
async fn agent_update(
    state: &DaemonState,
    change: &crate::state::AgentChanged,
    subscription: &AgentSubscription,
) -> Option<SessionMessage> {
    let projects = state.projects.read().await.clone();
    let workspaces = state.workspaces.read().await.clone();
    let agents = state.agents.read().await;
    let scope = subscription.include_background;

    let entry = agents
        .iter()
        .find(|agent| agent.id == change.id)
        .and_then(|agent| directory_entry(agent, &workspaces, &projects, scope));
    let was_listed = change
        .before
        .as_deref()
        .is_some_and(|before| directory_entry(before, &workspaces, &projects, scope).is_some());

    let update = match entry {
        Some(entry) => AgentUpdateMessage::upsert(Some(subscription.id.clone()), entry),
        None if was_listed => {
            AgentUpdateMessage::remove(Some(subscription.id.clone()), change.id.clone())
        }
        None => return None,
    };
    Some(SessionMessage::Known(KnownMessage::AgentUpdate(update)))
}

/// Finds the agent a `fetch_agent_request` names: a full id, else a unique id prefix, else a
/// unique exact title. An ambiguous query matches nothing rather than a guess.
fn resolve_agent<'a>(agents: &'a [StoredAgent], query: &str) -> Option<&'a StoredAgent> {
    if let Some(agent) = agents.iter().find(|agent| agent.id == query) {
        return Some(agent);
    }
    let unique = |mut matches: Vec<&'a StoredAgent>| match matches.len() {
        1 => matches.pop(),
        _ => None,
    };
    unique(
        agents
            .iter()
            .filter(|agent| agent.id.starts_with(query))
            .collect(),
    )
    .or_else(|| {
        unique(
            agents
                .iter()
                .filter(|agent| agent.title.as_deref() == Some(query))
                .collect(),
        )
    })
}

/// The placement of an agent's workspace, when it has one that resolves.
fn placement_of(
    agent: &StoredAgent,
    workspaces: &[Workspace],
    projects: &[Project],
) -> Option<ProjectPlacement> {
    let workspace_id = agent.workspace_id.as_ref()?;
    let workspace = workspaces
        .iter()
        .find(|workspace| &workspace.workspace_id == workspace_id)?;
    let project = projects
        .iter()
        .find(|project| project.project_id == workspace.project_id)?;
    Some(project_placement(workspace, project))
}

/// Answers one `fetch_agent_request`. A miss is an answer (`agent: null`), not an error.
async fn agent_response(state: &DaemonState, request: &FetchAgentRequest) -> SessionMessage {
    let projects = state.projects.read().await.clone();
    let workspaces = state.workspaces.read().await.clone();
    let agents = state.agents.read().await;

    let found = resolve_agent(&agents, &request.agent_id);
    let project = found.and_then(|agent| placement_of(agent, &workspaces, &projects).map(Box::new));
    SessionMessage::Known(KnownMessage::FetchAgentResponse(FetchAgentResponse::new(
        request.request_id.clone(),
        found.map(|agent| Box::new(agent_snapshot(agent))),
        project,
    )))
}

/// Answers one `fetch_agent_timeline_request` with an empty page: no provider history is read
/// yet, so there are no rows. The shape is the full upstream one so the screen resolves.
async fn timeline_response(
    state: &Arc<DaemonState>,
    request: &FetchAgentTimelineRequest,
    notifications: bool,
) -> SessionMessage {
    let direction = request.direction.unwrap_or(if request.cursor.is_some() {
        TimelineDirection::After
    } else {
        TimelineDirection::Tail
    });
    let found = {
        let agents = state.agents.read().await;
        resolve_agent(&agents, &request.agent_id).cloned()
    };

    let payload = match found {
        Some(agent) => {
            let snapshot = read_snapshot(state, &agent).await;
            let projection = &snapshot.projection;
            let epoch = snapshot.epoch.clone();

            let stale_cursor = request
                .cursor
                .as_ref()
                .is_some_and(|cursor| cursor.epoch != epoch);
            // A cursor older than the oldest row still held cannot be continued from.
            let gap = !stale_cursor
                && direction == TimelineDirection::After
                && request
                    .cursor
                    .as_ref()
                    .is_some_and(|cursor| cursor.seq + 1 < projection.min_seq);
            let reset = stale_cursor || gap;

            let mut page = visible_page(
                projection,
                &PageRequest {
                    // A reset serves the newest page, whatever was asked for.
                    direction: if reset {
                        TimelineDirection::Tail
                    } else {
                        direction
                    },
                    cursor_seq: request
                        .cursor
                        .as_ref()
                        .filter(|_| !reset)
                        .map(|cursor| cursor.seq),
                    limit: request.limit.unwrap_or(DEFAULT_TIMELINE_LIMIT),
                    whole_turns: request.whole_turns == Some(true),
                },
                notifications,
            );
            crate::history::projection::with_client_message_ids(
                projection,
                &mut page,
                &sent_messages(state, &agent.id),
            );
            let cursor_at = |seq: Option<u64>| {
                seq.map(|seq| TimelineCursor {
                    epoch: epoch.clone(),
                    seq,
                })
            };

            FetchAgentTimelinePayload {
                request_id: request.request_id.clone(),
                agent_id: agent.id.clone(),
                agent: Some(Box::new(agent_snapshot(&agent))),
                direction,
                projection: "projected".to_string(),
                epoch: epoch.clone(),
                reset,
                stale_cursor,
                gap,
                window: TimelineWindow {
                    min_seq: projection.min_seq,
                    max_seq: projection.max_seq,
                    next_seq: projection.next_seq,
                },
                start_cursor: cursor_at(page.start_seq),
                end_cursor: cursor_at(page.end_seq),
                has_older: page.has_older,
                has_newer: page.has_newer,
                merge_window: request.merge_window.filter(|merge| *merge),
                entries: page.entries,
                error: None,
            }
        }
        None => missing_agent_timeline(request, direction),
    };
    SessionMessage::Known(KnownMessage::FetchAgentTimelineResponse(Box::new(
        FetchAgentTimelineResponse { payload },
    )))
}

/// The page a socket receives, with the rows it cannot show dropped before paging.
///
/// Filtering after the page is built leaves a page of only hidden rows empty while its cursors point
/// past the rows the client should have seen (P4.3 advisory #27).
fn visible_page(
    projection: &crate::history::projection::Projection,
    request: &PageRequest,
    notifications: bool,
) -> crate::history::projection::Page {
    // A socket that shows notifications, or a timeline with none to hide, pages without
    // building a filtered view.
    if notifications || !projection.entries.iter().any(is_notification) {
        return projection.page(request);
    }
    projection.page_where(request, |entry| !is_notification(entry))
}

/// Whether a row is a notification, the one item a socket can refuse to see.
fn is_notification(entry: &TimelineEntry) -> bool {
    matches!(entry.item, TimelineItem::Notification { .. })
}

/// What an agent of this provider can do. Codex rewinds its conversation but never its files
/// (`codex-app-server-agent.ts:291-293`); Claude rewind is not served by this daemon yet.
fn agent_capabilities(provider: &str) -> AgentCapabilities {
    let mut capabilities = AgentCapabilities::stored();
    capabilities.supports_rewind_conversation = provider == providers::CODEX;
    capabilities
}

/// The ids callers gave this agent's messages, in the order they were given.
fn sent_messages(state: &DaemonState, agent_id: &str) -> Vec<crate::state::SentMessage> {
    state
        .sent_messages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(agent_id)
        .cloned()
        .unwrap_or_default()
}

/// The upstream failure shape: the client rejects the screen's history sync with it.
fn missing_agent_timeline(
    request: &FetchAgentTimelineRequest,
    direction: TimelineDirection,
) -> FetchAgentTimelinePayload {
    FetchAgentTimelinePayload {
        request_id: request.request_id.clone(),
        agent_id: request.agent_id.clone(),
        agent: None,
        direction,
        projection: "projected".to_string(),
        epoch: String::new(),
        reset: false,
        stale_cursor: false,
        gap: false,
        window: TimelineWindow {
            min_seq: 0,
            max_seq: 0,
            next_seq: 0,
        },
        start_cursor: None,
        end_cursor: None,
        has_older: false,
        has_newer: false,
        merge_window: None,
        entries: Vec::new(),
        error: Some(format!("Agent not found: {}", request.agent_id)),
    }
}

/// Builds the agent directory for one `fetch_agents_request`.
async fn agents_response(
    state: &DaemonState,
    request: &FetchAgentsRequest,
    subscription_id: &str,
    owned: bool,
) -> SessionMessage {
    let reply_subscription = AgentSubscription::from_request(request, subscription_id, owned)
        .map(|subscription| subscription.id);
    let include_background = request.include_background == Some(true);
    // Upstream's page schema is `positive().max(200)`, so a limit below one is not a request for
    // an empty page: it is not a page request at all, and the default applies. The timeline's
    // own `limit: 0` keeps meaning "every matching row", which upstream documents separately.
    let limit = match request.page.as_ref().and_then(|page| page.limit) {
        Some(limit) if limit > 0 => limit.min(DIRECTORY_MAX_LIMIT),
        _ => DIRECTORY_MAX_LIMIT,
    } as usize;

    let projects = state.projects.read().await.clone();
    let workspaces = state.workspaces.read().await.clone();
    let agents = state.agents.read().await.clone();

    let mut entries: Vec<AgentDirectoryEntry> = agents
        .iter()
        .filter_map(|agent| directory_entry(agent, &workspaces, &projects, include_background))
        .collect();

    // Newest first, by the moment each update names; the id breaks ties deterministically.
    entries.sort_by(|left, right| {
        crate::instant::compare(&right.agent.updated_at, &left.agent.updated_at)
            .then_with(|| left.agent.id.cmp(&right.agent.id))
    });

    let has_more = entries.len() > limit;
    entries.truncate(limit);

    let mut response = FetchAgentsResponse::new(
        request.request_id.clone(),
        reply_subscription,
        entries,
        has_more,
    );
    response.payload.sync = sync_metadata(state, request.sync.as_ref());
    SessionMessage::Known(KnownMessage::FetchAgentsResponse(response))
}

/// Projects one stored agent onto the wire snapshot.
pub(crate) fn agent_snapshot(agent: &StoredAgent) -> AgentSnapshot {
    AgentSnapshot {
        pending_permissions: agent.pending_permissions.clone(),
        active_turn: agent.active_turn.as_ref().map(|turn| ActiveTurn {
            turn_id: turn.turn_id.clone(),
            started_at: turn.started_at.clone(),
        }),
        id: agent.id.clone(),
        provider: agent.provider.clone(),
        cwd: agent.cwd.clone(),
        workspace_id: agent.workspace_id.clone(),
        model: agent.config.model.clone(),
        thinking_option_id: agent.config.thinking_option_id.clone(),
        created_at: agent.created_at.clone(),
        updated_at: projected_updated_at(agent),
        last_user_message_at: agent.last_user_message_at.clone(),
        status: agent.last_status,
        capabilities: agent_capabilities(&agent.provider),
        current_mode_id: agent.last_mode_id.clone(),
        // The app's mode control reads this list, so an agent carries the modes its own provider
        // snapshot offers; any other provider is one this daemon cannot drive.
        available_modes: match agent.provider.as_str() {
            providers::CLAUDE => providers::claude_modes(),
            providers::CODEX => providers::codex_modes(),
            _ => Vec::new(),
        },
        persistence: agent
            .persistence
            .as_ref()
            .map(|persistence| AgentPersistenceHandle {
                provider: persistence.provider.clone(),
                session_id: persistence.session_id.clone(),
            }),
        title: agent.title.clone(),
        requires_attention: agent.requires_attention,
        attention_reason: agent.attention_reason,
        attention_timestamp: agent.attention_timestamp.clone(),
        archived_at: agent.archived_at.clone(),
        internal: agent.internal,
        background: agent.background,
        labels: agent.labels.clone(),
        metadata: agent.metadata.clone(),
    }
}

/// Builds the placement for one agent's workspace and project.
fn project_placement(workspace: &Workspace, project: &Project) -> ProjectPlacement {
    let is_git = project.kind == PersistedProjectKind::Git;
    let is_paseo_owned = is_git && workspace.is_paseo_owned_worktree;
    ProjectPlacement {
        project_key: project.project_id.clone(),
        project_name: project
            .custom_name
            .clone()
            .unwrap_or_else(|| project.display_name.clone()),
        workspace_name: Some(
            workspace
                .title
                .clone()
                .unwrap_or_else(|| workspace.display_name.clone()),
        ),
        checkout: CheckoutLite {
            cwd: workspace.cwd.clone(),
            is_git,
            current_branch: if is_git {
                workspace.branch.clone()
            } else {
                None
            },
            remote_url: None,
            is_paseo_owned_worktree: is_paseo_owned,
            main_repo_root: if is_paseo_owned {
                Some(
                    workspace
                        .main_repo_root
                        .clone()
                        .unwrap_or_else(|| project.root_path.clone()),
                )
            } else {
                None
            },
        },
    }
}

/// Derives a workspace bucket and its entry timestamp from the workspace's agents.
///
/// Priority: `needs_input`, `failed`, `running`, `attention`, `done`. Background, internal and
/// archived agents never contribute, so they never move a workspace status.
fn derive_workspace_status(agents: &[&StoredAgent]) -> (WorkspaceBucket, Option<String>) {
    let contributing: Vec<&StoredAgent> = agents
        .iter()
        .copied()
        .filter(|agent| !agent.background && !agent.internal && agent.archived_at.is_none())
        .collect();

    let needs_input: Vec<&StoredAgent> = contributing
        .iter()
        .copied()
        .filter(|agent| agent.attention_reason == Some(AttentionReason::Permission))
        .collect();
    if !needs_input.is_empty() {
        return (
            WorkspaceBucket::NeedsInput,
            newest_status_time(&needs_input),
        );
    }

    let failed: Vec<&StoredAgent> = contributing
        .iter()
        .copied()
        .filter(|agent| {
            agent.requires_attention && agent.attention_reason == Some(AttentionReason::Error)
        })
        .collect();
    if !failed.is_empty() {
        return (WorkspaceBucket::Failed, newest_status_time(&failed));
    }

    let running: Vec<&StoredAgent> = contributing
        .iter()
        .copied()
        .filter(|agent| agent.last_status == AgentStatus::Running)
        .collect();
    if !running.is_empty() {
        return (WorkspaceBucket::Running, newest_status_time(&running));
    }

    let attention: Vec<&StoredAgent> = contributing
        .iter()
        .copied()
        .filter(|agent| agent.requires_attention)
        .collect();
    if !attention.is_empty() {
        return (WorkspaceBucket::Attention, newest_status_time(&attention));
    }

    (WorkspaceBucket::Done, newest_status_time(&contributing))
}

/// The later of the record's update and activity times.
///
/// Two writers spell an instant differently, so the later one is the later moment, not the higher
/// text: see [`crate::instant::compare`].
fn projected_updated_at(agent: &StoredAgent) -> String {
    match &agent.last_activity_at {
        Some(last_activity)
            if crate::instant::compare(last_activity, &agent.updated_at).is_gt() =>
        {
            last_activity.clone()
        }
        _ => agent.updated_at.clone(),
    }
}

/// The newest status timestamp among the agents that contributed the winning bucket.
fn newest_status_time(agents: &[&StoredAgent]) -> Option<String> {
    agents
        .iter()
        .map(|agent| {
            agent
                .attention_timestamp
                .clone()
                .unwrap_or_else(|| projected_updated_at(agent))
        })
        .max_by(|left, right| crate::instant::compare(left, right))
}

/// Builds the workspace directory for one `fetch_workspaces_request`.
async fn workspaces_response(
    state: &DaemonState,
    request: &FetchWorkspacesRequest,
    subscription_id: &str,
    owned: bool,
) -> SessionMessage {
    // Same subscription rule as the agent directory: only when the request subscribes.
    let reply_subscription = request
        .subscribe
        .as_ref()
        .map(|subscribe| named(subscribe.subscription_id.as_ref(), subscription_id, owned));

    let include_background = request.include_background == Some(true);
    let projects = state.projects.read().await.clone();
    let workspaces = state.workspaces.read().await.clone();
    let agents = state.agents.read().await.clone();

    // Active workspaces of active projects only. Background workspaces stay opt-in, and a
    // record whose project is archived or not loaded is skipped.
    let mut entries: Vec<WorkspaceDescriptor> = workspaces
        .iter()
        .filter(|workspace| workspace.archived_at.is_none())
        .filter(|workspace| include_background || !workspace.background)
        .filter_map(|workspace| {
            let project = projects.iter().find(|project| {
                project.project_id == workspace.project_id && project.archived_at.is_none()
            })?;
            let mut descriptor =
                WorkspaceDescriptor::from_record(workspace, &ProjectDescriptor::from(project));
            // A workspace reads as its highest-priority agent bucket.
            let workspace_agents: Vec<&StoredAgent> = agents
                .iter()
                .filter(|agent| {
                    agent.workspace_id.as_deref() == Some(workspace.workspace_id.as_str())
                })
                .collect();
            let (status, status_entered_at) = derive_workspace_status(&workspace_agents);
            descriptor.status = status;
            descriptor.status_entered_at = status_entered_at;
            Some(descriptor)
        })
        .collect();
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());

    // Projects with no visible active workspace become project parents. Archived projects never
    // appear.
    let mut empty_projects: Vec<ProjectDescriptor> = projects
        .iter()
        .filter(|project| project.archived_at.is_none())
        .filter(|project| {
            !entries
                .iter()
                .any(|entry| entry.project_id == project.project_id)
        })
        .map(ProjectDescriptor::from)
        .collect();
    empty_projects.sort_by_cached_key(|project| project.project_display_name.to_lowercase());

    let mut response = FetchWorkspacesResponse::new(
        request.request_id.clone(),
        reply_subscription,
        entries,
        empty_projects,
    );
    response.payload.sync = sync_metadata(state, request.sync.as_ref());
    SessionMessage::Known(KnownMessage::FetchWorkspacesResponse(response))
}

/// Milliseconds since the Unix epoch, for latency timings.
fn epoch_millis() -> i64 {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

/// Whether a read failed because the message exceeded the configured size limit.
fn is_message_too_large(error: axum::Error) -> bool {
    use tungstenite::error::{CapacityError, Error};

    matches!(
        error.into_inner().downcast_ref::<Error>(),
        Some(Error::Capacity(CapacityError::MessageTooLong { .. }))
    )
}

/// Compares two secrets without an early exit on the first differing byte.
///
/// The length is not hidden: inputs of different lengths still take time proportional to the
/// longer one, but they always compare unequal.
pub(crate) fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let len = left.len().max(right.len());
    let mut diff = u8::from(left.len() != right.len());
    for index in 0..len {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        diff |= a ^ b;
    }
    diff == 0
}

/// Applies the contract size limits to an upgrade. The transport defaults (64 MiB per message,
/// 16 MiB per frame) are smaller than the contract and would reject valid messages.
pub(crate) fn configure(upgrade: WebSocketUpgrade) -> WebSocketUpgrade {
    upgrade
        .max_message_size(MAX_WEBSOCKET_MESSAGE_BYTES)
        .max_frame_size(MAX_WEBSOCKET_MESSAGE_BYTES)
}

async fn send(socket: &mut WebSocket, frame: &OutboundFrame) -> bool {
    let text = match frame.to_json() {
        Ok(text) => text,
        Err(error) => {
            tracing::error!(%error, "a frame could not be serialized");
            return false;
        }
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

async fn close(socket: &mut WebSocket, code: CloseCode, reason: &'static str) {
    let frame = CloseFrame {
        code: code as u16,
        reason: reason.into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

/// Registers a diff stream for this socket and answers with its first payload.
///
/// The id is the app's when it sent one: this daemon owns no subscriptions, so an id it invents would
/// only be worth reusing. The payload the answer carries is also the baseline, so the next tick cannot
/// repeat what the answer already said.
async fn subscribe_checkout_diff(
    state: &Arc<DaemonState>,
    request: &paseo_proto::checkout::SubscribeCheckoutDiffRequest,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let subscription_id = stream_id(
        subscriptions.owned,
        request.subscription_id.as_ref(),
        "diff",
    );
    let (files, error, too_large) =
        checkout::comparison(state, &request.cwd, &request.compare).await;
    let payload = paseo_proto::checkout::CheckoutDiffSubscriptionPayload {
        subscription_id: subscription_id.clone(),
        cwd: request.cwd.clone(),
        files,
        error,
        diff_too_large: too_large,
        request_id: Some(request.request_id.clone()),
    };
    subscriptions.checkout_diffs.insert(
        subscription_id,
        WatchedDiff {
            cwd: request.cwd.clone(),
            compare: request.compare.clone(),
            last: diff_digest(&payload),
        },
    );
    SessionMessage::Known(KnownMessage::SubscribeCheckoutDiffResponse(Box::new(
        paseo_proto::checkout::SubscribeCheckoutDiffResponse { payload },
    )))
}

/// Reads a file's version off the async threads.
async fn read_file_version(
    state: &Arc<DaemonState>,
    cwd: &str,
    path: &str,
) -> paseo_proto::files::FileVersion {
    let workspaces = state.workspaces.read().await.clone();
    let (cwd_owned, path_owned) = (cwd.to_string(), path.to_string());
    tokio::task::spawn_blocking(move || files::version(&workspaces, &cwd_owned, &path_owned))
        .await
        .unwrap_or_else(|_| paseo_proto::files::FileVersion::Error {
            cwd: cwd.to_string(),
            path: path.to_string(),
            error: "The file could not be read".to_string(),
        })
}

/// Registers a file stream for this socket and answers with the file's current version.
///
/// The version the answer carries is the baseline, so the first tick cannot repeat it.
async fn subscribe_file(
    state: &Arc<DaemonState>,
    request: &paseo_proto::files::FileSubscribeRequest,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    let subscription_id = stream_id(
        subscriptions.owned,
        request.subscription_id.as_ref(),
        "file",
    );
    let initial = read_file_version(state, &request.cwd, &request.path).await;
    subscriptions.files.insert(
        subscription_id.clone(),
        WatchedFile {
            cwd: request.cwd.clone(),
            path: request.path.clone(),
            last: initial.clone(),
        },
    );
    SessionMessage::Known(KnownMessage::FileSubscribeResponse(Box::new(
        paseo_proto::files::FileSubscribeResponse {
            payload: paseo_proto::files::FileSubscribePayload {
                subscription_id,
                initial,
                request_id: request.request_id.clone(),
            },
        },
    )))
}

/// Releases a file stream. Unlike the diff stream this request carries an id, so even an unknown
/// subscription is answered.
fn unsubscribe_file(
    request: &paseo_proto::files::FileUnsubscribeRequest,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    subscriptions.files.remove(&request.subscription_id);
    SessionMessage::Known(KnownMessage::FileUnsubscribeResponse(
        paseo_proto::files::FileUnsubscribeResponse {
            payload: paseo_proto::files::FileUnsubscribePayload {
                subscription_id: request.subscription_id.clone(),
                request_id: request.request_id.clone(),
            },
        },
    ))
}

/// The updates a tick earns: one per stream whose file changed since that socket last heard.
async fn file_updates(
    state: &Arc<DaemonState>,
    watched: &mut HashMap<String, WatchedFile>,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for (subscription_id, stream) in watched.iter_mut() {
        let version = read_file_version(state, &stream.cwd, &stream.path).await;
        if version == stream.last {
            continue;
        }
        stream.last = version.clone();
        messages.push(SessionMessage::Known(KnownMessage::FileUpdate(Box::new(
            paseo_proto::files::FileUpdate {
                payload: paseo_proto::files::FileUpdatePayload {
                    subscription_id: subscription_id.clone(),
                    version,
                },
            },
        ))));
    }
    messages
}

/// Starts a modern diff stream: reads the comparison once, and answers with the slot it will use.
///
/// The first revision is queued behind the answer. A comparison that cannot be read is refused with its
/// code and starts nothing.
async fn subscribe_modern_diff(
    state: &Arc<DaemonState>,
    request: &paseo_proto::diff::DiffSubscribeRequest,
    subscriptions: &mut SocketState,
) -> SessionMessage {
    use paseo_proto::diff::DiffSubscribeResponse;
    use paseo_proto::diff_frame::DiffErrorCode;

    let Some(slot) =
        modern_diff::free_slot(subscriptions.modern_diffs.values().map(|held| held.slot))
    else {
        return diff_response(DiffSubscribeResponse::refused(
            &request.request_id,
            DiffErrorCode::TooManySubscriptions,
            "Too many diff subscriptions",
        ));
    };
    let spec = modern_diff::Spec {
        base: request.base.clone(),
        head: request.head.clone(),
        merge_base: request.merge_base == Some(true),
        ignore_whitespace: request.ignore_whitespace == Some(true),
    };
    let first = modern_diff::compute(state, &request.cwd, &spec).await;
    if let Err(error) = &first {
        return diff_response(DiffSubscribeResponse::refused(
            &request.request_id,
            error.code,
            error.message.clone(),
        ));
    }
    // The host names the subscription: a client that wants its own id has the owned mode for that.
    let subscription_id = format!("diff-{}", uuid::Uuid::new_v4());
    subscriptions
        .outbox
        .extend(modern_diff::revision_frames(slot, 1, &first));
    subscriptions.modern_diffs.insert(
        subscription_id.clone(),
        WatchedModernDiff {
            slot,
            cwd: request.cwd.clone(),
            spec,
            revision: 1,
            last: first,
        },
    );
    diff_response(DiffSubscribeResponse::started(
        &request.request_id,
        subscription_id,
        slot,
    ))
}

fn diff_response(response: paseo_proto::diff::DiffSubscribeResponse) -> SessionMessage {
    SessionMessage::Known(KnownMessage::DiffSubscribeResponse(response))
}

/// The frames a tick earns: a new revision for every stream whose comparison changed since it was sent.
async fn modern_diff_updates(
    state: &Arc<DaemonState>,
    watched: &mut HashMap<String, WatchedModernDiff>,
) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    for stream in watched.values_mut() {
        let now = modern_diff::compute(state, &stream.cwd, &stream.spec).await;
        if now == stream.last {
            continue;
        }
        stream.revision += 1;
        frames.extend(modern_diff::revision_frames(
            stream.slot,
            stream.revision,
            &now,
        ));
        stream.last = now;
    }
    frames
}

/// What a payload says about the comparison, with the request id left out: two payloads with the same
/// digest describe the same change.
fn diff_digest(payload: &paseo_proto::checkout::CheckoutDiffSubscriptionPayload) -> String {
    serde_json::json!({
        "files": payload.files,
        "error": payload.error,
        "diffTooLarge": payload.diff_too_large,
    })
    .to_string()
}

/// The updates a tick earns: one per stream whose comparison changed since that socket last heard.
async fn diff_updates(
    state: &Arc<DaemonState>,
    watched: &mut HashMap<String, WatchedDiff>,
) -> Vec<SessionMessage> {
    let mut messages = Vec::new();
    for (subscription_id, stream) in watched.iter_mut() {
        let (files, error, too_large) =
            checkout::comparison(state, &stream.cwd, &stream.compare).await;
        let payload = paseo_proto::checkout::CheckoutDiffSubscriptionPayload {
            subscription_id: subscription_id.clone(),
            cwd: stream.cwd.clone(),
            files,
            error,
            diff_too_large: too_large,
            request_id: None,
        };
        let digest = diff_digest(&payload);
        if digest == stream.last {
            continue;
        }
        stream.last = digest;
        messages.push(SessionMessage::Known(KnownMessage::CheckoutDiffUpdate(
            Box::new(paseo_proto::checkout::CheckoutDiffUpdate { payload }),
        )));
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::{
        config_payload, constant_time_eq, derive_workspace_status, dispatch, pushed_to,
        visible_page, SocketState,
    };

    use paseo_proto::timeline::{SeqRange, TimelineDirection, TimelineEntry, TimelineItem};

    use crate::history::projection::{PageRequest, Projection};

    use std::sync::Arc;

    use paseo_model::agent::StoredAgent;
    use paseo_model::workspace::WorkspaceBucket;
    use paseo_proto::daemon::{GetDaemonConfigRequest, SetDaemonConfigRequest};
    use paseo_proto::session::{KnownMessage, SessionMessage};
    use paseo_proto::status::{DaemonConfigChanged, StatusMessage, StatusPayload};
    use paseo_store::{DaemonConfig, PaseoHome};
    use serde_json::{json, Value};

    use crate::state::DaemonState;

    /// One agent from the fields the bucket rules read.
    fn agent(id: &str, fields: &Value) -> StoredAgent {
        let mut base = json!({
            "id": id,
            "provider": "claude",
            "cwd": "H:/work/app",
            "createdAt": "2026-11-27T09:00:00Z",
            "updatedAt": "2026-11-27T10:00:00Z"
        });
        if let (Some(base), Some(fields)) = (base.as_object_mut(), fields.as_object()) {
            for (key, value) in fields {
                base.insert(key.clone(), value.clone());
            }
        }
        serde_json::from_value(base).expect("a stored agent")
    }

    #[test]
    fn constant_time_eq_matches_only_identical_secrets() {
        assert!(constant_time_eq(b"s3cret", b"s3cret"));
        assert!(!constant_time_eq(b"s3cret", b"s3creT"));
        assert!(!constant_time_eq(b"s3cret", b"s3cret!"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }

    /// The four busy buckets are only reachable while this process runs: a restart settles the status
    /// and the permission attention behind the first and the last. The priority itself still holds.
    #[test]
    fn the_bucket_is_the_highest_priority_state_of_the_contributing_agents() {
        let asking = agent(
            "asking",
            &json!({ "lastStatus": "idle", "requiresAttention": true,
                     "attentionReason": "permission" }),
        );
        let failed = agent(
            "failed",
            &json!({ "lastStatus": "error", "requiresAttention": true,
                     "attentionReason": "error" }),
        );
        let running = agent("running", &json!({ "lastStatus": "running" }));
        let finished = agent(
            "finished",
            &json!({ "requiresAttention": true, "attentionReason": "finished" }),
        );
        let idle = agent("idle", &json!({ "lastStatus": "idle" }));
        let hidden = agent(
            "background",
            &json!({ "lastStatus": "running", "background": true }),
        );

        let bucket = |agents: &[&StoredAgent]| derive_workspace_status(agents).0;
        assert_eq!(
            bucket(&[&idle, &asking, &failed, &running, &hidden]),
            WorkspaceBucket::NeedsInput
        );
        assert_eq!(bucket(&[&idle, &failed, &running]), WorkspaceBucket::Failed);
        assert_eq!(bucket(&[&idle, &running]), WorkspaceBucket::Running);
        assert_eq!(bucket(&[&idle, &finished]), WorkspaceBucket::Attention);
        assert_eq!(bucket(&[&idle]), WorkspaceBucket::Done);
        // Nothing contributes, so nothing is named.
        assert_eq!(bucket(&[&hidden]), WorkspaceBucket::Done);
    }

    /// A daemon state on a scratch home, with no `config.json` written yet.
    fn scratch_state() -> (std::path::PathBuf, Arc<DaemonState>) {
        let dir = std::env::temp_dir().join(format!("paseo-ws-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create scratch directory");
        let state = DaemonState::new(
            PaseoHome::at(dir.clone()),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
        );
        (dir, state)
    }

    fn cleanup(dir: &std::path::Path) {
        std::fs::remove_dir_all(dir).expect("remove scratch directory");
    }

    /// Answers one request the way a socket's dispatch does.
    async fn answer(state: &Arc<DaemonState>, message: SessionMessage) -> Value {
        let mut subscriptions = SocketState::default();
        let (deferred, _deferred_rx) = tokio::sync::mpsc::unbounded_channel();
        let answer = dispatch(state, &message, "sub-test", &mut subscriptions, &deferred)
            .await
            .expect("every request in these tests is answered");
        serde_json::to_value(&answer).expect("a serializable answer")
    }

    fn set_request(patch: Value) -> SessionMessage {
        SessionMessage::Known(KnownMessage::SetDaemonConfigRequest(
            SetDaemonConfigRequest {
                request_id: "set-1".to_string(),
                config: patch,
            },
        ))
    }

    fn get_request() -> SessionMessage {
        SessionMessage::Known(KnownMessage::GetDaemonConfigRequest(
            GetDaemonConfigRequest {
                request_id: "get-1".to_string(),
            },
        ))
    }

    /// The patch the change tests share: one MCP flag and one provider policy list.
    fn valid_patch() -> Value {
        json!({
            "mcp": { "injectIntoAgents": true },
            "providers": {
                "claude": { "paseoTools": { "disabledTools": ["archive_workspace"] } }
            }
        })
    }

    #[tokio::test]
    async fn a_valid_patch_answers_the_full_config_and_persists_it() {
        let (dir, state) = scratch_state();

        let answer = answer(&state, set_request(valid_patch())).await;

        assert_eq!(answer["type"], json!("set_daemon_config_response"));
        assert_eq!(answer["payload"]["requestId"], json!("set-1"));
        let config = &answer["payload"]["config"];
        assert_eq!(config["mcp"]["injectIntoAgents"], json!(true));
        assert_eq!(
            config["providers"]["claude"]["paseoTools"]["disabledTools"],
            json!(["archive_workspace"])
        );
        // The payload is the whole effective config, not the patch and not one section of it.
        assert_eq!(config["relay"]["enabled"], json!(false));
        assert_eq!(config["browserTools"]["enabled"], json!(false));
        assert!(config.get("hostnames").is_none(), "empty hostnames omitted");

        let path = dir.join("config.json");
        let disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&path).expect("`config.json` was written"),
        )
        .expect("`config.json` is JSON");
        assert_eq!(disk["mcp"]["injectIntoAgents"], json!(true));
        assert_eq!(
            disk["providers"]["claude"]["paseoTools"]["disabledTools"],
            json!(["archive_workspace"])
        );
        // A subfield the patch never named is left out, not written as a default.
        assert!(disk["providers"]["claude"]["paseoTools"]
            .get("enabled")
            .is_none());
        // The file holds exactly the effective config, never the patch.
        assert_eq!(
            disk,
            serde_json::to_value(state.config_snapshot().await).expect("the config serializes")
        );
        cleanup(&dir);
    }

    #[tokio::test]
    async fn the_next_get_daemon_config_reports_the_patched_values() {
        let (dir, state) = scratch_state();
        let patched = answer(&state, set_request(valid_patch())).await;
        assert_eq!(patched["type"], json!("set_daemon_config_response"));

        let answer = answer(&state, get_request()).await;

        assert_eq!(answer["type"], json!("get_daemon_config_response"));
        assert_eq!(answer["payload"]["requestId"], json!("get-1"));
        assert_eq!(
            answer["payload"]["config"]["mcp"]["injectIntoAgents"],
            json!(true)
        );
        assert_eq!(
            answer["payload"]["config"]["providers"]["claude"]["paseoTools"]["disabledTools"],
            json!(["archive_workspace"])
        );
        cleanup(&dir);
    }

    #[tokio::test]
    async fn an_invalid_patch_is_a_handler_error_and_touches_nothing() {
        let (dir, state) = scratch_state();
        let cases = [
            (
                json!({ "removeProviders": [""] }),
                "Request failed: invalid daemon config patch: removeProviders entry 0 must not be blank",
            ),
            (
                json!({ "providers": { "claude": { "paseoTools": { "enabled": null } } } }),
                "Request failed: invalid daemon config patch: providers.claude.paseoTools.enabled cannot be null",
            ),
        ];
        for (patch, expected) in cases {
            let answer = answer(&state, set_request(patch)).await;
            assert_eq!(answer["type"], json!("rpc_error"));
            assert_eq!(answer["payload"]["code"], json!("handler_error"));
            assert_eq!(
                answer["payload"]["requestType"],
                json!("set_daemon_config_request")
            );
            assert_eq!(answer["payload"]["requestId"], json!("set-1"));
            assert_eq!(answer["payload"]["error"], json!(expected));
            assert_eq!(state.config_snapshot().await, DaemonConfig::default());
            assert!(
                !dir.join("config.json").exists(),
                "a rejected patch persists nothing"
            );
        }
        cleanup(&dir);
    }

    #[tokio::test]
    async fn a_save_failure_is_a_handler_error_and_keeps_memory() {
        let (dir, state) = scratch_state();
        // A directory where the file belongs makes the atomic rename unable to land.
        std::fs::create_dir_all(dir.join("config.json")).expect("a directory at the config path");

        let answer = answer(&state, set_request(valid_patch())).await;

        assert_eq!(answer["type"], json!("rpc_error"));
        assert_eq!(answer["payload"]["code"], json!("handler_error"));
        assert_eq!(
            answer["payload"]["requestType"],
            json!("set_daemon_config_request")
        );
        let error = answer["payload"]["error"]
            .as_str()
            .expect("an error string");
        assert!(
            error.starts_with("Request failed: cannot access "),
            "{error}"
        );
        assert!(error.contains("config.json"), "{error}");
        // The write happens before the swap, so a failed write leaves memory as it was.
        assert_eq!(state.config_snapshot().await, DaemonConfig::default());
        cleanup(&dir);
    }

    #[tokio::test]
    async fn a_no_op_patch_answers_and_announces_nothing() {
        let (dir, state) = scratch_state();
        let mut events = state.push_events.subscribe();

        let answer = answer(
            &state,
            set_request(json!({ "mcp": { "injectIntoAgents": false } })),
        )
        .await;

        assert_eq!(answer["type"], json!("set_daemon_config_response"));
        assert_eq!(
            answer["payload"]["config"]["mcp"]["injectIntoAgents"],
            json!(false)
        );
        assert!(
            events.try_recv().is_err(),
            "a patch that changes nothing announces nothing"
        );
        assert!(
            !dir.join("config.json").exists(),
            "a patch that changes nothing persists nothing"
        );
        cleanup(&dir);
    }

    #[tokio::test]
    async fn a_changed_patch_announces_the_new_config_once() {
        let (dir, state) = scratch_state();
        let mut events = state.push_events.subscribe();

        let answer = answer(&state, set_request(valid_patch())).await;
        assert_eq!(answer["type"], json!("set_daemon_config_response"));

        let event: Value = match events.try_recv() {
            Ok(message) => serde_json::to_value(&message).expect("a serializable event"),
            Err(error) => panic!("the change was announced: {error}"),
        };
        assert_eq!(event["type"], json!("status"));
        assert_eq!(event["payload"]["status"], json!("daemon_config_changed"));
        assert_eq!(event["payload"]["config"], answer["payload"]["config"]);
        assert_eq!(
            event["payload"]["config"]["mcp"]["injectIntoAgents"],
            json!(true)
        );
        assert!(
            events.try_recv().is_err(),
            "exactly one announcement reaches a socket"
        );
        cleanup(&dir);
    }

    #[test]
    fn the_provider_subagent_stream_reaches_only_a_capable_socket() {
        let update = || {
            SessionMessage::Known(KnownMessage::ProviderSubagentUpdate(
                serde_json::from_value(json!({
                    "payload": {
                        "kind": "remove",
                        "parentAgentId": "agt_1",
                        "subagentId": "child-1"
                    }
                }))
                .expect("an update"),
            ))
        };

        let mut capable = SocketState {
            owned: true,
            provider_subagents: true,
            ..SocketState::default()
        };
        capable.event_subscriptions.insert(
            "owned:1".to_string(),
            std::iter::once("agent.provider_subagents.update".to_string()).collect(),
        );
        let delivered = pushed_to(&capable, update());
        assert_eq!(delivered.len(), 1, "a subscribed capable socket hears it");
        let value = serde_json::to_value(&delivered[0]).expect("a serializable event");
        assert_eq!(value["payload"]["subscriptionId"], json!("owned:1"));
        assert_eq!(value["payload"]["subagentId"], json!("child-1"));

        let unsupported = SocketState::default();
        assert!(
            pushed_to(&unsupported, update()).is_empty(),
            "a client that did not advertise the capability hears nothing"
        );
    }

    #[test]
    fn a_timeline_update_is_addressed_like_the_rest_of_its_family() {
        let update = SessionMessage::Known(KnownMessage::ProviderSubagentUpdate(
            serde_json::from_value(json!({
                "payload": {
                    "kind": "timeline",
                    "parentAgentId": "agt_1",
                    "subagentId": "child-1",
                    "provider": "codex",
                    "item": { "type": "assistant_message", "text": "hi" },
                    "timestamp": "2026-01-02T03:04:05Z",
                    "seq": 2,
                    "epoch": "e1"
                }
            }))
            .expect("an update"),
        ));

        let mut capable = SocketState {
            owned: true,
            provider_subagents: true,
            ..SocketState::default()
        };
        capable.event_subscriptions.insert(
            "owned:1".to_string(),
            std::iter::once("agent.provider_subagents.update".to_string()).collect(),
        );
        let delivered = pushed_to(&capable, update.clone());
        assert_eq!(delivered.len(), 1, "a subscribed capable socket hears it");
        let value = serde_json::to_value(&delivered[0]).expect("a serializable event");
        assert_eq!(value["payload"]["subscriptionId"], json!("owned:1"));
        assert_eq!(value["payload"]["seq"], json!(2));
        assert_eq!(value["payload"]["epoch"], json!("e1"));

        assert!(
            pushed_to(&SocketState::default(), update).is_empty(),
            "a socket that never advertised the capability hears nothing"
        );
    }

    #[test]
    fn an_owned_socket_hears_the_change_under_its_status_event_name() {
        let message = SessionMessage::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::DaemonConfigChanged(DaemonConfigChanged {
                config: config_payload(&DaemonConfig::default()),
                subscription_id: None,
            }),
        }));

        let mut interested = SocketState {
            owned: true,
            ..SocketState::default()
        };
        interested.event_subscriptions.insert(
            "owned:1".to_string(),
            std::iter::once("status.daemon_config_changed".to_string()).collect(),
        );
        let delivered = pushed_to(&interested, message.clone());
        assert_eq!(delivered.len(), 1, "the subscribed event is delivered");
        let event = serde_json::to_value(&delivered[0]).expect("a serializable event");
        assert_eq!(event["payload"]["status"], json!("daemon_config_changed"));
        assert_eq!(event["payload"]["subscriptionId"], json!("owned:1"));
        assert_eq!(event["payload"]["config"]["mcp"]["enabled"], json!(false));

        let mut other = SocketState {
            owned: true,
            ..SocketState::default()
        };
        other.event_subscriptions.insert(
            "owned:2".to_string(),
            std::iter::once("agent_attention_required".to_string()).collect(),
        );
        assert!(
            pushed_to(&other, message.clone()).is_empty(),
            "an owned socket hears only what it named"
        );

        let legacy = SocketState::default();
        assert_eq!(
            pushed_to(&legacy, message).len(),
            1,
            "a legacy socket hears everything"
        );
    }

    fn timeline_entry(item: TimelineItem) -> TimelineEntry {
        TimelineEntry {
            provider: "codex".to_string(),
            item,
            timestamp: "2026-01-02T03:04:05Z".to_string(),
            seq_start: 1,
            seq_end: 1,
            source_seq_ranges: Vec::new(),
            collapsed: Vec::new(),
        }
    }

    #[test]
    fn a_hidden_row_is_dropped_before_paging_so_the_page_stays_full() {
        let visible = timeline_entry(TimelineItem::AssistantMessage {
            text: "one".to_string(),
            message_id: None,
        });
        let mut hidden = timeline_entry(TimelineItem::Notification {
            level: "warning".to_string(),
            message: "careful".to_string(),
        });
        hidden.seq_start = 2;
        hidden.seq_end = 2;
        let projection = Projection {
            entries: vec![visible, hidden],
            min_seq: 1,
            max_seq: 2,
            next_seq: 3,
        };
        let request = PageRequest {
            direction: TimelineDirection::Tail,
            cursor_seq: None,
            limit: 1,
            whole_turns: false,
        };

        let page = visible_page(&projection, &request, false);
        assert_eq!(page.entries.len(), 1, "the page is not left empty");
        assert!(matches!(
            page.entries[0].item,
            TimelineItem::AssistantMessage { .. }
        ));

        let capable = visible_page(&projection, &request, true);
        assert!(matches!(
            capable.entries[0].item,
            TimelineItem::Notification { .. }
        ));
    }

    #[test]
    fn a_socket_without_the_capability_never_sees_a_notification_row() {
        let projection = Projection {
            entries: vec![
                entry_at(1, notification("careful")),
                entry_at(
                    2,
                    TimelineItem::AssistantMessage {
                        text: "hello".to_string(),
                        message_id: None,
                    },
                ),
            ],
            min_seq: 1,
            max_seq: 2,
            next_seq: 3,
        };
        let request = PageRequest {
            direction: TimelineDirection::Tail,
            cursor_seq: None,
            limit: 0,
            whole_turns: false,
        };

        let legacy = visible_page(&projection, &request, false);
        assert_eq!(legacy.entries.len(), 1);
        assert!(matches!(
            legacy.entries[0].item,
            TimelineItem::AssistantMessage { .. }
        ));

        let modern = visible_page(&projection, &request, true);
        assert_eq!(modern.entries.len(), 2);
    }

    fn entry_at(seq: u64, item: TimelineItem) -> TimelineEntry {
        TimelineEntry {
            provider: "codex".to_string(),
            item,
            timestamp: "2026-01-02T03:04:05Z".to_string(),
            seq_start: seq,
            seq_end: seq,
            source_seq_ranges: vec![SeqRange {
                start_seq: seq,
                end_seq: seq,
            }],
            collapsed: Vec::new(),
        }
    }

    fn notification(message: &str) -> TimelineItem {
        TimelineItem::Notification {
            level: "warning".to_string(),
            message: message.to_string(),
        }
    }

    #[test]
    fn visible_page_before_leading_notification_is_empty_without_underflow() {
        let projection = Projection {
            entries: vec![
                entry_at(1, notification("leading")),
                entry_at(
                    2,
                    TimelineItem::AssistantMessage {
                        text: "hello".to_string(),
                        message_id: None,
                    },
                ),
            ],
            min_seq: 1,
            max_seq: 2,
            next_seq: 3,
        };

        for whole_turns in [false, true] {
            let page = visible_page(
                &projection,
                &PageRequest {
                    direction: TimelineDirection::Before,
                    cursor_seq: Some(2),
                    limit: 10,
                    whole_turns,
                },
                false,
            );
            assert_eq!(page.entries.len(), 0, "whole_turns={whole_turns}");
            assert_eq!(
                (page.start_seq, page.end_seq),
                (None, None),
                "whole_turns={whole_turns}"
            );
            assert!(!page.has_older, "whole_turns={whole_turns}");
            assert!(page.has_newer, "whole_turns={whole_turns}");
        }
    }

    #[test]
    fn visible_page_before_trailing_notification_reports_no_newer_visible_entries() {
        let projection = Projection {
            entries: vec![
                entry_at(
                    1,
                    TimelineItem::UserMessage {
                        text: "hi".to_string(),
                        message_id: None,
                        client_message_id: None,
                    },
                ),
                entry_at(
                    2,
                    TimelineItem::AssistantMessage {
                        text: "hello".to_string(),
                        message_id: None,
                    },
                ),
                entry_at(3, notification("trailing")),
            ],
            min_seq: 1,
            max_seq: 3,
            next_seq: 4,
        };

        let page = visible_page(
            &projection,
            &PageRequest {
                direction: TimelineDirection::Before,
                cursor_seq: Some(3),
                limit: 10,
                whole_turns: false,
            },
            false,
        );
        assert_eq!(page.entries.len(), 2);
        assert_eq!((page.start_seq, page.end_seq), (Some(1), Some(2)));
        assert!(!page.has_older);
        assert!(!page.has_newer);
    }

    #[test]
    fn visible_page_all_notifications_returns_empty_without_underflow() {
        let projection = Projection {
            entries: vec![
                entry_at(1, notification("first")),
                entry_at(2, notification("second")),
            ],
            min_seq: 1,
            max_seq: 2,
            next_seq: 3,
        };

        for direction in [
            TimelineDirection::Tail,
            TimelineDirection::Before,
            TimelineDirection::After,
        ] {
            for whole_turns in [false, true] {
                let page = visible_page(
                    &projection,
                    &PageRequest {
                        direction,
                        cursor_seq: Some(2),
                        limit: 10,
                        whole_turns,
                    },
                    false,
                );
                assert_eq!(page.entries.len(), 0);
                assert_eq!((page.start_seq, page.end_seq), (None, None));
                assert!(!page.has_older && !page.has_newer);
            }
        }
    }
}
