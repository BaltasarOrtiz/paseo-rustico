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

/// Everything read from one agent's transcript.
#[derive(Debug)]
pub struct TimelineSnapshot {
    /// Identifies this reading. It changes when the transcript stops being an extension of what
    /// was read before, which tells every client holding a cursor to start again.
    pub epoch: String,
    /// The flat conversation, in file order.
    pub rows: Vec<SourceRow>,
    /// The rows folded into the entries the app shows.
    pub projection: Projection,
}

impl TimelineSnapshot {
    /// A reading with no rows: an agent that has no transcript to read.
    #[must_use]
    pub fn empty(epoch: String, provider: &str) -> Self {
        Self {
            epoch,
            rows: Vec::new(),
            projection: project(provider, &[]),
        }
    }
}

/// The conversation of one agent.
///
/// Only Claude Code agents have a transcript to read. Every other agent, an agent without a
/// session, a missing file and an unreadable file all give an empty timeline, never an error:
/// the agent still opens. A snapshot is kept until the transcript's size or modification time
/// changes.
#[must_use]
pub fn snapshot_for(state: &DaemonState, agent: &StoredAgent) -> Arc<TimelineSnapshot> {
    let empty = || {
        Arc::new(TimelineSnapshot::empty(
            state.timeline_epoch.clone(),
            &agent.provider,
        ))
    };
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
    let previous = cache.get(&key);
    if let Some(cached) = previous {
        if cached.len == len && cached.modified == modified {
            return Arc::clone(&cached.snapshot);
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

    let epoch = match previous {
        None => state.timeline_epoch.clone(),
        Some(cached) if extends(&cached.snapshot.rows, &rows) => cached.snapshot.epoch.clone(),
        Some(_) => uuid::Uuid::new_v4().to_string(),
    };
    let snapshot = Arc::new(TimelineSnapshot {
        epoch,
        projection: project(&agent.provider, &rows),
        rows,
    });
    cache.insert(
        key,
        CachedTimeline {
            len,
            modified,
            snapshot: Arc::clone(&snapshot),
        },
    );
    snapshot
}

/// Whether `new` only adds rows to `old`. Comparing the last old row is enough to notice a
/// rewrite: Claude Code appends, so a changed or missing row means the file was replaced.
pub(crate) fn extends(old: &[SourceRow], new: &[SourceRow]) -> bool {
    match old.last() {
        None => true,
        Some(last) => new.get(old.len() - 1) == Some(last),
    }
}
