//! Unit tests for the explorer pane's pure helpers.
//!
//! The pane itself is never mounted here: keys, labels and the depth arithmetic are asserted
//! without a window, so a wording or key change fails without a renderer.

use paseo_proto::explorer::EntryKind;

use super::{chevron, indent_for_depth, pane_key, row_key, show_more_key, status_label};

#[test]
fn a_row_key_is_stable_for_the_same_path() {
    assert_eq!(row_key("src/main.rs"), row_key("src/main.rs"));
    assert!(row_key("src/main.rs").starts_with("paseo_explorer_row_"));
    assert!(row_key("src/main.rs").ends_with("src/main.rs"));
}

#[test]
fn different_paths_get_different_row_keys() {
    assert_ne!(row_key("src/main.rs"), row_key("src/lib.rs"));
}

#[test]
fn the_show_more_row_never_borrows_the_directory_key() {
    assert_ne!(show_more_key("src"), row_key("src"));
    assert_eq!(show_more_key("src"), show_more_key("src"));
}

#[test]
fn the_pane_key_is_stable_and_shared_by_every_frame() {
    assert_eq!(pane_key(), pane_key());
    assert_ne!(pane_key(), "");
}

#[test]
fn indentation_is_twelve_points_per_depth_level() {
    assert_eq!(indent_for_depth(0), 0.0);
    assert_eq!(indent_for_depth(1), 12.0);
    assert_eq!(indent_for_depth(4), 48.0);
}

#[test]
fn a_directory_points_at_its_expansion_and_a_file_leaves_the_column_empty() {
    assert_eq!(chevron(EntryKind::Directory, true), "\u{25be}");
    assert_eq!(chevron(EntryKind::Directory, false), "\u{25b8}");
    assert_eq!(chevron(EntryKind::File, true), "");
    assert_eq!(chevron(EntryKind::File, false), "");
}

#[test]
fn an_explorer_without_a_workspace_says_so() {
    assert_eq!(
        status_label(None, None, 0).as_deref(),
        Some("Workspace is unavailable")
    );
}

#[test]
fn a_daemon_failure_is_shown_verbatim() {
    assert_eq!(
        status_label(Some("/w"), Some("cwd is not a registered workspace"), 0).as_deref(),
        Some("cwd is not a registered workspace")
    );
}

#[test]
fn a_failure_outranks_an_empty_root() {
    assert_eq!(
        status_label(Some("/w"), Some("boom"), 0).as_deref(),
        Some("boom")
    );
}

#[test]
fn an_empty_listing_says_there_are_no_files() {
    assert_eq!(
        status_label(Some("/w"), None, 0).as_deref(),
        Some("No files")
    );
}

#[test]
fn a_listing_with_rows_needs_no_label() {
    assert_eq!(status_label(Some("/w"), None, 3), None);
}
