//! End-to-end headless test of the native shell against a real in-process daemon, plus the
//! stand-in provider binary that daemon runs.
//!
//! This file is compiled twice: as the `e2e_headless` integration test (the vertical slice), and
//! as the `fake-claude` binary that test hands to the daemon instead of the real CLI. Keeping both
//! in one file means the test needs no second source file, and it never launches the real
//! `claude` or `codex` binaries. The fake speaks the same stream-json lines as
//! `crates/paseo-daemon/tests/fixtures/fake_claude.rs`, which cannot be borrowed as a target here
//! because that file is formatted and linted for the daemon's own edition.

#[cfg(not(test))]
mod fake_provider {
    //! A stand-in for the `claude` CLI: it reads the prompt from stdin, answers `echo: <prompt>`,
    //! and appends the exchange to the transcript under `CLAUDE_CONFIG_DIR` exactly where the daemon
    //! projects agent timelines from.

    use std::io::{BufRead, Write};

    use serde_json::{Value, json};

    /// Encodes a working directory the way Claude Code names its transcript directory.
    fn encode_cwd(cwd: &str) -> String {
        cwd.chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character
                } else {
                    '-'
                }
            })
            .collect()
    }

    fn emit(value: &Value) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }

    /// The first prompt the daemon writes to stdin.
    fn prompt(lines: &mut impl Iterator<Item = String>) -> Option<String> {
        for line in lines {
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["type"] == "user" {
                return message["message"]["content"][0]["text"]
                    .as_str()
                    .map(str::to_string);
            }
        }
        None
    }

    /// Appends the exchange to the transcript Claude Code would have written.
    fn write_transcript(session_id: &str, prompt: &str, answer: &str) {
        let Some(config) = std::env::var_os("CLAUDE_CONFIG_DIR") else {
            return;
        };
        let cwd = std::env::current_dir()
            .map_or_else(|_| String::new(), |dir| dir.to_string_lossy().into_owned());
        let dir = std::path::Path::new(&config)
            .join("projects")
            .join(encode_cwd(&cwd));
        let _ = std::fs::create_dir_all(&dir);
        let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{session_id}.jsonl")))
        else {
            return;
        };
        let stamp = "2026-12-01T00:00:00.000Z";
        let _ = writeln!(
            file,
            "{}",
            json!({ "type": "user", "uuid": "u-e2e", "isSidechain": false, "timestamp": stamp,
                    "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] } })
        );
        let _ = writeln!(
            file,
            "{}",
            json!({ "type": "assistant", "uuid": "a-e2e", "isSidechain": false, "timestamp": stamp,
                    "message": { "role": "assistant", "content": [{ "type": "text", "text": answer }] } })
        );
    }

    /// Runs one turn, mirroring the fake the daemon's own tests use.
    pub fn run() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let resumed = args
            .iter()
            .find_map(|arg| arg.strip_prefix("--resume=").map(str::to_string));
        let session_id = resumed.unwrap_or_else(|| "sess-e2e".to_string());

        let stdin = std::io::stdin();
        let mut lines = stdin.lock().lines().map_while(Result::ok);
        let Some(text) = prompt(&mut lines) else {
            return;
        };
        let answer = format!("echo: {text}");

        emit(&json!({
            "type": "system", "subtype": "init", "session_id": session_id,
            "permissionMode": "default", "model": "fake-model"
        }));
        write_transcript(&session_id, &text, &answer);
        emit(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": answer, "session_id": session_id,
            "usage": { "input_tokens": 12, "cache_read_input_tokens": 3, "output_tokens": 4 },
            "total_cost_usd": 0.02
        }));

        // Stay alive until the daemon closes stdin, the way the real CLI sits between turns.
        for _ in lines {}
    }
}

#[cfg(not(test))]
fn main() {
    fake_provider::run();
}

#[cfg(test)]
mod e2e {
    //! The vertical slice: real daemon, real WebSocket client, real domain state, real Rune shell.

    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
    use paseo_ui::data::client::{ClientHandle, WakeCallback};
    use paseo_ui::data::discovery::{EndpointConfig, resolve_endpoint};
    use paseo_ui::state::{
        AgentTimelineState, AppState, StreamingHead, TimelineFreshness, TimelineRowKind,
    };
    use paseo_ui::ui::{
        CONNECTION_PILL_KEY, ROOT_KEY, SEND_KEY, ShellState, TIMELINE_KEY, agent_row_key, row_key,
        view, workspace_row_key,
    };
    use rune::render::{Gpu, OFFSCREEN_FORMAT, Offscreen, Renderer, write_png};
    use rune::{Env, Runtime};
    use serde_json::json;

    /// Shell width the test renders and snapshots.
    const WIDTH: f32 = 1180.0;
    /// Shell height the test renders and snapshots.
    const HEIGHT: f32 = 720.0;
    /// How long the daemon, the client or a turn may take before the test gives up.
    const TIMEOUT: Duration = Duration::from_secs(20);
    /// Smallest acceptable offscreen PNG; a blank frame would be a few hundred bytes.
    const MIN_PNG_BYTES: usize = 10_000;

    /// Scratch state for one run, outside the worktree and removed when it goes away.
    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("paseo-ui-e2e-{}", uuid::Uuid::new_v4()));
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
        async fn start(home: PaseoHome, claude_dir: PathBuf, provider: PathBuf) -> Self {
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
                    claude_binary: Some(provider),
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

    /// Seeds a project, a workspace and one idle Claude agent in the scratch home.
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
            "workspaceId": "wks_e2e",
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
            "workspaceId": "wks_e2e",
            "title": "Demo Agent",
            "createdAt": "2026-12-01T00:00:00Z",
            "updatedAt": "2026-12-01T00:00:00Z",
            "lastStatus": "idle",
            "config": {}
        });
        std::fs::write(home.agents_path().join("agt_e2e.json"), agent.to_string())
            .expect("write the agent record");
    }

    /// The shell under test, mounted headless with the bundled fonts and no live bridge.
    fn runtime() -> Runtime<ShellState> {
        let mut rt = Runtime::new(
            ShellState::new(AppState::new()),
            view,
            (WIDTH, HEIGHT),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt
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

    /// Drains the client into the domain state, exactly as the live bridge's `poll` does.
    fn drain(shell: &mut ShellState) -> bool {
        let mut events = Vec::new();
        if let Some(client) = shell.client.as_mut() {
            while let Some(event) = client.try_recv() {
                events.push(event);
            }
        }
        let mut changed = false;
        for event in events {
            for command in shell.app.apply_event(event) {
                shell.dispatch(command);
            }
            changed = true;
        }
        if shell.sync_selection() {
            changed = true;
        }
        changed
    }

    /// Frames and drains the shell until `done` holds, or fails once `TIMEOUT` elapses.
    async fn pump_until<F>(rt: &mut Runtime<ShellState>, mut done: F, what: &str)
    where
        F: FnMut(&ShellState) -> bool,
    {
        let deadline = tokio::time::Instant::now() + TIMEOUT;
        loop {
            if rt.update_if(|shell, _| drain(shell)) {
                rt.frame(0.0);
            }
            if done(&rt.state) {
                return;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    /// The `text` of the element whose key is `key`.
    fn text_of(rt: &Runtime<ShellState>, key: &str) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|element| !element.exiting && element.key.as_deref() == Some(key))
            .and_then(|element| element.text)
    }

    /// Whether any mounted element shows `needle`.
    fn has_text(rt: &Runtime<ShellState>, needle: &str) -> bool {
        rt.elements().iter().any(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.contains(needle))
        })
    }

    /// The keys of the timeline rows currently mounted.
    fn timeline_row_keys(rt: &Runtime<ShellState>) -> Vec<String> {
        let prefix = row_key("");
        rt.elements()
            .iter()
            .filter(|element| !element.exiting)
            .filter_map(|element| element.key.clone())
            .filter(|key| key.starts_with(&prefix))
            .collect()
    }

    /// Whether the projected timeline holds `needle` in a committed row or in the streaming head.
    fn timeline_shows(state_timeline: &AgentTimelineState, needle: &str) -> bool {
        let committed = state_timeline.tail.iter().any(|row| match &row.kind {
            TimelineRowKind::UserMessage { text, .. }
            | TimelineRowKind::AssistantMessage { text, .. }
            | TimelineRowKind::Reasoning { text } => text.contains(needle),
            _ => false,
        });
        let head = match &state_timeline.head {
            Some(
                StreamingHead::AssistantMessage { text, .. }
                | StreamingHead::Reasoning { text, .. },
            ) => text.contains(needle),
            None => false,
        };
        committed || head
    }

    /// How many committed user rows carry exactly `prompt`.
    fn user_prompt_rows(state_timeline: &AgentTimelineState, prompt: &str) -> usize {
        state_timeline
            .tail
            .iter()
            .filter(|row| {
                matches!(&row.kind, TimelineRowKind::UserMessage { text, .. } if text == prompt)
            })
            .count()
    }

    /// Sends the composer draft by pressing the real Send button.
    fn press_send(rt: &mut Runtime<ShellState>) {
        let (x, y) = rt
            .find(SEND_KEY)
            .expect("the composer send button is mounted");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
    }

    /// Renders the shell offscreen and writes it as a PNG at `path`.
    // The shell size is a small positive integral constant, so both casts are exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn offscreen_png(rt: &mut Runtime<ShellState>, path: &Path) {
        let gpu = Gpu::headless();
        let (width, height) = (WIDTH as u32, HEIGHT as u32);
        let mut renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
        let target = Offscreen::new(&gpu.device, width, height);
        rt.frame(0.0);
        renderer.render_runtime_to_offscreen(&gpu.device, &gpu.queue, &target, rt);
        let rgba = target.read(&gpu.device);
        write_png(path, width, height, &rgba).expect("write the offscreen PNG");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_live_shell_renders_the_daemon_and_streams_a_prompt_answer() {
        let scratch = Scratch::new();
        let cwd = scratch.join("repo");
        std::fs::create_dir_all(&cwd).expect("create the agent working directory");
        let home = PaseoHome::at(scratch.join("home"));
        seed_registry(&home, &cwd);
        let claude_dir = scratch.join("claude");
        std::fs::create_dir_all(&claude_dir).expect("create the Claude state directory");

        let provider = std::env::var("CARGO_BIN_EXE_fake-claude")
            .expect("Cargo publishes the fake provider binary to integration tests");
        let daemon = Daemon::start(home, claude_dir, PathBuf::from(provider)).await;
        let mut rt = runtime();
        let client = connect(&daemon.addr);
        rt.update(|shell, _| shell.client = Some(client));

        // The directory and a first timeline page arrive from the real daemon.
        pump_until(
            &mut rt,
            |shell| {
                shell.app.connection.is_online()
                    && shell.app.agents.contains_key("agt_e2e")
                    && shell.app.selected_agent_id.as_deref() == Some("agt_e2e")
                    && shell
                        .app
                        .selected_timeline()
                        .is_some_and(|timeline| timeline.freshness == TimelineFreshness::Fresh)
            },
            "the connected directory and timeline page",
        )
        .await;

        // The Rune tree shows the sidebar and the timeline pane.
        assert!(rt.find(ROOT_KEY).is_some(), "the shell root is mounted");
        assert!(
            rt.find(&workspace_row_key("wks_e2e")).is_some(),
            "the sidebar shows the workspace"
        );
        assert!(
            rt.find(&agent_row_key("agt_e2e")).is_some(),
            "the sidebar shows the agent"
        );
        assert!(rt.find(TIMELINE_KEY).is_some(), "the timeline is mounted");
        assert!(has_text(&rt, "Online"), "the pill reports the connection");
        assert!(has_text(&rt, "Demo Agent"), "the pane names the agent");
        assert_eq!(
            text_of(&rt, CONNECTION_PILL_KEY),
            None,
            "the connection pill is a container"
        );

        // A prompt typed into the composer and sent through the real client.
        let prompt = "hola desde el test";
        rt.state.draft.replace_text(prompt);
        rt.frame(0.0);
        press_send(&mut rt);
        pump_until(
            &mut rt,
            |shell| {
                !shell.app.composer.sending
                    && shell.app.composer.error.is_none()
                    && shell.app.timelines.get("agt_e2e").is_some_and(|timeline| {
                        timeline_shows(timeline, &format!("echo: {prompt}"))
                    })
            },
            "the accepted prompt and its answer",
        )
        .await;

        // The answer reaches the Rune element tree, not only the domain state.
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        let rows = timeline_row_keys(&rt);
        assert!(!rows.is_empty(), "the timeline renders rows: {rows:?}");
        assert!(
            has_text(&rt, &format!("echo: {prompt}")),
            "the answer is on screen"
        );
        assert!(has_text(&rt, prompt), "the prompt is on screen too");
        assert_eq!(
            user_prompt_rows(&rt.state.app.timelines["agt_e2e"], prompt),
            1,
            "the optimistic prompt reconciles into a single row"
        );

        // One offscreen PNG of the whole shell, asserted and then removed with the scratch directory.
        let png = scratch.join("shell.png");
        offscreen_png(&mut rt, &png);
        let bytes = std::fs::read(&png).expect("read the rendered PNG");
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

        drop(rt);
        daemon.stop();
        let root = scratch.root.clone();
        drop(scratch);
        assert!(
            !root.exists(),
            "the scratch directory is removed: {}",
            root.display()
        );
    }
}
