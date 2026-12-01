//! Terminal activity: what a terminal is doing, and who to tell when it wants the human.
//!
//! Upstream keeps one tracker per terminal and derives two things from it: the `activity` snapshot the
//! terminal directory carries, and one `terminal_attention_required` per transition that needs
//! somebody (`packages/server/src/terminal/activity/terminal-activity-tracker.ts:13-55`).

use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::terminal::{
    TerminalActivity, TerminalActivityState, TerminalAttentionPayload, TerminalAttentionReason,
    TerminalAttentionRequired,
};

use crate::state::DaemonState;
use crate::terminal::Terminal;

/// What one report did to a terminal's activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityChange {
    /// The snapshot did not move.
    Unchanged,
    /// The snapshot moved, without an attention reason.
    Changed,
    /// The snapshot moved into an attention state that deserves an announcement.
    Attention(TerminalAttentionReason),
}

/// One terminal's activity, following upstream's transition rules.
#[derive(Debug, Clone)]
pub struct ActivityTracker {
    state: Option<TerminalActivityState>,
    reason: Option<TerminalAttentionReason>,
    changed_at: i64,
}

impl Default for ActivityTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityTracker {
    /// A tracker that knows nothing yet, which is not the same as idle.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: None,
            reason: None,
            changed_at: now_millis(),
        }
    }

    /// Applies one reported state, with upstream's normalisation.
    pub fn set(&mut self, state: TerminalActivityState) -> ActivityChange {
        match state {
            // A hook's idle after work means the work finished.
            TerminalActivityState::Idle if self.state == Some(TerminalActivityState::Working) => {
                self.apply(
                    Some(TerminalActivityState::Idle),
                    Some(TerminalAttentionReason::Finished),
                )
            }
            // A second idle while the finish is still unacknowledged changes nothing.
            TerminalActivityState::Idle
                if self.reason == Some(TerminalAttentionReason::Finished) =>
            {
                ActivityChange::Unchanged
            }
            // attention resolves to an idle terminal with a reason.
            TerminalActivityState::Attention => self.apply(
                Some(TerminalActivityState::Idle),
                Some(TerminalAttentionReason::NeedsInput),
            ),
            other => self.apply(Some(other), None),
        }
    }

    /// Forgets a working state, as a user interrupt does. Never announces.
    pub fn interrupt(&mut self) -> bool {
        if self.state != Some(TerminalActivityState::Working) {
            return false;
        }
        self.apply(None, None) != ActivityChange::Unchanged
    }

    /// The snapshot the directory reports, absent while nothing is known.
    #[must_use]
    pub fn snapshot(&self) -> Option<TerminalActivity> {
        self.state.map(|state| TerminalActivity {
            state,
            attention_reason: self.reason,
            changed_at: self.changed_at,
        })
    }

    fn apply(
        &mut self,
        state: Option<TerminalActivityState>,
        reason: Option<TerminalAttentionReason>,
    ) -> ActivityChange {
        if self.state == state && self.reason == reason {
            return ActivityChange::Unchanged;
        }
        self.state = state;
        self.reason = reason;
        self.changed_at = now_millis();
        match reason {
            Some(reason) => ActivityChange::Attention(reason),
            None => ActivityChange::Changed,
        }
    }
}

/// The title upstream shows for a reason.
#[must_use]
pub fn title(reason: TerminalAttentionReason) -> &'static str {
    match reason {
        TerminalAttentionReason::Finished => "Terminal finished",
        TerminalAttentionReason::NeedsInput => "Terminal needs input",
    }
}

/// Announces that a terminal wants the human.
///
/// The copy rides the push feed, so every connected socket sees it; a socket that named the event
/// receives it tagged with its subscription id instead. `shouldNotify` is true on every copy
/// because this daemon tracks neither presence nor focus, exactly as agent attention does.
pub fn announce(state: &DaemonState, terminal: &Terminal, reason: TerminalAttentionReason) {
    let message = TerminalAttentionRequired {
        payload: TerminalAttentionPayload {
            subscription_id: None,
            server_id: Some(state.server_id.clone()),
            terminal_id: terminal.id().to_string(),
            cwd: terminal.cwd().to_string(),
            workspace_id: terminal.workspace_id().map(str::to_string),
            reason,
            title: title(reason).to_string(),
            body: terminal.name(),
            should_notify: true,
        },
    };
    // Nobody connected is fine.
    let _ = state.push_events.send(SessionMessage::Known(
        KnownMessage::TerminalAttentionRequired(message),
    ));
}

/// The URL a shell reports its activity to, built from the bound listen target the way upstream
/// does (`packages/server/src/server/bootstrap.ts:247-256`).
#[must_use]
pub fn activity_url(listen: &str) -> Option<String> {
    let (host, port) = listen.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    let host = match host {
        // A wildcard bind is not reachable from a hook; the loopback of the same family is
        // (`packages/server/src/server/bootstrap.ts:226-234`).
        "0.0.0.0" => "127.0.0.1",
        "::" | "[::]" => "[::1]",
        other => other,
    };
    Some(format!("http://{host}:{port}/api/terminal-activity"))
}

/// Epoch milliseconds, the unit upstream's changedAt uses.
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_tracker_reports_nothing() {
        assert_eq!(ActivityTracker::new().snapshot(), None);
    }

    #[test]
    fn work_then_idle_finishes() {
        let mut tracker = ActivityTracker::new();
        assert_eq!(
            tracker.set(TerminalActivityState::Working),
            ActivityChange::Changed
        );
        assert_eq!(
            tracker.set(TerminalActivityState::Idle),
            ActivityChange::Attention(TerminalAttentionReason::Finished)
        );
    }

    #[test]
    fn a_second_idle_while_finished_is_ignored() {
        let mut tracker = ActivityTracker::new();
        tracker.set(TerminalActivityState::Working);
        tracker.set(TerminalActivityState::Idle);
        assert_eq!(
            tracker.set(TerminalActivityState::Idle),
            ActivityChange::Unchanged
        );
    }

    #[test]
    fn attention_resolves_to_idle_with_needs_input() {
        let mut tracker = ActivityTracker::new();
        tracker.set(TerminalActivityState::Working);
        assert_eq!(
            tracker.set(TerminalActivityState::Attention),
            ActivityChange::Attention(TerminalAttentionReason::NeedsInput)
        );
        let snapshot = tracker.snapshot().expect("a snapshot");
        assert_eq!(snapshot.state, TerminalActivityState::Idle);
        assert_eq!(
            snapshot.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
    }

    #[test]
    fn work_then_work_is_unchanged() {
        let mut tracker = ActivityTracker::new();
        tracker.set(TerminalActivityState::Working);
        assert_eq!(
            tracker.set(TerminalActivityState::Working),
            ActivityChange::Unchanged
        );
    }

    #[test]
    fn an_interrupt_clears_a_working_terminal_and_nothing_else() {
        let mut tracker = ActivityTracker::new();
        assert!(!tracker.interrupt(), "nothing is working yet");
        tracker.set(TerminalActivityState::Working);
        assert!(tracker.interrupt());
        assert_eq!(tracker.snapshot(), None);
        assert!(!tracker.interrupt(), "a second interrupt changes nothing");
    }

    #[test]
    fn the_activity_url_names_the_route_and_resolves_a_wildcard_bind() {
        assert_eq!(
            activity_url("127.0.0.1:6767").as_deref(),
            Some("http://127.0.0.1:6767/api/terminal-activity")
        );
        assert_eq!(
            activity_url("0.0.0.0:6767").as_deref(),
            Some("http://127.0.0.1:6767/api/terminal-activity")
        );
        assert_eq!(
            activity_url("[::1]:6767").as_deref(),
            Some("http://[::1]:6767/api/terminal-activity")
        );
        assert_eq!(
            activity_url("[::]:6767").as_deref(),
            Some("http://[::1]:6767/api/terminal-activity"),
        );
        assert_eq!(activity_url("no-port"), None);
    }
}
