//! The workspace label list.
//!
//! The catalog is a file the daemon only reads: `PASEO_HOME/projects/workspace-labels.json`, an array
//! of `{name, color}`. Nothing here mutates labels, so the sync sequence never advances and a
//! subscription would have nothing to deliver; it is answered, and not registered.

use std::sync::OnceLock;

use paseo_proto::labels::{
    LabelDefinition, LabelSync, WorkspaceLabelListPayload, WorkspaceLabelListRequest,
    WorkspaceLabelListResponse, LABEL_COLORS,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::state::DaemonState;

/// Names this run of the sequence, so a client can tell a restart from a quiet catalog.
fn generation() -> &'static str {
    static GENERATION: OnceLock<String> = OnceLock::new();
    GENERATION.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Answers one `workspace.label.list.request`.
pub async fn list(state: &DaemonState, request: &WorkspaceLabelListRequest) -> SessionMessage {
    let labels = read_catalog(state).await;
    let subscription_id = request.subscribe.as_ref().map(|subscribe| {
        subscribe
            .subscription_id
            .clone()
            .unwrap_or_else(|| format!("labels-{}", uuid::Uuid::new_v4()))
    });
    SessionMessage::Known(KnownMessage::WorkspaceLabelListResponse(Box::new(
        WorkspaceLabelListResponse {
            payload: WorkspaceLabelListPayload {
                request_id: request.request_id.clone(),
                subscription_id,
                labels,
                sync: LabelSync {
                    mode: "snapshot".to_string(),
                    generation: generation().to_string(),
                    head_seq: 0,
                    removals: Vec::new(),
                },
            },
        },
    )))
}

/// The catalog on disk. A missing or unreadable file is an empty catalog, and an entry that is not a
/// name with one of the ten colors is dropped: a color nobody chose would be a guess.
async fn read_catalog(state: &DaemonState) -> Vec<LabelDefinition> {
    let Some(directory) = state
        .home
        .projects_path()
        .parent()
        .map(std::path::Path::to_path_buf)
    else {
        return Vec::new();
    };
    let Ok(text) = tokio::fs::read_to_string(directory.join("workspace-labels.json")).await else {
        return Vec::new();
    };
    let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&text) else {
        tracing::warn!("the workspace label catalog is not a JSON array; serving none");
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let name = entry.get("name")?.as_str()?;
            let color = entry.get("color")?.as_str()?;
            LABEL_COLORS.contains(&color).then(|| LabelDefinition {
                name: name.to_string(),
                color: color.to_string(),
            })
        })
        .collect()
}
