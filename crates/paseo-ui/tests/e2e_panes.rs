//! End-to-end proof of the files, diff and git panes against a real daemon.
//!
//! An in-process `paseo-daemon` serves a scratch git repository; the real `ClientHandle` carries its
//! answers into the real `AppState` and `ShellState`, and `sync_panes` drives the explorer, the
//! viewer, the comparison and the repository status exactly as the live shell does. No provider
//! binary is started and no TLS is involved.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use paseo_ui::data::client::{ClientHandle, WakeCallback};
use paseo_ui::data::discovery::{EndpointConfig, resolve_endpoint};
use paseo_ui::diff::state::DiffUpdate;
use paseo_ui::files::state::FileView;
use paseo_ui::state::AppState;
use paseo_ui::ui::ShellState;
use paseo_ui::ui::shell::Panel;
use serde_json::json;
use std::sync::Arc;

const TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(15);
const WORKSPACE_ID: &str = "wks_panes";
const FILE: &str = "notes.txt";
const BEFORE: &str = "hello from the panes\n";
const AFTER: &str = "hello from the panes, changed\n";

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("paseo-ui-panes-e2e-{}", uuid::Uuid::new_v4()));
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

struct Daemon {
    addr: String,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Daemon {
    async fn start(home: PaseoHome, claude_dir: PathBuf) -> Self {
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
                listen: Some("127.0.0.1:0".to_string()),
                password: None,
                claude_config_dir: Some(claude_dir),
                // No provider runs in this test.
                claude_binary: None,
            };
            if let Err(error) = paseo_daemon::run(options).await {
                eprintln!("the in-process daemon exited: {error:#}");
            }
        });
        let addr = wait_for_address(&home).await;
        Self {
            addr,
            runtime: Some(runtime),
        }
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

fn seed(home: &PaseoHome, repo: &str) {
    std::fs::create_dir_all(home.root().join("projects")).expect("create projects");
    std::fs::create_dir_all(home.agents_path()).expect("create agents");
    let projects = json!([{
        "projectId": "prj_panes", "rootPath": repo, "kind": "non_git",
        "displayName": "Panes", "createdAt": "2026-12-02T00:00:00Z",
        "updatedAt": "2026-12-02T00:00:00Z"
    }]);
    std::fs::write(home.projects_path(), projects.to_string()).expect("write projects.json");
    let workspaces = json!([{
        "workspaceId": WORKSPACE_ID, "projectId": "prj_panes", "cwd": repo,
        "kind": "directory", "displayName": "Panes",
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

async fn pump_until(state: &mut ShellState, mut done: impl FnMut(&ShellState) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if done(state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the panes never reached the expected state"
        );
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
            for command in state.app.apply_event(event) {
                state.dispatch(command);
            }
        }
        state.sync_panes();
    }
}

#[tokio::test]
async fn the_panes_read_a_real_repository_through_the_daemon() {
    let scratch = Scratch::new();
    let home = PaseoHome::at(scratch.root.join("home"));
    let repo_dir = scratch.root.join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create the repository directory");
    let repo = repo_dir.to_string_lossy().to_string();
    std::fs::write(repo_dir.join(FILE), BEFORE).expect("write the file");
    run_git(&repo, &["init"]);
    run_git(&repo, &["add", FILE]);
    run_git(&repo, &["commit", "-m", "init"]);
    std::fs::write(repo_dir.join(FILE), AFTER).expect("modify the file");
    seed(&home, &repo);

    let claude_dir = scratch.root.join("claude");
    std::fs::create_dir_all(&claude_dir).expect("create claude dir");
    let daemon = Daemon::start(home.clone(), claude_dir).await;
    let endpoint = resolve_endpoint(&EndpointConfig {
        home: Some(home.clone()),
        ..EndpointConfig::default()
    })
    .expect("discover the daemon");
    assert_eq!(endpoint.ws_url, format!("ws://{}/ws", daemon.addr));

    let (_, wake): (Arc<()>, WakeCallback) = (Arc::new(()), Arc::new(|| {}));
    let client = ClientHandle::spawn(endpoint, wake);
    let mut state = ShellState::new(AppState::new());
    state.client = Some(client);
    state.app.selected_workspace_id = Some(WORKSPACE_ID.to_string());

    pump_until(&mut state, |state| state.app.connection.is_online()).await;

    // The explorer lists the workspace root and its files.
    pump_until(&mut state, |state| !state.app.explorer.rows().is_empty()).await;
    let rows = state.app.explorer.rows();
    assert!(
        rows.iter().any(|row| row.name == FILE),
        "the root listing must carry {FILE}: {rows:?}"
    );

    // Selecting a file opens it through the real file read.
    state.app.explorer.select(Some(FILE));
    pump_until(&mut state, |state| {
        matches!(state.app.files.view(), FileView::Text { .. })
    })
    .await;
    let FileView::Text { content, .. } = state.app.files.view() else {
        panic!("the viewer must carry the file text");
    };
    assert_eq!(content, AFTER);

    // The diff panel subscribes against HEAD and renders the working-tree change.
    state.show_panel(Panel::Diff);
    pump_until(&mut state, |state| {
        matches!(state.app.diff.update(), DiffUpdate::Ready { .. })
    })
    .await;
    let DiffUpdate::Ready { files, .. } = state.app.diff.update() else {
        panic!("the comparison must become files");
    };
    assert!(
        files
            .iter()
            .any(|file| file.path() == FILE && !file.hunks.is_empty()),
        "the revision must carry the changed file with its hunks"
    );
    state.sync_diff_view();
    assert!(
        !state.diff_view.files().is_empty(),
        "the rune-kit view model must be mirrored"
    );

    // The git surface reports the repository and its branch.
    pump_until(&mut state, |state| {
        matches!(
            state.app.git.status(),
            paseo_ui::git::state::GitStatus::Repo(_)
        )
    })
    .await;
    let paseo_ui::git::state::GitStatus::Repo(git) = state.app.git.status() else {
        panic!("the scratch directory is a repository");
    };
    assert!(git.current_branch.is_some());
    assert!(git.is_dirty);
}
