//! One comparison's state: the request, its frames and the files `rune_kit` renders.

use paseo_proto::diff::DiffEndpoint;
use paseo_proto::diff_frame::DiffErrorCode;

use crate::data::client::ClientCommand;
use crate::data::diff::{Assembler, DiffEvent, Revision};

/// What the diff pane is showing.
#[derive(Debug, Clone, Default)]
pub enum DiffUpdate {
    /// No comparison is open.
    #[default]
    Idle,
    /// The subscription or the first revision is in flight.
    Loading,
    /// A revision was parsed.
    Ready {
        /// The files in summary order.
        files: Vec<rune_kit::diff::FileDiff>,
        /// Whether a cap cut the comparison short.
        too_large: bool,
        /// Paths whose patch was left out.
        omitted: Vec<String>,
    },
    /// The comparison could not start or continue.
    Failed {
        /// The daemon's code.
        code: DiffErrorCode,
        /// Its message, shown unchanged.
        message: String,
    },
}

/// One comparison: the two endpoints and the two flags the daemon takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compare {
    /// The old side.
    pub base: DiffEndpoint,
    /// The new side.
    pub head: DiffEndpoint,
    /// Compare from the merge base of the two sides instead of from the base itself.
    pub merge_base: bool,
    /// Ignore whitespace changes.
    pub ignore_whitespace: bool,
}

/// The `HEAD` revision the pane compares against by default.
fn head_rev() -> DiffEndpoint {
    DiffEndpoint::Rev {
        rev: String::from("HEAD"),
    }
}

/// One of the comparisons the toolbar offers, in the order it lists them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ComparePreset {
    /// `HEAD` against the working tree: the checkout's uncommitted work. The pane's first open.
    #[default]
    HeadWorktree,
    /// The index against the working tree: the unstaged changes only.
    IndexWorktree,
    /// `HEAD` against the index: the staged changes only.
    HeadIndex,
    /// The empty tree against the working tree: every tracked file as the checkout has it.
    EmptyWorktree,
}

impl ComparePreset {
    /// Every preset, in the order the toolbar lists them.
    pub const ALL: [Self; 4] = [
        Self::HeadWorktree,
        Self::IndexWorktree,
        Self::HeadIndex,
        Self::EmptyWorktree,
    ];

    /// The two endpoints this preset compares.
    #[must_use]
    pub fn endpoints(self) -> (DiffEndpoint, DiffEndpoint) {
        match self {
            Self::HeadWorktree => (head_rev(), DiffEndpoint::Worktree),
            Self::IndexWorktree => (DiffEndpoint::Index, DiffEndpoint::Worktree),
            Self::HeadIndex => (head_rev(), DiffEndpoint::Index),
            Self::EmptyWorktree => (DiffEndpoint::Empty, DiffEndpoint::Worktree),
        }
    }

    /// Whether `mergeBase` means anything for this preset.
    ///
    /// The daemon refuses the flag unless the *base* is a revision: `modern_diff.rs:117-125`
    /// answers `InvalidCompare` with "a merge base needs a revision as the base", so the pane
    /// never offers the toggle for a preset it would refuse.
    #[must_use]
    pub fn takes_merge_base(self) -> bool {
        matches!(self.endpoints().0, DiffEndpoint::Rev { .. })
    }
}

/// The comparison the user asked for: one preset and the two flags.
///
/// [`DiffState::close`] forgets the endpoints it subscribed, so the pane keeps the user's choice
/// here and rebuilds the request from it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompareSelection {
    preset: ComparePreset,
    merge_base: bool,
    ignore_whitespace: bool,
}

impl CompareSelection {
    /// The selected preset.
    #[must_use]
    pub fn preset(self) -> ComparePreset {
        self.preset
    }

    /// Whether the comparison reads from the merge base.
    #[must_use]
    pub fn merge_base(self) -> bool {
        self.merge_base
    }

    /// Whether the comparison ignores whitespace.
    #[must_use]
    pub fn ignore_whitespace(self) -> bool {
        self.ignore_whitespace
    }

    /// Whether the merge-base toggle applies to the selected preset.
    #[must_use]
    pub fn takes_merge_base(self) -> bool {
        self.preset.takes_merge_base()
    }

    /// Selects a preset, dropping a merge base the new preset cannot use.
    pub fn select(&mut self, preset: ComparePreset) {
        self.preset = preset;
        if !preset.takes_merge_base() {
            self.merge_base = false;
        }
    }

    /// Turns the merge base on or off, and reports whether it changed.
    ///
    /// Nothing happens while the preset's base is not a revision: the daemon would refuse the
    /// request, so there is no flag to turn on.
    pub fn toggle_merge_base(&mut self) -> bool {
        if !self.takes_merge_base() {
            return false;
        }
        self.merge_base = !self.merge_base;
        true
    }

    /// Turns whitespace ignoring on or off, and reports whether it changed.
    pub fn toggle_ignore_whitespace(&mut self) -> bool {
        self.ignore_whitespace = !self.ignore_whitespace;
        true
    }

    /// The comparison this selection asks for.
    #[must_use]
    pub fn compare(self) -> Compare {
        let (base, head) = self.preset.endpoints();
        Compare {
            base,
            head,
            merge_base: self.merge_base && self.takes_merge_base(),
            ignore_whitespace: self.ignore_whitespace,
        }
    }
}

/// The comparison the pane asked for, kept so a reconnect can ask for the same one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Opened {
    cwd: String,
    compare: Compare,
}

/// One open comparison.
#[derive(Debug, Clone, Default)]
pub struct DiffState {
    opened: Option<Opened>,
    subscription_id: Option<String>,
    slot: Option<u8>,
    revision: u64,
    assembler: Assembler,
    update: DiffUpdate,
    /// Requests still waiting for their `Subscribed` or `Refused` answer, newest last.
    subscribe_in_flight: u16,
    reconnect_needed: bool,
}

impl DiffState {
    /// Folds one diff event.
    pub fn apply(&mut self, event: DiffEvent) {
        match event {
            DiffEvent::Subscribed {
                subscription_id,
                slot,
            } => self.apply_subscribed(subscription_id, slot),
            DiffEvent::Refused { code, message, .. } => self.apply_refused(code, message),
            DiffEvent::Revision(revision) => self.apply_revision(revision),
        }
    }

    /// Opens a comparison, replacing whatever was open.
    pub fn open(
        &mut self,
        cwd: &str,
        base: DiffEndpoint,
        head: DiffEndpoint,
        ignore_whitespace: bool,
    ) -> Vec<ClientCommand> {
        self.open_compare(
            cwd,
            &Compare {
                base,
                head,
                merge_base: false,
                ignore_whitespace,
            },
        )
    }

    /// Opens one comparison from what the toolbar selected, replacing whatever was open.
    ///
    /// Selecting the same comparison again is the shell's decision to make (it keeps the
    /// selection); this method always releases the stream it held and asks again.
    pub fn open_compare(&mut self, cwd: &str, compare: &Compare) -> Vec<ClientCommand> {
        let mut commands = Vec::new();
        if let Some(subscription_id) = self.subscription_id.take() {
            commands.push(ClientCommand::UnsubscribeDiff { subscription_id });
        }
        self.opened = Some(Opened {
            cwd: cwd.to_string(),
            compare: compare.clone(),
        });
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.update = DiffUpdate::Loading;
        self.reconnect_needed = false;
        self.subscribe_in_flight = self.subscribe_in_flight.saturating_add(1);
        commands.push(ClientCommand::SubscribeDiff {
            cwd: cwd.to_string(),
            base: compare.base.clone(),
            head: compare.head.clone(),
            merge_base: compare.merge_base,
            ignore_whitespace: compare.ignore_whitespace,
        });
        commands
    }

    /// Records the stream the daemon started and the slot its frames will carry.
    ///
    /// Only the answer that finishes the last outstanding request is adopted: the user can pick
    /// another comparison while the first request is still in flight, and the earlier answer
    /// belongs to a comparison already replaced. The daemon drops that earlier stream with the
    /// socket that owns it (S9 item 13).
    pub fn apply_subscribed(&mut self, subscription_id: String, slot: u8) {
        if !self.adopt_answer() {
            return;
        }
        self.subscription_id = Some(subscription_id);
        self.slot = Some(slot);
        self.update = DiffUpdate::Loading;
    }

    /// Records a refusal of the last outstanding request.
    pub fn apply_refused(&mut self, code: DiffErrorCode, message: String) {
        if !self.adopt_answer() {
            return;
        }
        self.subscription_id = None;
        self.slot = None;
        self.update = DiffUpdate::Failed { code, message };
    }

    /// Counts one answer off and reports whether it is the last outstanding request's.
    ///
    /// `false` also covers an answer no request is waiting for, so anything a lost socket still
    /// owed is dropped.
    fn adopt_answer(&mut self) -> bool {
        if self.subscribe_in_flight == 0 {
            return false;
        }
        self.subscribe_in_flight -= 1;
        self.subscribe_in_flight == 0
    }

    /// Folds one complete revision, ignoring one older than the last completed.
    pub fn apply_revision(&mut self, revision: Revision) {
        if self.slot != Some(revision.slot) || revision.revision < self.revision {
            return;
        }
        self.revision = revision.revision;
        if let Some(error) = revision.error {
            self.update = DiffUpdate::Failed {
                code: error.code,
                message: error.message,
            };
            return;
        }
        let patch = crate::diff::patch::unified_patch(&revision.entries, &revision.bodies);
        self.update = DiffUpdate::Ready {
            files: rune_kit::diff::parse(&patch),
            too_large: revision.diff_too_large,
            omitted: revision.omitted,
        };
    }

    /// Releases the stream and forgets the comparison.
    ///
    /// The endpoints go too, so a later reconnect cannot re-subscribe a comparison the user
    /// closed and [`Self::invalidate`] finds nothing to reissue.
    pub fn close(&mut self) -> Vec<ClientCommand> {
        self.opened = None;
        self.update = DiffUpdate::Idle;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.subscribe_in_flight = 0;
        self.reconnect_needed = false;
        self.subscription_id
            .take()
            .map_or_else(Vec::new, |subscription_id| {
                vec![ClientCommand::UnsubscribeDiff { subscription_id }]
            })
    }

    /// Marks the stream and its slot stale after the socket that carried them went away.
    ///
    /// The parsed revision stays on screen; the slot and the revision counter start over so a
    /// frame from the lost socket cannot be assembled or merged.
    pub fn invalidate(&mut self) {
        self.subscription_id = None;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.subscribe_in_flight = 0;
        self.reconnect_needed = self.opened.is_some();
    }

    /// Whether the open comparison still has to be subscribed on a new socket.
    #[must_use]
    pub fn reconnect_needed(&self) -> bool {
        self.reconnect_needed
    }

    /// Subscribes the open comparison again, keeping what the pane shows.
    pub fn reissue(&mut self) -> Vec<ClientCommand> {
        if !self.reconnect_needed {
            return Vec::new();
        }
        let Some(Opened { cwd, compare }) = self.opened.clone() else {
            return Vec::new();
        };
        self.reconnect_needed = false;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.subscribe_in_flight = self.subscribe_in_flight.saturating_add(1);
        vec![ClientCommand::SubscribeDiff {
            cwd,
            base: compare.base,
            head: compare.head,
            merge_base: compare.merge_base,
            ignore_whitespace: compare.ignore_whitespace,
        }]
    }

    /// What the pane is showing.
    #[must_use]
    pub fn update(&self) -> &DiffUpdate {
        &self.update
    }

    /// The number of the last completed revision, `0` before the first one lands.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }
}

#[cfg(test)]
mod tests;
