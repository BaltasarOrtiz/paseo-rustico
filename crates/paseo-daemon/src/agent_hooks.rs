//! Installing the agent hooks that report terminal activity.
//!
//! Upstream appends an env-gated wrapper to each provider's own configuration: the wrapper runs
//! `paseo hooks <agent> <event>` and the CLI owns every decision
//! (`packages/server/src/terminal/agent-hooks/agent-hook-installer.ts:136-150`). Installation is
//! marker-based and idempotent, preserves the user's entries, and is gated by
//! `enableTerminalAgentHooks`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// The literal every installed wrapper contains, so its owner can find it again.
fn marker(provider: &Provider) -> String {
    format!("hooks {}", provider.id)
}

/// One provider's hook contract.
struct Provider {
    /// The id the CLI accepts, and the spelling inside the wrapper.
    id: &'static str,
    /// The environment variable that overrides the configuration directory.
    dir_env: &'static str,
    /// The directory name under the user's home.
    home_dir: &'static str,
    /// The file inside that directory.
    file: &'static str,
    /// The events wired to the reporter.
    events: &'static [&'static str],
    /// Whether the provider understands a Windows command twin.
    windows_command: bool,
}

/// Claude's hooks live in `.claude/settings.json` (`claude/claude.ts:11-36`).
const CLAUDE: Provider = Provider {
    id: "claude",
    dir_env: "CLAUDE_CONFIG_DIR",
    home_dir: ".claude",
    file: "settings.json",
    events: &[
        "UserPromptSubmit",
        "Stop",
        "StopFailure",
        "SessionEnd",
        "Notification",
    ],
    windows_command: false,
};

/// Codex's hooks live in `.codex/hooks.json` and carry both command forms
/// (`codex/codex.ts:12-31`, `codex/codex-settings.ts:44-58`).
const CODEX: Provider = Provider {
    id: "codex",
    dir_env: "CODEX_HOME",
    home_dir: ".codex",
    file: "hooks.json",
    events: &[
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Stop",
    ],
    windows_command: true,
};

/// The providers this daemon installs. `OpenCode` is deliberately absent: this daemon cannot run it.
const PROVIDERS: &[Provider] = &[CLAUDE, CODEX];

/// A hook configuration that cannot be installed or removed.
#[derive(Debug, thiserror::Error)]
pub enum AgentHookError {
    /// The file could not be read or written.
    #[error("cannot access {path}: {source}")]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The underlying failure.
        #[source]
        source: io::Error,
    },
    /// The file exists but is not JSON.
    #[error("invalid hook configuration at {path}: {source}")]
    Invalid {
        /// The path involved.
        path: PathBuf,
        /// The parse failure.
        #[source]
        source: serde_json::Error,
    },
    /// The file is not a JSON object.
    #[error("hook configuration at {path} is not a JSON object")]
    NotObject {
        /// The path involved.
        path: PathBuf,
    },
    /// One event is not a JSON array.
    #[error("hooks.{event} at {path} is not an array")]
    NotArray {
        /// The path involved.
        path: PathBuf,
        /// The event name.
        event: String,
    },
}

/// Reconciles every provider with `enabled`, returning one result per provider.
///
/// A provider whose configuration directory cannot be resolved is skipped with `Ok(false)`.
#[must_use]
pub fn reconcile(enabled: bool) -> Vec<(&'static str, Result<bool, AgentHookError>)> {
    let home = user_home();
    PROVIDERS
        .iter()
        .map(|provider| {
            let result = match config_dir(provider, home.as_deref()) {
                Some(dir) if enabled => install_provider(provider, &dir),
                Some(dir) => uninstall_provider(provider, &dir),
                None => Ok(false),
            };
            (provider.id, result)
        })
        .collect()
}

/// Reconciles and reports what happened, never failing.
pub fn reconcile_and_log(enabled: bool) {
    for (agent, result) in reconcile(enabled) {
        match result {
            Ok(false) => {}
            Ok(true) => tracing::info!(agent, enabled, "agent hooks reconciled"),
            Err(error) => tracing::warn!(agent, %error, "cannot reconcile agent hooks"),
        }
    }
}

/// The user's home directory, from the variable the platform uses.
fn user_home() -> Option<PathBuf> {
    let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The configuration directory for one provider: the override wins, then the home directory.
fn config_dir(provider: &Provider, home: Option<&Path>) -> Option<PathBuf> {
    if let Some(override_value) = std::env::var_os(provider.dir_env).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(override_value));
    }
    home.map(|home| home.join(provider.home_dir))
}

/// The POSIX wrapper upstream writes (`agent-hook-installer.ts:140-141`).
fn posix_command(provider: &Provider, event: &str) -> String {
    format!(
        "if [ -n \"$PASEO_TERMINAL_ID\" ]; then \"${{PASEO_HOOK_CLI:-paseo}}\" hooks {} {event}; fi",
        provider.id
    )
}

/// The Windows wrapper upstream writes for Codex (`agent-hook-installer.ts:148-149`).
fn windows_command(provider: &Provider, event: &str) -> String {
    let id = provider.id;
    format!(
        "if defined PASEO_TERMINAL_ID (if defined PASEO_HOOK_CLI (\"%PASEO_HOOK_CLI%\" hooks {id} {event}) else (paseo hooks {id} {event})) else (exit /b 0)"
    )
}

/// One event's entry, with an empty matcher like upstream's.
fn hook_entry(provider: &Provider, event: &str) -> Value {
    let mut command = Map::new();
    command.insert("type".to_string(), Value::String("command".to_string()));
    command.insert(
        "command".to_string(),
        Value::String(posix_command(provider, event)),
    );
    if provider.windows_command {
        command.insert(
            "commandWindows".to_string(),
            Value::String(windows_command(provider, event)),
        );
    }
    command.insert("timeout".to_string(), Value::from(10));
    serde_json::json!({
        "matcher": "",
        "hooks": [Value::Object(command)],
    })
}

/// Whether an entry is one of ours, by the marker inside either command form.
fn entry_has_marker(provider: &Provider, entry: &Value) -> bool {
    let marker = marker(provider);
    entry
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|hooks| {
            hooks.iter().any(|hook| {
                ["command", "commandWindows", "command_windows"]
                    .iter()
                    .any(|field| {
                        hook.get(*field)
                            .and_then(Value::as_str)
                            .is_some_and(|value| value.contains(&marker))
                    })
            })
        })
}

/// Reads a hook file, treating an absent one as an empty object.
fn load_root(path: &Path) -> Result<Value, AgentHookError> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|source| AgentHookError::Invalid {
            path: path.to_path_buf(),
            source,
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Value::Object(Map::new())),
        Err(source) => Err(AgentHookError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Writes a hook file as two-space JSON with a trailing newline, like upstream.
fn write_root(path: &Path, root: &Value) -> Result<(), AgentHookError> {
    let mut text =
        serde_json::to_string_pretty(root).map_err(|source| AgentHookError::Invalid {
            path: path.to_path_buf(),
            source,
        })?;
    text.push('\n');
    // The destination belongs to the user: a crash mid-write must never truncate it.
    paseo_store::atomic::write_file_atomic(path, text.as_bytes()).map_err(|source| {
        AgentHookError::Io {
            path: path.to_path_buf(),
            source,
        }
    })
}

/// Installs one provider's hooks, reporting whether anything changed.
fn install_provider(provider: &Provider, dir: &Path) -> Result<bool, AgentHookError> {
    let path = dir.join(provider.file);
    let mut root = load_root(&path)?;
    let object = root
        .as_object_mut()
        .ok_or_else(|| AgentHookError::NotObject { path: path.clone() })?;
    let hooks = object
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let hooks = hooks
        .as_object_mut()
        .ok_or_else(|| AgentHookError::NotObject { path: path.clone() })?;
    let mut changed = false;
    for event in provider.events {
        let list = hooks
            .entry((*event).to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        let list = list
            .as_array_mut()
            .ok_or_else(|| AgentHookError::NotArray {
                path: path.clone(),
                event: (*event).to_string(),
            })?;
        // Replace our own entry instead of skipping it, so a stale wrapper is healed
        // (`claude/claude-settings.ts:38-46`).
        let mut fresh: Vec<Value> = list
            .iter()
            .filter(|entry| !entry_has_marker(provider, entry))
            .cloned()
            .collect();
        fresh.push(hook_entry(provider, event));
        if *list != fresh {
            *list = fresh;
            changed = true;
        }
    }
    if changed {
        write_root(&path, &root)?;
    }
    Ok(changed)
}

/// Removes only this provider's entries, reporting whether anything changed.
fn uninstall_provider(provider: &Provider, dir: &Path) -> Result<bool, AgentHookError> {
    let path = dir.join(provider.file);
    if !path.exists() {
        return Ok(false);
    }
    let mut root = load_root(&path)?;
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let mut emptied = Vec::new();
    let mut changed = false;
    for event in provider.events {
        let Some(list) = hooks.get_mut(*event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = list.len();
        list.retain(|entry| !entry_has_marker(provider, entry));
        if list.len() != before {
            changed = true;
            if list.is_empty() {
                emptied.push((*event).to_string());
            }
        }
    }
    for event in emptied {
        hooks.remove(&event);
    }
    if changed {
        write_root(&path, &root)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir()
                .join(format!("paseo-agent-hooks-{}", std::process::id()))
                .join(format!("{:?}", std::thread::current().id()));
            fs::create_dir_all(&path).expect("create the scratch directory");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).expect("read")).expect("parse")
    }

    #[test]
    fn installing_twice_changes_nothing_the_second_time() {
        let dir = Scratch::new();
        assert!(install_provider(&CLAUDE, &dir.0).expect("first install"));
        let first = read(&dir.0.join("settings.json"));
        assert!(!install_provider(&CLAUDE, &dir.0).expect("second install"));
        assert_eq!(read(&dir.0.join("settings.json")), first);
        assert_eq!(
            first["hooks"]["UserPromptSubmit"].as_array().unwrap().len(),
            1
        );
    }

    #[test]
    fn installing_preserves_a_users_own_entry() {
        let dir = Scratch::new();
        let path = dir.0.join("settings.json");
        fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"matcher":"","hooks":[{"type":"command","command":"echo user"}]}]}}"#,
        )
        .expect("seed the user's hook");

        install_provider(&CLAUDE, &dir.0).expect("install");
        let stop = read(&path)["hooks"]["Stop"].clone();
        assert_eq!(stop.as_array().unwrap().len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "echo user");
    }

    #[test]
    fn uninstalling_removes_only_our_entries() {
        let dir = Scratch::new();
        let path = dir.0.join("settings.json");
        fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"matcher":"","hooks":[{"type":"command","command":"echo user"}]}]}}"#,
        )
        .expect("seed the user's hook");
        install_provider(&CLAUDE, &dir.0).expect("install");

        assert!(uninstall_provider(&CLAUDE, &dir.0).expect("uninstall"));
        let restored = read(&path);
        let stop = restored["hooks"]["Stop"].as_array().expect("Stop list");
        assert_eq!(stop.len(), 1);
        assert_eq!(stop[0]["hooks"][0]["command"], "echo user");
        assert!(restored["hooks"].get("Notification").is_none());
        assert!(!uninstall_provider(&CLAUDE, &dir.0).expect("second uninstall"));
    }

    #[test]
    fn codex_carries_the_windows_command() {
        let dir = Scratch::new();
        install_provider(&CODEX, &dir.0).expect("install");
        let hook =
            read(&dir.0.join("hooks.json"))["hooks"]["PermissionRequest"][0]["hooks"][0].clone();
        assert_eq!(hook["timeout"], Value::from(10));
        assert!(hook["commandWindows"]
            .as_str()
            .expect("windows command")
            .contains("%PASEO_HOOK_CLI%"));
    }

    #[test]
    fn the_installed_wrapper_is_the_exact_upstream_text() {
        let dir = Scratch::new();
        install_provider(&CLAUDE, &dir.0).expect("install");
        let claude = read(&dir.0.join("settings.json"));
        assert_eq!(
            claude["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"],
            "if [ -n \"$PASEO_TERMINAL_ID\" ]; then \"${PASEO_HOOK_CLI:-paseo}\" hooks claude UserPromptSubmit; fi"
        );
        assert_eq!(
            claude["hooks"]["Notification"][0]["hooks"][0]["timeout"],
            Value::from(10)
        );

        install_provider(&CODEX, &dir.0).expect("install");
        let codex = read(&dir.0.join("hooks.json"));
        let hook = &codex["hooks"]["PermissionRequest"][0]["hooks"][0];
        assert_eq!(
            hook["command"],
            "if [ -n \"$PASEO_TERMINAL_ID\" ]; then \"${PASEO_HOOK_CLI:-paseo}\" hooks codex PermissionRequest; fi"
        );
        assert_eq!(
            hook["commandWindows"],
            "if defined PASEO_TERMINAL_ID (if defined PASEO_HOOK_CLI (\"%PASEO_HOOK_CLI%\" hooks codex PermissionRequest) else (paseo hooks codex PermissionRequest)) else (exit /b 0)"
        );
    }

    #[test]
    fn a_stale_wrapper_is_replaced_not_skipped() {
        let dir = Scratch::new();
        let path = dir.0.join("settings.json");
        fs::write(
            &path,
            r#"{"hooks":{"Stop":[{"matcher":"","hooks":[{"type":"command","command":"paseo hooks claude Stop"}]}]}}"#,
        )
        .expect("seed a stale wrapper");

        assert!(install_provider(&CLAUDE, &dir.0).expect("install"));
        let stop = read(&path)["hooks"]["Stop"]
            .as_array()
            .expect("Stop")
            .clone();
        assert_eq!(stop.len(), 1, "the stale entry is replaced, not duplicated");
        assert!(
            stop[0]["hooks"][0]["command"]
                .as_str()
                .expect("command")
                .contains("PASEO_HOOK_CLI"),
            "the refreshed wrapper is the current one"
        );
    }

    #[test]
    fn the_environment_override_wins_over_the_home_directory() {
        let home = PathBuf::from("C:\\home");
        std::env::set_var("CLAUDE_CONFIG_DIR", "C:\\override");
        let resolved = config_dir(&CLAUDE, Some(&home)).expect("directory");
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        assert_eq!(resolved, PathBuf::from("C:\\override"));
        assert_eq!(
            config_dir(&CLAUDE, Some(&home)).expect("directory"),
            home.join(".claude")
        );
        assert_eq!(config_dir(&CLAUDE, None), None);
    }
}
