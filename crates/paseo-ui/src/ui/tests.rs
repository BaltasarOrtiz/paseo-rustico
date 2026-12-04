//! Headless Rune tests for the desktop shell.

use rune::{App, Env, Runtime};

use super::app::{SCENE_CWD, SCENES as SHELL_SCENES};
use super::composer::COMPOSER_COLUMN_KEY;
use super::composer::{SEND_KEY, STOP_KEY};
use super::diff::{CLOSE_KEY, IGNORE_WHITESPACE_KEY, MERGE_BASE_KEY, preset_key};
use super::explorer::REFRESH_KEY;
use super::shell::{ERROR_BANNER_KEY, ERROR_BANNER_TEXT_KEY, Panel, ShellState, app_spec, view};
use super::theme;
use super::timeline::{
    LOAD_OLDER_KEY, PERMISSION_BANNER_KEY, TIMELINE_COLUMN_KEY, TIMELINE_HEAD_KEY, TIMELINE_KEY,
    reasoning_body_key, row_key,
};
use super::{
    CONNECTION_PILL_KEY, MAIN_FACTS_KEY, MAIN_TITLE_KEY, PANEL_DIFF_KEY, PANEL_FILES_KEY, ROOT_KEY,
    SIDEBAR_TOGGLE_KEY, THEME_TOGGLE_KEY, agent_row_key, status_dot_key, workspace_row_key,
};
use crate::data::client::{ClientCommand, DaemonEvent};
use crate::data::diff::{DiffEvent, Revision};
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};
use crate::data::files::FileSubscribed;
use crate::data::terminal::{ReplayStep, TerminalEvent};
use crate::diff::state::{ComparePreset, DiffUpdate};
use crate::files::state::FileView;
use crate::fonts;
use crate::git::state::GitStatus;
use crate::state::fixtures::{
    build_demo_scene, build_empty_scene, build_offline_scene, build_streaming_scene,
};
use crate::state::{AppState, StatusBucket, TimelineRowKind};
use crate::terminal::state::DEFAULT_FLUSH_BUDGET;
use paseo_proto::checkout::{CheckoutStatusGit, CheckoutStatusPayload};
use paseo_proto::diff::DiffEndpoint;
use paseo_proto::diff_frame::{Body, Change, Content, Entry, Hunk, Line as DiffLine, LineKind};
use paseo_proto::explorer::{
    ContentEncoding, EntryKind, ExplorerDirectory, ExplorerEntry, ExplorerFile, ExplorerMode,
};
use paseo_proto::files::{FileKind, FileVersion};
use paseo_proto::status::ServerInfo;
use paseo_proto::terminal::{TerminalInfo, TerminalSize};
use paseo_proto::timeline::{TimelineCursor, TimelineDirection};

fn runtime(state: AppState) -> Runtime<ShellState> {
    runtime_with(ShellState::new(state))
}

fn runtime_with(state: ShellState) -> Runtime<ShellState> {
    let mut rt = Runtime::new(state, view, (1180.0, 720.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn text_of(rt: &Runtime<ShellState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
        .and_then(|element| element.text)
}

fn has_text(rt: &Runtime<ShellState>, needle: &str) -> bool {
    rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains(needle))
    })
}

fn dot_fill(rt: &Runtime<ShellState>, key: &str) -> rune::Color {
    rt.elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key}"))
        .fill
}

fn click(rt: &mut Runtime<ShellState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
}

#[test]
fn demo_scene_renders_projects_workspaces_agents_and_connection() {
    let rt = runtime(build_demo_scene());
    assert!(rt.find(ROOT_KEY).is_some(), "shell root is mounted");
    assert!(
        rt.find(CONNECTION_PILL_KEY).is_some(),
        "connection pill is mounted"
    );
    assert_eq!(
        text_of(&rt, CONNECTION_PILL_KEY),
        None,
        "pill is a container"
    );

    for id in ["ws_rune_ui", "ws_main", "ws_docs"] {
        assert!(
            rt.find(&workspace_row_key(id)).is_some(),
            "workspace row {id} is mounted"
        );
    }
    for id in ["agt_ui", "agt_perm", "agt_docs"] {
        assert!(
            rt.find(&agent_row_key(id)).is_some(),
            "agent row {id} is mounted"
        );
    }
    for title in [
        "paseo-rustico",
        "paseo-docs",
        "scratch-lab",
        "Native Rune UI slice",
    ] {
        assert!(has_text(&rt, title), "sidebar shows {title}");
    }
}

#[test]
fn status_dots_follow_paseo_bucket_colors() {
    let rt = runtime(build_demo_scene());
    let kit = theme::kit(true);

    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_main")),
        kit.c.warning.fg,
        "needs-input workspaces are amber"
    );
    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_docs")),
        kit.c.danger.fg,
        "failed workspaces are red"
    );
    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_rune_ui")),
        kit.c.success.fg,
        "attention workspaces are green"
    );
    assert_eq!(
        theme::status_dot_color(kit, StatusBucket::Running),
        kit.c.info.fg,
        "running workspaces are blue"
    );
    assert_eq!(
        theme::status_dot_color(kit, StatusBucket::Done),
        kit.c.border_muted,
        "settled workspaces drop to the muted border"
    );

    let streaming = runtime(build_streaming_scene());
    assert_eq!(
        dot_fill(&streaming, &status_dot_key("ws_rune_ui")),
        kit.c.info.fg,
        "a running agent turns its workspace dot blue"
    );
}

#[test]
fn theme_toggle_flips_between_dark_and_light() {
    let mut rt = runtime(build_demo_scene());
    assert!(
        rt.state.is_dark(true),
        "follows the system appearance by default"
    );
    let dark_ink = theme::kit(true).c.text_base;
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(MAIN_TITLE_KEY))
            .and_then(|element| element.text_color),
        Some(dark_ink),
        "title uses the dark palette"
    );

    click(&mut rt, THEME_TOGGLE_KEY);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }

    assert_eq!(rt.state.dark, Some(false), "toggle pins light mode");
    let light_ink = theme::kit(false).c.text_base;
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(MAIN_TITLE_KEY))
            .and_then(|element| element.text_color),
        Some(light_ink),
        "title uses the light palette"
    );
}

#[test]
fn selecting_an_agent_updates_selection_and_toolbar_title() {
    let mut rt = runtime(build_demo_scene());
    assert_eq!(rt.state.app.selected_agent_id.as_deref(), Some("agt_ui"));

    click(&mut rt, &agent_row_key("agt_docs"));

    assert_eq!(rt.state.app.selected_agent_id.as_deref(), Some("agt_docs"));
    assert_eq!(
        rt.state.app.selected_workspace_id.as_deref(),
        Some("ws_docs")
    );
    assert!(has_text(&rt, "Protocol guide refresh"));
    let facts = text_of(&rt, MAIN_FACTS_KEY).unwrap_or_default();
    assert!(
        facts.contains("codex"),
        "facts line shows the provider: {facts}"
    );
}

#[test]
fn sidebar_toggle_collapses_the_sidebar() {
    let mut rt = runtime(build_demo_scene());
    assert!(rt.find(&workspace_row_key("ws_rune_ui")).is_some());

    click(&mut rt, SIDEBAR_TOGGLE_KEY);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }

    assert!(!rt.state.sidebar.is_open(), "the pane is closed");
    let visible = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(workspace_row_key("ws_rune_ui").as_str()))
        .map_or([0.0; 4], |element| element.visible);
    assert!(
        visible[2] < 1.0,
        "collapsed sidebar rows are clipped away, visible width {}",
        visible[2]
    );
}

#[test]
fn offline_and_empty_scenes_render_their_connection_state() {
    let offline = runtime(build_offline_scene());
    assert!(has_text(&offline, "Offline"));
    assert!(
        has_text(&offline, "Connection refused"),
        "offline pill keeps the failure reason"
    );

    let empty = runtime(build_empty_scene());
    assert!(has_text(&empty, "Online"));
    assert_eq!(
        text_of(&empty, MAIN_TITLE_KEY).as_deref(),
        Some("Paseo"),
        "nothing selected falls back to the app name"
    );
    assert_eq!(
        text_of(&empty, MAIN_FACTS_KEY).as_deref(),
        Some("No agent selected")
    );
}

#[test]
fn app_spec_wires_bundled_fonts_and_boots_headless() {
    let spec = app_spec();
    assert_eq!(spec.fonts.len(), fonts::FONTS.len());
    assert_eq!(spec.families, fonts::FAMILIES);

    let mut rt = App::new(spec).headless_runtime((1180.0, 720.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(
        rt.find(ROOT_KEY).is_some(),
        "the shell mounts through AppSpec"
    );
}

#[test]
fn demo_timeline_renders_committed_rows_and_pagination() {
    let rt = runtime(build_demo_scene());
    assert!(rt.find(TIMELINE_KEY).is_some(), "timeline body is mounted");
    for id in [
        "user:seq:10",
        "reasoning:seq:11",
        "tool:call_demo_1",
        "assistant:seq:13",
        "todo:latest",
        "compaction:seq:15",
    ] {
        assert!(rt.find(&row_key(id)).is_some(), "row {id} is rendered");
    }
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| !element.exiting
                && element.key.as_deref() == Some(row_key("user:seq:10").as_str()))
            .and_then(|element| element.text),
        None,
        "a user row is a bubble container"
    );
    assert!(
        has_text(&rt, "Native Rune"),
        "assistant markdown is rendered"
    );
    assert!(
        has_text(&rt, "Context compacted"),
        "compaction divider is rendered"
    );
    assert!(rt.find(LOAD_OLDER_KEY).is_some(), "older rows are offered");
}

#[test]
fn reasoning_rows_render_their_body_only_when_expanded() {
    let mut rt = runtime(build_demo_scene());
    let body = reasoning_body_key("reasoning:seq:11");
    assert!(
        rt.find(&body).is_none(),
        "closed reasoning blocks hide the body"
    );

    rt.update_if(|state, _tx| {
        state.reasoning_open.insert("reasoning:seq:11".to_string());
        true
    });
    rt.frame(1.0 / 60.0);

    assert!(
        rt.find(&body).is_some(),
        "expanded reasoning blocks show the body"
    );
}

#[test]
fn streaming_scene_renders_head_and_stop_button() {
    let rt = runtime(build_streaming_scene());
    assert!(
        rt.find(TIMELINE_HEAD_KEY).is_some(),
        "streaming head is mounted"
    );
    assert!(rt.find(SEND_KEY).is_some(), "composer send is mounted");
    assert!(rt.find(STOP_KEY).is_some(), "running agents offer stop");
    assert!(has_text(&rt, "Streaming"), "streaming indicator is visible");

    let idle = runtime(build_demo_scene());
    assert!(idle.find(STOP_KEY).is_none(), "idle agents hide stop");
}

#[test]
fn composer_send_queues_prompt_and_optimistic_row() {
    let mut rt = runtime(build_demo_scene());
    rt.state.draft.replace_text("Ship the timeline");
    rt.frame(0.0);

    click(&mut rt, SEND_KEY);

    let sent = rt
        .state
        .outbox
        .iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                ..
            } => Some((agent_id.clone(), text.clone(), client_message_id.clone())),
            _ => None,
        })
        .expect("a send_agent_message command is queued");
    assert_eq!(sent.0, "agt_ui");
    assert_eq!(sent.1, "Ship the timeline");
    assert_eq!(sent.2.len(), 36, "correlation id is a uuid");
    assert!(rt.state.app.composer.sending, "submission is optimistic");
    assert!(rt.state.draft.text.is_empty(), "the draft is cleared");

    let optimistic = rt
        .state
        .app
        .timelines
        .get("agt_ui")
        .is_some_and(|state_timeline| {
            state_timeline.tail.iter().any(|row| {
                matches!(&row.kind, TimelineRowKind::UserMessage { text, optimistic: true, .. } if text == "Ship the timeline")
            })
        });
    assert!(optimistic, "the optimistic user row is appended");
}

#[test]
fn prompt_ids_are_unique_across_shell_instances() {
    let send = |state: AppState| {
        let mut rt = runtime(state);
        rt.state.draft.replace_text("hola");
        rt.frame(0.0);
        click(&mut rt, SEND_KEY);
        rt.state
            .outbox
            .iter()
            .find_map(|command| match command {
                ClientCommand::SendMessage {
                    client_message_id, ..
                } => Some(client_message_id.clone()),
                _ => None,
            })
            .expect("a send command is queued")
    };
    let first = send(build_demo_scene());
    let second = send(build_demo_scene());
    assert_ne!(first, second, "a fresh process must not reuse a message id");
    assert_eq!(first.len(), 36, "ids are uuids, not a per-process counter");
}

#[test]
fn timeline_and_composer_columns_are_centered_at_820() {
    let rt = runtime(build_demo_scene());
    for key in [TIMELINE_COLUMN_KEY, COMPOSER_COLUMN_KEY] {
        let width = rt
            .elements()
            .into_iter()
            .find(|element| !element.exiting && element.key.as_deref() == Some(key))
            .map_or(0.0, |element| element.rect[2]);
        assert!(
            (width - 820.0).abs() < 1.0,
            "{key} is an 820pt column, got {width}"
        );
    }
}

#[test]
fn stop_button_cancels_the_running_agent() {
    let mut rt = runtime(build_streaming_scene());
    click(&mut rt, STOP_KEY);
    assert!(
        rt.state.outbox.iter().any(|command| matches!(
            command,
            ClientCommand::CancelAgent { agent_id } if agent_id == "agt_ui"
        )),
        "stop queues a cancel_agent command"
    );
}

#[test]
fn load_older_requests_the_previous_page_with_the_timeline_cursor() {
    let mut rt = runtime(build_demo_scene());
    click(&mut rt, LOAD_OLDER_KEY);
    let fetched = rt
        .state
        .outbox
        .iter()
        .find_map(|command| match command {
            ClientCommand::FetchTimeline {
                agent_id,
                direction,
                cursor,
                ..
            } => Some((agent_id.clone(), *direction, cursor.clone())),
            _ => None,
        })
        .expect("a fetch_agent_timeline command is queued");
    assert_eq!(fetched.0, "agt_ui");
    assert_eq!(fetched.1, TimelineDirection::Before);
    assert_eq!(
        fetched.2,
        Some(TimelineCursor {
            epoch: "epoch-demo-1".to_string(),
            seq: 10
        })
    );
    assert!(
        rt.state.app.timelines["agt_ui"].loading_older,
        "the page is marked as loading"
    );
}

#[test]
fn selecting_an_agent_with_pending_permissions_shows_the_banner() {
    let mut rt = runtime(build_demo_scene());
    click(&mut rt, &agent_row_key("agt_perm"));
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find(PERMISSION_BANNER_KEY).is_some(),
        "pending permissions block the timeline with a read-only banner"
    );
}

#[test]
fn syncing_selection_subscribes_once_to_the_selected_agent() {
    let mut rt = runtime(build_demo_scene());
    rt.state.outbox.clear();

    assert!(
        rt.state.sync_selection(),
        "the first sync changes the subscription"
    );
    assert!(
        matches!(
            rt.state.outbox.first(),
            Some(ClientCommand::SetTimelineSubscription { agent_ids }) if agent_ids == &vec!["agt_ui".to_string()]
        ),
        "the selected agent is subscribed"
    );
    assert!(
        matches!(
            rt.state.outbox.get(1),
            Some(ClientCommand::FetchTimeline {
                direction: TimelineDirection::Tail,
                ..
            })
        ),
        "the tail page is requested"
    );
    assert!(!rt.state.sync_selection(), "repeating the sync is a no-op");
}

#[test]
fn closing_the_viewer_lets_the_same_selection_open_again() {
    assert!(
        crate::ui::shell::should_open(Some("a.txt"), "a.txt", None),
        "a file the viewer closed must reopen"
    );
    assert!(
        !crate::ui::shell::should_open(Some("a.txt"), "a.txt", Some("a.txt")),
        "an already open file must not be read again"
    );
    assert!(
        crate::ui::shell::should_open(None, "a.txt", None),
        "the first selection opens"
    );
    assert!(
        crate::ui::shell::should_open(Some("a.txt"), "b.txt", Some("a.txt")),
        "a changed selection opens"
    );
}

/// The workspace the demo scene selects, which the pane fixture answers for.
const PANE_CWD: &str = SCENE_CWD;
/// A second workspace of the demo scene.
const OTHER_CWD: &str = "/workspace/paseo-main";
/// The file the pane fixture opens.
const PANE_FILE: &str = "src/main.rs";
/// The content the pane fixture shows in the open file.
const PANE_TEXT: &str = "fn main() {}\n";

/// Drains one daemon event into the shell, queueing whatever follow-up it asks for.
fn deliver(state: &mut ShellState, event: DaemonEvent) {
    for command in state.app.apply_event(event) {
        state.dispatch(command);
    }
}

fn take_outbox(state: &mut ShellState) -> Vec<ClientCommand> {
    std::mem::take(&mut state.outbox)
}

/// The shape of one command, without the correlation ids a reconnect renumbers.
fn describe(command: &ClientCommand) -> String {
    match command {
        ClientCommand::ReadDirectory { path, .. } => {
            format!("read-directory {}", path.as_deref().unwrap_or("."))
        }
        ClientCommand::ReadFile { path, .. } => format!("read-file {path}"),
        ClientCommand::SubscribeFile { path, .. } => format!("subscribe-file {path}"),
        ClientCommand::SubscribeDiff { .. } => String::from("subscribe-diff"),
        ClientCommand::CheckoutStatus { .. } => String::from("checkout-status"),
        ClientCommand::CheckoutPrStatus { .. } => String::from("checkout-pr-status"),
        ClientCommand::SubscribeTerminals { .. } => String::from("subscribe-terminals"),
        ClientCommand::AttachTerminal { terminal_id, .. } => {
            format!("attach-terminal {terminal_id}")
        }
        ClientCommand::DetachTerminal { terminal_id } => format!("detach-terminal {terminal_id}"),
        other => format!("{other:?}"),
    }
}

fn described(commands: &[ClientCommand]) -> Vec<String> {
    commands.iter().map(describe).collect()
}

/// The workspace a command asks about, when it asks about one.
fn workspace_of(command: &ClientCommand) -> Option<&str> {
    match command {
        ClientCommand::ReadDirectory { cwd, .. }
        | ClientCommand::ReadFile { cwd, .. }
        | ClientCommand::SubscribeFile { cwd, .. }
        | ClientCommand::SubscribeDiff { cwd, .. }
        | ClientCommand::CheckoutStatus { cwd }
        | ClientCommand::CheckoutPrStatus { cwd } => Some(cwd),
        _ => None,
    }
}

fn directory_request(commands: &[ClientCommand], path: Option<&str>) -> String {
    commands
        .iter()
        .find_map(|command| match command {
            ClientCommand::ReadDirectory {
                request_id,
                path: asked,
                ..
            } if asked.as_deref() == path => Some(request_id.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no read-directory for {path:?} in {commands:?}"))
}

fn file_read_request(commands: &[ClientCommand]) -> String {
    commands
        .iter()
        .find_map(|command| match command {
            ClientCommand::ReadFile { request_id, .. } => Some(request_id.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no read-file in {commands:?}"))
}

fn listing(request_id: &str, path: &str, entries: &[(&str, EntryKind)]) -> DaemonEvent {
    DaemonEvent::Explorer(Box::new(ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: PANE_CWD.to_string(),
        path: path.to_string(),
        mode: ExplorerMode::List,
        outcome: Ok(ExplorerOutcome::Directory(ExplorerDirectory {
            path: path.to_string(),
            entries: entries
                .iter()
                .map(|(name, kind)| ExplorerEntry {
                    name: (*name).to_string(),
                    path: if path == "." {
                        (*name).to_string()
                    } else {
                        format!("{path}/{name}")
                    },
                    kind: *kind,
                    size: 128,
                    modified_at: "2026-12-02T00:00:00Z".to_string(),
                })
                .collect(),
        })),
    }))
}

fn file_content(request_id: &str, path: &str, content: &str) -> DaemonEvent {
    DaemonEvent::Explorer(Box::new(ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: PANE_CWD.to_string(),
        path: path.to_string(),
        mode: ExplorerMode::File,
        outcome: Ok(ExplorerOutcome::File(ExplorerFile {
            path: path.to_string(),
            kind: FileKind::Text,
            encoding: ContentEncoding::Utf8,
            content: Some(content.to_string()),
            mime_type: Some("text/rust".to_string()),
            size: content.len() as u64,
            modified_at: "2026-12-02T00:00:00Z".to_string(),
            revision: Some("1:1".to_string()),
        })),
    }))
}

fn ready_version(path: &str) -> FileVersion {
    FileVersion::Ready {
        cwd: PANE_CWD.to_string(),
        path: path.to_string(),
        size: PANE_TEXT.len() as u64,
        modified_at: "2026-12-02T00:00:00Z".to_string(),
        revision: "1:1".to_string(),
        kind: FileKind::Text,
        mime_type: "text/rust".to_string(),
    }
}

fn checkout_git(branch: &str) -> CheckoutStatusPayload {
    CheckoutStatusPayload::Git(CheckoutStatusGit {
        cwd: PANE_CWD.to_string(),
        request_id: "checkout-status-1".to_string(),
        error: None,
        is_git: true,
        is_paseo_owned_worktree: false,
        repo_root: PANE_CWD.to_string(),
        current_branch: Some(branch.to_string()),
        is_dirty: false,
        base_ref: Some("main".to_string()),
        ahead_behind: None,
        ahead_of_origin: None,
        behind_of_origin: None,
        has_remote: false,
        remote_url: None,
        forge_web: None,
    })
}

fn modified_revision(slot: u8, number: u64) -> Revision {
    Revision {
        slot,
        revision: number,
        entries: vec![Entry {
            path: PANE_FILE.to_string(),
            old_path: None,
            change: Change::Modified,
            content: Content::Text,
            additions: 1,
            deletions: 0,
            body: true,
        }],
        bodies: vec![Body {
            path: PANE_FILE.to_string(),
            hunks: vec![Hunk {
                old_start: 1,
                old_count: 0,
                new_start: 1,
                new_count: 1,
                lines: vec![DiffLine {
                    kind: LineKind::Add,
                    content: "fn main() {}".to_string(),
                }],
            }],
        }],
        diff_too_large: false,
        omitted: Vec::new(),
        error: None,
    }
}

/// The terminal the reconnect fixture attaches.
const TERM_ID: &str = "term-reconnect";
/// The screen the first socket painted.
const TERM_STALE_ROW: &str = "stale screen";
/// The row the daemon's replay carries.
const TERM_REPLAY_ROW: &str = "fresh replay";
/// Terminal viewport the fixture measures: 800x320 points at 8x16 point cells.
const TERM_SIZE: TerminalSize = TerminalSize {
    rows: 20,
    cols: 100,
};

/// A shell on a live connection whose four panes already answered once, with the socket's
/// requests and their correlation ids consumed.
fn shell_with_pane_data() -> ShellState {
    let mut state = ShellState::new(build_demo_scene());
    state.panel = Panel::Diff;
    state.sync_panes();
    let commands = take_outbox(&mut state);

    let root = directory_request(&commands, None);
    deliver(
        &mut state,
        listing(
            &root,
            ".",
            &[
                ("src", EntryKind::Directory),
                ("README.md", EntryKind::File),
            ],
        ),
    );
    for command in state.app.explorer.toggle("src") {
        state.dispatch(command);
    }
    let commands = take_outbox(&mut state);
    let src = directory_request(&commands, Some("src"));
    deliver(
        &mut state,
        listing(&src, "src", &[(PANE_FILE, EntryKind::File)]),
    );

    state.app.explorer.select(Some(PANE_FILE));
    state.sync_panes();
    let commands = take_outbox(&mut state);
    let read = file_read_request(&commands);
    deliver(&mut state, file_content(&read, PANE_FILE, PANE_TEXT));
    deliver(
        &mut state,
        DaemonEvent::FileSubscribed(Box::new(FileSubscribed {
            subscription_id: "file-sub-1".to_string(),
            version: ready_version(PANE_FILE),
        })),
    );

    deliver(
        &mut state,
        DaemonEvent::Diff(DiffEvent::Subscribed {
            subscription_id: "diff-sub-1".to_string(),
            slot: 4,
        }),
    );
    deliver(
        &mut state,
        DaemonEvent::Diff(DiffEvent::Revision(modified_revision(4, 1))),
    );
    deliver(
        &mut state,
        DaemonEvent::CheckoutStatus(Box::new(checkout_git("main"))),
    );

    assert!(
        state.outbox.is_empty(),
        "the fixture consumed every answer, left {:?}",
        state.outbox
    );
    state
}

/// Drops the socket, which invalidates every pane's handles and keeps what each one shows.
fn drop_socket(state: &mut ShellState) {
    deliver(
        state,
        DaemonEvent::Disconnected {
            reason: String::from("eof"),
        },
    );
}

/// Returns every command a fresh connection queues on its own.
fn connect(state: &mut ShellState) -> Vec<ClientCommand> {
    for command in state
        .app
        .apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-2"))))
    {
        state.dispatch(command);
    }
    take_outbox(state)
}

fn terminal_info(id: &str, workspace_id: &str) -> TerminalInfo {
    TerminalInfo {
        id: id.to_string(),
        name: format!("Terminal {id}"),
        cwd: PANE_CWD.to_string(),
        workspace_id: Some(workspace_id.to_string()),
        title: None,
        created_at: Some("2026-12-02T00:00:00Z".to_string()),
        activity: None,
    }
}

/// The directory answer the daemon sends for the selected workspace.
fn terminal_directory(state: &ShellState, ids: &[&str]) -> DaemonEvent {
    let workspace = state
        .app
        .selected_workspace_id
        .clone()
        .expect("the fixture selects a workspace");
    DaemonEvent::Terminal(TerminalEvent::Directory {
        workspace_id: Some(workspace.clone()),
        cwd: None,
        terminals: ids.iter().map(|id| terminal_info(id, &workspace)).collect(),
    })
}

fn terminal_replay(state: &mut ShellState, rows: u16, cols: u16) {
    for step in [
        ReplayStep::Begin { rows, cols },
        ReplayStep::Data(TERM_REPLAY_ROW.as_bytes().to_vec()),
        ReplayStep::End,
    ] {
        deliver(
            state,
            DaemonEvent::Terminal(TerminalEvent::Replay {
                terminal_id: TERM_ID.to_string(),
                step,
            }),
        );
    }
}

/// A shell showing one terminal on a live socket, painted by output from that socket.
fn shell_with_attached_terminal() -> ShellState {
    let mut state = ShellState::new(build_demo_scene());
    state.terminal_open = true;
    state.terminal_pane.note_metrics(8.0, 16.0);
    state.terminal_pane.note_size(800.0, 320.0);

    assert!(
        state.sync_terminals(),
        "the first poll asks for the terminal directory"
    );
    let commands = take_outbox(&mut state);
    assert_eq!(described(&commands), vec!["subscribe-terminals"]);

    let directory = terminal_directory(&state, &[TERM_ID]);
    deliver(&mut state, directory);
    assert!(
        state.sync_terminal_view(0.0),
        "the first poll attaches the newest terminal"
    );
    let commands = take_outbox(&mut state);
    assert_eq!(
        commands,
        vec![ClientCommand::AttachTerminal {
            terminal_id: TERM_ID.to_string(),
            size: TERM_SIZE,
        }],
        "the fixture attaches once"
    );

    deliver(
        &mut state,
        DaemonEvent::Terminal(TerminalEvent::Attached {
            terminal_id: TERM_ID.to_string(),
            slot: 2,
        }),
    );
    deliver(
        &mut state,
        DaemonEvent::Terminal(TerminalEvent::Output {
            terminal_id: TERM_ID.to_string(),
            bytes: TERM_STALE_ROW.as_bytes().to_vec(),
        }),
    );
    state.app.terminal.flush_output(DEFAULT_FLUSH_BUDGET);
    assert_eq!(
        state
            .app
            .terminal
            .session(TERM_ID)
            .expect("session")
            .screen
            .row_text(0),
        TERM_STALE_ROW,
        "the fixture shows the first socket's screen"
    );
    assert!(state.outbox.is_empty(), "the fixture consumed every answer");
    state
}

#[test]
fn the_first_connect_requests_every_pane_resource_once() {
    let mut state = ShellState::new(build_demo_scene());

    assert!(
        state.sync_panes(),
        "the first sync opens the selected workspace"
    );
    let commands = take_outbox(&mut state);
    assert_eq!(
        described(&commands),
        vec!["read-directory .", "checkout-status", "checkout-pr-status"],
        "a fresh connection asks for the tree and the repository once"
    );
    assert!(
        commands
            .iter()
            .all(|command| workspace_of(command) == Some(PANE_CWD)),
        "every first request belongs to the selected workspace: {commands:?}"
    );

    assert!(!state.sync_panes(), "the settled panes ask nothing again");
    assert!(state.outbox.is_empty(), "no duplicate on a live socket");
}

#[test]
fn a_reconnect_reissues_every_pane_resource_once() {
    let mut state = shell_with_pane_data();
    drop_socket(&mut state);
    assert!(
        !state.sync_panes(),
        "nothing is reissued while the socket is down"
    );
    assert!(
        state.outbox.is_empty(),
        "an offline request would be dropped by the client"
    );
    let timeline = connect(&mut state);
    assert_eq!(
        timeline
            .iter()
            .filter(|command| matches!(
                command,
                ClientCommand::SetTimelineSubscription { .. } | ClientCommand::FetchTimeline { .. }
            ))
            .count(),
        2,
        "the connection answers the timeline itself: {timeline:?}"
    );

    assert!(state.sync_panes(), "the reconnect repaints the panes");
    let commands = take_outbox(&mut state);
    assert_eq!(
        described(&commands),
        vec![
            "read-directory .",
            "read-directory src",
            "checkout-status",
            "checkout-pr-status",
            "read-file src/main.rs",
            "subscribe-file src/main.rs",
            "subscribe-diff",
        ],
        "exactly one request per active pane resource, no duplicates"
    );
    assert!(
        commands
            .iter()
            .all(|command| workspace_of(command) == Some(PANE_CWD)),
        "every reissued request belongs to the workspace the pane shows: {commands:?}"
    );

    assert!(!state.sync_panes(), "the reissued panes ask nothing again");
    assert!(
        state.outbox.is_empty(),
        "a second sync after the reconnect duplicates nothing: {:?}",
        state.outbox
    );
}

#[test]
fn a_reconnect_keeps_every_pane_visible() {
    let mut state = shell_with_pane_data();
    drop_socket(&mut state);
    connect(&mut state);
    state.sync_panes();

    assert_eq!(
        state.app.explorer.rows().len(),
        3,
        "the tree keeps its listings and its expansion"
    );
    let FileView::Text { content, .. } = state.app.files.view() else {
        panic!(
            "the viewer keeps its file, got {:?}",
            state.app.files.view()
        );
    };
    assert_eq!(content, PANE_TEXT);
    let GitStatus::Repo(git) = state.app.git.status() else {
        panic!(
            "the git surface keeps its report, got {:?}",
            state.app.git.status()
        );
    };
    assert_eq!(git.current_branch.as_deref(), Some("main"));
    let DiffUpdate::Ready { files, .. } = state.app.diff.update() else {
        panic!(
            "the comparison keeps its revision, got {:?}",
            state.app.diff.update()
        );
    };
    assert_eq!(files.len(), 1, "the rendered comparison stays on screen");
}

#[test]
fn a_reconnect_after_a_workspace_switch_asks_only_for_the_new_scope() {
    let mut state = ShellState::new(build_demo_scene());
    state.sync_panes();
    take_outbox(&mut state);

    deliver(
        &mut state,
        DaemonEvent::Disconnected {
            reason: String::from("eof"),
        },
    );
    state.select_workspace("ws_main");
    connect(&mut state);
    take_outbox(&mut state);

    assert!(state.sync_panes(), "the new scope is opened");
    assert_eq!(
        described(&state.outbox),
        vec!["read-directory .", "checkout-status", "checkout-pr-status"],
        "the new workspace is opened once"
    );
    assert!(
        state
            .outbox
            .iter()
            .all(|command| workspace_of(command) == Some(OTHER_CWD)),
        "nothing is asked for the workspace the panes left: {:?}",
        state.outbox
    );
}

#[test]
fn the_first_connect_attaches_the_newest_terminal_once() {
    let mut state = ShellState::new(build_demo_scene());
    state.terminal_open = true;
    state.terminal_pane.note_metrics(8.0, 16.0);
    state.terminal_pane.note_size(800.0, 320.0);

    assert!(
        state.sync_terminals(),
        "a fresh connection asks for the terminal directory once"
    );
    assert_eq!(
        described(&take_outbox(&mut state)),
        vec!["subscribe-terminals"],
        "only the directory is asked for until it answers"
    );

    let directory = terminal_directory(&state, &[TERM_ID]);
    deliver(&mut state, directory);
    assert!(
        state.sync_terminal_view(0.0),
        "the directory's newest terminal is attached"
    );
    assert_eq!(
        take_outbox(&mut state),
        vec![ClientCommand::AttachTerminal {
            terminal_id: TERM_ID.to_string(),
            size: TERM_SIZE,
        }],
        "the first attach is the only one"
    );

    assert!(
        !state.sync_terminals(),
        "the settled directory asks nothing again"
    );
    assert!(
        !state.sync_terminal_view(0.05),
        "the settled attachment asks nothing again"
    );
    assert!(state.outbox.is_empty(), "no duplicate on a live socket");
}

#[test]
fn a_reconnect_resubscribes_the_directory_and_reattaches_the_visible_terminal_once() {
    let mut state = shell_with_attached_terminal();
    drop_socket(&mut state);
    connect(&mut state);
    take_outbox(&mut state);

    assert!(
        state.sync_terminals(),
        "the reconnect asks for the terminal directory again"
    );
    assert!(
        state.sync_terminal_view(0.0),
        "the reconnect re-attaches the terminal the pane shows"
    );
    let commands = take_outbox(&mut state);
    assert_eq!(
        commands,
        vec![
            ClientCommand::SubscribeTerminals {
                workspace_id: state.app.selected_workspace_id.clone(),
                cwd: None,
            },
            ClientCommand::AttachTerminal {
                terminal_id: TERM_ID.to_string(),
                size: TERM_SIZE,
            },
        ],
        "one directory request and one re-attach at the viewport size, in that order"
    );
    assert_eq!(
        state.app.terminal.active.as_deref(),
        Some(TERM_ID),
        "the pane keeps showing the terminal it had"
    );

    assert!(
        !state.sync_terminals(),
        "the re-subscribed directory settles"
    );
    assert!(
        !state.sync_terminal_view(0.05),
        "the re-attached terminal settles"
    );
    assert!(
        state.outbox.is_empty(),
        "a second poll after the reconnect duplicates nothing: {:?}",
        state.outbox
    );
}

#[test]
fn a_reconnect_replaces_the_kept_screen_with_the_replay() {
    let mut state = shell_with_attached_terminal();
    drop_socket(&mut state);
    connect(&mut state);
    state.sync_terminals();
    state.sync_terminal_view(0.0);
    take_outbox(&mut state);

    assert_eq!(
        state
            .app
            .terminal
            .session(TERM_ID)
            .expect("session")
            .screen
            .row_text(0),
        "",
        "the re-attach drops the stale screen the reconnect kept"
    );

    deliver(
        &mut state,
        DaemonEvent::Terminal(TerminalEvent::Attached {
            terminal_id: TERM_ID.to_string(),
            slot: 5,
        }),
    );
    terminal_replay(&mut state, TERM_SIZE.rows, TERM_SIZE.cols);

    assert_eq!(
        state
            .app
            .terminal
            .session(TERM_ID)
            .expect("session")
            .screen
            .row_text(0),
        TERM_REPLAY_ROW,
        "the replay replaces the stale screen instead of appending to it"
    );
}

#[test]
fn a_terminal_the_fresh_directory_no_longer_lists_is_not_reattached() {
    let mut state = shell_with_attached_terminal();
    drop_socket(&mut state);
    connect(&mut state);
    take_outbox(&mut state);

    assert!(
        state.sync_terminals(),
        "the reconnect asks for the directory"
    );
    assert_eq!(
        described(&take_outbox(&mut state)),
        vec!["subscribe-terminals"]
    );

    let directory = terminal_directory(&state, &[]);
    deliver(&mut state, directory);
    assert!(
        state.app.terminal.active.is_none(),
        "a vanished terminal stops being the active one"
    );
    assert!(
        !state.sync_terminal_view(0.0),
        "nothing is attached for a terminal the directory dropped"
    );
    let commands = take_outbox(&mut state);
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, ClientCommand::AttachTerminal { .. })),
        "no re-attach for a vanished terminal: {commands:?}"
    );
    let session = state
        .app
        .terminal
        .session(TERM_ID)
        .expect("the session is kept for its exit state");
    assert!(session.exited, "a vanished terminal reports its exit");
    assert_eq!(
        state.terminal_pane.shown.as_deref(),
        Some(TERM_ID),
        "the pane keeps reporting the terminal it showed"
    );
}

#[test]
fn the_explorer_refresh_control_relists_the_root_and_every_expanded_directory() {
    let mut state = shell_with_pane_data();
    state.show_panel(Panel::Files);
    let mut rt = runtime_with(state);
    assert!(
        rt.find(REFRESH_KEY).is_some(),
        "the open tree offers a refresh control"
    );

    click(&mut rt, REFRESH_KEY);

    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        described(&commands),
        vec!["read-directory .", "read-directory src"],
        "one request for the root and one for every expanded directory"
    );
    assert!(
        commands
            .iter()
            .all(|command| workspace_of(command) == Some(PANE_CWD)),
        "the refresh stays in the workspace the tree shows: {commands:?}"
    );

    let root = directory_request(&commands, None);
    let src = directory_request(&commands, Some("src"));
    deliver(
        &mut rt.state,
        listing(
            &root,
            ".",
            &[
                ("src", EntryKind::Directory),
                ("README.md", EntryKind::File),
            ],
        ),
    );
    deliver(
        &mut rt.state,
        listing(&src, "src", &[(PANE_FILE, EntryKind::File)]),
    );
    assert_eq!(
        rt.state.app.explorer.rows().len(),
        3,
        "the fresh answers rebuild the tree under the expansion the user had"
    );
}

#[test]
fn the_diff_close_control_releases_the_stream_and_keeps_the_pane_closed() {
    let mut rt = runtime_with(shell_with_pane_data());
    assert!(
        rt.find(CLOSE_KEY).is_some(),
        "the open comparison offers a close control"
    );

    click(&mut rt, CLOSE_KEY);

    assert_eq!(
        take_outbox(&mut rt.state),
        vec![ClientCommand::UnsubscribeDiff {
            subscription_id: String::from("diff-sub-1"),
        }],
        "closing releases the stream the daemon gave the pane"
    );
    assert!(
        matches!(rt.state.app.diff.update(), DiffUpdate::Idle),
        "the pane forgets the comparison it closed"
    );
    rt.frame(1.0 / 60.0);
    assert!(
        has_text(&rt, "No comparison open"),
        "the pane falls back to its idle label"
    );

    rt.state.sync_panes();
    rt.state.sync_panes();
    assert!(
        rt.state.outbox.is_empty(),
        "the shell must not subscribe the comparison again on the next polls: {:?}",
        rt.state.outbox
    );
    assert!(
        matches!(rt.state.app.diff.update(), DiffUpdate::Idle),
        "the closed pane stays closed while the socket is up"
    );
}

#[test]
fn the_diff_panel_opens_the_comparison_again_after_a_close() {
    let mut rt = runtime_with(shell_with_pane_data());
    click(&mut rt, CLOSE_KEY);
    take_outbox(&mut rt.state);
    rt.state.sync_panes();
    assert!(
        rt.state.outbox.is_empty(),
        "a closed comparison stays closed until the user asks for it"
    );

    click(&mut rt, PANEL_FILES_KEY);
    click(&mut rt, PANEL_DIFF_KEY);

    assert!(
        rt.state.sync_panes(),
        "asking for the diff panel subscribes the comparison again"
    );
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        described(&commands),
        vec!["subscribe-diff"],
        "the reopened comparison is the only request"
    );
    assert!(
        commands
            .iter()
            .all(|command| workspace_of(command) == Some(PANE_CWD)),
        "the reopened comparison belongs to the selected workspace: {commands:?}"
    );
    assert!(
        matches!(rt.state.app.diff.update(), DiffUpdate::Loading),
        "the reopened comparison starts loading"
    );
    assert!(
        !rt.state.sync_panes(),
        "the reopened comparison is subscribed once"
    );
    assert!(rt.state.outbox.is_empty(), "nothing is asked twice");
}

#[test]
fn a_reconnect_does_not_resurrect_a_comparison_the_user_closed() {
    let mut state = shell_with_pane_data();
    assert!(state.close_diff(), "closing releases the stream");
    take_outbox(&mut state);

    drop_socket(&mut state);
    connect(&mut state);
    take_outbox(&mut state);

    state.sync_panes();
    let commands = take_outbox(&mut state);
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, ClientCommand::SubscribeDiff { .. })),
        "a reconnect re-subscribes only what the panes still show: {commands:?}"
    );
    assert!(
        matches!(state.app.diff.update(), DiffUpdate::Idle),
        "the closed comparison stays closed across the reconnect"
    );
}

/// The comparison a command batch subscribes, as `(base, head, merge_base, ignore_whitespace)`.
fn subscribed_compare(commands: &[ClientCommand]) -> (DiffEndpoint, DiffEndpoint, bool, bool) {
    let Some(ClientCommand::SubscribeDiff {
        base,
        head,
        merge_base,
        ignore_whitespace,
        ..
    }) = commands
        .iter()
        .find(|command| matches!(command, ClientCommand::SubscribeDiff { .. }))
    else {
        panic!("no subscribe-diff in {commands:?}");
    };
    (base.clone(), head.clone(), *merge_base, *ignore_whitespace)
}

/// The `HEAD` revision the pane opens first.
fn head_rev() -> DiffEndpoint {
    DiffEndpoint::Rev {
        rev: "HEAD".to_string(),
    }
}

#[test]
fn the_first_open_compares_head_against_the_worktree() {
    let mut state = ShellState::new(build_demo_scene());
    state.panel = Panel::Diff;

    assert!(state.sync_panes(), "the first sync opens the comparison");
    let commands = take_outbox(&mut state);
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Worktree, false, false),
        "the pane opens HEAD against the working tree with both flags off"
    );
}

#[test]
fn the_compare_preset_selector_resubscribes_the_selected_comparison() {
    let mut rt = runtime_with(shell_with_pane_data());
    for preset in ComparePreset::ALL {
        assert!(
            rt.find(preset_key(preset)).is_some(),
            "the toolbar offers every compare preset, missing {preset:?}"
        );
    }

    click(&mut rt, preset_key(ComparePreset::IndexWorktree));

    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        commands.first(),
        Some(&ClientCommand::UnsubscribeDiff {
            subscription_id: String::from("diff-sub-1"),
        }),
        "a new compare releases the stream the daemon gave the old one: {commands:?}"
    );
    assert_eq!(
        subscribed_compare(&commands),
        (DiffEndpoint::Index, DiffEndpoint::Worktree, false, false),
        "the selected preset is the comparison the daemon is asked for: {commands:?}"
    );
    assert!(
        matches!(rt.state.app.diff.update(), DiffUpdate::Loading),
        "the new comparison starts loading"
    );

    rt.state.sync_panes();
    assert!(
        rt.state.outbox.is_empty(),
        "the selected compare is subscribed once: {:?}",
        rt.state.outbox
    );
}

#[test]
fn selecting_the_same_compare_again_does_not_resubscribe() {
    let mut rt = runtime_with(shell_with_pane_data());
    click(&mut rt, preset_key(ComparePreset::HeadWorktree));
    assert!(
        rt.state.outbox.is_empty(),
        "the default compare is already open: {:?}",
        rt.state.outbox
    );
}

#[test]
fn the_ignore_whitespace_toggle_changes_the_open_comparison() {
    let mut rt = runtime_with(shell_with_pane_data());
    assert!(
        rt.find(IGNORE_WHITESPACE_KEY).is_some(),
        "the toolbar offers the whitespace toggle"
    );

    click(&mut rt, IGNORE_WHITESPACE_KEY);

    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        commands.len(),
        2,
        "turning a flag on replaces the open stream: {commands:?}"
    );
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Worktree, false, true),
        "the comparison is re-subscribed with whitespace ignored: {commands:?}"
    );

    rt.state.sync_panes();
    assert!(
        rt.state.outbox.is_empty(),
        "a flag change is subscribed once: {:?}",
        rt.state.outbox
    );

    click(&mut rt, IGNORE_WHITESPACE_KEY);
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Worktree, false, false),
        "turning it off asks for the plain comparison again: {commands:?}"
    );
}

#[test]
fn the_merge_base_toggle_is_offered_only_for_a_revision_base() {
    let mut rt = runtime_with(shell_with_pane_data());
    assert!(
        rt.find(MERGE_BASE_KEY).is_some(),
        "a HEAD base can compare from the merge base"
    );

    click(&mut rt, MERGE_BASE_KEY);
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Worktree, true, false),
        "the toggle asks the daemon for the merge base: {commands:?}"
    );

    click(&mut rt, preset_key(ComparePreset::IndexWorktree));
    assert!(
        rt.find(MERGE_BASE_KEY).is_none(),
        "an index base has no merge base, so the control is not offered"
    );
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        subscribed_compare(&commands),
        (DiffEndpoint::Index, DiffEndpoint::Worktree, false, false),
        "switching to an index base drops the merge base it cannot use: {commands:?}"
    );
}

#[test]
fn a_reconnect_resubscribes_the_selected_compare() {
    let mut rt = runtime_with(shell_with_pane_data());
    click(&mut rt, preset_key(ComparePreset::HeadIndex));
    take_outbox(&mut rt.state);
    deliver(
        &mut rt.state,
        DaemonEvent::Diff(DiffEvent::Subscribed {
            subscription_id: "diff-sub-2".to_string(),
            slot: 5,
        }),
    );

    drop_socket(&mut rt.state);
    connect(&mut rt.state);
    take_outbox(&mut rt.state);

    assert!(
        rt.state.sync_panes(),
        "the reconnect reissues the open panes"
    );
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Index, false, false),
        "the reconnect subscribes the comparison the user selected, not HEAD..worktree: {commands:?}"
    );
}

#[test]
fn a_compare_chosen_offline_is_subscribed_once_after_the_reconnect() {
    let mut rt = runtime_with(shell_with_pane_data());
    drop_socket(&mut rt.state);

    click(&mut rt, preset_key(ComparePreset::HeadIndex));
    click(&mut rt, MERGE_BASE_KEY);
    click(&mut rt, IGNORE_WHITESPACE_KEY);
    assert!(
        rt.state.outbox.is_empty(),
        "a compare change asks the daemon for nothing while the socket is down: {:?}",
        rt.state.outbox
    );

    connect(&mut rt.state);
    assert!(
        rt.state.sync_panes(),
        "the reconnect reissues the open panes"
    );
    let commands = take_outbox(&mut rt.state);
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, ClientCommand::SubscribeDiff { .. }))
            .count(),
        1,
        "the compare chosen offline is subscribed exactly once: {commands:?}"
    );
    assert_eq!(
        subscribed_compare(&commands),
        (head_rev(), DiffEndpoint::Index, true, true),
        "the reconnect asks for the compare and the flags the user selected: {commands:?}"
    );
}

/// The daemon failure the banner repeats.
const BANNER_ERROR: &str = "read_directory failed: permission denied (os error 13)";
/// A second, different daemon failure.
const OTHER_BANNER_ERROR: &str = "checkout_status failed: not a git repository";

#[test]
fn a_daemon_error_is_shown_verbatim_in_the_shell() {
    let mut rt = runtime(build_demo_scene());
    assert!(
        rt.find(ERROR_BANNER_KEY).is_none(),
        "a shell with no error draws no banner"
    );

    deliver(
        &mut rt.state,
        DaemonEvent::RpcError {
            request_id: String::from("req-1"),
            error: BANNER_ERROR.to_string(),
        },
    );
    rt.invalidate();
    rt.frame(0.0);

    assert_eq!(rt.state.app.last_error.as_deref(), Some(BANNER_ERROR));
    assert!(
        rt.find(ERROR_BANNER_KEY).is_some(),
        "the failed request raises the banner"
    );
    assert_eq!(
        text_of(&rt, ERROR_BANNER_TEXT_KEY).as_deref(),
        Some(BANNER_ERROR),
        "the banner repeats the message exactly and adds no label of its own"
    );
}

#[test]
fn the_error_banner_stays_visible_on_every_panel_and_scene() {
    for panel in [Panel::Timeline, Panel::Files, Panel::Diff, Panel::Git] {
        let mut shell = ShellState::new(build_demo_scene());
        shell.show_panel(panel);
        shell.app.last_error = Some(BANNER_ERROR.to_string());
        let rt = runtime_with(shell);
        assert!(
            rt.find(ERROR_BANNER_KEY).is_some(),
            "the banner shows on the {panel:?} panel"
        );
        assert_eq!(
            text_of(&rt, ERROR_BANNER_TEXT_KEY).as_deref(),
            Some(BANNER_ERROR),
            "the banner keeps the message on the {panel:?} panel"
        );
    }

    for (name, scene) in SHELL_SCENES {
        let mut shell = ShellState::new(AppState::new());
        scene(&mut shell);
        shell.app.last_error = Some(BANNER_ERROR.to_string());
        let rt = runtime_with(shell);
        assert!(
            rt.find(ERROR_BANNER_KEY).is_some(),
            "the banner shows in the {name} scene"
        );
    }
}

#[test]
fn the_error_banner_disappears_when_the_connection_returns() {
    let mut shell = ShellState::new(build_demo_scene());
    shell.app.last_error = Some(BANNER_ERROR.to_string());
    let mut rt = runtime_with(shell);
    assert!(
        rt.find(ERROR_BANNER_KEY).is_some(),
        "the seeded error raises the banner"
    );

    deliver(
        &mut rt.state,
        DaemonEvent::Connected(Box::new(ServerInfo::base("srv-1"))),
    );
    rt.invalidate();
    rt.frame(0.0);

    assert_eq!(rt.state.app.last_error, None, "the live socket clears it");
    assert!(
        rt.find(ERROR_BANNER_KEY).is_none(),
        "the banner goes away with the error it shows"
    );

    deliver(
        &mut rt.state,
        DaemonEvent::RpcError {
            request_id: String::from("req-2"),
            error: OTHER_BANNER_ERROR.to_string(),
        },
    );
    rt.invalidate();
    rt.frame(0.0);

    assert_eq!(
        text_of(&rt, ERROR_BANNER_TEXT_KEY).as_deref(),
        Some(OTHER_BANNER_ERROR),
        "the next failure replaces the dismissed one verbatim"
    );
}

#[test]
fn a_shell_without_an_error_renders_no_banner() {
    for (name, scene) in SHELL_SCENES {
        let mut shell = ShellState::new(AppState::new());
        scene(&mut shell);
        assert_eq!(
            shell.app.last_error, None,
            "the {name} scene seeds no daemon error"
        );
        let rt = runtime_with(shell);
        assert!(
            rt.find(ERROR_BANNER_KEY).is_none(),
            "the {name} scene draws no banner and keeps its layout"
        );
        assert_eq!(
            text_of(&rt, ERROR_BANNER_TEXT_KEY),
            None,
            "the {name} scene draws no banner text"
        );
    }
}
