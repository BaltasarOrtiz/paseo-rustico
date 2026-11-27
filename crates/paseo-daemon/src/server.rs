//! Process lifecycle: bind, publish, serve.

use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use paseo_model::project::Project;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};

use crate::state::DaemonState;
use crate::ws;

/// How to start a daemon.
pub struct RunOptions {
    /// Where state lives.
    pub home: PaseoHome,
    /// Configuration, already loaded.
    pub config: DaemonConfig,
    /// Listen override from the command line, which wins over everything.
    pub listen: Option<String>,
}

/// Starts the daemon and serves until shutdown.
///
/// # Errors
/// Fails when the home cannot be prepared, the listen target is unsupported or the port cannot
/// be bound.
pub async fn run(options: RunOptions) -> anyhow::Result<()> {
    options.home.ensure()?;

    let listen = options.config.resolve_listen(options.listen.as_deref());
    if listen.contains("://") || listen.starts_with("\\\\.\\") {
        anyhow::bail!(
            "listen target {listen:?} is not supported yet; only tcp host:port is implemented"
        );
    }

    let listener = tokio::net::TcpListener::bind(&listen).await?;
    let bound = listener.local_addr()?.to_string();

    let state = DaemonState::new(options.home.clone(), options.config, bound.clone());
    load_projects(&state).await;

    let record = PidRecord {
        pid: std::process::id(),
        listen: bound.clone(),
        server_id: state.server_id.clone(),
        hostname: std::env::var("COMPUTERNAME").ok(),
        version: Some(state.version.clone()),
        started_at: Some(state.started_at.clone()),
        desktop_managed: state.config.desktop_managed,
    };
    record.write(&state.home.pid_path())?;

    tracing::info!(
        listen = %bound,
        server_id = %state.server_id,
        version = %state.version,
        "daemon listening"
    );

    let app = Router::new()
        .route("/api/health", get(health))
        .route("/api/status", get(status))
        .route(paseo_proto::WS_PATH, get(ws_upgrade))
        .with_state(state.clone());

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    PidRecord::remove(&state.home.pid_path())?;
    tracing::info!("daemon stopped");

    result.map_err(Into::into)
}

async fn load_projects(state: &Arc<DaemonState>) {
    let path = state.home.projects_path();
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return;
    };

    // Accept both the registry object and a bare array, so an existing home is readable either
    // way.
    let projects: Vec<Project> = serde_json::from_str::<Vec<Project>>(&raw).or_else(|_| {
        #[derive(serde::Deserialize)]
        struct Registry {
            #[serde(default)]
            projects: Vec<Project>,
        }
        serde_json::from_str::<Registry>(&raw).map(|registry| registry.projects)
    })
    .unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "ignoring an unreadable projects registry");
        Vec::new()
    });

    tracing::info!(count = projects.len(), "projects loaded");
    *state.projects.write().await = projects;
}

async fn health() -> impl IntoResponse {
    Json(serde_json::json!({ "status": "ok" }))
}

async fn status(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    Json(
        serde_json::to_value(state.server_info().await).unwrap_or_else(
            |_| serde_json::json!({ "status": "server_info", "serverId": state.server_id }),
        ),
    )
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<Arc<DaemonState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| ws::handle(socket, state))
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown requested");
}
