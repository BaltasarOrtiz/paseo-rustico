//! Telling the app that an agent needs the human.
//!
//! One message per transition into a state that needs somebody: a turn that completes, a turn that
//! fails, and a tool permission question. It travels on the push feed, so every connected socket
//! sees it without holding a subscription — the same feed permission questions use.
//!
//! This daemon tracks neither presence nor focus, so it cannot elect a single client to raise the
//! operating-system notification. It says `shouldNotify: true` on every copy and lets each client
//! apply its own gate.

use std::sync::Arc;

use paseo_model::agent::{AttentionReason, StoredAgent};
use paseo_proto::attention::{
    AgentAttentionNotification, AgentAttentionNotificationData, AgentAttentionRequiredMessage,
    AgentAttentionRequiredPayload, AgentIds, ClearAgentAttentionPayload,
    ClearAgentAttentionResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::records;
use crate::state::DaemonState;

/// The notification text of one reason: the title the app shows and the body it falls back to.
fn notification_text(reason: AttentionReason) -> (&'static str, &'static str) {
    match reason {
        AttentionReason::Permission => ("Agent needs permission", "Permission requested."),
        AttentionReason::Error => ("Agent needs attention", "Encountered an error."),
        AttentionReason::Finished => ("Agent finished", "Finished working."),
    }
}

/// The notification for one transition, or `None` when the agent's workspace is unknown.
///
/// A client that reads a payload without `data.workspaceId` discards it and writes its own, so an
/// unresolvable workspace is left out rather than sent unusable.
fn notification(
    state: &DaemonState,
    agent: &StoredAgent,
    reason: AttentionReason,
) -> Option<AgentAttentionNotification> {
    let workspace_id = agent.workspace_id.clone()?;
    let (title, body) = notification_text(reason);
    Some(AgentAttentionNotification {
        title: title.to_string(),
        body: body.to_string(),
        data: AgentAttentionNotificationData {
            server_id: state.server_id.clone(),
            workspace_id: Some(workspace_id),
            agent_id: agent.id.clone(),
            reason,
        },
    })
}

/// Announces that `agent` entered the attention state of `reason` at `timestamp`.
///
/// `timestamp` is the value already written to the record's `attentionTimestamp`, so the message
/// and the snapshot agree on when it happened.
pub fn announce(
    state: &DaemonState,
    agent: &StoredAgent,
    reason: AttentionReason,
    timestamp: &str,
) {
    let message = AgentAttentionRequiredMessage {
        payload: AgentAttentionRequiredPayload {
            // This daemon owns no subscriptions, and the field is optional.
            subscription_id: None,
            agent_id: agent.id.clone(),
            reason,
            timestamp: timestamp.to_string(),
            should_notify: true,
            notification: notification(state, agent, reason),
        },
    };
    // Nobody connected is fine.
    let _ = state
        .push_events
        .send(SessionMessage::Known(KnownMessage::AgentAttentionRequired(
            message,
        )));
}

/// Answers one `clear_agent_attention`, or `None` when the message is not one.
///
/// The app forgets the attention state of one agent or several. An unknown id is skipped, an
/// archived agent is left alone, and a request without a `requestId` is not answered at all: a
/// payload nobody can correlate would be a stray frame.
pub async fn serve(state: &Arc<DaemonState>, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::ClearAgentAttention(request)) = message else {
        return None;
    };
    let ids: Vec<String> = match &request.agent_id {
        AgentIds::One(id) => vec![id.clone()],
        AgentIds::Many(ids) => ids.clone(),
    };
    for id in &ids {
        clear(state, id).await;
    }
    // Upstream clears unconditionally and only suppresses the answer when nothing can correlate it.
    let request_id = request.request_id.clone()?;
    Some(SessionMessage::Known(
        KnownMessage::ClearAgentAttentionResponse(ClearAgentAttentionResponse {
            payload: ClearAgentAttentionPayload {
                request_id,
                agent_id: request.agent_id.clone(),
                // The app discards the refreshed snapshots, so none are built.
                agents: Vec::new(),
            },
        }),
    ))
}

/// Clears the attention of one stored agent, skipping an unknown or archived one.
async fn clear(state: &Arc<DaemonState>, agent_id: &str) {
    let Some(agent) = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
    else {
        return;
    };
    // Upstream no-ops an archived agent.
    if agent.archived_at.is_some() {
        return;
    }
    // A failed write is logged by `update_agent`, which still replaces the in-memory record.
    let _ = records::update_agent(state, agent_id, |agent| {
        agent.requires_attention = false;
        agent.attention_reason = None;
        agent.attention_timestamp = None;
    })
    .await;
}
