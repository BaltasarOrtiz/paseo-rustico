use paseo_proto::checkout::{
    AheadBehind, CheckoutPrCheck, CheckoutPrStatus, CheckoutPrStatusPayload, CheckoutStatusGit,
    CheckoutStatusPayload, ForgeAuthState, ForgeMergeable,
};

use super::{GitState, GitStatus};
use crate::data::client::ClientCommand;

fn git_status(cwd: &str, branch: &str) -> CheckoutStatusPayload {
    CheckoutStatusPayload::Git(CheckoutStatusGit {
        cwd: cwd.to_string(),
        request_id: "checkout-status-1".to_string(),
        error: None,
        is_git: true,
        is_paseo_owned_worktree: false,
        repo_root: cwd.to_string(),
        current_branch: Some(branch.to_string()),
        is_dirty: true,
        base_ref: Some("main".to_string()),
        ahead_behind: Some(AheadBehind {
            ahead: 1,
            behind: 2,
        }),
        ahead_of_origin: Some(1),
        behind_of_origin: Some(2),
        has_remote: true,
        remote_url: Some("https://example.invalid/x.git".to_string()),
        forge_web: None,
    })
}

fn pr_status(cwd: &str, request_id: &str) -> CheckoutPrStatusPayload {
    CheckoutPrStatusPayload {
        cwd: cwd.to_string(),
        status: Some(CheckoutPrStatus {
            forge: Some("github".to_string()),
            project_path: Some("owner/name".to_string()),
            number: Some(7),
            url: "https://example.invalid/pr/7".to_string(),
            title: "A pull request".to_string(),
            state: "open".to_string(),
            base_ref_name: "main".to_string(),
            head_ref_name: "feature".to_string(),
            is_merged: false,
            is_draft: false,
            mergeable: ForgeMergeable::Unknown,
            checks: vec![
                CheckoutPrCheck {
                    name: "build".to_string(),
                    status: "success".to_string(),
                    url: None,
                },
                CheckoutPrCheck {
                    name: "test".to_string(),
                    status: "pending".to_string(),
                    url: Some("https://example.invalid/check/2".to_string()),
                },
            ],
            checks_status: "pending".to_string(),
            review_decision: None,
            repo_owner: Some("owner".to_string()),
            repo_name: Some("name".to_string()),
        }),
        github_features_enabled: true,
        auth_state: ForgeAuthState::Authenticated,
        forge: Some("github".to_string()),
        error: None,
        request_id: request_id.to_string(),
    }
}

#[test]
fn refreshing_asks_for_status_and_checks() {
    let mut state = GitState::default();
    let commands = state.refresh("H:/w");
    assert_eq!(commands.len(), 2);
    assert!(matches!(commands[0], ClientCommand::CheckoutStatus { .. }));
    assert!(matches!(
        commands[1],
        ClientCommand::CheckoutPrStatus { .. }
    ));
    assert_eq!(state.status(), &GitStatus::Loading);
}

#[test]
fn a_repository_status_carries_its_branch_and_dirt() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.apply_status(git_status("H:/w", "master"));
    let GitStatus::Repo(git) = state.status() else {
        panic!("the workspace is a repository");
    };
    assert_eq!(git.current_branch.as_deref(), Some("master"));
    assert!(git.is_dirty);
    assert_eq!(
        git.ahead_behind,
        Some(AheadBehind {
            ahead: 1,
            behind: 2
        })
    );
}

#[test]
fn a_directory_that_is_not_a_repository_is_reported_as_such() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.apply_status(CheckoutStatusPayload::NotGit(
        paseo_proto::checkout::CheckoutStatusNotGit {
            cwd: "H:/w".to_string(),
            request_id: "checkout-status-1".to_string(),
            error: None,
            is_git: false,
            is_paseo_owned_worktree: false,
            repo_root: None,
            current_branch: None,
            is_dirty: None,
            base_ref: None,
            ahead_behind: None,
            ahead_of_origin: None,
            behind_of_origin: None,
            has_remote: false,
            remote_url: None,
            forge_web: None,
        },
    ));
    assert_eq!(state.status(), &GitStatus::NotRepo);
}

#[test]
fn a_status_for_another_directory_is_ignored() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.apply_status(git_status("H:/other", "master"));
    assert_eq!(state.status(), &GitStatus::Loading);
}

#[test]
fn the_checks_of_the_pull_request_are_exposed() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.apply_pr(pr_status("H:/w", "checkout-pr-1"));
    let checks = state.checks();
    assert_eq!(checks.len(), 2);
    assert_eq!(checks[1].name, "test");
    assert_eq!(state.pr().map(|pr| pr.github_features_enabled), Some(true));
}

#[test]
fn two_refresh_pairs_in_flight_adopt_the_last_answers() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.refresh("H:/w");

    state.apply_status(git_status("H:/w", "older"));
    assert_eq!(
        state.status(),
        &GitStatus::Loading,
        "the earlier of two status answers is not adopted"
    );
    state.apply_pr(pr_status("H:/w", "checkout-pr-older"));
    assert_eq!(state.pr(), None, "the earlier checks answer is not adopted");

    state.apply_status(git_status("H:/w", "newer"));
    let GitStatus::Repo(git) = state.status() else {
        panic!("the last status answer is adopted");
    };
    assert_eq!(git.current_branch.as_deref(), Some("newer"));
    state.apply_pr(pr_status("H:/w", "checkout-pr-newer"));
    assert_eq!(
        state.pr().map(|pr| pr.request_id.as_str()),
        Some("checkout-pr-newer"),
        "the last checks answer is the one the surface shows"
    );
}

#[test]
fn a_connection_loss_drops_the_pending_answers_and_keeps_the_report() {
    let mut state = GitState::default();
    state.refresh("H:/w");
    state.apply_status(git_status("H:/w", "main"));
    state.apply_pr(pr_status("H:/w", "checkout-pr-1"));

    state.invalidate();
    assert!(state.reconnect_needed());
    let GitStatus::Repo(git) = state.status() else {
        panic!("the report stays visible");
    };
    assert_eq!(git.current_branch.as_deref(), Some("main"));
    assert_eq!(state.checks().len(), 2, "the checks stay visible");

    state.apply_status(git_status("H:/w", "stale"));
    let GitStatus::Repo(git) = state.status() else {
        panic!("the report stays visible");
    };
    assert_eq!(
        git.current_branch.as_deref(),
        Some("main"),
        "a late status from the lost socket is dropped"
    );
    state.apply_pr(pr_status("H:/w", "checkout-pr-2"));
    assert_eq!(
        state.pr().map(|pr| pr.request_id.as_str()),
        Some("checkout-pr-1"),
        "a late pull request report from the lost socket is dropped"
    );

    let commands = state.reissue();
    assert!(!state.reconnect_needed());
    assert_eq!(commands.len(), 2);
    assert!(matches!(commands[0], ClientCommand::CheckoutStatus { .. }));
    assert!(matches!(
        commands[1],
        ClientCommand::CheckoutPrStatus { .. }
    ));
    assert!(
        matches!(state.status(), GitStatus::Repo(_)),
        "the reissue keeps the report visible until its answer lands"
    );

    state.apply_status(git_status("H:/w", "release"));
    let GitStatus::Repo(git) = state.status() else {
        panic!("the new socket's status lands");
    };
    assert_eq!(git.current_branch.as_deref(), Some("release"));
    state.apply_pr(pr_status("H:/w", "checkout-pr-3"));
    assert_eq!(
        state.pr().map(|pr| pr.request_id.as_str()),
        Some("checkout-pr-3")
    );
    assert!(state.reissue().is_empty(), "nothing is asked twice");
}
