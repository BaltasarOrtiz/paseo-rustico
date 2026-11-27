//! Agents and their lifecycle.
//!
//! The daemon, not the provider, delimits turns. A provider may emit a terminal event for a
//! turn the daemon already settled, and that event is dropped rather than believed.

use serde::{Deserialize, Serialize};

/// The lifecycle state of one agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    /// The provider session is being created.
    #[default]
    Initializing,
    /// A live session, waiting for the next prompt.
    Idle,
    /// The provider is producing a turn.
    Running,
    /// The last attempt failed; the session is still attached.
    Error,
    /// Terminal. No live session.
    Closed,
}

impl AgentStatus {
    /// Whether the agent is doing work.
    #[must_use]
    pub const fn is_busy(self) -> bool {
        matches!(self, Self::Initializing | Self::Running)
    }

    /// Whether a prompt may be sent right now.
    #[must_use]
    pub const fn accepts_prompt(self) -> bool {
        matches!(self, Self::Idle | Self::Error)
    }
}

/// Why an agent wants attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttentionReason {
    /// The run finished.
    Finished,
    /// The run failed.
    Error,
}

impl AttentionReason {
    /// The reason implied by a terminal status.
    #[must_use]
    pub const fn for_status(status: AgentStatus) -> Option<Self> {
        match status {
            AgentStatus::Idle | AgentStatus::Closed => Some(Self::Finished),
            AgentStatus::Error => Some(Self::Error),
            AgentStatus::Initializing | AgentStatus::Running => None,
        }
    }
}

/// A provider identifier, e.g. `claude`, `codex`, `opencode`.
pub type ProviderId = String;

/// A summarized agent, as a directory listing shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSummary {
    /// Daemon-assigned identifier.
    pub id: String,
    /// Which provider drives it.
    pub provider: ProviderId,
    /// Owning workspace, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Working directory.
    pub cwd: String,
    /// Display title.
    #[serde(default)]
    pub title: String,
    /// Lifecycle state.
    pub status: AgentStatus,
    /// Whether the user should look at it.
    #[serde(default)]
    pub requires_attention: bool,
    /// Why, when they should.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<AttentionReason>,
    /// Creation timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Last activity timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_states_do_not_accept_prompts() {
        assert!(AgentStatus::Running.is_busy());
        assert!(!AgentStatus::Running.accepts_prompt());
        assert!(AgentStatus::Idle.accepts_prompt());
    }

    #[test]
    fn attention_reason_follows_terminal_status() {
        assert_eq!(
            AttentionReason::for_status(AgentStatus::Idle),
            Some(AttentionReason::Finished)
        );
        assert_eq!(AttentionReason::for_status(AgentStatus::Running), None);
    }

    #[test]
    fn status_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&AgentStatus::Idle).unwrap(),
            "\"idle\""
        );
    }
}
