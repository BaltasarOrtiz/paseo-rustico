//! Conversation history read from a provider's own files.
//!
//! Upstream keeps no timeline file of its own: it replays the provider's session transcript into
//! the timeline each time an agent loads. This module does the same, read-only.

pub mod claude;
pub mod projection;

use paseo_proto::timeline::TimelineItem;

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
