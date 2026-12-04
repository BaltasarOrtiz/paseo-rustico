use paseo_proto::diff::DiffEndpoint;
use paseo_proto::diff_frame::{Body, Change, Content, DiffErrorCode, Entry, Hunk, Line, LineKind};

use super::{DiffState, DiffUpdate};
use crate::data::client::ClientCommand;
use crate::data::diff::{DiffEvent, Revision};

fn entry(path: &str) -> Entry {
    Entry {
        path: path.to_string(),
        old_path: None,
        change: Change::Modified,
        content: Content::Text,
        additions: 1,
        deletions: 1,
        body: true,
    }
}

fn revision(slot: u8, number: u64, path: &str) -> Revision {
    Revision {
        slot,
        revision: number,
        entries: vec![entry(path)],
        bodies: vec![Body {
            path: path.to_string(),
            hunks: vec![Hunk {
                old_start: 1,
                old_count: 1,
                new_start: 1,
                new_count: 1,
                lines: vec![
                    Line {
                        kind: LineKind::Header,
                        content: "@@ -1,1 +1,1 @@".to_string(),
                    },
                    Line {
                        kind: LineKind::Remove,
                        content: "one".to_string(),
                    },
                    Line {
                        kind: LineKind::Add,
                        content: "two".to_string(),
                    },
                ],
            }],
        }],
        diff_too_large: false,
        omitted: Vec::new(),
        error: None,
    }
}

fn opened() -> DiffState {
    let mut state = DiffState::default();
    state.open(
        "H:/w",
        DiffEndpoint::Rev {
            rev: "HEAD".to_string(),
        },
        DiffEndpoint::Worktree,
        false,
    );
    state
}

#[test]
fn opening_subscribes_with_both_endpoints() {
    let mut state = DiffState::default();
    let commands = state.open(
        "H:/w",
        DiffEndpoint::Rev {
            rev: "HEAD".to_string(),
        },
        DiffEndpoint::Worktree,
        true,
    );
    assert_eq!(commands.len(), 1);
    let ClientCommand::SubscribeDiff {
        cwd,
        head,
        ignore_whitespace,
        ..
    } = &commands[0]
    else {
        panic!("opening must subscribe");
    };
    assert_eq!(cwd, "H:/w");
    assert_eq!(*head, DiffEndpoint::Worktree);
    assert!(ignore_whitespace);
    assert!(matches!(state.update(), DiffUpdate::Loading));
}

#[test]
fn a_revision_becomes_files() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    state.apply_revision(revision(3, 1, "a.txt"));
    let DiffUpdate::Ready { files, .. } = state.update() else {
        panic!("the revision must become files");
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path(), "a.txt");
    assert_eq!(files[0].hunks.len(), 1);
}

#[test]
fn an_older_revision_is_ignored() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    state.apply_revision(revision(3, 2, "new.txt"));
    state.apply_revision(revision(3, 1, "old.txt"));
    let DiffUpdate::Ready { files, .. } = state.update() else {
        panic!("the newer revision must stay");
    };
    assert_eq!(files[0].path(), "new.txt");
}

#[test]
fn a_revision_of_another_slot_is_ignored() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    state.apply_revision(revision(4, 1, "other.txt"));
    assert!(matches!(state.update(), DiffUpdate::Loading));
}

#[test]
fn a_refusal_keeps_the_code_and_message() {
    let mut state = opened();
    state.apply_refused(DiffErrorCode::NotGitRepo, "not a repository".to_string());
    let DiffUpdate::Failed { code, message } = state.update() else {
        panic!("the refusal must be shown");
    };
    assert_eq!(*code, DiffErrorCode::NotGitRepo);
    assert_eq!(message, "not a repository");
}

#[test]
fn closing_unsubscribes() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    let commands = state.close();
    assert_eq!(commands.len(), 1);
    let ClientCommand::UnsubscribeDiff { subscription_id } = &commands[0] else {
        panic!("closing must release the stream");
    };
    assert_eq!(subscription_id, "diff-1");
    assert!(matches!(state.update(), DiffUpdate::Idle));
}

#[test]
fn a_connection_loss_drops_the_slot_and_keeps_the_files_visible() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    state.apply_revision(revision(3, 1, "a.txt"));

    state.invalidate();
    assert!(state.reconnect_needed());
    let DiffUpdate::Ready { files, .. } = state.update() else {
        panic!("the comparison stays visible");
    };
    assert_eq!(files[0].path(), "a.txt");
    assert_eq!(state.revision(), 0, "the slot and its revision go stale");

    state.apply(DiffEvent::Revision(revision(3, 2, "stale.txt")));
    assert_eq!(state.revision(), 0, "a late revision is dropped");
    state.apply(DiffEvent::Subscribed {
        subscription_id: "old-diff".to_string(),
        slot: 3,
    });
    assert!(
        matches!(state.update(), DiffUpdate::Ready { .. }),
        "a late subscription does not clear the pane"
    );
    state.apply(DiffEvent::Refused {
        request_id: "old-diff".to_string(),
        code: DiffErrorCode::NotGitRepo,
        message: "late".to_string(),
    });
    assert!(
        matches!(state.update(), DiffUpdate::Ready { .. }),
        "a late refusal does not replace the pane"
    );

    let commands = state.reissue();
    assert!(!state.reconnect_needed());
    assert_eq!(commands.len(), 1);
    let ClientCommand::SubscribeDiff {
        cwd,
        base,
        head,
        merge_base,
        ignore_whitespace,
    } = &commands[0]
    else {
        panic!("the reissue subscribes the open comparison");
    };
    assert_eq!(cwd, "H:/w");
    assert_eq!(
        *base,
        DiffEndpoint::Rev {
            rev: "HEAD".to_string()
        }
    );
    assert_eq!(*head, DiffEndpoint::Worktree);
    assert!(!*merge_base);
    assert!(!*ignore_whitespace);
    assert!(
        matches!(state.update(), DiffUpdate::Ready { .. }),
        "the reissue keeps the comparison visible"
    );

    state.apply(DiffEvent::Subscribed {
        subscription_id: "diff-2".to_string(),
        slot: 5,
    });
    state.apply(DiffEvent::Revision(revision(5, 1, "b.txt")));
    assert_eq!(state.revision(), 1, "the new socket's revision lands");
    assert!(state.reissue().is_empty(), "nothing is asked twice");
}

#[test]
fn a_refusal_and_a_close_still_release_the_stream() {
    let mut state = opened();
    state.apply_refused(DiffErrorCode::NotGitRepo, "not a repository".to_string());
    assert!(matches!(state.update(), DiffUpdate::Failed { .. }));
    assert!(
        state.close().is_empty(),
        "a refused stream needs no release"
    );
}

#[test]
fn a_closed_comparison_is_not_reissued_after_a_reconnect() {
    let mut state = opened();
    state.apply_subscribed("diff-1".to_string(), 3);
    state.apply_revision(revision(3, 1, "a.txt"));
    assert_eq!(state.close().len(), 1, "closing releases the stream");

    state.invalidate();
    assert!(
        !state.reconnect_needed(),
        "a comparison the user closed has nothing to re-subscribe"
    );
    assert!(
        state.reissue().is_empty(),
        "a reconnect never asks for a comparison that is closed"
    );
    assert!(
        matches!(state.update(), DiffUpdate::Idle),
        "the pane stays on its idle label"
    );
}
