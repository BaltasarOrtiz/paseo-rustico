//! Telling the app that an agent needs the human.
//!
//! One message per transition into a state that needs somebody: a turn that completes, a turn that
//! fails, and a tool permission question. It travels on the push feed, so every connected socket
//! sees it without holding a subscription — the same feed permission questions use.
//!
//! This daemon tracks neither presence nor focus, so it cannot elect a single client to raise the
//! operating-system notification. It says `shouldNotify: true` on every copy and lets each client
//! apply its own gate.

use paseo_model::agent::{AttentionReason, StoredAgent};
use paseo_proto::attention::{
    AgentAttentionNotification, AgentAttentionNotificationData, AgentAttentionRequiredMessage,
    AgentAttentionRequiredPayload,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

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
