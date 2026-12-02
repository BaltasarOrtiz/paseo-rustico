//! Live daemon bridge for the Rune runtime and deterministic CLI scenes.

use std::sync::Arc;

use rune::Waker;

use super::shell::{Panel, ShellState};
use crate::data::client::{ClientCommand, ClientHandle, WakeCallback};
use crate::data::diff::Revision;
use crate::data::discovery::{DaemonEndpoint, EndpointConfig, resolve_endpoint};
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};
use crate::data::terminal::TerminalEvent;
use crate::diff::state::DiffState;
use crate::explorer::state::ExplorerState;
use crate::files::state::FileState;
use crate::git::state::GitState;
use crate::terminal::Size;
use crate::terminal::state::{DEFAULT_FLUSH_BUDGET, TerminalState};
use paseo_proto::checkout::{
    AheadBehind, CheckoutPrCheck, CheckoutPrStatus, CheckoutPrStatusPayload, CheckoutStatusGit,
    CheckoutStatusPayload, ForgeAuthState, ForgeMergeable,
};
use paseo_proto::diff::DiffEndpoint;
use paseo_proto::diff_frame::{Body, Change, Content, Entry, Hunk, Line as DiffLine, LineKind};
use paseo_proto::explorer::{
    ContentEncoding, EntryKind, ExplorerDirectory, ExplorerEntry, ExplorerFile, ExplorerMode,
};
use paseo_proto::files::FileKind;
use paseo_proto::terminal::TerminalInfo;

/// One deterministic scene: its `--scene` name and the initializer.
pub type Scene = (&'static str, fn(&mut ShellState));

/// Deterministic scenes exposed through Rune's `--scene` flag.
pub const SCENES: &[Scene] = &[
    ("demo", scene_demo),
    ("streaming", scene_streaming),
    ("offline", scene_offline),
    ("empty", scene_empty),
    ("terminal", scene_terminal),
    ("files", scene_files),
    ("diff", scene_diff),
    ("git", scene_git),
];

/// Fills the shell with the desktop demo scene.
pub fn scene_demo(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
    state.offline_scene = true;
}

/// Fills the shell with the live streaming scene.
pub fn scene_streaming(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_streaming_scene();
}

/// Fills the shell with the disconnected scene.
pub fn scene_offline(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_offline_scene();
}

/// Fills the shell with the connected-but-empty daemon scene.
pub fn scene_empty(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_empty_scene();
}

/// Terminal id the terminal scene attaches to.
pub const SCENE_TERMINAL_ID: &str = "term_demo";
/// First visible row of the terminal scene's screen.
pub const SCENE_FIRST_ROW: &str = "pty-ready";
const SCENE_OUTPUT: &[u8] = b"\x1b[32mpty-ready\x1b[0m\r\n$ ";

/// Fills the shell with the demo scene and one attached, already painted terminal.
pub fn scene_terminal(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
    state.offline_scene = true;
    state.terminal_open = true;
    let mut terminal = TerminalState::default();
    let terminal_info = TerminalInfo {
        id: SCENE_TERMINAL_ID.to_string(),
        name: "zsh".to_string(),
        cwd: "/tmp/paseo".to_string(),
        workspace_id: Some("ws_rune_ui".to_string()),
        title: Some("dev shell".to_string()),
        created_at: Some("2026-01-01T00:00:00.000Z".to_string()),
        activity: None,
    };
    terminal.apply(TerminalEvent::Directory {
        workspace_id: Some("ws_rune_ui".to_string()),
        cwd: None,
        terminals: vec![terminal_info],
    });
    let size = Size::new(24, 80);
    let _ = terminal.select(SCENE_TERMINAL_ID, size);
    terminal.apply(TerminalEvent::Attached {
        terminal_id: SCENE_TERMINAL_ID.to_string(),
        slot: 3,
    });
    terminal.apply(TerminalEvent::Output {
        terminal_id: SCENE_TERMINAL_ID.to_string(),
        bytes: SCENE_OUTPUT.to_vec(),
    });
    terminal.flush_output(DEFAULT_FLUSH_BUDGET);
    state.app.terminal = terminal;
    state.terminal_pane.shown = Some(SCENE_TERMINAL_ID.to_string());
}

/// The workspace directory the offline scenes claim.
pub const SCENE_CWD: &str = "/workspace/paseo-rustico";
/// The file the files scene opens.
pub const SCENE_FILE: &str = "src/main.rs";
/// The branch the git scene reports.
pub const SCENE_BRANCH: &str = "rust-rewrite";

const SCENE_TEXT: &str = r#"fn main() {
    println!("paseo");
}
"#;

fn scene_entry(path: &str, kind: EntryKind) -> ExplorerEntry {
    ExplorerEntry {
        name: path.rsplit('/').next().unwrap_or(path).to_string(),
        path: path.to_string(),
        kind,
        size: 128,
        modified_at: "2026-12-02T00:00:00Z".to_string(),
    }
}

fn scene_listing(request_id: &str, path: &str, entries: Vec<ExplorerEntry>) -> ExplorerAnswer {
    ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: SCENE_CWD.to_string(),
        path: path.to_string(),
        mode: ExplorerMode::List,
        outcome: Ok(ExplorerOutcome::Directory(ExplorerDirectory {
            path: path.to_string(),
            entries,
        })),
    }
}

fn scene_directory_request(commands: &[ClientCommand]) -> Option<String> {
    commands.first().and_then(|command| match command {
        ClientCommand::ReadDirectory { request_id, .. } => Some(request_id.clone()),
        _ => None,
    })
}

/// Fills the shell with the explorer and an open file.
pub fn scene_files(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
    state.offline_scene = true;
    state.panel = Panel::Files;
    let mut explorer = ExplorerState::default();
    let root = explorer.open_scope(SCENE_CWD);
    if let Some(request_id) = scene_directory_request(&root) {
        explorer.apply(scene_listing(
            &request_id,
            ".",
            vec![
                scene_entry("src", EntryKind::Directory),
                scene_entry("README.md", EntryKind::File),
                scene_entry("Cargo.toml", EntryKind::File),
            ],
        ));
    }
    let opened = explorer.toggle("src");
    if let Some(request_id) = scene_directory_request(&opened) {
        explorer.apply(scene_listing(
            &request_id,
            "src",
            vec![
                scene_entry(SCENE_FILE, EntryKind::File),
                scene_entry("src/lib.rs", EntryKind::File),
            ],
        ));
    }
    explorer.select(Some(SCENE_FILE));
    state.app.explorer = explorer;

    let mut files = FileState::default();
    let commands = files.open(SCENE_CWD, SCENE_FILE, Some(SCENE_TEXT.len() as u64));
    if let Some(ClientCommand::ReadFile { request_id, .. }) = commands.first() {
        files.apply_explorer(ExplorerAnswer {
            request_id: request_id.clone(),
            cwd: SCENE_CWD.to_string(),
            path: SCENE_FILE.to_string(),
            mode: ExplorerMode::File,
            outcome: Ok(ExplorerOutcome::File(ExplorerFile {
                path: SCENE_FILE.to_string(),
                kind: FileKind::Text,
                encoding: ContentEncoding::Utf8,
                content: Some(SCENE_TEXT.to_string()),
                mime_type: Some("text/rust".to_string()),
                size: SCENE_TEXT.len() as u64,
                modified_at: "2026-12-02T00:00:00Z".to_string(),
                revision: Some("1:1".to_string()),
            })),
        });
    }
    state.app.files = files;
}

/// Fills the shell with one working-tree revision.
pub fn scene_diff(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
    state.offline_scene = true;
    state.panel = Panel::Diff;
    let mut diff = DiffState::default();
    let _ = diff.open(
        SCENE_CWD,
        DiffEndpoint::Rev {
            rev: "HEAD".to_string(),
        },
        DiffEndpoint::Worktree,
        false,
    );
    diff.apply_subscribed("diff-scene".to_string(), 1);
    diff.apply_revision(Revision {
        slot: 1,
        revision: 1,
        entries: vec![
            Entry {
                path: SCENE_FILE.to_string(),
                old_path: None,
                change: Change::Modified,
                content: Content::Text,
                additions: 1,
                deletions: 1,
                body: true,
            },
            Entry {
                path: "README.md".to_string(),
                old_path: None,
                change: Change::Modified,
                content: Content::Text,
                additions: 1,
                deletions: 0,
                body: true,
            },
        ],
        bodies: vec![
            Body {
                path: SCENE_FILE.to_string(),
                hunks: vec![Hunk {
                    old_start: 1,
                    old_count: 2,
                    new_start: 1,
                    new_count: 2,
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Header,
                            content: "@@ -1,2 +1,2 @@".to_string(),
                        },
                        DiffLine {
                            kind: LineKind::Context,
                            content: "fn main() {".to_string(),
                        },
                        DiffLine {
                            kind: LineKind::Remove,
                            content: "    println!(\"paseo\");".to_string(),
                        },
                        DiffLine {
                            kind: LineKind::Add,
                            content: "    println!(\"paseo native\");".to_string(),
                        },
                    ],
                }],
            },
            Body {
                path: "README.md".to_string(),
                hunks: vec![Hunk {
                    old_start: 3,
                    old_count: 1,
                    new_start: 3,
                    new_count: 2,
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Header,
                            content: "@@ -3,1 +3,2 @@".to_string(),
                        },
                        DiffLine {
                            kind: LineKind::Context,
                            content: "Run it with cargo.".to_string(),
                        },
                        DiffLine {
                            kind: LineKind::Add,
                            content: "The panes read the daemon only.".to_string(),
                        },
                    ],
                }],
            },
        ],
        diff_too_large: false,
        omitted: Vec::new(),
        error: None,
    });
    state.app.diff = diff;
    state.sync_diff_view();
}

/// Fills the shell with a repository status and its checks.
pub fn scene_git(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
    state.offline_scene = true;
    state.panel = Panel::Git;
    let mut git = GitState::default();
    let _ = git.refresh(SCENE_CWD);
    git.apply_status(CheckoutStatusPayload::Git(CheckoutStatusGit {
        cwd: SCENE_CWD.to_string(),
        request_id: "checkout-status-scene".to_string(),
        error: None,
        is_git: true,
        is_paseo_owned_worktree: false,
        repo_root: SCENE_CWD.to_string(),
        current_branch: Some(SCENE_BRANCH.to_string()),
        is_dirty: true,
        base_ref: Some("main".to_string()),
        ahead_behind: Some(AheadBehind {
            ahead: 3,
            behind: 1,
        }),
        ahead_of_origin: Some(3),
        behind_of_origin: Some(1),
        has_remote: true,
        remote_url: Some("https://example.invalid/paseo.git".to_string()),
        forge_web: None,
    }));
    git.apply_pr(CheckoutPrStatusPayload {
        cwd: SCENE_CWD.to_string(),
        status: Some(CheckoutPrStatus {
            forge: Some("github".to_string()),
            project_path: Some("owner/paseo".to_string()),
            number: Some(12),
            url: "https://example.invalid/paseo/pull/12".to_string(),
            title: "Files, diff and git panes".to_string(),
            state: "open".to_string(),
            base_ref_name: "main".to_string(),
            head_ref_name: SCENE_BRANCH.to_string(),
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
                    url: None,
                },
            ],
            checks_status: "pending".to_string(),
            review_decision: None,
            repo_owner: Some("owner".to_string()),
            repo_name: Some("paseo".to_string()),
        }),
        github_features_enabled: true,
        auth_state: ForgeAuthState::Authenticated,
        forge: Some("github".to_string()),
        error: None,
        request_id: "checkout-pr-scene".to_string(),
    });
    state.app.git = git;
}

/// Starts the background WebSocket client on its own Tokio runtime.
pub fn setup(state: &mut ShellState, waker: Waker) {
    if rune::is_headless() {
        return;
    }
    let config = EndpointConfig::from_env(explicit_daemon_arg());
    let endpoint = match resolve_endpoint(&config) {
        Ok(endpoint) => endpoint,
        Err(error) => {
            state.app.last_error = Some(error.to_string());
            return;
        }
    };
    let wake: WakeCallback = Arc::new(move || waker());
    match spawn_client(endpoint, wake) {
        Ok(handle) => {
            state.client = Some(handle);
        }
        Err(error) => state.app.last_error = Some(error),
    }
}

/// Drains daemon events into the domain state and reports whether the view changed.
pub fn poll(state: &mut ShellState, now: f64, tx: &mut rune::Tx) -> bool {
    let mut changed = false;
    let mut events = Vec::new();
    if let Some(client) = state.client.as_mut() {
        while let Some(event) = client.try_recv() {
            events.push(event);
        }
    }
    for event in events {
        let commands = state.app.apply_event(event);
        for command in commands {
            state.dispatch(command);
        }
        changed = true;
    }
    if state.app.terminal.flush_output(DEFAULT_FLUSH_BUDGET) {
        changed = true;
    }
    if state.sync_terminals() {
        changed = true;
    }
    if state.sync_terminal_view(now) {
        changed = true;
    }
    if state.sync_panes() {
        changed = true;
    }
    state.sync_selection();
    if state.draft.text.is_empty() && !state.app.composer.draft.is_empty() {
        state.draft.replace_text(state.app.composer.draft.clone());
        changed = true;
    }
    if changed {
        tx.instant();
    }
    changed
}

/// Parses `--daemon <url>` / `--daemon=<url>` from the process arguments.
pub fn explicit_daemon_arg() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--daemon" {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix("--daemon=") {
            return Some(value.to_string());
        }
    }
    None
}

fn spawn_client(endpoint: DaemonEndpoint, wake: WakeCallback) -> Result<ClientHandle, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("paseo-ui-ws".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = tx.send(Err(error.to_string()));
                    return;
                }
            };
            runtime.block_on(async move {
                let handle =
                    ClientHandle::spawn_on(&tokio::runtime::Handle::current(), endpoint, wake);
                let _ = tx.send(Ok(handle));
                std::future::pending::<()>().await;
            });
        })
        .map_err(|error| error.to_string())?;
    rx.recv().map_err(|error| error.to_string())?
}
