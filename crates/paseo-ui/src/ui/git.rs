//! Git surface pane: branch, ahead and behind, dirt and forge checks.
//!
//! Ledger T11. The pane draws `GitState`; it is read-only and dispatches nothing but a refresh.
//! Every user-visible string comes from a pure helper so the wording is asserted without a window.

use paseo_proto::checkout::{CheckoutPrCheck, CheckoutStatusGit};
use rune::{Color, El, col, el, row, text};
use rune_kit::{Button, Kit};

use super::shell::ShellState;
use super::theme;
use crate::git::state::GitStatus;

/// Key of the pane root.
#[must_use]
pub fn pane_key() -> &'static str {
    "paseo_git_pane"
}

/// Key of the status headline shown while there is no repository to draw.
#[must_use]
pub fn status_key() -> &'static str {
    "paseo_git_status"
}

/// Key of the branch row.
#[must_use]
pub fn branch_key() -> &'static str {
    "paseo_git_branch"
}

/// Key of the ahead and behind row.
#[must_use]
pub fn distance_key() -> &'static str {
    "paseo_git_distance"
}

/// Key of the dirty or clean row.
#[must_use]
pub fn dirt_key() -> &'static str {
    "paseo_git_dirt"
}

/// Key of the repository root row.
#[must_use]
pub fn root_key() -> &'static str {
    "paseo_git_root"
}

/// Key of the checks section.
#[must_use]
pub fn checks_key() -> &'static str {
    "paseo_git_checks"
}

/// Key of the checks summary line.
#[must_use]
pub fn checks_summary_key() -> &'static str {
    "paseo_git_checks_summary"
}

/// Key of the refresh control.
#[must_use]
pub fn refresh_key() -> &'static str {
    "paseo_git_refresh"
}

/// Key of one check row.
#[must_use]
pub fn check_key(index: usize) -> String {
    format!("paseo_git_check_{index}")
}

/// The headline of a status that carries no repository, `None` once there are repository rows.
#[must_use]
pub fn status_headline(status: &GitStatus) -> Option<String> {
    match status {
        GitStatus::Idle | GitStatus::Loading => Some(String::from("Checking repository...")),
        GitStatus::NotRepo => Some(String::from("Not a git repository")),
        GitStatus::Failed(message) => Some(message.clone()),
        GitStatus::Repo(_) => None,
    }
}

/// The branch row: the checked-out branch, or the detached head.
#[must_use]
pub fn branch_label(git: &CheckoutStatusGit) -> String {
    git.current_branch
        .clone()
        .unwrap_or_else(|| String::from("detached HEAD"))
}

/// The ahead and behind row, absent when the branch tracks nothing.
#[must_use]
pub fn ahead_behind_label(git: &CheckoutStatusGit) -> Option<String> {
    git.ahead_behind
        .map(|counts| format!("{} ahead · {} behind", counts.ahead, counts.behind))
}

/// Whether the working tree changed.
///
/// The status payload carries no file list, so the pane reports the word and never a count.
#[must_use]
pub fn dirt_label(git: &CheckoutStatusGit) -> String {
    if git.is_dirty {
        String::from("Dirty")
    } else {
        String::from("Clean")
    }
}

/// The repository top level, shown muted.
#[must_use]
pub fn root_label(git: &CheckoutStatusGit) -> String {
    git.repo_root.clone()
}

/// One check row: its name and its state.
#[must_use]
pub fn check_row_text(check: &CheckoutPrCheck) -> String {
    format!("{} · {}", check.name, check.status)
}

/// Every check row, empty when the forge reported none.
#[must_use]
pub fn check_rows(checks: &[CheckoutPrCheck]) -> Vec<String> {
    checks.iter().map(check_row_text).collect()
}

/// The checks summary line, absent when the forge said nothing.
#[must_use]
pub fn checks_status_label(checks_status: Option<&str>) -> Option<String> {
    checks_status
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
        .map(str::to_string)
}

/// Draws the repository surface of the selected workspace.
#[must_use]
pub fn git_pane(state: &ShellState, kit: &Kit, _dark: bool) -> El {
    let git = &state.app.git;
    let pane = col()
        .key(pane_key())
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .padding(16.0)
        .child(header(kit));
    if let Some(headline) = status_headline(git.status()) {
        let color = if matches!(git.status(), GitStatus::Failed(_)) {
            kit.c.danger.fg
        } else {
            kit.c.text_muted
        };
        return pane.child(
            text(headline)
                .key(status_key())
                .font(kit.ty.small)
                .color(color),
        );
    }
    let GitStatus::Repo(repo) = git.status() else {
        return pane;
    };
    let body = repository_rows(pane, repo, kit);
    checks_section(body, state, kit)
}

fn header(kit: &Kit) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text("Git").font(kit.ty.body_medium).color(kit.c.text_base))
        .child(el().grow(1.0))
        .child(
            Button::new("Refresh")
                .on_press(refresh)
                .build(kit)
                .key(refresh_key()),
        )
}

fn refresh(state: &mut ShellState) {
    let Some(cwd) = state
        .app
        .selected_workspace()
        .map(|workspace| workspace.workspace_directory.clone())
    else {
        return;
    };
    let commands = state.app.git.refresh(&cwd);
    for command in commands {
        state.dispatch(command);
    }
}

fn repository_rows(pane: El, repo: &CheckoutStatusGit, kit: &Kit) -> El {
    let mut body = pane
        .child(
            text(branch_label(repo))
                .key(branch_key())
                .font(kit.ty.body_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(dirt_label(repo))
                .key(dirt_key())
                .font(kit.ty.small)
                .color(dirt_color(repo, kit)),
        );
    if let Some(distance) = ahead_behind_label(repo) {
        body = body.child(
            text(distance)
                .key(distance_key())
                .font(theme::mono(kit))
                .color(kit.c.text_muted),
        );
    }
    body.child(
        text(root_label(repo))
            .key(root_key())
            .font(theme::mono(kit))
            .color(kit.c.text_faint),
    )
}

fn dirt_color(repo: &CheckoutStatusGit, kit: &Kit) -> Color {
    if repo.is_dirty {
        kit.c.warning.fg
    } else {
        kit.c.text_muted
    }
}

fn checks_section(body: El, state: &ShellState, kit: &Kit) -> El {
    let checks = state.app.git.checks();
    if checks.is_empty() {
        return body;
    }
    let mut section = col().key(checks_key()).w_full().gap(2.0).child(
        text("Checks")
            .font(kit.ty.small_medium)
            .color(kit.c.text_muted),
    );
    let summary = checks_status_label(
        state
            .app
            .git
            .pr()
            .and_then(|pr| pr.status.as_ref())
            .map(|status| status.checks_status.as_str()),
    );
    if let Some(summary) = summary {
        section = section.child(
            text(summary)
                .key(checks_summary_key())
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    for (index, check) in checks.iter().enumerate() {
        section = section.child(
            text(check_row_text(check))
                .key(check_key(index))
                .font(theme::mono(kit))
                .color(check_color(kit, &check.status)),
        );
    }
    body.child(section)
}

fn check_color(kit: &Kit, status: &str) -> Color {
    match status {
        "success" => kit.c.success.fg,
        "failure" | "cancelled" => kit.c.danger.fg,
        "pending" => kit.c.warning.fg,
        _ => kit.c.text_muted,
    }
}

#[cfg(test)]
mod tests;
