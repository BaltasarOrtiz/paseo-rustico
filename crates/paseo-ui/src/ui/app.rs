//! Live daemon bridge for the Rune runtime and deterministic CLI scenes.

use std::sync::Arc;

use rune::Waker;

use super::shell::ShellState;
use crate::data::client::{ClientHandle, WakeCallback};
use crate::data::discovery::{DaemonEndpoint, EndpointConfig, resolve_endpoint};

/// One deterministic scene: its `--scene` name and the initializer.
pub type Scene = (&'static str, fn(&mut ShellState));

/// Deterministic scenes exposed through Rune's `--scene` flag.
pub const SCENES: &[Scene] = &[
    ("demo", scene_demo),
    ("streaming", scene_streaming),
    ("offline", scene_offline),
    ("empty", scene_empty),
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
pub fn poll(state: &mut ShellState, _now: f64, tx: &mut rune::Tx) -> bool {
    let mut events = Vec::new();
    if let Some(client) = state.client.as_mut() {
        while let Some(event) = client.try_recv() {
            events.push(event);
        }
    }
    if events.is_empty() {
        state.sync_selection();
        return false;
    }
    let mut changed = false;
    for event in events {
        let commands = state.app.apply_event(event);
        for command in commands {
            state.dispatch(command);
        }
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
