//! Conversation history read from a provider's own files.
//!
//! Upstream keeps no timeline file of its own: it replays the provider's session transcript into
//! the timeline each time an agent loads. This module does the same, read-only.

pub mod claude;
pub mod projection;

use std::sync::{Arc, PoisonError};

use paseo_model::agent::StoredAgent;
use paseo_proto::timeline::TimelineItem;

use crate::state::{CachedTimeline, DaemonState};
use projection::{project, Projection};

/// The conversation of one agent, projected into the entries the app shows.
///
/// Only Claude Code agents have a transcript to read. Every other agent, an agent without a
/// session, a missing file and an unreadable file all give an empty timeline, never an error:
/// the agent still opens. A projection is kept until the transcript's size or modification time
/// changes.
#[must_use]
pub fn projection_for(state: &DaemonState, agent: &StoredAgent) -> Arc<Projection> {
    let empty = || Arc::new(project(&agent.provider, &[]));
    if agent.provider != "claude" {
        return empty();
    }
    let (Some(persistence), Some(config_dir)) = (
        agent.persistence.as_ref(),
        state.claude_config_dir.as_deref(),
    ) else {
        return empty();
    };
    let Some(path) = claude::transcript_path(config_dir, &agent.cwd, &persistence.session_id)
    else {
        return empty();
    };
    let Ok(metadata) = std::fs::metadata(&path) else {
        return empty();
    };
    let (len, modified) = (metadata.len(), metadata.modified().ok());
    let key = path.to_string_lossy().into_owned();

    let mut cache = state
        .timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(cached) = cache.get(&key) {
        if cached.len == len && cached.modified == modified {
            return Arc::clone(&cached.projection);
        }
    }

    let Ok(bytes) = std::fs::read(&path) else {
        return empty();
    };
    let raw = String::from_utf8_lossy(&bytes);
    let rows: Vec<SourceRow> = claude::convert_transcript(&raw, &agent.updated_at)
        .into_iter()
        .zip(1_u64..)
        .map(|((timestamp, item), seq)| SourceRow {
            seq,
            timestamp,
            item,
        })
        .collect();
    let projection = Arc::new(project(&agent.provider, &rows));
    cache.insert(
        key,
        CachedTimeline {
            len,
            modified,
            projection: Arc::clone(&projection),
        },
    );
    projection
}

/// One item of the flat, ordered conversation, before it is projected into entries.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceRow {
    /// 1-based position in the flat list.
    pub seq: u64,
    /// When it happened, ISO-8601.
    pub timestamp: String,
    /// The row.
    pub item: TimelineItem,
}
