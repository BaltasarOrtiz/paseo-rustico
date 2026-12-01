//! Provider-owned subagents: their descriptors and the stream that updates them.
//!
//! A provider can run its own children without creating Paseo agents. Upstream announces them on a
//! message family of their own, `agent.provider_subagents.*`, and the client renders a subagent
//! track from it (`packages/protocol/src/messages.ts:5279-5425`, `packages/app/src/subagents/select.ts:145`).

use serde::{Deserialize, Serialize};

/// Where one provider-owned child stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSubagentStatus {
    /// The child is working.
    Running,
    /// The child finished.
    Completed,
    /// The child failed.
    Failed,
    /// The child was stopped.
    Canceled,
}

/// One provider-owned child, as the client's track renders it
/// (`packages/protocol/src/messages.ts:5279-5295`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSubagentDescriptor {
    /// The provider's id for the child.
    pub id: String,
    /// The Paseo agent that owns the child.
    pub parent_agent_id: String,
    /// The child's own provider parent, when it is not the Paseo agent itself
    /// (`packages/protocol/src/messages.ts:5282-5283`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_subagent_id: Option<String>,
    /// The provider that owns the child.
    pub provider: String,
    /// The child's display name, or none when the provider does not name it.
    pub title: Option<String>,
    /// The child's task, or none when it is unknown.
    pub description: Option<String>,
    /// Where the child stands.
    pub status: ProviderSubagentStatus,
    /// When this daemon first saw it.
    pub created_at: String,
    /// When the descriptor last changed.
    pub updated_at: String,
    /// The tool call the client pairs the child with.
    pub tool_call_id: Option<String>,
    /// The directory the child works in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Provider-owned display text. Clients must not parse it
    /// (`packages/protocol/src/messages.ts:5292-5294`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
}

/// `agent.provider_subagents.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSubagentListRequest {
    /// The Paseo agent whose children are wanted.
    pub parent_agent_id: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `agent.provider_subagents.list.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSubagentListResponse {
    /// The answer body.
    pub payload: ProviderSubagentListPayload,
}

/// The body of a `list.response` (`packages/protocol/src/messages.ts:5302-5310`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSubagentListPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The agent that was asked about.
    pub parent_agent_id: String,
    /// Its children, oldest first.
    pub subagents: Vec<ProviderSubagentDescriptor>,
    /// A failure message, empty on success.
    pub error: Option<String>,
}

/// `agent.provider_subagents.update`, pushed through `session.events.set_subscription`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSubagentUpdate {
    /// The update body.
    pub payload: ProviderSubagentUpdatePayload,
}

/// One update of the provider-subagent stream
/// (`packages/protocol/src/messages.ts:5399-5425`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderSubagentUpdatePayload {
    /// A child appeared or changed.
    #[serde(rename_all = "camelCase")]
    Upsert {
        /// The subscription the event reached, on an owned socket.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        /// The child's new state.
        subagent: Box<ProviderSubagentDescriptor>,
    },
    /// A child disappeared.
    #[serde(rename_all = "camelCase")]
    Remove {
        /// The subscription the event reached, on an owned socket.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        /// The agent that owned it.
        parent_agent_id: String,
        /// The child that is gone.
        subagent_id: String,
    },
}

impl ProviderSubagentUpdatePayload {
    /// Addresses a copy of this update to one owned subscription.
    pub fn set_subscription(&mut self, id: Option<String>) {
        match self {
            Self::Upsert {
                subscription_id, ..
            }
            | Self::Remove {
                subscription_id, ..
            } => *subscription_id = id,
        }
    }
}

/// `agent.provider_subagents.timeline.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSubagentTimelineRequest {
    /// The agent that owns the child.
    pub parent_agent_id: String,
    /// The child whose conversation is wanted.
    pub subagent_id: String,
    /// Correlates the answer.
    pub request_id: String,
    /// Which way to page, defaulting to the tail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<crate::timeline::TimelineDirection>,
    /// The cursor the client holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<crate::timeline::TimelineCursor>,
    /// How many rows to serve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn descriptor() -> ProviderSubagentDescriptor {
        ProviderSubagentDescriptor {
            id: "child-1".into(),
            parent_agent_id: "agt_1".into(),
            parent_subagent_id: None,
            provider: "codex".into(),
            title: Some("Research".into()),
            description: None,
            status: ProviderSubagentStatus::Running,
            created_at: "2026-01-02T03:04:05Z".into(),
            updated_at: "2026-01-02T03:04:06Z".into(),
            tool_call_id: Some("call-1".into()),
            cwd: None,
            subtitle: None,
        }
    }

    #[test]
    fn a_descriptor_reads_the_camel_case_shape() {
        let value = json!({
            "id": "child-1",
            "parentAgentId": "agt_1",
            "provider": "codex",
            "title": "Research",
            "description": null,
            "status": "running",
            "createdAt": "2026-01-02T03:04:05Z",
            "updatedAt": "2026-01-02T03:04:06Z",
            "toolCallId": "call-1"
        });
        assert_eq!(
            serde_json::from_value::<ProviderSubagentDescriptor>(value).unwrap(),
            descriptor()
        );
    }

    #[test]
    fn an_absent_optional_field_is_not_written() {
        let value = serde_json::to_value(descriptor()).unwrap();
        assert_eq!(value.get("parentSubagentId"), None);
        assert_eq!(value.get("cwd"), None);
        assert_eq!(value.get("subtitle"), None);
        assert_eq!(value["description"], json!(null));
        assert_eq!(value["toolCallId"], json!("call-1"));
    }

    #[test]
    fn an_update_is_tagged_by_kind_and_can_be_addressed() {
        let mut update = ProviderSubagentUpdatePayload::Upsert {
            subscription_id: None,
            subagent: Box::new(descriptor()),
        };
        let value = serde_json::to_value(&update).unwrap();
        assert_eq!(value["kind"], json!("upsert"));
        assert_eq!(value["subagent"]["id"], json!("child-1"));

        update.set_subscription(Some("sub-1".into()));
        assert_eq!(
            serde_json::to_value(&update).unwrap()["subscriptionId"],
            json!("sub-1")
        );

        let remove = ProviderSubagentUpdatePayload::Remove {
            subscription_id: None,
            parent_agent_id: "agt_1".into(),
            subagent_id: "child-1".into(),
        };
        let value = serde_json::to_value(&remove).unwrap();
        assert_eq!(value["kind"], json!("remove"));
        assert_eq!(value["parentAgentId"], json!("agt_1"));
        assert_eq!(value["subagentId"], json!("child-1"));
        assert_eq!(value.get("subscriptionId"), None);
    }

    #[test]
    fn the_timeline_request_reads_its_optional_paging() {
        let request: ProviderSubagentTimelineRequest = serde_json::from_value(json!({
            "parentAgentId": "agt_1",
            "subagentId": "child-1",
            "requestId": "r"
        }))
        .unwrap();
        assert_eq!(request.direction, None);
        assert_eq!(request.limit, None);
        assert_eq!(request.request_id, "r");
    }
}
