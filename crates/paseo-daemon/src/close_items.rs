//! `close_items_request`: archive agents and close terminals in one call.
//!
//! The app closes several sidebar entries at once. Each item answers on its own: an agent is
//! archived through the same path `archive_agent_request` uses, and a failure or an unknown id is
//! left out of the payload instead of failing the whole request. This daemon owns no PTY, so every
//! requested terminal reports `success: false` and the app keeps whatever it showed.

use std::sync::Arc;

use paseo_proto::close_items::{
    CloseItemsPayload, CloseItemsResponse, ClosedAgent, ClosedTerminal,
};
use paseo_proto::lifecycle::ArchiveAgentRequest;
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::removal;
use crate::state::DaemonState;

/// Answers one `close_items_request`, or `None` when the message is not one.
///
/// The request always carries a `requestId`, so it is always answered.
pub async fn serve(state: &Arc<DaemonState>, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::CloseItemsRequest(request)) = message else {
        return None;
    };
    let mut agents = Vec::with_capacity(request.agent_ids.len());
    for agent_id in &request.agent_ids {
        if let Some(archived_at) = archive(state, agent_id, &request.request_id).await {
            agents.push(ClosedAgent {
                agent_id: agent_id.clone(),
                archived_at,
            });
        }
    }
    let terminals = request
        .terminal_ids
        .iter()
        .map(|terminal_id| ClosedTerminal {
            terminal_id: terminal_id.clone(),
            // There is no terminal worker: the honest answer is that it did not close.
            success: false,
        })
        .collect();
    Some(SessionMessage::Known(KnownMessage::CloseItemsResponse(
        CloseItemsResponse {
            payload: CloseItemsPayload {
                agents,
                terminals,
                request_id: request.request_id.clone(),
            },
        },
    )))
}

/// Archives one agent, answering the instant it kept; a failure or an unknown id answers `None`.
async fn archive(state: &Arc<DaemonState>, agent_id: &str, request_id: &str) -> Option<String> {
    let request = ArchiveAgentRequest {
        request_id: request_id.to_string(),
        agent_id: agent_id.to_string(),
    };
    match removal::archive(state, &request).await {
        SessionMessage::Known(KnownMessage::AgentArchived(message)) => {
            Some(message.payload.archived_at)
        }
        // A refusal is the agent's omission, never the whole request's failure.
        _ => None,
    }
}
