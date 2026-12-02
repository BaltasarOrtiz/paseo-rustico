//! Installing agent hooks through the daemon's real configuration surface.
//!
//! The provider directories are process-wide, so every test here serializes on `ENV_LOCK` and
//! points `CLAUDE_CONFIG_DIR` and `CODEX_HOME` at its own scratch directory.

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use paseo_store::DaemonConfig;
use serde_json::{json, Value};

use common::{handshake, Harness};

/// Serializes the tests that change the provider directory environment.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A scratch pair of provider directories, restored on drop.
struct Scratch {
    dir: PathBuf,
    claude: PathBuf,
    codex: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let dir = std::env::temp_dir().join(format!(
            "paseo-hooks-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let claude = dir.join("claude");
        let codex = dir.join("codex");
        std::fs::create_dir_all(&claude).expect("create the claude directory");
        std::fs::create_dir_all(&codex).expect("create the codex directory");
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude);
        std::env::set_var("CODEX_HOME", &codex);
        Self { dir, claude, codex }
    }

    fn claude_settings(&self) -> PathBuf {
        self.claude.join("settings.json")
    }

    fn codex_hooks(&self) -> PathBuf {
        self.codex.join("hooks.json")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        std::env::remove_var("CODEX_HOME");
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Reads frames until the correlated response arrives; the broadcast may come first.
async fn response(ws: &mut common::Ws, kind: &str) -> Value {
    for _ in 0..5 {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == kind {
            return frame["message"].clone();
        }
    }
    panic!("no {kind} frame arrived");
}

fn read_json(path: &Path) -> Value {
    let raw = std::fs::read_to_string(path).expect("read the hook file");
    serde_json::from_str(&raw).expect("parse the hook file")
}

#[tokio::test]
async fn the_setting_installs_the_claude_and_codex_hooks_at_boot() {
    let _guard = ENV_LOCK.lock().await;
    let scratch = Scratch::new();
    let config = DaemonConfig {
        enable_terminal_agent_hooks: true,
        ..Default::default()
    };
    let _harness = Harness::start_with_config(config).await;

    let claude = read_json(&scratch.claude_settings());
    let prompt = &claude["hooks"]["UserPromptSubmit"][0];
    assert_eq!(prompt["matcher"], "");
    let hook = &prompt["hooks"][0];
    assert_eq!(hook["type"], "command");
    assert_eq!(hook["timeout"], json!(10));
    let command = hook["command"].as_str().expect("posix command");
    assert!(
        command.contains("hooks claude UserPromptSubmit"),
        "{command}"
    );
    assert!(command.contains("PASEO_HOOK_CLI"), "{command}");
    for event in ["Stop", "StopFailure", "SessionEnd", "Notification"] {
        assert!(
            claude["hooks"][event].is_array(),
            "{event} is not wired: {claude}"
        );
    }

    let codex = read_json(&scratch.codex_hooks());
    let hook = &codex["hooks"]["PermissionRequest"][0]["hooks"][0];
    let command = hook["command"].as_str().expect("posix command");
    assert!(
        command.contains("hooks codex PermissionRequest"),
        "{command}"
    );
    let windows = hook["commandWindows"].as_str().expect("windows command");
    assert!(windows.contains("%PASEO_HOOK_CLI%"), "{windows}");
    assert!(
        windows.contains("hooks codex PermissionRequest"),
        "{windows}"
    );
    assert_eq!(hook["timeout"], json!(10));
}

#[tokio::test]
async fn the_default_setting_installs_nothing() {
    let _guard = ENV_LOCK.lock().await;
    let scratch = Scratch::new();
    let _harness = Harness::start().await;

    assert!(
        !scratch.claude_settings().exists(),
        "claude hooks installed"
    );
    assert!(!scratch.codex_hooks().exists(), "codex hooks installed");
}

#[tokio::test]
async fn a_live_patch_installs_and_removes_only_our_entries() {
    let _guard = ENV_LOCK.lock().await;
    let scratch = Scratch::new();
    std::fs::write(
        scratch.claude_settings(),
        json!({
            "hooks": {
                "Stop": [
                    { "matcher": "", "hooks": [ { "type": "command", "command": "echo user" } ] }
                ]
            }
        })
        .to_string(),
    )
    .expect("seed the user's own hook");

    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": "hooks-on",
            "config": { "enableTerminalAgentHooks": true }
        }
    }))
    .await;
    let reply = response(&mut ws, "set_daemon_config_response").await;
    assert_eq!(reply["type"], "set_daemon_config_response");
    let installed = read_json(&scratch.claude_settings());
    let stop = installed["hooks"]["Stop"].as_array().expect("Stop list");
    assert_eq!(stop.len(), 2, "the user's entry is preserved: {installed}");
    assert_eq!(stop[0]["hooks"][0]["command"], "echo user");

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": "hooks-off",
            "config": { "enableTerminalAgentHooks": false }
        }
    }))
    .await;
    let reply = response(&mut ws, "set_daemon_config_response").await;
    assert_eq!(reply["type"], "set_daemon_config_response");
    let restored = read_json(&scratch.claude_settings());
    let stop = restored["hooks"]["Stop"].as_array().expect("Stop list");
    assert_eq!(stop.len(), 1, "our entry is gone: {restored}");
    assert_eq!(stop[0]["hooks"][0]["command"], "echo user");
}

fn top_level_keys(raw: &str) -> Vec<&str> {
    raw.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("  \"")?;
            let (key, _) = rest.split_once("\":")?;
            Some(key)
        })
        .collect()
}

#[tokio::test]
async fn a_live_patch_preserves_key_order_on_install_and_uninstall() {
    let _guard = ENV_LOCK.lock().await;
    let scratch = Scratch::new();
    let seed = concat!(
        "{\n",
        "  \"zebra\": {\n",
        "    \"second\": 2,\n",
        "    \"first\": 1\n",
        "  },\n",
        "  \"alpha\": \"keep\",\n",
        "  \"hooks\": {\n",
        "    \"Stop\": [\n",
        "      {\n",
        "        \"matcher\": \"\",\n",
        "        \"hooks\": [\n",
        "          {\n",
        "            \"command\": \"echo user\",\n",
        "            \"type\": \"command\"\n",
        "          }\n",
        "        ]\n",
        "      }\n",
        "    ],\n",
        "    \"CustomEvent\": []\n",
        "  },\n",
        "  \"middle\": false\n",
        "}\n",
    );
    std::fs::write(scratch.claude_settings(), seed).expect("seed user settings");

    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": "order-on",
            "config": { "enableTerminalAgentHooks": true }
        }
    }))
    .await;
    let reply = response(&mut ws, "set_daemon_config_response").await;
    assert_eq!(reply["type"], "set_daemon_config_response");

    let installed = std::fs::read_to_string(scratch.claude_settings()).expect("read installed");
    assert_eq!(
        top_level_keys(&installed),
        vec!["zebra", "alpha", "hooks", "middle"],
        "install reordered top-level keys:\n{installed}"
    );
    assert!(
        installed.find("\"second\": 2").unwrap() < installed.find("\"first\": 1").unwrap(),
        "install reordered nested keys:\n{installed}"
    );
    assert!(
        installed.find("\"Stop\":").unwrap() < installed.find("\"CustomEvent\":").unwrap(),
        "install reordered hooks event keys:\n{installed}"
    );

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": "order-off",
            "config": { "enableTerminalAgentHooks": false }
        }
    }))
    .await;
    let reply = response(&mut ws, "set_daemon_config_response").await;
    assert_eq!(reply["type"], "set_daemon_config_response");

    let restored = std::fs::read_to_string(scratch.claude_settings()).expect("read restored");
    assert_eq!(
        restored, seed,
        "uninstall should restore the exact key order and foreign entries"
    );
}
