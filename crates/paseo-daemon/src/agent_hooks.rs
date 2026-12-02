//! Installing the agent hooks that report terminal activity.
//!
//! Upstream appends an env-gated wrapper to each provider's own configuration: the wrapper runs
//! `paseo hooks <agent> <event>` and the CLI owns every decision
//! (`packages/server/src/terminal/agent-hooks/agent-hook-installer.ts:136-150`). Installation is
//! marker-based and idempotent, preserves the user's entries, and is gated by
//! `enableTerminalAgentHooks`.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};

/// An ordered JSON object preserving insertion order of its entries.
#[derive(Debug, Clone, PartialEq, Default)]
struct OrderedObject(Vec<(String, OrderedValue)>);

impl OrderedObject {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn get(&self, key: &str) -> Option<&OrderedValue> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut OrderedValue> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn insert(&mut self, key: String, value: OrderedValue) {
        if let Some((_, existing)) = self.0.iter_mut().find(|(k, _)| k == &key) {
            *existing = value;
        } else {
            self.0.push((key, value));
        }
    }

    fn get_or_insert_with(
        &mut self,
        key: &str,
        default: impl FnOnce() -> OrderedValue,
    ) -> &mut OrderedValue {
        if let Some(pos) = self.0.iter().position(|(k, _)| k == key) {
            return &mut self.0[pos].1;
        }
        self.0.push((key.to_string(), default()));
        &mut self.0.last_mut().expect("entry was just pushed").1
    }

    fn remove(&mut self, key: &str) {
        if let Some(pos) = self.0.iter().position(|(k, _)| k == key) {
            self.0.remove(pos);
        }
    }
}

impl Serialize for OrderedObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

/// A JSON value whose objects preserve their original key order on round-trip.
#[derive(Debug, Clone, PartialEq)]
enum OrderedValue {
    Null,
    Bool(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<Self>),
    Object(OrderedObject),
}

impl OrderedValue {
    fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(object) => object.get(key),
            _ => None,
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Self> {
        match self {
            Self::Object(object) => object.get_mut(key),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value.as_str()),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    fn as_array_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    fn as_object_mut(&mut self) -> Option<&mut OrderedObject> {
        match self {
            Self::Object(object) => Some(object),
            _ => None,
        }
    }
}

impl Serialize for OrderedValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(value) => value.serialize(serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(items) => items.serialize(serializer),
            Self::Object(object) => object.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OrderedValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedValueVisitor;

        impl<'de> Visitor<'de> for OrderedValueVisitor {
            type Value = OrderedValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("any valid JSON value")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(OrderedValue::Null)
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(OrderedValue::Bool(value))
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(OrderedValue::Number(serde_json::Number::from(value)))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(OrderedValue::Number(serde_json::Number::from(value)))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(OrderedValue::Number)
                    .ok_or_else(|| de::Error::custom("non-finite JSON number"))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(OrderedValue::String(value.to_string()))
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(OrderedValue::String(value))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(OrderedValue::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut object = OrderedObject::new();
                while let Some((key, value)) = map.next_entry::<String, OrderedValue>()? {
                    object.insert(key, value);
                }
                Ok(OrderedValue::Object(object))
            }
        }

        deserializer.deserialize_any(OrderedValueVisitor)
    }
}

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
fn hook_entry(provider: &Provider, event: &str) -> OrderedValue {
    let mut command = OrderedObject::new();
    command.insert(
        "type".to_string(),
        OrderedValue::String("command".to_string()),
    );
    command.insert(
        "command".to_string(),
        OrderedValue::String(posix_command(provider, event)),
    );
    if provider.windows_command {
        command.insert(
            "commandWindows".to_string(),
            OrderedValue::String(windows_command(provider, event)),
        );
    }
    command.insert(
        "timeout".to_string(),
        OrderedValue::Number(serde_json::Number::from(10)),
    );
    let mut entry = OrderedObject::new();
    entry.insert("matcher".to_string(), OrderedValue::String(String::new()));
    entry.insert(
        "hooks".to_string(),
        OrderedValue::Array(vec![OrderedValue::Object(command)]),
    );
    OrderedValue::Object(entry)
}

/// Whether an entry is one of ours, by the marker inside either command form.
fn entry_has_marker(provider: &Provider, entry: &OrderedValue) -> bool {
    let marker = marker(provider);
    entry
        .get("hooks")
        .and_then(OrderedValue::as_array)
        .is_some_and(|hooks| {
            hooks.iter().any(|hook| {
                ["command", "commandWindows", "command_windows"]
                    .iter()
                    .any(|field| {
                        hook.get(field)
                            .and_then(OrderedValue::as_str)
                            .is_some_and(|value| value.contains(&marker))
                    })
            })
        })
}

/// Reads a hook file, treating an absent one as an empty object.
fn load_root(path: &Path) -> Result<OrderedValue, AgentHookError> {
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|source| AgentHookError::Invalid {
            path: path.to_path_buf(),
            source,
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(OrderedValue::Object(OrderedObject::new()))
        }
        Err(source) => Err(AgentHookError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Writes a hook file as two-space JSON with a trailing newline, like upstream.
fn write_root(path: &Path, root: &OrderedValue) -> Result<(), AgentHookError> {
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
    let hooks = object.get_or_insert_with("hooks", || OrderedValue::Object(OrderedObject::new()));
    let hooks = hooks
        .as_object_mut()
        .ok_or_else(|| AgentHookError::NotObject { path: path.clone() })?;
    let mut changed = false;
    for event in provider.events {
        let list = hooks.get_or_insert_with(event, || OrderedValue::Array(Vec::new()));
        let list = list
            .as_array_mut()
            .ok_or_else(|| AgentHookError::NotArray {
                path: path.clone(),
                event: (*event).to_string(),
            })?;
        // Replace our own entry instead of skipping it, so a stale wrapper is healed
        // (`claude/claude-settings.ts:38-46`).
        let mut fresh: Vec<OrderedValue> = list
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
    let Some(hooks) = root.get_mut("hooks").and_then(OrderedValue::as_object_mut) else {
        return Ok(false);
    };
    let mut emptied = Vec::new();
    let mut changed = false;
    for event in provider.events {
        let Some(list) = hooks.get_mut(event).and_then(OrderedValue::as_array_mut) else {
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
    use serde_json::Value;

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

    fn top_level_keys(raw: &str) -> Vec<&str> {
        raw.lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("  \"")?;
                let (key, _) = rest.split_once("\":")?;
                Some(key)
            })
            .collect()
    }

    fn hooks_event_keys(raw: &str) -> Vec<&str> {
        let mut in_hooks = false;
        let mut keys = Vec::new();
        for line in raw.lines() {
            if line == "  \"hooks\": {" {
                in_hooks = true;
                continue;
            }
            if in_hooks && line.starts_with("  }") {
                break;
            }
            if in_hooks {
                if let Some(rest) = line.strip_prefix("    \"") {
                    if let Some((key, _)) = rest.split_once("\":") {
                        keys.push(key);
                    }
                }
            }
        }
        keys
    }

    #[test]
    fn install_and_uninstall_preserve_key_order() {
        let dir = Scratch::new();
        let path = dir.0.join("settings.json");
        let seed = concat!(
            "{\n",
            "  \"zebra\": {\n",
            "    \"second\": 2,\n",
            "    \"first\": 1\n",
            "  },\n",
            "  \"alpha\": true,\n",
            "  \"hooks\": {\n",
            "    \"Stop\": [\n",
            "      {\n",
            "        \"hooks\": [\n",
            "          {\n",
            "            \"command\": \"echo user\",\n",
            "            \"type\": \"command\"\n",
            "          }\n",
            "        ],\n",
            "        \"matcher\": \"\"\n",
            "      }\n",
            "    ],\n",
            "    \"CustomEvent\": [\n",
            "      {\n",
            "        \"matcher\": \"keep\",\n",
            "        \"hooks\": [\n",
            "          {\n",
            "            \"timeout\": 5,\n",
            "            \"command\": \"echo custom\",\n",
            "            \"type\": \"command\"\n",
            "          }\n",
            "        ]\n",
            "      }\n",
            "    ]\n",
            "  },\n",
            "  \"middle\": {\n",
            "    \"zKey\": \"last\",\n",
            "    \"aKey\": null\n",
            "  }\n",
            "}\n",
        );
        fs::write(&path, seed).expect("seed user settings");

        assert!(install_provider(&CLAUDE, &dir.0).expect("install"));
        let installed_raw = fs::read_to_string(&path).expect("read installed");
        assert_eq!(
            top_level_keys(&installed_raw),
            vec!["zebra", "alpha", "hooks", "middle"],
            "top-level key order changed on install:\n{installed_raw}"
        );
        assert_eq!(
            hooks_event_keys(&installed_raw),
            vec![
                "Stop",
                "CustomEvent",
                "UserPromptSubmit",
                "StopFailure",
                "SessionEnd",
                "Notification",
            ],
            "hooks event key order changed on install:\n{installed_raw}"
        );
        assert!(
            installed_raw.find("\"second\": 2").unwrap()
                < installed_raw.find("\"first\": 1").unwrap(),
            "nested zebra key order changed:\n{installed_raw}"
        );
        assert!(
            installed_raw.find("\"zKey\": \"last\"").unwrap()
                < installed_raw.find("\"aKey\": null").unwrap(),
            "nested middle key order changed:\n{installed_raw}"
        );
        assert!(
            installed_raw.find("\"command\": \"echo user\"").unwrap()
                < installed_raw.find("\"matcher\": \"\"").unwrap(),
            "foreign Stop entry key order changed:\n{installed_raw}"
        );

        assert!(!install_provider(&CLAUDE, &dir.0).expect("second install"));
        assert_eq!(fs::read_to_string(&path).expect("reread"), installed_raw);

        assert!(uninstall_provider(&CLAUDE, &dir.0).expect("uninstall"));
        let restored_raw = fs::read_to_string(&path).expect("read restored");
        assert_eq!(
            restored_raw, seed,
            "uninstall should restore exact key order and foreign entries"
        );
    }

    #[test]
    fn ordered_value_deduplicates_duplicate_keys_and_preserves_primitives() {
        let input = r#"{"z":1,"neg":-7,"flt":2.5,"flag":false,"empty":null,"arr":[1,"two",{"b":1,"a":2}],"z":9}"#;
        let parsed: OrderedValue = serde_json::from_str(input).expect("parse ordered value");
        let serialized = serde_json::to_string(&parsed).expect("serialize ordered value");
        assert_eq!(
            serialized,
            r#"{"z":9,"neg":-7,"flt":2.5,"flag":false,"empty":null,"arr":[1,"two",{"b":1,"a":2}]}"#
        );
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
