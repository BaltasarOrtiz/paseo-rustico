//! Shared helpers for the daemon integration tests.
//!
//! Cargo compiles this module into every test target that declares `mod common;`, so a target
//! that does not use every helper would fail on dead code. Each helper is therefore allowed to
//! go unused in a given target.

#![allow(dead_code)]

pub mod git_repo;

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

/// A daemon running on a scratch home, reachable at `addr`.
pub struct Harness {
    pub addr: String,
    pub home: PaseoHome,
    pub server_id: String,
    task: Option<tokio::task::JoinHandle<()>>,
    /// Whether stopping this harness also deletes the home it ran on.
    remove_home_on_drop: bool,
}

impl Harness {
    pub async fn start() -> Self {
        Self::start_with(None).await
    }

    pub async fn start_with(password: Option<&str>) -> Self {
        Self::start_in(Self::scratch_home(), password).await
    }

    /// A fresh, unused home under the system temp directory. Seed it before
    /// calling `Harness::start_in` when a test needs an existing registry.
    pub fn scratch_home() -> PaseoHome {
        let root = std::env::temp_dir().join(format!("paseo-it-{}", uuid::Uuid::new_v4()));
        PaseoHome::at(root)
    }

    /// Starts a daemon on a caller-provided home, so a test can write a registry first.
    pub async fn start_in(home: PaseoHome, password: Option<&str>) -> Self {
        Self::start_with_claude(home, password, None).await
    }

    /// Starts a daemon whose Claude Code state lives in `claude_dir`, so a test can write
    /// transcripts without touching the real `~/.claude`.
    pub async fn start_with_claude(
        home: PaseoHome,
        password: Option<&str>,
        claude_dir: Option<std::path::PathBuf>,
    ) -> Self {
        Self::start_full(home, password, claude_dir, None).await
    }

    /// Starts a daemon with its Claude state directory and `claude` executable chosen by the test.
    pub async fn start_full(
        home: PaseoHome,
        password: Option<&str>,
        claude_dir: Option<std::path::PathBuf>,
        claude_binary: Option<std::path::PathBuf>,
    ) -> Self {
        Self::start_configured(
            home,
            password,
            claude_dir,
            claude_binary,
            Some(absent_codex()),
            DaemonConfig::default(),
        )
        .await
    }

    /// Starts a daemon with both provider executables chosen by the test.
    pub async fn start_full_with_codex(
        home: PaseoHome,
        password: Option<&str>,
        claude_dir: Option<std::path::PathBuf>,
        claude_binary: Option<std::path::PathBuf>,
        codex_binary: Option<std::path::PathBuf>,
    ) -> Self {
        Self::start_configured(
            home,
            password,
            claude_dir,
            claude_binary,
            codex_binary,
            DaemonConfig::default(),
        )
        .await
    }

    /// Starts a daemon on `home` whose Codex provider runs `codex_binary`.
    ///
    /// The home is the caller's, so a test can seed its project and workspace registries first.
    /// The configuration is the caller's too: a test that needs MCP injection passes one with
    /// `mcp` enabled, and the default leaves it off.
    pub async fn start_with_codex(
        home: PaseoHome,
        codex_binary: std::path::PathBuf,
        config: DaemonConfig,
    ) -> Self {
        Self::start_configured(home, None, None, None, Some(codex_binary), config).await
    }

    /// Starts a daemon on a scratch home with a caller-supplied configuration.
    pub async fn start_with_config(config: DaemonConfig) -> Self {
        Self::start_configured(
            Self::scratch_home(),
            None,
            None,
            None,
            Some(absent_codex()),
            config,
        )
        .await
    }

    /// The shared start path: spawn the daemon, then wait for its pid record.
    async fn start_configured(
        home: PaseoHome,
        password: Option<&str>,
        claude_dir: Option<std::path::PathBuf>,
        claude_binary: Option<std::path::PathBuf>,
        codex_binary: Option<std::path::PathBuf>,
        config: DaemonConfig,
    ) -> Self {
        let password = password.map(ToOwned::to_owned);

        let task = tokio::spawn({
            let home = home.clone();
            let config = config.clone();
            async move {
                let options = paseo_daemon::RunOptions {
                    home,
                    config,
                    listen: Some("127.0.0.1:0".to_string()),
                    password,
                    claude_config_dir: claude_dir,
                    claude_binary,
                };
                if let Err(error) =
                    paseo_daemon::server::run_with_codex(options, codex_binary).await
                {
                    eprintln!("daemon exited: {error:#}");
                }
            }
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                task.abort();
                panic!("daemon did not publish a pid record");
            }
            if let Ok(Some(record)) = PidRecord::read(&home.pid_path()) {
                return Self {
                    addr: record.listen,
                    home,
                    server_id: record.server_id,
                    task: Some(task),
                    remove_home_on_drop: true,
                };
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    /// Stops this daemon and starts a fresh process on the same home.
    ///
    /// The new process reads `config.json` off disk the way the CLI does, so a test can prove what
    /// a real restart sees instead of reading the memory the stopped process left behind.
    pub async fn restart(mut self) -> Self {
        let task = self
            .task
            .take()
            .expect("a harness holds its task until it restarts");
        task.abort();
        // Waiting for the aborted task is what frees the listener and settles the pid record.
        let _ = task.await;
        let _ = PidRecord::remove(&self.home.pid_path());
        let config = DaemonConfig::load(&self.home.config_path()).unwrap_or_default();
        self.remove_home_on_drop = false;
        Self::start_configured(
            self.home.clone(),
            None,
            None,
            None,
            Some(absent_codex()),
            config,
        )
        .await
    }

    pub async fn connect(&self) -> Ws {
        let url = format!("ws://{}/ws", self.addr);
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("ws connect");
        Ws { socket }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        if self.remove_home_on_drop {
            let _ = std::fs::remove_dir_all(self.home.root());
        }
    }
}

pub struct Ws {
    pub socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
}

impl Ws {
    pub async fn send(&mut self, value: Value) {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .expect("send");
    }

    pub async fn next_json(&mut self) -> Value {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.socket.next())
                .await
                .expect("timed out waiting for a frame")
                .expect("socket closed")
                .expect("frame error");
            match message {
                Message::Text(text) => return serde_json::from_str(&text).expect("json frame"),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    /// The next JSON frame if one arrives within `wait`, or `None` when the socket stays quiet.
    ///
    /// This is how a test proves a push did *not* happen: a closed socket still fails loudly.
    pub async fn try_next_json(&mut self, wait: Duration) -> Option<Value> {
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match tokio::time::timeout(left, self.socket.next()).await {
                Err(_elapsed) => return None,
                Ok(None) => panic!("the socket closed while waiting for a frame"),
                Ok(Some(Err(error))) => panic!("frame error: {error}"),
                Ok(Some(Ok(Message::Text(text)))) => {
                    return Some(serde_json::from_str(&text).expect("json frame"));
                }
                Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                Ok(Some(Ok(other))) => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    pub async fn next_raw(&mut self) -> Message {
        tokio::time::timeout(Duration::from_secs(5), self.socket.next())
            .await
            .expect("timed out waiting for a frame")
            .expect("socket closed")
            .expect("frame error")
    }

    pub async fn close_code(&mut self) -> Option<u16> {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.socket.next())
                .await
                .expect("timed out waiting for close")?
                .expect("frame error");
            if let Message::Close(frame) = message {
                return frame.map(|frame| u16::from(frame.code));
            }
        }
    }
}

pub fn hello(protocol_version: u32) -> Value {
    json!({
        "type": "hello",
        "clientId": "it-client",
        "clientType": "cli",
        "protocolVersion": protocol_version
    })
}

/// Reads the JSON rows a fake provider appended to its capture file, in order.
///
/// A missing or partially written file yields the rows it has: the fake appends one line at a
/// time, so the last line can still be short while a child is finishing.
pub fn read_codex_capture(path: &std::path::Path) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// A path no codex binary can be installed at, so a test daemon never probes one on `PATH`.
pub fn absent_codex() -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "paseo-it-absent-codex-{}",
        uuid::Uuid::new_v4().simple()
    ))
}

pub async fn handshake(ws: &mut Ws) {
    ws.send(hello(1)).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
}

/// A hello that enters owned-subscription mode, where a socket hears only the events it named.
pub fn owned_hello() -> Value {
    json!({
        "type": "hello",
        "clientId": "it-owned",
        "clientType": "cli",
        "protocolVersion": 1,
        "capabilities": { "owned_subscriptions": true }
    })
}

/// A hello that advertises the capabilities a test needs.
pub async fn handshake_with(ws: &mut Ws, capabilities: serde_json::Value) {
    ws.send(json!({
        "type": "hello",
        "clientId": "it-caps",
        "clientType": "cli",
        "protocolVersion": 1,
        "capabilities": capabilities
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
}

pub async fn handshake_owned(ws: &mut Ws) {
    ws.send(owned_hello()).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
}
