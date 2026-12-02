//! End-to-end proof of the terminal pane against a real daemon and a real PTY.
//!
//! Nothing here fakes a terminal. An in-process `paseo-daemon` spawns the host shell (the
//! shell `ComSpec` names on Windows, `$SHELL` elsewhere), the test types a harmless `echo`
//! into it through the real `ClientHandle`, folds the wire events into the real `AppState`,
//! and renders the real Rune shell headless. No provider binary (`claude` or `codex`) is ever
//! started and no TLS is involved.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paseo_proto::terminal::TerminalSize;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use paseo_ui::data::client::{ClientCommand, ClientHandle, DaemonEvent, WakeCallback};
use paseo_ui::data::discovery::{EndpointConfig, resolve_endpoint};
use paseo_ui::data::terminal::TerminalEvent;
use paseo_ui::state::AppState;
use paseo_ui::terminal::Size;
use paseo_ui::terminal::state::{DEFAULT_FLUSH_BUDGET, TerminalSession};
use paseo_ui::ui::{ShellState, TERMINAL_GRID_KEY, app_spec};
use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer, write_png};
use rune::{App, Env};
use serde_json::json;

/// Shell width the test renders and snapshots.
const WIDTH: f32 = 1180.0;
/// Shell height the test renders and snapshots.
const HEIGHT: f32 = 720.0;
/// How long the daemon, the client or the shell may take before the test gives up.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How often the pump checks for events and for the printed row.
const POLL: Duration = Duration::from_millis(15);
/// Smallest acceptable offscreen PNG; a blank frame would be a few hundred bytes.
const MIN_PNG_BYTES: usize = 10_000;
/// Workspace the daemon provisions and the terminal belongs to.
const WORKSPACE_ID: &str = "wks_e2e";
/// Rows the test asks the daemon for.
const ROWS: u16 = 24;
/// Columns the test asks the daemon for.
const COLS: u16 = 80;
/// Text the shell must print, on a row of its own.
const MARKER: &str = "e2e-ok";
/// What the test types into the shell: the marker and Enter (`\r`, the wire form of Enter).
const SUBMIT: &str = "echo e2e-ok\r";

/// Scratch state for one run, outside the worktree and removed when it goes away.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("paseo-ui-terminal-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("create the scratch directory");
        assert!(
            !root.starts_with(env!("CARGO_MANIFEST_DIR")),
            "scratch state must live outside the worktree: {}",
            root.display()
        );
        Self { root }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.root.join(name)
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
                // No provider runs in this test; the daemon only needs a shell for the PTY.
                claude_binary: None,
            };
            if let Err(error) = paseo_daemon::run(options).await {
                eprintln!("the in-process daemon exited: {error:#}");
            }
        });

        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(Some(record)) = PidRecord::read(&home.pid_path()) {
                return Self {
                    addr: record.listen,
                    runtime: Some(runtime),
                };
            }
            assert!(
                Instant::now() < deadline,
                "the in-process daemon never published paseo.pid"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn stop(mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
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

/// Seeds a project, a workspace and one idle agent in the scratch home.
fn seed_registry(home: &PaseoHome, cwd: &Path) {
    let cwd = cwd.to_string_lossy().into_owned();
    std::fs::create_dir_all(home.root().join("projects")).expect("create the projects dir");
    std::fs::create_dir_all(home.agents_path()).expect("create the agents dir");

    let project = json!([{
        "projectId": "prj_e2e",
        "rootPath": cwd,
        "kind": "non_git",
        "displayName": "Demo Project",
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z"
    }]);
    std::fs::write(home.projects_path(), project.to_string()).expect("write projects.json");

    let workspace = json!([{
        "workspaceId": WORKSPACE_ID,
        "projectId": "prj_e2e",
        "cwd": cwd,
        "kind": "directory",
        "displayName": "Main Workspace",
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z"
    }]);
    std::fs::write(home.workspaces_path(), workspace.to_string()).expect("write workspaces");

    let agent = json!({
        "id": "agt_e2e",
        "provider": "claude",
        "cwd": cwd,
        "workspaceId": WORKSPACE_ID,
        "title": "Demo Agent",
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z",
        "lastStatus": "idle",
        "config": {}
    });
    std::fs::write(home.agents_path().join("agt_e2e.json"), agent.to_string())
        .expect("write the agent record");
}

/// The viewport the test asks for, in wire form.
const fn wire_size() -> TerminalSize {
    TerminalSize {
        rows: ROWS,
        cols: COLS,
    }
}

/// Connects the real WebSocket client to the daemon's loopback endpoint.
fn connect(addr: &str) -> ClientHandle {
    let endpoint = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(addr.to_string()),
        ..EndpointConfig::default()
    })
    .expect("resolve the loopback endpoint");
    let wake: WakeCallback = Arc::new(|| {});
    ClientHandle::spawn_on(&tokio::runtime::Handle::current(), endpoint, wake)
}

/// Drains every queued event into the domain state, exactly as the live bridge's `poll` does,
/// and feeds the queued terminal bytes to their parsers.
fn drain(client: &mut ClientHandle, state: &mut AppState) -> Vec<DaemonEvent> {
    let mut seen = Vec::new();
    while let Some(event) = client.try_recv() {
        for command in state.apply_event(event.clone()) {
            let _ = client.send(command);
        }
        seen.push(event);
    }
    let _ = state.terminal.flush_output(DEFAULT_FLUSH_BUDGET);
    seen
}

/// Drains and checks `done` until it holds, or fails once `TIMEOUT` elapses.
async fn pump(
    client: &mut ClientHandle,
    state: &mut AppState,
    mut done: impl FnMut(&AppState, &[DaemonEvent]) -> bool,
    what: &str,
) -> Vec<DaemonEvent> {
    let deadline = Instant::now() + TIMEOUT;
    let mut seen = Vec::new();
    loop {
        seen.extend(drain(client, state));
        if done(state, &seen) {
            return seen;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(POLL).await;
    }
}

/// Waits for the daemon handshake.
async fn wait_connected(client: &mut ClientHandle, state: &mut AppState) {
    pump(
        client,
        state,
        |app, seen| {
            app.connection.is_online()
                && seen
                    .iter()
                    .any(|event| matches!(event, DaemonEvent::Connected(_)))
        },
        "the daemon handshake",
    )
    .await;
}

/// Subscribes the terminal directory of the seed workspace.
async fn subscribe_directory(client: &mut ClientHandle, state: &mut AppState, cwd: &str) {
    assert!(
        client.send(ClientCommand::SubscribeTerminals {
            workspace_id: Some(WORKSPACE_ID.to_string()),
            cwd: Some(cwd.to_string()),
        }),
        "the client accepts the terminal directory subscription"
    );
    pump(
        client,
        state,
        |_, seen| {
            seen.iter().any(|event| {
                matches!(
                    event,
                    DaemonEvent::Terminal(TerminalEvent::Directory { .. })
                )
            })
        },
        "the terminal directory",
    )
    .await;
}

/// Creates one terminal and returns the id the daemon answered with.
async fn create_terminal(client: &mut ClientHandle, state: &mut AppState, cwd: &str) -> String {
    assert!(
        client.send(ClientCommand::CreateTerminal {
            workspace_id: WORKSPACE_ID.to_string(),
            cwd: cwd.to_string(),
            name: Some("e2e".to_string()),
            size: wire_size(),
        }),
        "the client accepts the create request"
    );
    let seen = pump(
        client,
        state,
        |_, seen| {
            seen.iter().any(|event| {
                matches!(
                    event,
                    DaemonEvent::Terminal(TerminalEvent::Created {
                        terminal: Some(_),
                        error: None,
                        ..
                    })
                )
            })
        },
        "the created terminal",
    )
    .await;
    seen.iter()
        .find_map(|event| match event {
            DaemonEvent::Terminal(TerminalEvent::Created {
                terminal: Some(terminal),
                error: None,
                ..
            }) => Some(terminal.id.clone()),
            _ => None,
        })
        .expect("the create answer carries the terminal it made")
}

/// Attaches the terminal at the size the pane will render and waits for its binary slot.
async fn attach(client: &mut ClientHandle, state: &mut AppState, terminal_id: &str) {
    let commands = state.terminal.select(terminal_id, Size::new(ROWS, COLS));
    assert!(
        !commands.is_empty(),
        "selecting the terminal queues its attach command"
    );
    for command in commands {
        assert!(client.send(command), "the client accepts the attach");
    }
    pump(
        client,
        state,
        |_, seen| {
            seen.iter().any(|event| {
                matches!(
                    event,
                    DaemonEvent::Terminal(TerminalEvent::Attached { terminal_id: id, .. })
                        if id == terminal_id
                )
            })
        },
        "the terminal attachment",
    )
    .await;
    assert!(
        state
            .terminal
            .session(terminal_id)
            .is_some_and(|session| session.slot.is_some()),
        "the attached terminal owns a binary slot"
    );
}

/// Waits until the daemon's visible snapshot has painted something, so the shell is ready.
async fn wait_for_prompt(client: &mut ClientHandle, state: &mut AppState, terminal_id: &str) {
    pump(
        client,
        state,
        |app, _| {
            app.terminal.session(terminal_id).is_some_and(|session| {
                session.slot.is_some()
                    && !session.replaying
                    && (0..session.screen.size().rows)
                        .any(|row| !session.screen.row_text(row).trim().is_empty())
            })
        },
        "the shell prompt to be replayed",
    )
    .await;
}

/// Types the marker and Enter into the attached terminal.
fn submit(client: &ClientHandle, terminal_id: &str) {
    assert!(
        client.send(ClientCommand::TerminalInput {
            terminal_id: terminal_id.to_string(),
            data: SUBMIT.to_string(),
        }),
        "the client accepts terminal input"
    );
}

/// Whether the parser's window holds a row that is exactly the marker, which is the shell's
/// output line rather than the echoed command line.
fn screen_shows_marker(state: &AppState, terminal_id: &str) -> bool {
    state.terminal.session(terminal_id).is_some_and(|session| {
        (0..session.screen.size().rows).any(|row| session.screen.row_text(row).trim() == MARKER)
    })
}

/// The visible rows, for a failure message.
fn screen_dump(state: &AppState, terminal_id: &str) -> String {
    let Some(session) = state.terminal.session(terminal_id) else {
        return String::from("<no session>");
    };
    (0..session.screen.size().rows)
        .map(|row| session.screen.row_text(row))
        .filter(|text| !text.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Waits until the shell prints the marker on its own row.
async fn wait_for_marker(client: &mut ClientHandle, state: &mut AppState, terminal_id: &str) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let _ = drain(client, state);
        if screen_shows_marker(state, terminal_id) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the shell to print `{MARKER}`; screen: {}",
            screen_dump(state, terminal_id)
        );
        tokio::time::sleep(POLL).await;
    }
}

/// Kills the terminal and checks the daemon confirmed it.
async fn kill_terminal(client: &mut ClientHandle, state: &mut AppState, terminal_id: &str) {
    assert!(
        client.send(ClientCommand::KillTerminal {
            terminal_id: terminal_id.to_string(),
        }),
        "the client accepts the kill request"
    );
    let seen = pump(
        client,
        state,
        |_, seen| {
            seen.iter().any(|event| {
                matches!(
                    event,
                    DaemonEvent::Terminal(TerminalEvent::Killed { success: true, .. })
                )
            })
        },
        "the terminal to be killed",
    )
    .await;
    assert!(
        seen.iter().any(|event| {
            matches!(
                event,
                DaemonEvent::Terminal(TerminalEvent::Killed {
                    terminal_id: killed,
                    success: true,
                    ..
                }) if killed == terminal_id
            )
        }),
        "the kill answer names the terminal it killed"
    );
}

/// Renders the shell offscreen and writes it as a PNG at `path`.
// The shell size is a small positive integral constant, so both casts are exact.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn offscreen_png(rt: &mut rune::Runtime<ShellState>, path: &Path) {
    let gpu = Gpu::headless();
    let (width, height) = (WIDTH as u32, HEIGHT as u32);
    let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
    let target = Offscreen::new(&gpu.device, width, height);
    rt.frame(0.0);
    renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, rt);
    let rgba = target.read(&gpu.device);
    write_png(path, width, height, &rgba).expect("write the offscreen PNG");
}

/// Mounts the terminal pane over the live state and asserts the shell drew the printed text.
fn render_pane(state: &mut AppState, terminal_id: &str, png: &Path) {
    let mut shell = ShellState::new(std::mem::take(state));
    shell.terminal_open = true;
    // Give the terminal most of the split, so the echoed row sits inside the drawn viewport.
    shell.terminal_ratio = 0.35;
    shell.terminal_pane.shown = Some(terminal_id.to_string());

    // The live bridge would dial whatever daemon this machine runs; this test owns its client,
    // so the spec is built without that hook and without a client to drain.
    let mut spec = app_spec();
    spec.setup = None;
    let mut rt = App::new(spec).headless_runtime((WIDTH, HEIGHT), Env::new(true, 1.0));
    rt.state = shell;
    rt.state.client = None;
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    assert!(
        rt.find(TERMINAL_GRID_KEY).is_some(),
        "the terminal grid viewport is mounted"
    );
    let grid = rt
        .elements()
        .into_iter()
        .any(|element| !element.exiting && element.role == "terminal");
    assert!(grid, "Rune's terminal grid element is mounted");
    let tree = format!("{:?}", rt.accessibility_tree());
    assert!(
        tree.contains(MARKER),
        "the accessibility tree carries the printed `{MARKER}`"
    );

    offscreen_png(&mut rt, png);
    let bytes = std::fs::read(png).expect("read the rendered PNG");
    assert!(
        bytes.len() >= MIN_PNG_BYTES,
        "the PNG is a real frame, not a blank one: {} bytes",
        bytes.len()
    );
    assert_eq!(
        bytes.get(..8),
        Some(b"\x89PNG\r\n\x1a\n".as_slice()),
        "the file starts with the PNG signature"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_terminal_pane_shows_a_real_pty_command_end_to_end() {
    let scratch = Scratch::new();
    println!("scratch: {}", scratch.root.display());
    let cwd = scratch.join("repo");
    std::fs::create_dir_all(&cwd).expect("create the terminal working directory");
    let home = PaseoHome::at(scratch.join("home"));
    seed_registry(&home, &cwd);
    let claude_dir = scratch.join("claude");
    std::fs::create_dir_all(&claude_dir).expect("create the provider state directory");

    let daemon = Daemon::start(home, claude_dir).await;
    let cwd = cwd.to_string_lossy().into_owned();
    let mut state = AppState::new();
    let mut client = connect(&daemon.addr);

    wait_connected(&mut client, &mut state).await;
    subscribe_directory(&mut client, &mut state, &cwd).await;
    let terminal_id = create_terminal(&mut client, &mut state, &cwd).await;
    attach(&mut client, &mut state, &terminal_id).await;
    wait_for_prompt(&mut client, &mut state, &terminal_id).await;
    submit(&client, &terminal_id);
    wait_for_marker(&mut client, &mut state, &terminal_id).await;
    assert!(
        state
            .terminal
            .session(&terminal_id)
            .is_some_and(TerminalSession::attached),
        "the terminal is still live when the pane renders it"
    );

    // The pane draws the text the PTY printed, and one real frame offscreen.
    let png = scratch.join("terminal.png");
    render_pane(&mut state, &terminal_id, &png);

    // The daemon lets go of the PTY before it goes away.
    kill_terminal(&mut client, &mut state, &terminal_id).await;

    drop(client);
    daemon.stop();
    std::fs::remove_file(&png).expect("remove the rendered PNG");
    let root = scratch.root.clone();
    drop(scratch);
    assert!(
        !root.exists(),
        "the scratch directory is removed: {}",
        root.display()
    );
}
