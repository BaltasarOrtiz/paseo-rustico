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

/// One open comparison.
#[derive(Debug, Clone, Default)]
pub struct DiffState {
    cwd: Option<String>,
    base: Option<DiffEndpoint>,
    head: Option<DiffEndpoint>,
    ignore_whitespace: bool,
    subscription_id: Option<String>,
    slot: Option<u8>,
    revision: u64,
    assembler: Assembler,
    update: DiffUpdate,
    subscribe_pending: bool,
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
        let mut commands = Vec::new();
        if let Some(subscription_id) = self.subscription_id.take() {
            commands.push(ClientCommand::UnsubscribeDiff { subscription_id });
        }
        self.cwd = Some(cwd.to_string());
        self.base = Some(base.clone());
        self.head = Some(head.clone());
        self.ignore_whitespace = ignore_whitespace;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.update = DiffUpdate::Loading;
        self.reconnect_needed = false;
        self.subscribe_pending = true;
        commands.push(ClientCommand::SubscribeDiff {
            cwd: cwd.to_string(),
            base,
            head,
            merge_base: false,
            ignore_whitespace,
        });
        commands
    }

    /// Records the stream the daemon started and the slot its frames will carry.
    pub fn apply_subscribed(&mut self, subscription_id: String, slot: u8) {
        if !self.subscribe_pending {
            return;
        }
        self.subscribe_pending = false;
        self.subscription_id = Some(subscription_id);
        self.slot = Some(slot);
        self.update = DiffUpdate::Loading;
    }

    /// Records a refusal.
    pub fn apply_refused(&mut self, code: DiffErrorCode, message: String) {
        if !self.subscribe_pending {
            return;
        }
        self.subscribe_pending = false;
        self.subscription_id = None;
        self.slot = None;
        self.update = DiffUpdate::Failed { code, message };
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
        self.cwd = None;
        self.base = None;
        self.head = None;
        self.ignore_whitespace = false;
        self.update = DiffUpdate::Idle;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.subscribe_pending = false;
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
        self.subscribe_pending = false;
        self.reconnect_needed = self.cwd.is_some() && self.base.is_some() && self.head.is_some();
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
        let (Some(cwd), Some(base), Some(head)) =
            (self.cwd.clone(), self.base.clone(), self.head.clone())
        else {
            return Vec::new();
        };
        self.reconnect_needed = false;
        self.slot = None;
        self.revision = 0;
        self.assembler.clear();
        self.subscribe_pending = true;
        vec![ClientCommand::SubscribeDiff {
            cwd,
            base,
            head,
            merge_base: false,
            ignore_whitespace: self.ignore_whitespace,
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
