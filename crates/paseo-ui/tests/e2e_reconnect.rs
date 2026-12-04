//! End-to-end proof that every pane re-subscribes after a reconnect.
//!
//! An in-process `paseo-daemon` serves a scratch git repository; the real `ClientHandle` carries
//! its answers into the real `AppState` and `ShellState`, and the shell's own `sync_*` calls drive
//! the panes exactly as the live bridge does. Nothing here fakes a pane, a subscription or a
//! socket: the assertions read the wire events the real daemon answered with, through the public
//! `DaemonEvent` interface, and the state the panes expose publicly.
//!
//! Two reconnects are covered, because the two halves of the contract differ:
//!
//! * `every_pane_resubscribes_and_recovers_when_the_daemon_restarts` stops the daemon and starts it
//!   again on the same address and home, which is the restart the shell must survive for the
//!   explorer, the viewer, the comparison and the repository surface.
//! * `the_terminal_resubscribes_and_replays_across_a_socket_drop` swaps the socket under a live
//!   daemon, because a terminal's PTY lives in the daemon process: a restart destroys the PTY, so
//!   only a socket drop can prove the re-attach and the replay it earns.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use paseo_proto::explorer::ExplorerMode;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use paseo_ui::data::client::{
    ClientCommand, ClientHandle, DaemonEvent, ReconnectPolicy, WakeCallback,
};
use paseo_ui::data::diff::DiffEvent;
use paseo_ui::data::discovery::{EndpointConfig, resolve_endpoint};
use paseo_ui::data::terminal::{ReplayStep, TerminalEvent};
use paseo_ui::diff::state::DiffUpdate;
use paseo_ui::files::state::FileView;
use paseo_ui::git::state::GitStatus;
use paseo_ui::state::AppState;
use paseo_ui::ui::ShellState;
use paseo_ui::ui::shell::Panel;
use serde_json::json;

/// How long the daemon, the client or the shell may take before the test gives up.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How often the pump checks for events and pane state.
const POLL: Duration = Duration::from_millis(15);
/// How long the pump keeps draining after a recovery, to catch a duplicate request.
const SETTLE: Duration = Duration::from_millis(700);
/// Workspace the seeded registry names.
const WORKSPACE_ID: &str = "wks_reconnect";
/// The tracked file the panes open, modify and watch.
const FILE: &str = "notes.txt";
/// A second tracked directory, expanded so the explorer reissues more than its root.
const DIR: &str = "pkg";
/// The tracked file inside [`DIR`].
const DIR_FILE: &str = "pkg/extra.txt";
/// What [`FILE`] holds in the initial commit.
const BEFORE: &str = "hello from the reconnect test\n";
/// What the working tree holds before the socket is lost.
const AFTER: &str = "hello from the reconnect test, changed\n";
/// What the working tree holds after the reconnect, written while the new socket is live.
const LIVE: &str = "hello from the reconnect test, changed again\n";

/// Scratch state for one run, outside the worktree and removed when it goes away.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("paseo-ui-reconnect-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create the scratch directory");
        assert!(
            !root.starts_with(env!("CARGO_MANIFEST_DIR")),
            "scratch state must live outside the worktree: {}",
            root.display()
        );
        Self { root }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// An in-process `paseo-daemon` on its own runtime, so stopping it aborts the listener and every
/// spawned handler at once, like a real daemon exit.
struct Daemon {
    addr: String,
    home: PaseoHome,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Daemon {
    async fn start(home: PaseoHome, claude_dir: PathBuf, listen: String) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build the daemon runtime");
        let task_home = home.clone();
        runtime.spawn(async move {
            let options = paseo_daemon::RunOptions {
                home: task_home,
                config: DaemonConfig::default(),
                listen: Some(listen),
                password: None,
                claude_config_dir: Some(claude_dir),
                // No provider runs in these tests; the terminal test only needs a host shell.
                claude_binary: None,
            };
            if let Err(error) = paseo_daemon::run(options).await {
                eprintln!("the in-process daemon exited: {error:#}");
            }
        });
        let addr = wait_for_address(&home).await;
        Self {
            addr,
            home,
            runtime: Some(runtime),
        }
    }

    /// Stops the daemon and hands back what a restart on the same address needs.
    async fn stop(mut self) -> (PaseoHome, String) {
        if let Some(runtime) = self.runtime.take() {
            tokio::task::spawn_blocking(move || {
                runtime.shutdown_timeout(Duration::from_millis(100));
            })
            .await
            .expect("shutdown the daemon runtime");
        }
        (self.home.clone(), self.addr.clone())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

async fn wait_for_address(home: &PaseoHome) -> String {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Ok(Some(record)) = PidRecord::read(&home.pid_path()) {
            return record.listen;
        }
        assert!(
            Instant::now() < deadline,
            "the daemon never wrote its pid record"
        );
        tokio::time::sleep(POLL).await;
    }
}

/// Seeds a project and one workspace rooted at `repo`.
fn seed(home: &PaseoHome, repo: &str) {
    std::fs::create_dir_all(home.root().join("projects")).expect("create projects");
    std::fs::create_dir_all(home.agents_path()).expect("create agents");
    let projects = json!([{
        "projectId": "prj_reconnect", "rootPath": repo, "kind": "non_git",
        "displayName": "Reconnect", "createdAt": "2026-12-02T00:00:00Z",
        "updatedAt": "2026-12-02T00:00:00Z"
    }]);
    std::fs::write(home.projects_path(), projects.to_string()).expect("write projects.json");
    let workspaces = json!([{
        "workspaceId": WORKSPACE_ID, "projectId": "prj_reconnect", "cwd": repo,
        "kind": "directory", "displayName": "Reconnect",
        "createdAt": "2026-12-02T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z"
    }]);
    std::fs::write(home.workspaces_path(), workspaces.to_string()).expect("write workspaces.json");
}

fn run_git(cwd: &str, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Paseo Test")
        .env("GIT_AUTHOR_EMAIL", "test@paseo.invalid")
        .env("GIT_COMMITTER_NAME", "Paseo Test")
        .env("GIT_COMMITTER_EMAIL", "test@paseo.invalid")
        .status()
        .expect("git must be runnable");
    assert!(status.success(), "git {args:?} failed");
}

/// Builds a scratch git repository with [`FILE`] modified in the working tree and [`DIR_FILE`]
/// committed and clean, so the comparison carries exactly one changed file.
fn seed_repository(scratch: &Scratch) -> String {
    let repo_dir = scratch.root.join("repo");
    std::fs::create_dir_all(repo_dir.join("pkg")).expect("create the repository directory");
    let repo = repo_dir.to_string_lossy().to_string();
    std::fs::write(repo_dir.join(FILE), BEFORE).expect("write the tracked file");
    std::fs::write(repo_dir.join(DIR_FILE), "extra\n").expect("write the tracked nested file");
    run_git(&repo, &["init"]);
    run_git(&repo, &["add", FILE, DIR_FILE]);
    run_git(&repo, &["commit", "-m", "init"]);
    std::fs::write(repo_dir.join(FILE), AFTER).expect("modify the tracked file");
    repo
}

/// Connects the real WebSocket client to the daemon's loopback endpoint.
fn connect(addr: &str) -> ClientHandle {
    let endpoint = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(addr.to_string()),
        ..EndpointConfig::default()
    })
    .expect("resolve the loopback endpoint");
    let wake: WakeCallback = Arc::new(|| {});
    ClientHandle::spawn_on_with_policy(
        &tokio::runtime::Handle::current(),
        endpoint,
        wake,
        ReconnectPolicy {
            initial: Duration::from_millis(50),
            max: Duration::from_millis(150),
        },
    )
}

/// Seconds since the first pump, which is the clock the shell's resize debounce reads.
fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Everything the daemon answered on one socket, recorded before the event reaches the panes.
#[derive(Default)]
struct Wire {
    connected: usize,
    disconnected: usize,
    explorer: Vec<(String, String)>,
    file_subscribed: Vec<String>,
    file_changed: Vec<String>,
    diff_subscribed: Vec<(String, u8)>,
    /// `(slot, revision)` of every complete revision frame.
    diff_revisions: Vec<(u8, u64)>,
    checkout_status: usize,
    directories: usize,
    attached: Vec<String>,
    attach_failed: Vec<String>,
    replays: usize,
    outputs: usize,
}

impl Wire {
    /// Folds one event into the counters, before the domain state sees it.
    fn absorb(&mut self, event: &DaemonEvent) {
        match event {
            DaemonEvent::Connected(_) => self.connected += 1,
            DaemonEvent::Disconnected { .. } => self.disconnected += 1,
            DaemonEvent::Explorer(answer) => {
                if answer.mode == ExplorerMode::List {
                    self.explorer
                        .push((answer.cwd.clone(), answer.path.clone()));
                }
            }
            DaemonEvent::FileSubscribed(subscribed) => {
                self.file_subscribed
                    .push(subscribed.subscription_id.clone());
            }
            DaemonEvent::FileChanged {
                subscription_id, ..
            } => self.file_changed.push(subscription_id.clone()),
            DaemonEvent::Diff(DiffEvent::Subscribed {
                subscription_id,
                slot,
            }) => self.diff_subscribed.push((subscription_id.clone(), *slot)),
            DaemonEvent::Diff(DiffEvent::Revision(revision)) => {
                self.diff_revisions.push((revision.slot, revision.revision));
            }
            DaemonEvent::CheckoutStatus(_) => self.checkout_status += 1,
            DaemonEvent::Terminal(event) => self.absorb_terminal(event),
            // Everything else (a diff refusal, a timeline page) is not part of this contract.
            _ => {}
        }
    }

    fn absorb_terminal(&mut self, event: &TerminalEvent) {
        match event {
            TerminalEvent::Directory { .. } | TerminalEvent::Listed { .. } => {
                self.directories += 1;
            }
            TerminalEvent::Attached { terminal_id, .. } => self.attached.push(terminal_id.clone()),
            TerminalEvent::AttachFailed { terminal_id, .. } => {
                self.attach_failed.push(terminal_id.clone());
            }
            TerminalEvent::Output { .. } => self.outputs += 1,
            TerminalEvent::Replay { step, .. } => {
                if matches!(step, ReplayStep::Begin { .. }) {
                    self.replays += 1;
                }
            }
            _ => {}
        }
    }

    /// Forgets one socket, so the next counts only what the new one answered.
    fn clear(&mut self) {
        *self = Self::default();
    }

    /// How many directory listings this socket answered for `path`.
    fn listed(&self, path: &str) -> usize {
        self.explorer
            .iter()
            .filter(|(_, listed)| listed == path)
            .count()
    }
}

/// One poll: drains one event into the panes, then runs the shell's own `sync_*` calls.
async fn tick(state: &mut ShellState, wire: &mut Wire) {
    let event = {
        let Some(client) = state.client.as_mut() else {
            panic!("the client disappeared");
        };
        match tokio::time::timeout(POLL, client.recv()).await {
            Ok(Some(event)) => Some(event),
            Ok(None) => panic!("the client channel closed"),
            Err(_) => None,
        }
    };
    if let Some(event) = event {
        wire.absorb(&event);
        for command in state.app.apply_event(event) {
            state.dispatch(command);
        }
    }
    state.sync_terminals();
    state.sync_terminal_view(now());
    state.sync_panes();
}

/// Drains events and pumps the shell until `done` holds, or fails once [`TIMEOUT`] elapses.
async fn pump_until(
    state: &mut ShellState,
    wire: &mut Wire,
    what: &str,
    mut done: impl FnMut(&ShellState, &Wire) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(state, wire) {
        assert!(
            Instant::now() < deadline,
            "the panes never reached the expected state: {what}"
        );
        tick(state, wire).await;
    }
}

/// Keeps draining for a fixed span, so a duplicate request has time to show up.
async fn pump_for(state: &mut ShellState, wire: &mut Wire, span: Duration) {
    let deadline = Instant::now() + span;
    while Instant::now() < deadline {
        tick(state, wire).await;
    }
}

/// Fills the explorer, the viewer, the comparison and the git surface from the live daemon.
async fn fill_every_pane(state: &mut ShellState, wire: &mut Wire) {
    pump_until(state, wire, "the daemon handshake", |state, _| {
        state.app.connection.is_online()
    })
    .await;
    pump_until(state, wire, "the root listing", |state, _| {
        !state.app.explorer.rows().is_empty()
    })
    .await;
    for command in state.app.explorer.toggle(DIR) {
        state.dispatch(command);
    }
    pump_until(state, wire, "the expanded directory", |state, _| {
        row(state, DIR_FILE)
    })
    .await;
    state.app.explorer.select(Some(FILE));
    pump_until(state, wire, "the open file", |state, _| {
        matches!(state.app.files.view(), FileView::Text { content, .. } if content == AFTER)
    })
    .await;
    state.show_panel(Panel::Diff);
    pump_until(state, wire, "the comparison", |state, _| {
        matches!(state.app.diff.update(), DiffUpdate::Ready { .. })
    })
    .await;
    pump_until(state, wire, "the repository status", |state, _| {
        matches!(state.app.git.status(), GitStatus::Repo(_))
    })
    .await;
}

/// Pins the first socket's one request per pane and returns the stream ids it opened.
fn first_socket_streams(wire: &Wire) -> (String, String) {
    assert_eq!(
        wire.listed("."),
        1,
        "the root is listed once: {:?}",
        wire.explorer
    );
    assert_eq!(
        wire.listed(DIR),
        1,
        "the expanded directory is listed once: {:?}",
        wire.explorer
    );
    assert_eq!(wire.file_subscribed.len(), 1, "the file is watched once");
    assert_eq!(
        wire.diff_subscribed.len(),
        1,
        "the comparison is subscribed once"
    );
    assert_eq!(
        wire.checkout_status, 1,
        "the repository status is answered once"
    );
    (
        wire.file_subscribed[0].clone(),
        wire.diff_subscribed[0].0.clone(),
    )
}

/// Pins one re-subscription per pane on the new socket and returns the new file stream id.
fn resubscribed_streams(wire: &Wire, first_file: &str, first_diff: &str) -> String {
    assert_eq!(
        wire.listed("."),
        1,
        "the reconnect lists the root once: {:?}",
        wire.explorer
    );
    assert_eq!(
        wire.listed(DIR),
        1,
        "the reconnect lists the expanded directory once: {:?}",
        wire.explorer
    );
    assert_eq!(
        wire.file_subscribed.len(),
        1,
        "the reconnect watches the file once"
    );
    assert_eq!(
        wire.diff_subscribed.len(),
        1,
        "the reconnect subscribes the comparison once"
    );
    assert_eq!(
        wire.checkout_status, 1,
        "the reconnect asks for the status once"
    );
    assert!(
        !wire.diff_revisions.is_empty(),
        "the comparison delivered a revision"
    );
    let second_file = wire.file_subscribed[0].clone();
    assert_ne!(
        second_file, first_file,
        "the new socket names its own file stream"
    );
    assert_ne!(
        wire.diff_subscribed[0].0, first_diff,
        "the new socket names its own comparison stream"
    );
    second_file
}

/// Whether the tree draws a row for `path`.
fn row(state: &ShellState, path: &str) -> bool {
    state.app.explorer.rows().iter().any(|row| row.path == path)
}

/// The paths the comparison currently carries.
fn diff_paths(state: &ShellState) -> Vec<String> {
    match state.app.diff.update() {
        DiffUpdate::Ready { files, .. } => {
            files.iter().map(|file| file.path().to_string()).collect()
        }
        DiffUpdate::Idle | DiffUpdate::Loading | DiffUpdate::Failed { .. } => Vec::new(),
    }
}

/// Asserts every pane still shows the data it had, which is the contract for the gap itself.
fn assert_panes_visible(state: &ShellState, when: &str) {
    assert!(row(state, FILE), "the tree keeps {FILE} {when}");
    assert!(
        row(state, DIR_FILE),
        "the tree keeps the expanded {DIR} {when}"
    );
    let FileView::Text { content, .. } = state.app.files.view() else {
        panic!(
            "the viewer keeps its text {when}: {:?}",
            state.app.files.view()
        );
    };
    assert_eq!(content, AFTER, "the viewer keeps what it read {when}");
    assert_eq!(
        diff_paths(state),
        vec![FILE.to_string()],
        "the comparison keeps its file {when}"
    );
    let GitStatus::Repo(git) = state.app.git.status() else {
        panic!("the git surface keeps its report {when}");
    };
    assert!(
        git.current_branch.is_some(),
        "the report keeps its branch {when}"
    );
}

/// Whether the active terminal's parsed screen holds anything at all.
fn active_screen_has_text(state: &ShellState) -> bool {
    state.app.terminal.active_session().is_some_and(|session| {
        !session.replaying
            && session.slot.is_some()
            && (0..session.screen.size().rows)
                .any(|row| !session.screen.row_text(row).trim().is_empty())
    })
}

/// Whether the active terminal is still waiting for a daemon replay.
fn replaying(state: &ShellState) -> bool {
    state
        .app
        .terminal
        .active_session()
        .is_none_or(|session| session.replaying)
}

/// The screen's text: every non-blank row, trimmed, so two screens compare by what they show.
fn active_screen_text(state: &ShellState) -> String {
    let Some(session) = state.app.terminal.active_session() else {
        return String::from("<no active terminal>");
    };
    (0..session.screen.size().rows)
        .map(|row| session.screen.row_text(row).trim().to_string())
        .filter(|row| !row.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_pane_resubscribes_and_recovers_when_the_daemon_restarts() {
    let scratch = Scratch::new();
    let home = PaseoHome::at(scratch.root.join("home"));
    let claude_dir = scratch.root.join("claude");
    std::fs::create_dir_all(&claude_dir).expect("create the claude directory");
    let repo = scratch.root.join("repo");
    let repo_text = seed_repository(&scratch);
    seed(&home, &repo_text);
    let daemon = Daemon::start(home.clone(), claude_dir.clone(), "127.0.0.1:0".to_string()).await;
    let addr = daemon.addr.clone();

    let mut state = ShellState::new(AppState::new());
    state.client = Some(connect(&addr));
    state.app.selected_workspace_id = Some(WORKSPACE_ID.to_string());
    let mut wire = Wire::default();

    // The first socket fills every pane exactly once.
    fill_every_pane(&mut state, &mut wire).await;
    pump_for(&mut state, &mut wire, SETTLE).await;
    let (first_file, first_diff) = first_socket_streams(&wire);

    // The daemon goes away; the panes must keep everything they showed.
    let (home, same_addr) = daemon.stop().await;
    assert_eq!(
        same_addr, addr,
        "the daemon stopped on the address it listened on"
    );
    pump_until(&mut state, &mut wire, "the lost socket", |state, wire| {
        wire.disconnected >= 1 && !state.app.connection.is_online()
    })
    .await;
    assert_panes_visible(&state, "after the socket was lost");
    wire.clear();

    // The same home and the same address serve the next socket.
    let _restarted = Daemon::start(home, claude_dir, same_addr.clone()).await;
    pump_until(
        &mut state,
        &mut wire,
        "every pane re-subscribed",
        |state, wire| {
            wire.connected >= 1
                && wire.listed(".") == 1
                && wire.listed(DIR) == 1
                && wire.file_subscribed.len() == 1
                && wire.diff_subscribed.len() == 1
                && !wire.diff_revisions.is_empty()
                && wire.checkout_status == 1
                && matches!(state.app.diff.update(), DiffUpdate::Ready { .. })
                && matches!(state.app.files.view(), FileView::Text { .. })
                && matches!(state.app.git.status(), GitStatus::Repo(_))
        },
    )
    .await;
    pump_for(&mut state, &mut wire, SETTLE).await;

    let second_file = resubscribed_streams(&wire, &first_file, &first_diff);
    assert_panes_visible(&state, "after every pane re-subscribed");

    // The re-subscribed streams are live, not a one-shot answer.
    std::fs::write(repo.join(FILE), LIVE).expect("modify the file on disk");
    pump_until(&mut state, &mut wire, "the live update", |state, wire| {
        matches!(state.app.files.view(), FileView::Text { content, .. } if content == LIVE)
            && wire
                .diff_revisions
                .last()
                .is_some_and(|(_, revision)| *revision >= 2)
    })
    .await;
    assert_eq!(
        wire.file_changed.last(),
        Some(&second_file),
        "the change arrives on the re-subscribed file stream"
    );
    assert_eq!(
        diff_paths(&state),
        vec![FILE.to_string()],
        "the comparison keeps its file"
    );
}

/// Opens the terminal pane, lets the shell attach, and pins the first socket's one request each.
///
/// Returns the terminal the pane holds and the screen the daemon replayed for it.
async fn attach_terminal(state: &mut ShellState, wire: &mut Wire) -> (String, String) {
    pump_until(state, wire, "the workspace registry", |state, _| {
        state.app.selected_workspace().is_some()
    })
    .await;
    // Opening the pane creates the workspace's terminal, which the shell then attaches.
    state.toggle_terminal();
    pump_until(state, wire, "the terminal attachment", |state, wire| {
        assert!(
            wire.attach_failed.is_empty(),
            "the terminal could not be attached: {:?}",
            wire.attach_failed
        );
        active_screen_has_text(state)
    })
    .await;
    let screen = active_screen_text(state);
    assert!(
        !screen.trim().is_empty(),
        "the attach replayed the shell's screen: {screen}"
    );
    let terminal_id = state
        .app
        .terminal
        .active
        .clone()
        .expect("the pane holds the terminal it attached");
    // The subscribe answer is one directory message; creating the terminal pushes a second.
    assert!(
        wire.directories >= 1,
        "the first socket asked for the directory: {}",
        wire.directories
    );
    assert_eq!(
        wire.attached,
        vec![terminal_id.clone()],
        "the first socket attached once"
    );
    (terminal_id, screen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_terminal_resubscribes_and_replays_across_a_socket_drop() {
    let scratch = Scratch::new();
    let home = PaseoHome::at(scratch.root.join("home"));
    let claude_dir = scratch.root.join("claude");
    std::fs::create_dir_all(&claude_dir).expect("create the claude directory");
    let repo_dir = scratch.root.join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create the terminal working directory");
    let repo = repo_dir.to_string_lossy().to_string();
    seed(&home, &repo);
    let daemon = Daemon::start(home, claude_dir, "127.0.0.1:0".to_string()).await;
    let addr = daemon.addr.clone();

    let mut state = ShellState::new(AppState::new());
    state.client = Some(connect(&addr));
    state.app.selected_workspace_id = Some(WORKSPACE_ID.to_string());
    let mut wire = Wire::default();
    pump_until(&mut state, &mut wire, "the daemon handshake", |state, _| {
        state.app.connection.is_online()
    })
    .await;

    let (terminal_id, screen_before) = attach_terminal(&mut state, &mut wire).await;

    // Drop the socket under the live daemon: the PTY survives, the attachments do not.
    assert!(
        state
            .client
            .as_ref()
            .expect("the live client")
            .send(ClientCommand::Disconnect),
        "the client accepts the disconnect"
    );
    pump_until(
        &mut state,
        &mut wire,
        "the dropped socket",
        |state, wire| wire.disconnected >= 1 && !state.app.connection.is_online(),
    )
    .await;
    assert_eq!(
        active_screen_text(&state),
        screen_before,
        "the pane keeps the screen across the gap"
    );
    wire.clear();

    // The next socket is the reconnect the live bridge makes on its own.
    state.client = Some(connect(&addr));
    pump_until(
        &mut state,
        &mut wire,
        "the terminal re-attach",
        |state, wire| {
            wire.connected >= 1
                && wire.directories == 1
                && wire.attached == vec![terminal_id.clone()]
                && wire.replays >= 1
                && !replaying(state)
                && active_screen_text(state) == screen_before
        },
    )
    .await;
    pump_for(&mut state, &mut wire, SETTLE).await;

    // One directory, one attach and one replay, and no duplicate on a later poll.
    assert_eq!(
        wire.directories, 1,
        "the reconnect asks for the directory once"
    );
    assert_eq!(
        wire.attached,
        vec![terminal_id.clone()],
        "the reconnect attaches once"
    );
    assert_eq!(wire.replays, 1, "the daemon replays the screen once");
    assert!(
        !state.sync_terminals(),
        "a settled reconnect asks for nothing more"
    );
    assert!(
        !state.sync_terminal_view(now()),
        "a settled reconnect re-attaches nothing"
    );
    assert_eq!(wire.directories, 1, "the directory request is not repeated");
    assert_eq!(
        wire.attached,
        vec![terminal_id],
        "the attach is not repeated"
    );
}
