//! Unit tests for the git pane's label helpers.
//!
//! Every user-visible string is produced here without a window, so the pane's wording is asserted
//! directly instead of through a mounted shell.

use paseo_proto::checkout::{AheadBehind, CheckoutPrCheck, CheckoutStatusGit};

use super::{
    ahead_behind_label, branch_label, check_row_text, check_rows, checks_status_label, dirt_label,
    root_label, status_headline,
};
use crate::git::state::GitStatus;

fn repository(
    branch: Option<&str>,
    dirty: bool,
    ahead_behind: Option<AheadBehind>,
) -> CheckoutStatusGit {
    CheckoutStatusGit {
        cwd: "H:/w".to_string(),
        request_id: "checkout-status-1".to_string(),
        error: None,
        is_git: true,
        is_paseo_owned_worktree: false,
        repo_root: "H:/w".to_string(),
        current_branch: branch.map(str::to_string),
        is_dirty: dirty,
        base_ref: Some("main".to_string()),
        ahead_behind,
        ahead_of_origin: ahead_behind.map(|counts| counts.ahead),
        behind_of_origin: ahead_behind.map(|counts| counts.behind),
        has_remote: true,
        remote_url: Some("https://example.invalid/x.git".to_string()),
        forge_web: None,
    }
}

fn check(name: &str, status: &str) -> CheckoutPrCheck {
    CheckoutPrCheck {
        name: name.to_string(),
        status: status.to_string(),
        url: None,
    }
}

#[test]
fn the_first_status_in_flight_says_the_repository_is_being_checked() {
    assert_eq!(
        status_headline(&GitStatus::Idle).as_deref(),
        Some("Checking repository...")
    );
    assert_eq!(
        status_headline(&GitStatus::Loading).as_deref(),
        Some("Checking repository...")
    );
}

#[test]
fn a_directory_outside_a_repository_is_named_as_such() {
    assert_eq!(
        status_headline(&GitStatus::NotRepo).as_deref(),
        Some("Not a git repository")
    );
}

#[test]
fn a_failed_status_shows_the_daemon_message_verbatim() {
    let failure = GitStatus::Failed("cwd is not a registered workspace".to_string());
    assert_eq!(
        status_headline(&failure).as_deref(),
        Some("cwd is not a registered workspace")
    );
}

#[test]
fn a_repository_has_no_headline() {
    let git = repository(Some("main"), false, None);
    assert_eq!(status_headline(&GitStatus::Repo(Box::new(git))), None);
}

#[test]
fn the_branch_row_names_the_checked_out_branch() {
    let git = repository(Some("master"), true, None);
    assert_eq!(branch_label(&git), "master");
}

#[test]
fn a_detached_head_is_named_instead_of_a_missing_branch() {
    let git = repository(None, true, None);
    assert_eq!(branch_label(&git), "detached HEAD");
}

#[test]
fn the_ahead_and_behind_row_counts_both_sides() {
    let git = repository(
        Some("main"),
        false,
        Some(AheadBehind {
            ahead: 3,
            behind: 1,
        }),
    );
    assert_eq!(
        ahead_behind_label(&git).as_deref(),
        Some("3 ahead · 1 behind")
    );
}

#[test]
fn a_branch_that_tracks_nothing_has_no_ahead_and_behind_row() {
    let git = repository(Some("main"), false, None);
    assert_eq!(ahead_behind_label(&git), None);
}

#[test]
fn dirt_is_reported_as_a_word() {
    assert_eq!(dirt_label(&repository(Some("main"), true, None)), "Dirty");
    assert_eq!(dirt_label(&repository(Some("main"), false, None)), "Clean");
}

#[test]
fn the_repository_root_is_shown() {
    assert_eq!(root_label(&repository(Some("main"), false, None)), "H:/w");
}

#[test]
fn a_check_row_carries_its_name_and_its_state() {
    assert_eq!(
        check_row_text(&check("build", "success")),
        "build · success"
    );
    assert_eq!(check_row_text(&check("test", "pending")), "test · pending");
}

#[test]
fn no_checks_produce_no_rows_at_all() {
    assert_eq!(check_rows(&[]), Vec::<String>::new());
    let rows = check_rows(&[check("build", "failure"), check("lint", "skipped")]);
    assert_eq!(rows, vec!["build · failure", "lint · skipped"]);
}

#[test]
fn the_checks_summary_is_shown_only_when_the_forge_reported_one() {
    assert_eq!(
        checks_status_label(Some("pending")).as_deref(),
        Some("pending")
    );
    assert_eq!(checks_status_label(Some("")), None);
    assert_eq!(checks_status_label(Some("   ")), None);
    assert_eq!(checks_status_label(None), None);
}
