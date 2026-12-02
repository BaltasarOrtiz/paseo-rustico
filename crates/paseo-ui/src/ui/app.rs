//! Live daemon bridge for the Rune runtime and deterministic CLI scenes.

use std::sync::Arc;

use rune::Waker;

use super::shell::ShellState;
use crate::data::client::{ClientHandle, WakeCallback};
use crate::data::discovery::{DaemonEndpoint, EndpointConfig, resolve_endpoint};
use crate::data::terminal::TerminalEvent;
use crate::terminal::Size;
use crate::terminal::state::{DEFAULT_FLUSH_BUDGET, TerminalState};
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
];

/// Fills the shell with the desktop demo scene.
pub fn scene_demo(state: &mut ShellState) {
    state.app = crate::state::fixtures::build_demo_scene();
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
