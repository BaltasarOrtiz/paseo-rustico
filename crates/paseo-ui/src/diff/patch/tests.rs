use paseo_proto::diff_frame::{Body, Change, Content, Entry, Hunk, Line, LineKind};

use super::unified_patch;

fn entry(path: &str, change: Change) -> Entry {
    Entry {
        path: path.to_string(),
        old_path: None,
        change,
        content: Content::Text,
        additions: 1,
        deletions: 1,
        body: true,
    }
}

fn hunk(header: &str, lines: Vec<(LineKind, &str)>) -> Hunk {
    let mut all = vec![Line {
        kind: LineKind::Header,
        content: header.to_string(),
    }];
    all.extend(lines.into_iter().map(|(kind, content)| Line {
        kind,
        content: content.to_string(),
    }));
    Hunk {
        old_start: 1,
        old_count: 1,
        new_start: 1,
        new_count: 1,
        lines: all,
    }
}

fn body(path: &str, hunks: Vec<Hunk>) -> Body {
    Body {
        path: path.to_string(),
        hunks,
    }
}

#[test]
fn a_modified_file_round_trips_through_rune_kit() {
    let patch = unified_patch(
        &[entry("a.txt", Change::Modified)],
        &[body(
            "a.txt",
            vec![hunk(
                "@@ -1,1 +1,1 @@",
                vec![(LineKind::Remove, "one"), (LineKind::Add, "two")],
            )],
        )],
    );
    let files = rune_kit::diff::parse(&patch);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path(), "a.txt");
    assert_eq!(files[0].hunks.len(), 1);
    let kinds: Vec<(rune_kit::diff::LineKind, &str)> = files[0].hunks[0]
        .lines
        .iter()
        .map(|line| (line.kind, line.text.as_str()))
        .collect();
    assert!(kinds.contains(&(rune_kit::diff::LineKind::Removed, "one")));
    assert!(kinds.contains(&(rune_kit::diff::LineKind::Added, "two")));
}

#[test]
fn added_and_deleted_files_keep_their_status() {
    let mut added = entry("new.rs", Change::Added);
    added.old_path = None;
    added.deletions = 0;
    let mut deleted = entry("gone.rs", Change::Deleted);
    deleted.additions = 0;
    let patch = unified_patch(
        &[added, deleted],
        &[
            body(
                "new.rs",
                vec![hunk("@@ -0,0 +1,1 @@", vec![(LineKind::Add, "hello")])],
            ),
            body(
                "gone.rs",
                vec![hunk("@@ -1,1 +0,0 @@", vec![(LineKind::Remove, "bye")])],
            ),
        ],
    );
    let files = rune_kit::diff::parse(&patch);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].status, rune_kit::diff::FileStatus::Added);
    assert_eq!(files[1].status, rune_kit::diff::FileStatus::Deleted);
}

#[test]
fn a_binary_entry_is_parsed_as_binary() {
    let mut binary = entry("logo.png", Change::Modified);
    binary.content = Content::Binary;
    binary.body = false;
    let patch = unified_patch(&[binary], &[]);
    let files = rune_kit::diff::parse(&patch);
    assert_eq!(files.len(), 1);
    assert!(files[0].binary);
}
