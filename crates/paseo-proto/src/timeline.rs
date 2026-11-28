//! The agent timeline: the subscription and the paged fetch.
//!
//! Upstream rebuilds a timeline from the provider's own history and keeps it in memory, so a
//! row has no on-disk shape here. Until that history is read, every page is empty.

use serde::{Deserialize, Serialize};

use crate::agents::AgentSnapshot;

/// A position in one timeline: the epoch it was read in and a row sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineCursor {
    /// Identifies one load of the timeline. A cursor from another epoch is stale.
    pub epoch: String,
    /// The row sequence.
    pub seq: u64,
}

/// Which way a page reads from its cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineDirection {
    /// The newest rows.
    Tail,
    /// Rows older than the cursor.
    Before,
    /// Rows newer than the cursor.
    After,
}

/// `agent.timeline.set_subscription.request`.
///
/// `cursors` is only sent when `timelineFreshnessCheck` is claimed, which it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimelineSubscriptionRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agents whose live stream the socket wants.
    pub agent_ids: Vec<String>,
}

/// `agent.timeline.set_subscription.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTimelineSubscriptionResponse {
    /// The response body.
    pub payload: SetTimelineSubscriptionPayload,
}

/// The body of the subscription answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimelineSubscriptionPayload {
    /// The agents now subscribed.
    pub agent_ids: Vec<String>,
    /// Echo of the request id.
    pub request_id: String,
}

impl SetTimelineSubscriptionResponse {
    /// Echoes a subscription request.
    #[must_use]
    pub fn echo(request: &SetTimelineSubscriptionRequest) -> Self {
        Self {
            payload: SetTimelineSubscriptionPayload {
                agent_ids: request.agent_ids.clone(),
                request_id: request.request_id.clone(),
            },
        }
    }
}

/// `fetch_agent_timeline_request`. Fields the daemon does not act on are tolerated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentTimelineRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent whose timeline is wanted.
    pub agent_id: String,
    /// Defaults to `after` with a cursor and `tail` without.
    #[serde(default)]
    pub direction: Option<TimelineDirection>,
    /// Where the page starts, when paging.
    #[serde(default)]
    pub cursor: Option<TimelineCursor>,
    /// Echoed back when the request set it.
    #[serde(default)]
    pub merge_window: Option<bool>,
}

/// The row-sequence window of a timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineWindow {
    /// First sequence held, 0 when empty.
    pub min_seq: u64,
    /// Last sequence held, 0 when empty.
    pub max_seq: u64,
    /// The sequence the next row takes.
    pub next_seq: u64,
}

/// `fetch_agent_timeline_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchAgentTimelineResponse {
    /// The response body.
    pub payload: FetchAgentTimelinePayload,
}

/// The body of a `fetch_agent_timeline_response`. Every field but `mergeWindow` is required.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // the wire shape is fixed by the upstream schema
pub struct FetchAgentTimelinePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agent id.
    pub agent_id: String,
    /// The agent, `null` when it is unknown.
    pub agent: Option<Box<AgentSnapshot>>,
    /// The direction actually served.
    pub direction: TimelineDirection,
    /// Always `projected`.
    pub projection: String,
    /// Identifies this load of the timeline. Empty on failure.
    pub epoch: String,
    /// The client must drop what it holds and use this page.
    pub reset: bool,
    /// The request cursor belonged to another epoch.
    pub stale_cursor: bool,
    /// The request cursor fell behind the rows still held.
    pub gap: bool,
    /// The sequence window.
    pub window: TimelineWindow,
    /// Where this page starts, `null` when it is empty.
    pub start_cursor: Option<TimelineCursor>,
    /// Where this page ends, `null` when it is empty.
    pub end_cursor: Option<TimelineCursor>,
    /// Rows exist before this page.
    pub has_older: bool,
    /// Rows exist after this page.
    pub has_newer: bool,
    /// Echo of the request's `mergeWindow`, omitted when it was not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_window: Option<bool>,
    /// The rows. Empty until provider history is read.
    pub entries: Vec<serde_json::Value>,
    /// A failure message, `null` on success.
    pub error: Option<String>,
}
