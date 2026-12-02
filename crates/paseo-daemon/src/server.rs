//! Process lifecycle: bind, publish, serve.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use paseo_model::agent::{AgentStatus, AttentionReason, StoredAgent};
use paseo_model::project::Project;
use paseo_model::workspace::Workspace;
use paseo_proto::status::StatusPayload;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};

use crate::records::write_record;
use crate::state::{AgentChanged, DaemonState};

/// How often the agent store is re-read for changes made by other processes.
const AGENT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
use crate::ws;

/// How to start a daemon.
pub struct RunOptions {
    /// Where state lives.
    pub home: PaseoHome,
    /// Configuration, already loaded.
    pub config: DaemonConfig,
    /// Listen override from the command line, which wins over everything.
    pub listen: Option<String>,
    /// The daemon password, when one is configured. Required unless the daemon binds loopback.
    pub password: Option<String>,
    /// Where Claude Code keeps its sessions. `None` means `CLAUDE_CONFIG_DIR`, else `~/.claude`.
    pub claude_config_dir: Option<std::path::PathBuf>,
    /// The `claude` executable. `None` means the first `claude` on `PATH`.
    pub claude_binary: Option<std::path::PathBuf>,
}

/// Starts the daemon and serves until shutdown, looking for Codex on `PATH` when needed.
///
/// # Errors
/// Fails when the home cannot be prepared, the listen target is unsupported or the port cannot
/// be bound.
pub async fn run(options: RunOptions) -> anyhow::Result<()> {
    run_with_codex(options, None).await
}

/// Starts the daemon with both provider executables chosen by the caller.
///
/// # Errors
/// Fails when the home cannot be prepared, the listen target is unsupported or the port cannot
/// be bound.
pub async fn run_with_codex(
    options: RunOptions,
    codex_binary: Option<PathBuf>,
) -> anyhow::Result<()> {
    options.home.ensure()?;

    let listen = options.config.resolve_listen(options.listen.as_deref());
    if listen.contains("://") || listen.starts_with("\\\\.\\") {
        anyhow::bail!(
            "listen target {listen:?} is not supported yet; only tcp host:port is implemented"
        );
    }

    let password = options.password.filter(|value| !value.is_empty());

    let listener = tokio::net::TcpListener::bind(&listen).await?;
    let local = listener.local_addr()?;
    if password.is_none() && !local.ip().is_loopback() {
        anyhow::bail!(
            "refusing to listen on {local} without a password: set PASEO_PASSWORD or bind a \
             loopback address"
        );
    }
    let bound = local.to_string();

    let state = DaemonState::new_with_codex(
        options.home.clone(),
        options.config,
        bound.clone(),
        password,
        options.claude_config_dir,
        options.claude_binary,
        codex_binary,
    );
    load_projects(&state).await;
    load_workspaces(&state).await;
    load_agents(&state).await;
    // Installing is opt-in and never fatal: a refused write leaves the setting as the operator set it.
    crate::agent_hooks::reconcile_and_log(state.config.read().await.enable_terminal_agent_hooks);
    let _poller = spawn_agent_poller(state.clone());

    let desktop_managed = state.config.read().await.desktop_managed;
    let record = PidRecord {
        pid: std::process::id(),
        listen: bound.clone(),
        server_id: state.server_id.clone(),
        hostname: std::env::var("COMPUTERNAME").ok(),
        version: Some(state.version.clone()),
        started_at: Some(state.started_at.clone()),
        desktop_managed,
    };
    record.write(&state.home.pid_path())?;

    tracing::info!(
        listen = %bound,
        server_id = %state.server_id,
        version = %state.version,
        "daemon listening"
    );

    let result = serve(listener, state.clone()).await;

    // The PTYs are this process's children: they do not outlive it.
    state.terminals.shutdown();

    // Report the serve failure first; a pid cleanup failure must not hide it.
    let cleanup = PidRecord::remove(&state.home.pid_path());
    tracing::info!("daemon stopped");

    result?;
    cleanup.map_err(Into::into)
}

/// Serves the daemon's routes on an already-bound listener until shutdown.
///
/// Split out of [`run`] so a test can bind its own listener and drive the real HTTP surface with
/// the state it built, instead of reading a state it cannot reach.
///
/// # Errors
/// Fails when the listener cannot be served.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<DaemonState>,
) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/status", get(status))
        .route("/api/files/download", get(download))
        .route("/api/terminal-activity", post(terminal_activity))
        .route("/mcp/agents", get(mcp_get).post(mcp_post))
        .route(paseo_proto::WS_PATH, get(ws_upgrade))
        .with_state(state);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

async fn load_projects(state: &Arc<DaemonState>) {
    let path = state.home.projects_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };

    // The upstream registry is a bare array of persisted project records. An object wrapper is
    // a legacy shape this daemon never wrote, so a file that does not parse is ignored.
    let projects: Vec<Project> = serde_json::from_str(&raw).unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "ignoring an unreadable projects registry");
        Vec::new()
    });

    tracing::info!(count = projects.len(), "projects loaded");
    *state.projects.write().await = projects;
}

async fn load_workspaces(state: &Arc<DaemonState>) {
    let path = state.home.workspaces_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        // A missing registry is an empty list, not an error.
        return;
    };

    // The upstream registry is a bare array of persisted workspace records. An object wrapper
    // is a legacy shape this daemon never wrote, so a file that does not parse is ignored.
    let workspaces: Vec<Workspace> = serde_json::from_str(&raw).unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "ignoring an unreadable workspaces registry");
        Vec::new()
    });

    tracing::info!(count = workspaces.len(), "workspaces loaded");
    *state.workspaces.write().await = workspaces;
}

async fn load_agents(state: &Arc<DaemonState>) {
    let mut agents = read_agents(&state.home.agents_path(), true).agents;
    // Once, here, before the poller starts: a record the last process left mid-turn is corrected
    // before anything can read it, and the file is rewritten so the next reader agrees.
    for agent in &mut agents {
        if !settle(agent) {
            continue;
        }
        if let Err(error) = write_record(&state.home, agent) {
            tracing::warn!(%error, agent = %agent.id, "could not rewrite a settled agent record");
        }
    }
    tracing::info!(count = agents.len(), "agents loaded");
    *state.agents.write().await = agents;
}

/// Settles what a restart cannot keep. `true` when the record changed.
///
/// No turn survives a restart, so a stopped process cannot leave an agent running or initializing: a
/// record that says otherwise makes the app wait for work that will never happen. Attention raised by
/// a permission question is settled too, because `pendingPermissions` lives in memory only and the
/// question died with the previous process, leaving a card nobody can answer. `finished` and `error`
/// attention is kept, because it still describes what happened.
fn settle(agent: &mut StoredAgent) -> bool {
    let mut changed = false;
    if agent.last_status.is_busy() {
        agent.last_status = AgentStatus::Idle;
        changed = true;
    }
    if agent.attention_reason == Some(AttentionReason::Permission)
        && agent.pending_permissions.is_empty()
    {
        agent.requires_attention = false;
        agent.attention_reason = None;
        agent.attention_timestamp = None;
        changed = true;
    }
    changed
}

/// What one pass over the agent store found.
struct AgentScan {
    /// Every record that parsed, sorted by id.
    agents: Vec<StoredAgent>,
    /// Whether any record was skipped. A skipped record is not a deleted one.
    skipped_any: bool,
}

fn read_agents(root: &std::path::Path, warn_on_skip: bool) -> AgentScan {
    let mut agents = Vec::new();
    let mut skipped_any = false;

    // A missing store is an empty list, not an error.
    let Ok(entries) = std::fs::read_dir(root) else {
        return AgentScan {
            agents,
            skipped_any,
        };
    };

    // One level of project directories plus the legacy flat files at the root.
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Ok(files) = std::fs::read_dir(&path) {
                for file in files.flatten() {
                    let file_path = file.path();
                    if is_json_file(&file_path) {
                        skipped_any |= !load_agent_file(&file_path, &mut agents, warn_on_skip);
                    }
                }
            }
        } else if is_json_file(&path) {
            skipped_any |= !load_agent_file(&path, &mut agents, warn_on_skip);
        }
    }

    agents.sort_by(|left, right| left.id.cmp(&right.id));
    AgentScan {
        agents,
        skipped_any,
    }
}

/// Re-reads the agent store, publishes the result and announces what changed.
///
/// Records are written by other processes, so a half-written file can fail to parse for one
/// pass. An unreadable record therefore never counts as a removal: an agent leaves only after
/// a pass that skipped nothing.
async fn refresh_agents(state: &Arc<DaemonState>) {
    // Held for the whole refresh: a change the daemon is making must not be read half done.
    let _serial = state.agent_write.lock().await;
    let root = state.home.agents_path();
    let Ok(scan) = tokio::task::spawn_blocking(move || read_agents(&root, false)).await else {
        return;
    };

    let mut current = state.agents.write().await;
    let mut changed: Vec<AgentChanged> = Vec::new();
    let mut next = scan.agents;
    // The turn in progress lives in memory only; the file knows nothing of it.
    for agent in &mut next {
        if let Some(known) = current.iter().find(|known| known.id == agent.id) {
            agent.active_turn.clone_from(&known.active_turn);
            agent
                .pending_permissions
                .clone_from(&known.pending_permissions);
        }
    }

    for agent in &next {
        let before = current.iter().find(|known| known.id == agent.id);
        if before != Some(agent) {
            changed.push(AgentChanged {
                id: agent.id.clone(),
                before: before.cloned().map(Box::new),
            });
        }
    }
    for known in current.iter() {
        if next.iter().any(|agent| agent.id == known.id) {
            continue;
        }
        if scan.skipped_any {
            // Keep the last good copy until a clean pass proves the record is gone.
            next.push(known.clone());
        } else {
            changed.push(AgentChanged {
                id: known.id.clone(),
                before: Some(Box::new(known.clone())),
            });
        }
    }
    next.sort_by(|left, right| left.id.cmp(&right.id));

    if changed.is_empty() {
        return;
    }
    *current = next;
    drop(current);

    for change in changed {
        // No receiver is fine: nobody is connected.
        let _ = state.agent_changes.send(change);
    }
}

/// Stops the poller when the daemon stops serving.
struct PollerGuard(tokio::task::JoinHandle<()>);

impl Drop for PollerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn spawn_agent_poller(state: Arc<DaemonState>) -> PollerGuard {
    PollerGuard(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(AGENT_POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // The first tick fires at once, and the store was just loaded.
        ticker.tick().await;
        loop {
            ticker.tick().await;
            refresh_agents(&state).await;
        }
    }))
}

/// Reads one record into `agents`. Returns `false` when the record was skipped.
fn load_agent_file(path: &std::path::Path, agents: &mut Vec<StoredAgent>, warn: bool) -> bool {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            if warn {
                tracing::warn!(%error, path = %path.display(), "skipping an unreadable agent record");
            }
            return false;
        }
    };
    match serde_json::from_str::<StoredAgent>(&raw) {
        Ok(agent) => {
            agents.push(agent);
            true
        }
        Err(error) => {
            if warn {
                tracing::warn!(%error, path = %path.display(), "skipping an invalid agent record");
            }
            false
        }
    }
}

fn is_json_file(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}

/// One report from an installed agent hook.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalActivityReport {
    terminal_id: String,
    token: String,
    state: ReportedActivity,
}

/// The three states a hook may report.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ReportedActivity {
    /// Something is working.
    Running,
    /// Something finished.
    Idle,
    /// Something waits for the human.
    NeedsInput,
}

impl From<ReportedActivity> for paseo_proto::terminal::TerminalActivityState {
    fn from(reported: ReportedActivity) -> Self {
        match reported {
            ReportedActivity::Running => Self::Working,
            ReportedActivity::Idle => Self::Idle,
            ReportedActivity::NeedsInput => Self::Attention,
        }
    }
}

/// `POST /api/terminal-activity`: an installed hook says what a terminal is doing.
///
/// Local and token-gated, and deliberately outside the daemon password, as upstream is
/// (`packages/server/src/server/bootstrap.ts:258-313, 820-825`).
async fn terminal_activity(
    State(state): State<Arc<DaemonState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    body: Bytes,
) -> Response {
    if !is_loopback_peer(peer) {
        return forbidden_activity();
    }
    let Ok(report) = serde_json::from_slice::<TerminalActivityReport>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Invalid terminal activity report" })),
        )
            .into_response();
    };
    let Some(terminal) = state.terminals.get(&report.terminal_id) else {
        return forbidden_activity();
    };
    if !crate::ws::constant_time_eq(
        terminal.activity_token().as_bytes(),
        report.token.as_bytes(),
    ) {
        return forbidden_activity();
    }
    match terminal.set_activity(report.state.into()) {
        crate::terminal::activity::ActivityChange::Unchanged => {}
        crate::terminal::activity::ActivityChange::Changed => {
            state.terminals.announce(&report.terminal_id);
        }
        crate::terminal::activity::ActivityChange::Attention(reason) => {
            state.terminals.announce(&report.terminal_id);
            crate::terminal::activity::announce(&state, &terminal, reason);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Whether the peer is this machine, which is the whole gate on the activity route.
fn is_loopback_peer(peer: std::net::SocketAddr) -> bool {
    peer.ip().to_canonical().is_loopback()
}

/// The one refusal an activity report can receive.
fn forbidden_activity() -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": "Forbidden" })),
    )
        .into_response()
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

/// `/api/status` sits behind the bearer token whenever a password is configured. `/api/health`
/// does not, on purpose: it must answer before any session exists.
async fn status(State(state): State<Arc<DaemonState>>, headers: HeaderMap) -> Response {
    if !state.authorizes_bearer(bearer_token(&headers)) {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
            Json(serde_json::json!({ "error": "unauthorized" })),
        )
            .into_response();
    }
    // The tagged payload, not the bare struct: the status tag belongs to the enum and must
    // appear exactly once.
    let payload = StatusPayload::ServerInfo(Box::new(state.server_info().await));
    Json(serde_json::to_value(payload).unwrap_or_else(
        |_| serde_json::json!({ "status": "server_info", "serverId": state.server_id }),
    ))
    .into_response()
}

/// Reads the token from `Authorization: Bearer <token>`. The scheme is case-insensitive, as in
/// RFC 9110; surrounding whitespace is ignored.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

/// The query string of the download route.
#[derive(serde::Deserialize)]
struct DownloadQuery {
    /// The single-use token a `file_download_token_request` earned.
    token: Option<String>,
}

/// `/api/files/download`: the only route that hands a file's bytes to something that is not a socket.
///
/// The token is the whole credential, as upstream exempts this route from bearer auth: it is a fresh UUID,
/// single-use, and short-lived. The body is streamed, so no size is ever held in memory here.
async fn download(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    let token = query
        .token
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(token) = token else {
        return download_error(StatusCode::BAD_REQUEST, "Missing download token");
    };
    let Some(entry) = state.downloads.consume(token) else {
        return download_error(StatusCode::FORBIDDEN, "Invalid or expired token");
    };
    let Ok(file) = tokio::fs::File::open(&entry.path).await else {
        return download_error(StatusCode::NOT_FOUND, "File not found");
    };
    let Ok(metadata) = file.metadata().await else {
        return download_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to read file");
    };
    if !metadata.is_file() {
        return download_error(StatusCode::NOT_FOUND, "File not found");
    }

    let headers = [
        (header::CONTENT_TYPE, entry.mime_type.clone()),
        (
            header::CONTENT_DISPOSITION,
            crate::transfer::content_disposition(&entry.file_name),
        ),
        (header::CONTENT_LENGTH, metadata.len().to_string()),
    ];
    let mut response = Body::from_stream(tokio_util::io::ReaderStream::new(file)).into_response();
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// The plain-text JSON body every download failure carries.
fn download_error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

/// The query string of `/mcp/agents`.
#[derive(serde::Deserialize)]
struct McpQuery {
    /// The agent the MCP client claims to be acting for.
    #[serde(rename = "callerAgentId")]
    caller_agent_id: Option<String>,
}

/// `/mcp/agents` over `GET`.
///
/// The method exists because upstream mounts it and answers `405`; no standalone SSE stream is
/// served, because there are no sessions to stream.
async fn mcp_get(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<McpQuery>,
    headers: HeaderMap,
) -> Response {
    mcp_answer(
        &state,
        &Method::GET,
        &headers,
        query.caller_agent_id.as_deref(),
        &[],
    )
    .await
}

/// `/mcp/agents` over `POST`: one JSON-RPC frame in, one answer out.
///
/// This route is exempt from the daemon password, exactly like `/api/files/download`, and
/// authenticates itself with the per-run capability token only.
async fn mcp_post(
    State(state): State<Arc<DaemonState>>,
    Query(query): Query<McpQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    mcp_answer(
        &state,
        &Method::POST,
        &headers,
        query.caller_agent_id.as_deref(),
        &body,
    )
    .await
}

async fn mcp_answer(
    state: &Arc<DaemonState>,
    method: &Method,
    headers: &HeaderMap,
    caller_agent_id: Option<&str>,
    body: &[u8],
) -> Response {
    let reply =
        crate::mcp::serve(state, method, authorization(headers), caller_agent_id, body).await;
    mcp_response(reply)
}

/// The raw `Authorization` value. `serve` parses the scheme, so nothing is interpreted here.
fn authorization(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()
}

/// Renders an MCP answer with the status and content type it chose.
fn mcp_response(reply: crate::mcp::Reply) -> Response {
    let mut response = Response::new(Body::from(reply.body));
    *response.status_mut() = reply.status;
    if let Some(content_type) = reply.content_type {
        if let Ok(value) = HeaderValue::from_str(content_type) {
            response.headers_mut().insert(header::CONTENT_TYPE, value);
        }
    }
    response
}

async fn ws_upgrade(
    upgrade: WebSocketUpgrade,
    State(state): State<Arc<DaemonState>>,
) -> impl IntoResponse {
    ws::configure(upgrade).on_upgrade(move |socket| ws::handle(socket, state))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    signal.recv().await;
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot listen for SIGTERM");
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    tracing::info!("shutdown requested");
}

#[cfg(test)]
mod tests {
    use super::is_loopback_peer;

    fn peer(address: &str) -> std::net::SocketAddr {
        address.parse().expect("a socket address")
    }

    #[test]
    fn the_activity_route_only_accepts_a_loopback_peer() {
        assert!(is_loopback_peer(peer("127.0.0.1:5000")));
        assert!(is_loopback_peer(peer("[::1]:5000")));
        assert!(is_loopback_peer(peer("[::ffff:127.0.0.1]:5000")));
        assert!(!is_loopback_peer(peer("192.0.2.7:5000")));
        assert!(!is_loopback_peer(peer("[2001:db8::1]:5000")));
    }
}
