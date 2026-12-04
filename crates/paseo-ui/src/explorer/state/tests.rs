use paseo_proto::explorer::{EntryKind, ExplorerDirectory, ExplorerEntry, ExplorerMode};

use super::{ExplorerState, PAGE, RowKind};
use crate::data::client::ClientCommand;
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};

fn entry(path: &str, kind: EntryKind) -> ExplorerEntry {
    ExplorerEntry {
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        kind,
        size: 0,
        modified_at: "2026-12-02T00:00:00Z".to_string(),
    }
}

fn answer(request_id: &str, path: &str, entries: Vec<ExplorerEntry>) -> ExplorerAnswer {
    ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: "H:/w".to_string(),
        path: path.to_string(),
        mode: ExplorerMode::List,
        outcome: Ok(ExplorerOutcome::Directory(ExplorerDirectory {
            path: path.to_string(),
            entries,
        })),
    }
}

fn request(command: &ClientCommand) -> (String, String, Option<String>) {
    match command {
        ClientCommand::ReadDirectory {
            request_id,
            cwd,
            path,
        } => (request_id.clone(), cwd.clone(), path.clone()),
        other => panic!("expected a directory request, got {other:?}"),
    }
}

fn opened() -> (ExplorerState, String) {
    let mut state = ExplorerState::default();
    let commands = state.open_scope("H:/w");
    let (id, _, _) = request(&commands[0]);
    (state, id)
}

#[test]
fn opening_a_scope_requests_the_root_listing() {
    let mut state = ExplorerState::default();
    let commands = state.open_scope("H:/w");
    assert_eq!(commands.len(), 1);
    let (request_id, cwd, path) = request(&commands[0]);
    assert_eq!(cwd, "H:/w");
    assert_eq!(path, None);
    assert!(request_id.starts_with("explorer-"));
}

#[test]
fn a_directory_is_requested_once_when_it_opens() {
    let (mut state, _) = opened();
    assert_eq!(state.toggle("src").len(), 1, "the first open requests it");
    assert!(state.toggle("src").is_empty(), "collapsing is local");
    assert!(
        state.toggle("src").is_empty(),
        "reopening a pending directory does not ask twice"
    );
}

#[test]
fn an_answer_becomes_rows_in_daemon_order() {
    let (mut state, id) = opened();
    state.apply(answer(
        &id,
        ".",
        vec![
            entry("b.txt", EntryKind::File),
            entry("a.txt", EntryKind::File),
        ],
    ));
    let rows = state.rows();
    assert_eq!(
        rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(),
        vec!["b.txt", "a.txt"]
    );
    assert!(rows.iter().all(|row| row.depth == 0));
}

#[test]
fn expanding_a_directory_nests_its_children() {
    let (mut state, root_id) = opened();
    state.apply(answer(
        &root_id,
        ".",
        vec![
            entry("src", EntryKind::Directory),
            entry("a.txt", EntryKind::File),
        ],
    ));
    let commands = state.toggle("src");
    let (id, _, path) = request(&commands[0]);
    assert_eq!(path.as_deref(), Some("src"));
    state.apply(answer(
        &id,
        "src",
        vec![entry("src/lib.rs", EntryKind::File)],
    ));
    let rows = state.rows();
    assert_eq!(
        rows.iter()
            .map(|row| (row.name.as_str(), row.depth, row.expanded))
            .collect::<Vec<_>>(),
        vec![("src", 0, true), ("lib.rs", 1, false), ("a.txt", 0, false),]
    );
}

#[test]
fn a_long_directory_pages_and_reveals_more() {
    let (mut state, id) = opened();
    let entries = (0..PAGE + 50)
        .map(|index| entry(&format!("f{index:03}"), EntryKind::File))
        .collect();
    state.apply(answer(&id, ".", entries));
    let rows = state.rows();
    assert_eq!(rows.len(), PAGE + 1, "one page plus its show-more row");
    assert_eq!(
        rows.last().expect("a show-more row").kind,
        RowKind::ShowMore
    );
    state.show_more(".");
    let rows = state.rows();
    assert_eq!(rows.len(), PAGE + 50);
    assert!(rows.iter().all(|row| row.kind != RowKind::ShowMore));
}

#[test]
fn dot_entries_are_hidden_until_enabled() {
    let (mut state, id) = opened();
    state.apply(answer(
        &id,
        ".",
        vec![
            entry(".git", EntryKind::Directory),
            entry("a.txt", EntryKind::File),
        ],
    ));
    assert_eq!(state.rows().len(), 1);
    state.set_show_hidden(true);
    assert_eq!(state.rows().len(), 2);
}

#[test]
fn a_stale_answer_is_dropped() {
    let (mut state, stale_id) = opened();
    let commands = state.refresh();
    let (fresh_id, _, _) = request(&commands[0]);
    state.apply(answer(
        &stale_id,
        ".",
        vec![entry("stale", EntryKind::File)],
    ));
    assert!(state.rows().is_empty(), "the old request must not land");
    state.apply(answer(
        &fresh_id,
        ".",
        vec![entry("fresh", EntryKind::File)],
    ));
    let rows = state.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "fresh");
}

#[test]
fn a_connection_loss_stales_the_tree_and_the_reissue_keeps_it_visible() {
    let (mut state, root_id) = opened();
    state.apply(answer(
        &root_id,
        ".",
        vec![
            entry("src", EntryKind::Directory),
            entry("a.txt", EntryKind::File),
        ],
    ));
    let commands = state.toggle("src");
    let (src_id, _, _) = request(&commands[0]);
    state.apply(answer(
        &src_id,
        "src",
        vec![entry("src/lib.rs", EntryKind::File)],
    ));
    assert_eq!(state.rows().len(), 3);

    state.invalidate();
    assert!(state.reconnect_needed());
    assert_eq!(
        state.rows().len(),
        3,
        "the tree keeps rendering what it had"
    );

    state.apply(answer(
        &root_id,
        ".",
        vec![entry("late.txt", EntryKind::File)],
    ));
    assert!(
        !state.rows().iter().any(|row| row.name == "late.txt"),
        "an answer from the lost socket is dropped"
    );

    let commands = state.reissue();
    assert!(!state.reconnect_needed());
    assert_eq!(commands.len(), 2, "the root and the one expanded directory");
    let (fresh_root, cwd, root_path) = request(&commands[0]);
    assert_eq!(cwd, "H:/w");
    assert_eq!(root_path, None);
    let (_, _, dir_path) = request(&commands[1]);
    assert_eq!(dir_path.as_deref(), Some("src"));
    assert_eq!(state.rows().len(), 3, "the reissue keeps the tree visible");

    state.apply(answer(
        &root_id,
        ".",
        vec![entry("later.txt", EntryKind::File)],
    ));
    assert!(
        !state.rows().iter().any(|row| row.name == "later.txt"),
        "the old generation still cannot answer"
    );
    assert!(state.reissue().is_empty(), "nothing is asked twice");

    state.apply(answer(
        &fresh_root,
        ".",
        vec![entry("b.txt", EntryKind::File)],
    ));
    assert!(
        state.rows().iter().any(|row| row.name == "b.txt"),
        "the new socket's answer lands"
    );
}

#[test]
fn a_refresh_still_replaces_the_tree_and_forgets_the_old_generation() {
    let (mut state, root_id) = opened();
    state.apply(answer(&root_id, ".", vec![entry("a.txt", EntryKind::File)]));
    assert_eq!(state.rows().len(), 1);

    let commands = state.refresh();
    assert_eq!(commands.len(), 1);
    assert!(
        state.rows().is_empty(),
        "a refresh drops the tree until its answers land"
    );
    state.apply(answer(
        &root_id,
        ".",
        vec![entry("stale.txt", EntryKind::File)],
    ));
    assert!(state.rows().is_empty(), "the old generation stays dropped");
}

#[test]
fn a_failed_listing_keeps_its_message() {
    let (mut state, id) = opened();
    state.apply(ExplorerAnswer {
        request_id: id,
        cwd: "H:/w".to_string(),
        path: ".".to_string(),
        mode: ExplorerMode::List,
        outcome: Err("Workspace is unavailable".to_string()),
    });
    assert_eq!(state.error(), Some("Workspace is unavailable"));
}
