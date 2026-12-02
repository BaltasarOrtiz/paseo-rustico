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
}

impl GitState {
    /// Points the surface at a workspace and asks for its status and its checks.
    pub fn refresh(&mut self, cwd: &str) -> Vec<ClientCommand> {
        self.cwd = Some(cwd.to_string());
        self.status = GitStatus::Loading;
        self.pr = None;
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
        let (cwd, error) = match &payload {
            CheckoutStatusPayload::Git(git) => (git.cwd.as_str(), git.error.as_ref()),
            CheckoutStatusPayload::NotGit(not) => (not.cwd.as_str(), not.error.as_ref()),
        };
        if Some(cwd) != self.cwd.as_deref() {
            return;
        }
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
        if Some(payload.cwd.as_str()) != self.cwd.as_deref() {
            return;
        }
        self.pr = Some(payload);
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
