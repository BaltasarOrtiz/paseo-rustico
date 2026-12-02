//! Pure helpers of the diff pane: state labels, the hunk counter and hunk arithmetic.

use paseo_proto::diff_frame::DiffErrorCode;
use rune_kit::diff::{FileDiff, LineRange, LineRef, Side};

use super::{
    HunkRef, NO_CHANGES, NOT_A_REPOSITORY, TOO_LARGE, hunk_counter, hunk_index_at, hunk_refs,
    hunk_target, hunk_total, state_label, step_hunk,
};
use crate::diff::state::DiffUpdate;

/// Two files: one with two hunks, one with a single hunk.
const PATCH: &str = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,1 +1,1 @@\n-one\n+two\n@@ -10,1 +10,1 @@\n-ten\n+eleven\ndiff --git a/b.txt b/b.txt\n--- a/b.txt\n+++ b/b.txt\n@@ -1,1 +1,1 @@\n-old\n+new\n";

/// One hunk of a file that only loses lines.
const DELETED: &str = "diff --git a/c.txt b/c.txt\ndeleted file mode 100644\n--- a/c.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-gone\n";

fn files() -> Vec<FileDiff> {
    rune_kit::diff::parse(PATCH)
}

#[test]
fn idle_says_no_comparison_is_open() {
    assert_eq!(
        state_label(&DiffUpdate::Idle),
        Some("No comparison open".to_string())
    );
}

#[test]
fn loading_says_files_are_loading() {
    assert_eq!(
        state_label(&DiffUpdate::Loading),
        Some("Loading files...".to_string())
    );
}

#[test]
fn a_failure_shows_its_message_verbatim() {
    let update = DiffUpdate::Failed {
        code: DiffErrorCode::Unknown,
        message: "the daemon said no".to_string(),
    };
    assert_eq!(state_label(&update), Some("the daemon said no".to_string()));
}

#[test]
fn a_non_repository_has_its_own_label() {
    let update = DiffUpdate::Failed {
        code: DiffErrorCode::NotGitRepo,
        message: "not a repo".to_string(),
    };
    assert_eq!(state_label(&update), Some(NOT_A_REPOSITORY.to_string()));
    assert_eq!(NOT_A_REPOSITORY, "Not a git repository");
}

#[test]
fn ready_draws_the_view_instead_of_a_label() {
    let update = DiffUpdate::Ready {
        files: Vec::new(),
        too_large: false,
        omitted: Vec::new(),
    };
    assert_eq!(state_label(&update), None);
}

#[test]
fn the_banners_are_the_upstream_strings() {
    assert_eq!(TOO_LARGE, "This diff is too large to preview");
    assert_eq!(NO_CHANGES, "No changes to display");
}

#[test]
fn hunks_are_counted_across_files() {
    assert_eq!(hunk_total(&files()), 3);
    assert_eq!(
        hunk_refs(&files()),
        vec![
            HunkRef { file: 0, hunk: 0 },
            HunkRef { file: 0, hunk: 1 },
            HunkRef { file: 1, hunk: 0 },
        ]
    );
}

#[test]
fn the_counter_starts_at_zero_then_names_the_selected_hunk() {
    let files = files();
    assert_eq!(hunk_counter(None, &files), "0/3 hunks");
    assert_eq!(
        hunk_counter(Some(LineRange::line(1, LineRef::new(Side::New, 1))), &files),
        "3/3 hunks"
    );
}

#[test]
fn the_counter_ignores_a_selection_off_the_patch() {
    let files = files();
    let off_patch = LineRange::line(0, LineRef::new(Side::New, 99));
    assert_eq!(hunk_counter(Some(off_patch), &files), "0/3 hunks");
}

#[test]
fn a_selection_maps_to_the_hunk_that_holds_its_line() {
    let files = files();
    assert_eq!(
        hunk_index_at(&files, LineRange::line(0, LineRef::new(Side::New, 10))),
        Some(1)
    );
    assert_eq!(
        hunk_index_at(&files, LineRange::line(1, LineRef::new(Side::Old, 1))),
        Some(2)
    );
    assert_eq!(
        hunk_index_at(&files, LineRange::line(0, LineRef::new(Side::New, 5))),
        None
    );
    assert_eq!(
        hunk_index_at(&files, LineRange::line(4, LineRef::new(Side::New, 1))),
        None
    );
}

#[test]
fn next_and_previous_step_one_hunk_and_stop_at_the_ends() {
    assert_eq!(
        step_hunk(None, 3, true),
        Some(0),
        "the first next press selects the first hunk"
    );
    assert_eq!(
        step_hunk(None, 3, false),
        None,
        "there is nothing before the first hunk"
    );
    assert_eq!(step_hunk(Some(0), 3, true), Some(1));
    assert_eq!(step_hunk(Some(1), 3, true), Some(2));
    assert_eq!(
        step_hunk(Some(2), 3, true),
        None,
        "the last hunk is the end"
    );
    assert_eq!(step_hunk(Some(2), 3, false), Some(1));
    assert_eq!(step_hunk(Some(0), 3, false), None);
    assert_eq!(
        step_hunk(None, 0, true),
        None,
        "an empty comparison has no hunk"
    );
    assert_eq!(step_hunk(Some(0), 0, true), None);
    assert_eq!(
        step_hunk(Some(9), 3, false),
        Some(2),
        "a stale index falls back to the last hunk"
    );
    assert_eq!(step_hunk(Some(9), 3, true), None);
}

#[test]
fn navigation_lands_on_a_hunks_first_line() {
    let files = files();
    assert_eq!(
        hunk_target(&files, HunkRef { file: 1, hunk: 0 }),
        Some((1, LineRef::new(Side::New, 1)))
    );
    assert_eq!(
        hunk_target(&files, HunkRef { file: 0, hunk: 1 }),
        Some((0, LineRef::new(Side::New, 10)))
    );
    assert_eq!(hunk_target(&files, HunkRef { file: 3, hunk: 0 }), None);
    assert_eq!(hunk_target(&files, HunkRef { file: 0, hunk: 7 }), None);
}

#[test]
fn a_deleted_files_hunk_targets_its_old_side() {
    let files = rune_kit::diff::parse(DELETED);
    assert_eq!(hunk_total(&files), 1);
    assert_eq!(
        hunk_target(&files, HunkRef { file: 0, hunk: 0 }),
        Some((0, LineRef::new(Side::Old, 1)))
    );
    assert_eq!(
        hunk_counter(Some(LineRange::line(0, LineRef::new(Side::Old, 1))), &files),
        "1/1 hunks"
    );
}
