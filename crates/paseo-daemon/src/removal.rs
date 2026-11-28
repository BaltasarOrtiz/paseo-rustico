//! Taking an agent out of the directory: archiving it, and deleting it.
//!
//! Archiving keeps the record and hides the agent from the directory; deleting removes the record.
//! Both cancel a turn in flight first, because an agent that keeps working under a change that
//! hides it would contradict its own snapshot.
//!
//! Neither operation invents state: the record gains exactly what upstream writes and nothing else.

use std::sync::Arc;

use paseo_model::agent::{AgentStatus, StoredAgent};
use paseo_proto::lifecycle::{
    AgentArchivedMessage, AgentArchivedPayload, AgentDeletedMessage, AgentDeletedPayload,
    ArchiveAgentRequest, DeleteAgentRequest,
};
use paseo_proto::rpc::{codes, RpcError};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::records::{discard_agent, update_agent};
use crate::runner::cancel_turn;
use crate::state::{now_rfc3339, DaemonState};

/// The `type` of the request an archive failure answers.
const ARCHIVE_REQUEST: &str = "archive_agent_request";

/// The `type` of the request a delete failure answers.
const DELETE_REQUEST: &str = "delete_agent_request";

/// How many characters of an RFC-3339 instant spell its calendar second.
const SECOND_WIDTH: usize = 19;

/// The calendar second of an instant, or `None` when the value is too short to have one.
///
/// Every writer here, upstream included, emits `YYYY-MM-DDTHH:MM:SS` followed by the fraction and
/// the offset, so the shared prefix compares as text and is the precision that matters.
fn second(value: &str) -> Option<&str> {
    let prefix = value.get(..SECOND_WIDTH)?;
    prefix.contains('T').then_some(prefix)
}

/// The record's new `updatedAt`: the later of the two instants, and the new one on a tie.
///
/// A client drops an update whose `updatedAt` is older than the one it holds, so archiving never
/// moves the record backwards. A value this function cannot read is replaced rather than kept.
fn updated_at_forward(current: &str, next: &str) -> String {
    match (second(current), second(next)) {
        (Some(current_second), Some(next_second)) if next_second < current_second => {
            current.to_string()
        }
        _ => next.to_string(),
    }
}

/// The status an archived record keeps: a turn that is not running is left alone.
fn archived_status(status: AgentStatus) -> AgentStatus {
    match status {
        AgentStatus::Initializing | AgentStatus::Running => AgentStatus::Idle,
        other => other,
    }
}

/// The failure an unknown agent is answered with: neither notice has a field for one.
fn not_found(request_id: &str, agent_id: &str, request_type: &str) -> SessionMessage {
    SessionMessage::rpc_error(
        RpcError::new(
            request_id,
            codes::HANDLER_ERROR,
            format!("Request failed: Agent not found: {agent_id}"),
        )
        .with_request_type(request_type),
    )
}

/// Whether the daemon knows this agent.
async fn known(state: &DaemonState, agent_id: &str) -> bool {
    state
        .agents
        .read()
        .await
        .iter()
        .any(|agent| agent.id == agent_id)
}

/// The record change an archive makes, applied to `agent` for the instant `now`.
fn archive_record(agent: &mut StoredAgent, now: &str) {
    // Re-archiving keeps the original instant: it is the one the app shows.
    if agent.archived_at.is_none() {
        agent.archived_at = Some(now.to_string());
    }
    agent.updated_at = updated_at_forward(&agent.updated_at, now);
    agent.last_status = archived_status(agent.last_status);
    agent.requires_attention = false;
    agent.attention_reason = None;
    agent.attention_timestamp = None;
}

/// Answers one `archive_agent_request`: cancels the turn, writes the archived record once and
/// answers with the instant the record kept.
pub async fn archive(state: &Arc<DaemonState>, request: &ArchiveAgentRequest) -> SessionMessage {
    let agent_id = request.agent_id.as_str();
    if !known(state, agent_id).await {
        return not_found(&request.request_id, agent_id, ARCHIVE_REQUEST);
    }
    cancel_turn(state, agent_id).await;

    let now = now_rfc3339();
    let updated = update_agent(state, agent_id, |agent| archive_record(agent, &now)).await;
    // The agent was checked a moment ago, so a miss means it was removed in between.
    let Some(archived) = updated else {
        return not_found(&request.request_id, agent_id, ARCHIVE_REQUEST);
    };
    let archived_at = archived.archived_at.unwrap_or(now);

    SessionMessage::Known(KnownMessage::AgentArchived(AgentArchivedMessage {
        payload: AgentArchivedPayload {
            agent_id: agent_id.to_string(),
            archived_at,
            request_id: request.request_id.clone(),
        },
    }))
}

/// Answers one `delete_agent_request`: cancels the turn, removes the agent's own record and answers
/// with the two ids the notice carries.
///
/// The record is the only thing removed. The provider's transcript under its own state directory,
/// the working directory and the repository are not this daemon's to delete, whatever the caller
/// assumes.
pub async fn delete(state: &Arc<DaemonState>, request: &DeleteAgentRequest) -> SessionMessage {
    let agent_id = request.agent_id.as_str();
    cancel_turn(state, agent_id).await;
    if !discard_agent(state, agent_id).await {
        // A mistyped id is refused rather than answered with a silent success.
        return not_found(&request.request_id, agent_id, DELETE_REQUEST);
    }
    SessionMessage::Known(KnownMessage::AgentDeleted(AgentDeletedMessage {
        payload: AgentDeletedPayload {
            agent_id: agent_id.to_string(),
            request_id: request.request_id.clone(),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calendar_second_is_read_from_the_prefix() {
        assert_eq!(
            second("2026-11-28T10:11:12.345Z"),
            Some("2026-11-28T10:11:12")
        );
        assert_eq!(second("2026-11-28T10:11:12Z"), Some("2026-11-28T10:11:12"));
        assert_eq!(second("2026-11-28"), None);
        assert_eq!(second("not a timestamp at all"), None);
    }

    #[test]
    fn a_later_second_moves_the_update_forward() {
        assert_eq!(
            updated_at_forward("2026-11-28T10:11:12Z", "2026-11-28T10:11:13.000Z"),
            "2026-11-28T10:11:13.000Z"
        );
    }

    #[test]
    fn an_earlier_second_keeps_the_value_the_client_holds() {
        assert_eq!(
            updated_at_forward("2026-11-28T10:11:13Z", "2026-11-28T10:11:12.900Z"),
            "2026-11-28T10:11:13Z"
        );
    }

    #[test]
    fn a_tie_keeps_the_new_value() {
        assert_eq!(
            updated_at_forward("2026-11-28T10:11:12.100Z", "2026-11-28T10:11:12.700Z"),
            "2026-11-28T10:11:12.700Z"
        );
    }

    #[test]
    fn a_value_it_cannot_read_is_replaced() {
        assert_eq!(
            updated_at_forward("yesterday", "2026-11-28T10:11:12Z"),
            "2026-11-28T10:11:12Z"
        );
    }

    #[test]
    fn only_a_busy_status_becomes_idle() {
        assert_eq!(archived_status(AgentStatus::Running), AgentStatus::Idle);
        assert_eq!(
            archived_status(AgentStatus::Initializing),
            AgentStatus::Idle
        );
        assert_eq!(archived_status(AgentStatus::Error), AgentStatus::Error);
        assert_eq!(archived_status(AgentStatus::Closed), AgentStatus::Closed);
        assert_eq!(archived_status(AgentStatus::Idle), AgentStatus::Idle);
    }
}
