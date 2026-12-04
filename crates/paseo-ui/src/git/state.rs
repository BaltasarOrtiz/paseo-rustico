//! One workspace's repository state: its status report and its pull request with its checks.
//!
//! Both answers carry their failure inside the payload
//! (`crates/paseo-proto/src/checkout.rs:26-33`), and the checks are part of the pull request status
//! (`checkout.rs:294-300`).

use paseo_proto::checkout::{CheckoutPrStatusPayload, CheckoutStatusGit, CheckoutStatusPayload};

use crate::data::client::ClientCommand;

/// What the git surface knows about the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GitStatus {
    /// Nothing was asked yet.
    #[default]
    Idle,
    /// The first status is in flight.
    Loading,
    /// A repository, with its branch and dirt.
    Repo(Box<CheckoutStatusGit>),
    /// A directory that is not a repository.
    NotRepo,
    /// The status could not be filled, and why.
    Failed(String),
}

/// One workspace's repository state.
#[derive(Debug, Clone, Default)]
pub struct GitState {
    cwd: Option<String>,
    status: GitStatus,
    pr: Option<CheckoutPrStatusPayload>,
    status_pending: bool,
    pr_pending: bool,
    reconnect_needed: bool,
}

impl GitState {
    /// Points the surface at a workspace and asks for its status and its checks.
    pub fn refresh(&mut self, cwd: &str) -> Vec<ClientCommand> {
        self.cwd = Some(cwd.to_string());
        self.status = GitStatus::Loading;
        self.pr = None;
        self.reconnect_needed = false;
        self.status_pending = true;
        self.pr_pending = true;
        vec![
            ClientCommand::CheckoutStatus {
                cwd: cwd.to_string(),
            },
            ClientCommand::CheckoutPrStatus {
                cwd: cwd.to_string(),
            },
        ]
    }

    /// Folds one `checkout_status_response`.
    pub fn apply_status(&mut self, payload: CheckoutStatusPayload) {
        if !self.status_pending {
            return;
        }
        let (cwd, error) = match &payload {
            CheckoutStatusPayload::Git(git) => (git.cwd.as_str(), git.error.as_ref()),
            CheckoutStatusPayload::NotGit(not) => (not.cwd.as_str(), not.error.as_ref()),
        };
        if Some(cwd) != self.cwd.as_deref() {
            return;
        }
        self.status_pending = false;
        if let Some(error) = error {
            self.status = GitStatus::Failed(error.message.clone());
            return;
        }
        self.status = match payload {
            CheckoutStatusPayload::Git(git) => GitStatus::Repo(Box::new(git)),
            CheckoutStatusPayload::NotGit(_) => GitStatus::NotRepo,
        };
    }

    /// Folds one `checkout_pr_status_response`.
    pub fn apply_pr(&mut self, payload: CheckoutPrStatusPayload) {
        if !self.pr_pending {
            return;
        }
        if Some(payload.cwd.as_str()) != self.cwd.as_deref() {
            return;
        }
        self.pr_pending = false;
        self.pr = Some(payload);
    }

    /// Marks both outstanding asks stale after the socket that carried them went away.
    ///
    /// The report and its checks stay on screen; nothing the lost socket still owed is merged.
    pub fn invalidate(&mut self) {
        self.status_pending = false;
        self.pr_pending = false;
        self.reconnect_needed = self.cwd.is_some();
    }

    /// Whether the workspace's status and checks still have to be asked for on a new socket.
    #[must_use]
    pub fn reconnect_needed(&self) -> bool {
        self.reconnect_needed
    }

    /// Asks for the status and the checks again, keeping the report visible.
    pub fn reissue(&mut self) -> Vec<ClientCommand> {
        if !self.reconnect_needed {
            return Vec::new();
        }
        self.reconnect_needed = false;
        let Some(cwd) = self.cwd.clone() else {
            return Vec::new();
        };
        self.status_pending = true;
        self.pr_pending = true;
        vec![
            ClientCommand::CheckoutStatus { cwd: cwd.clone() },
            ClientCommand::CheckoutPrStatus { cwd },
        ]
    }

    /// What the surface knows.
    #[must_use]
    pub fn status(&self) -> &GitStatus {
        &self.status
    }

    /// The pull request report, when one arrived.
    #[must_use]
    pub fn pr(&self) -> Option<&CheckoutPrStatusPayload> {
        self.pr.as_ref()
    }

    /// The checks the forge reported, empty when it reported none.
    #[must_use]
    pub fn checks(&self) -> &[paseo_proto::checkout::CheckoutPrCheck] {
        self.pr
            .as_ref()
            .and_then(|pr| pr.status.as_ref())
            .map_or(&[], |status| status.checks.as_slice())
    }
}

#[cfg(test)]
mod tests;
