//! Driving the `claude` CLI: one process per turn.
//!
//! A turn writes the prompt as one stream-json line, reads stdout until the `result` line, then
//! closes stdin so the process exits. Claude Code writes its own transcript, which the history
//! reader already serves, so this module owns only the process, the session id, the agent's status
//! and the turn events.
//!
//! Tools that need permission are denied by Claude Code in this mode and the model sees the
//! denial; no permission prompt reaches the app yet.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use paseo_model::agent::{
    ActiveTurn, AgentStatus, AttentionReason, PersistenceHandle, StoredAgent,
};
use paseo_proto::timeline::AgentStreamEvent;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::oneshot;

use crate::permissions::{self, StdinHandle};
use crate::providers::{self, CLAUDE, CLAUDE_DEFAULT_MODE};
use crate::records::update_agent;
use crate::state::{AgentNotice, DaemonState, RunningTurn};

/// How long a process gets to exit on its own once it reported its result.
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// How long a cancel waits for the turn to wind down before answering anyway.
const CANCEL_WAIT: Duration = Duration::from_secs(5);

/// Why a turn could not be started.
#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// No agent has this id.
    UnknownAgent,
    /// The agent's provider is not Claude.
    UnsupportedProvider(String),
    /// The `claude` executable is not there.
    MissingBinary,
    /// A turn is already running.
    Busy,
}

impl std::fmt::Display for StartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownAgent => formatter.write_str("Agent not found"),
            Self::UnsupportedProvider(provider) => {
                write!(formatter, "Unsupported provider: {provider}")
            }
            Self::MissingBinary => formatter.write_str(
                "The claude executable was not found. Install Claude Code or set PASEO_CLAUDE_BINARY",
            ),
            Self::Busy => formatter.write_str(
                "Agent is already running. Cancel it, or send with activeTurnBehavior interrupt",
            ),
        }
    }
}

/// How a turn ended.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Completed,
    Failed(String),
    Canceled,
}

/// Starts a turn: marks the agent running, announces it and launches the process. Returns the
/// turn id once the agent is running, before the process has produced anything.
///
/// # Errors
/// See [`StartError`].
pub async fn start_turn(
    state: &Arc<DaemonState>,
    agent_id: &str,
    prompt: &str,
) -> Result<String, StartError> {
    let agent = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
        .ok_or(StartError::UnknownAgent)?;
    if agent.provider != CLAUDE {
        return Err(StartError::UnsupportedProvider(agent.provider));
    }
    let binary =
        providers::find_claude(state.claude_binary.as_deref()).ok_or(StartError::MissingBinary)?;

    let (cancel, cancelled) = oneshot::channel();
    {
        let mut turns = state
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if turns.contains_key(agent_id) {
            return Err(StartError::Busy);
        }
        turns.insert(
            agent_id.to_string(),
            RunningTurn {
                cancel: Some(cancel),
            },
        );
    }

    let turn_id = uuid::Uuid::new_v4().to_string();
    let started_at = crate::state::now_rfc3339();
    let running = update_agent(state, agent_id, |agent| {
        agent.last_status = AgentStatus::Running;
        agent.active_turn = Some(ActiveTurn {
            turn_id: turn_id.clone(),
            started_at: started_at.clone(),
        });
        agent.last_user_message_at = Some(started_at.clone());
        agent.updated_at.clone_from(&started_at);
        agent.last_activity_at = Some(started_at.clone());
        agent.requires_attention = false;
        agent.attention_reason = None;
        agent.attention_timestamp = None;
        agent.last_error = None;
    })
    .await;
    let Some(running) = running else {
        forget_turn(state, agent_id);
        return Err(StartError::UnknownAgent);
    };

    notify(
        state,
        agent_id,
        AgentStreamEvent::TurnStarted {
            provider: CLAUDE.to_string(),
            turn_id: turn_id.clone(),
        },
    );

    tokio::spawn({
        let state = Arc::clone(state);
        let prompt = prompt.to_string();
        let turn_id = turn_id.clone();
        async move {
            let outcome = drive(&state, &running, &binary, &prompt, cancelled).await;
            finish_turn(&state, &running.id, &turn_id, outcome).await;
        }
    });
    Ok(turn_id)
}

/// Cancels the agent's turn and waits for it to wind down. `true` when there was a turn.
pub async fn cancel_turn(state: &Arc<DaemonState>, agent_id: &str) -> bool {
    let sender = state
        .turns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(agent_id)
        .and_then(|turn| turn.cancel.take());
    let Some(sender) = sender else { return false };
    let _ = sender.send(());

    let deadline = tokio::time::Instant::now() + CANCEL_WAIT;
    while tokio::time::Instant::now() < deadline {
        let running = state
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(agent_id);
        if !running {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

fn forget_turn(state: &DaemonState, agent_id: &str) {
    state
        .turns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(agent_id);
}

fn notify(state: &DaemonState, agent_id: &str, event: AgentStreamEvent) {
    // Nobody connected is fine.
    let _ = state.agent_events.send(AgentNotice {
        agent_id: agent_id.to_string(),
        event,
    });
}

/// The command line of one turn. `--allow-dangerously-skip-permissions` is passed only for the
/// mode that asks for every permission check to be lifted.
///
/// `mcp_config` is this turn's injected server file, if any. It is a path, never inline JSON: the
/// file holds the daemon's capability token, and argv is readable in the process table.
fn claude_args(agent: &StoredAgent, mcp_config: Option<&Path>) -> Vec<String> {
    let mode = agent
        .config
        .mode_id
        .as_deref()
        .or(agent.last_mode_id.as_deref())
        .unwrap_or(CLAUDE_DEFAULT_MODE);
    let mut args = vec![
        "--output-format=stream-json".to_string(),
        "--verbose".to_string(),
        "--input-format=stream-json".to_string(),
        format!("--permission-mode={mode}"),
    ];
    if mode == "bypassPermissions" {
        // Nothing is asked in this mode, so there is nothing to route to the app.
        args.push("--allow-dangerously-skip-permissions".to_string());
    } else {
        args.push("--permission-prompt-tool=stdio".to_string());
    }
    if let Some(model) = agent
        .config
        .model
        .as_deref()
        .filter(|model| !model.is_empty())
    {
        args.push(format!("--model={model}"));
    }
    // A recorded thinking level becomes the effort of this session. Without one, Claude Code keeps
    // its own default, which is what upstream does too.
    if let Some(thinking) = agent
        .config
        .thinking_option_id
        .as_deref()
        .filter(|option| !option.is_empty())
    {
        args.push(format!("--effort={thinking}"));
    }
    if let Some(persistence) = &agent.persistence {
        args.push(format!("--resume={}", persistence.session_id));
    }
    if let Some(config) = mcp_config {
        // No `--strict-mcp-config`: upstream passes it only for model discovery, and on a launch
        // it would cut the CLI off from the user's own servers. No `--allowedTools` either: this
        // daemon has no per-agent tool policy, so a Paseo tool call asks through the broker.
        args.push("--mcp-config".to_string());
        args.push(config.to_string_lossy().into_owned());
    }
    args
}

/// The MCP endpoint of this daemon, as a provider subprocess on the same machine must dial it.
///
/// `None` when the listen target is not an address. A wildcard bind is unreachable from a
/// subprocess, so it becomes the loopback of its own family.
fn mcp_base_url(listen: &str) -> Option<String> {
    let bound: std::net::SocketAddr = listen.parse().ok()?;
    let ip = if bound.ip().is_unspecified() {
        if bound.is_ipv6() {
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
        } else {
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        }
    } else {
        bound.ip()
    };
    Some(format!(
        "http://{}/mcp/agents",
        std::net::SocketAddr::new(ip, bound.port())
    ))
}

/// This turn's MCP server entry, in the shape upstream's `runtime-mcp-config.ts` builds.
fn runtime_mcp_config(agent_id: &str, base: &str, token: &str) -> Value {
    json!({
        "mcpServers": {
            "paseo": {
                "type": "http",
                "url": format!("{base}?callerAgentId={agent_id}"),
                "headers": { "Authorization": format!("Bearer {token}") }
            }
        }
    })
}

/// The MCP config file of one turn.
///
/// The file carries the capability token, so it lives exactly as long as the turn: dropping this
/// removes it on a clean turn, a failed one, a cancelled one and any early return out of
/// [`drive`]. A leftover file is a token left on disk.
struct InjectedMcpConfig {
    /// The file the CLI was pointed at.
    path: PathBuf,
}

impl Drop for InjectedMcpConfig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        if let Some(dir) = self.path.parent() {
            // Succeeds only when nothing else is in it, which is what "remove it when it becomes
            // empty" means. The shared `paseo` root stays: another agent's directory lives there.
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// A directory only its owner may read, as far as the platform has the notion. On Windows the
/// directory takes the default ACL of the config tree.
#[cfg(unix)]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// A directory only its owner may read, as far as the platform has the notion. On Windows the
/// directory takes the default ACL of the config tree.
#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

/// A new file only its owner may read, as far as the platform has the notion.
#[cfg(unix)]
fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// A new file only its owner may read, as far as the platform has the notion.
#[cfg(not(unix))]
fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

/// Writes this turn's MCP config file, or answers nothing when this turn is not injected.
fn mcp_injection_file(
    state: &DaemonState,
    agent_id: &str,
) -> std::io::Result<Option<InjectedMcpConfig>> {
    if !(state.config.mcp.enabled && state.config.mcp.inject_into_agents) {
        return Ok(None);
    }
    // `DaemonState::new` always resolves this from `CLAUDE_CONFIG_DIR` or the home directory.
    // Without it there is no private place for the token, and a guessed path would leave a file
    // nobody removes, so the turn runs without the server instead.
    let Some(root) = state.claude_config_dir.as_deref() else {
        tracing::warn!(
            agent = agent_id,
            "no Claude config directory; launching without the paseo MCP server"
        );
        return Ok(None);
    };
    let Some(base) = mcp_base_url(&state.listen) else {
        tracing::warn!(
            listen = %state.listen,
            "the listen target is not an address; launching without the paseo MCP server"
        );
        return Ok(None);
    };

    let dir = root.join("paseo").join(agent_id);
    create_private_dir(&dir)?;
    // Built before the file exists, so even a half-written file is removed on the way out.
    let config = InjectedMcpConfig {
        path: dir.join(format!("{}.json", uuid::Uuid::new_v4())),
    };
    let body = serde_json::to_vec(&runtime_mcp_config(agent_id, &base, state.mcp_token()))
        .map_err(std::io::Error::other)?;
    create_private_file(&config.path)?.write_all(&body)?;
    Ok(Some(config))
}

/// The command of one turn, with the Claude state directory and the injected server if any.
fn turn_command(
    state: &DaemonState,
    agent: &StoredAgent,
    binary: &Path,
    mcp_config: Option<&Path>,
) -> Command {
    let mut command = Command::new(binary);
    command
        .args(claude_args(agent, mcp_config))
        .current_dir(&agent.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .env_remove("CLAUDE_CODE_ENTRYPOINT");
    if let Some(dir) = &state.claude_config_dir {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// The one stdin line that carries the prompt.
fn user_line(prompt: &str, session_id: &str) -> String {
    json!({
        "type": "user",
        "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] },
        "parent_tool_use_id": null,
        "uuid": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id
    })
    .to_string()
}

/// Runs the process and reads it until the turn is over.
async fn drive(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
    binary: &Path,
    prompt: &str,
    mut cancelled: oneshot::Receiver<()>,
) -> Outcome {
    // Held for the rest of the turn: dropping it is what removes the file, on every return below.
    let mcp_config = match mcp_injection_file(state, &agent.id) {
        Ok(config) => config,
        Err(error) => {
            return Outcome::Failed(format!("could not write the MCP configuration: {error}"))
        }
    };

    let mut command = turn_command(
        state,
        agent,
        binary,
        mcp_config.as_ref().map(|config| config.path.as_path()),
    );
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return Outcome::Failed(format!("could not start claude: {error}")),
    };
    let (Some(stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Outcome::Failed("could not attach to the claude process".to_string());
    };

    // Keep the end of stderr: it is what explains a process that died.
    let stderr_tail = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        let keep = text.len().saturating_sub(2000);
        let start = text
            .char_indices()
            .map(|(index, _)| index)
            .find(|index| *index >= keep)
            .unwrap_or(text.len());
        text[start..].trim().to_string()
    });

    let session_id = agent
        .persistence
        .as_ref()
        .map_or(String::new(), |handle| handle.session_id.clone());
    let stdin: StdinHandle = Arc::new(tokio::sync::Mutex::new(Some(stdin)));
    let line = format!("{}\n", user_line(prompt, &session_id));
    {
        let mut guard = stdin.lock().await;
        let Some(writer) = guard.as_mut() else {
            return Outcome::Failed("could not attach to the claude process".to_string());
        };
        if let Err(error) = writer.write_all(line.as_bytes()).await {
            return Outcome::Failed(format!("could not send the prompt to claude: {error}"));
        }
        let _ = writer.flush().await;
    }

    let mut lines = BufReader::new(stdout).lines();
    let outcome = loop {
        tokio::select! {
            _ = &mut cancelled => {
                let _ = child.kill().await;
                return Outcome::Canceled;
            }
            next = lines.next_line() => match next {
                Ok(Some(line)) => {
                    if let Some(outcome) = on_line(state, &agent.id, &stdin, &line).await {
                        break outcome;
                    }
                }
                Ok(None) => {
                    let status = child.wait().await.ok();
                    let tail = stderr_tail.await.unwrap_or_default();
                    let status = status.map(|status| format!(" ({status})")).unwrap_or_default();
                    let tail = if tail.is_empty() { String::new() } else { format!(": {tail}") };
                    return Outcome::Failed(format!("claude exited without a result{status}{tail}"));
                }
                Err(error) => return Outcome::Failed(format!("could not read claude's output: {error}")),
            }
        }
    };

    // The turn is over: closing stdin lets the process exit; a stuck one is killed.
    stdin.lock().await.take();
    if tokio::time::timeout(EXIT_GRACE, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    outcome
}

/// Reads one stdout line: the session, a permission question, or the result that ends the turn.
async fn on_line(
    state: &Arc<DaemonState>,
    agent_id: &str,
    stdin: &StdinHandle,
    line: &str,
) -> Option<Outcome> {
    let message = serde_json::from_str::<Value>(line).ok()?;
    match message.get("type").and_then(Value::as_str) {
        Some("system") if message.get("subtype").and_then(Value::as_str) == Some("init") => {
            if let Some(session) = message.get("session_id").and_then(Value::as_str) {
                remember_session(state, agent_id, session).await;
            }
        }
        Some("control_request") => {
            let id = message
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let request = message.get("request").unwrap_or(&Value::Null);
            if request.get("subtype").and_then(Value::as_str) == Some("can_use_tool") {
                permissions::on_can_use_tool(state, agent_id, stdin, id, request).await;
            } else {
                permissions::refuse_control_request(stdin, id).await;
            }
        }
        Some("control_cancel_request") => {
            if let Some(id) = message.get("request_id").and_then(Value::as_str) {
                permissions::cancel_by_cli_id(state, agent_id, id).await;
            }
        }
        Some("result") => return Some(result_outcome(&message)),
        _ => {}
    }
    None
}

/// A `result` line: a success that is not flagged as an error ends the turn well.
fn result_outcome(message: &Value) -> Outcome {
    let is_error = message.get("is_error").and_then(Value::as_bool) == Some(true);
    let subtype = message.get("subtype").and_then(Value::as_str);
    if subtype == Some("success") && !is_error {
        return Outcome::Completed;
    }
    let text = message
        .get("result")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            message
                .get("errors")
                .and_then(Value::as_array)
                .map(|errors| {
                    errors
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "the turn failed".to_string());
    Outcome::Failed(text)
}

/// Stores the session Claude Code reported, so the next turn resumes it.
async fn remember_session(state: &Arc<DaemonState>, agent_id: &str, session_id: &str) {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return;
    }
    update_agent(state, agent_id, |agent| {
        let same = agent
            .persistence
            .as_ref()
            .is_some_and(|handle| handle.session_id == session_id);
        if !same {
            agent.persistence = Some(PersistenceHandle {
                provider: CLAUDE.to_string(),
                session_id: session_id.to_string(),
                native_handle: Some(Value::String(session_id.to_string())),
                metadata: None,
            });
        }
    })
    .await;
}

/// Settles the agent after its turn and announces how it ended.
async fn finish_turn(state: &Arc<DaemonState>, agent_id: &str, turn_id: &str, outcome: Outcome) {
    // A question still waiting has no turn left to answer it.
    permissions::cancel_all(state, agent_id).await;
    let now = crate::state::now_rfc3339();
    let (status, attention, error) = match &outcome {
        Outcome::Completed => (AgentStatus::Idle, Some(AttentionReason::Finished), None),
        Outcome::Failed(reason) => (
            AgentStatus::Error,
            Some(AttentionReason::Error),
            Some(reason.clone()),
        ),
        Outcome::Canceled => (AgentStatus::Idle, None, None),
    };
    let mut settled = false;
    let updated = update_agent(state, agent_id, |agent| {
        // A turn that was replaced meanwhile is not this one's to settle.
        if agent
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.turn_id != turn_id)
        {
            return;
        }
        settled = true;
        agent.last_status = status;
        agent.active_turn = None;
        agent.updated_at.clone_from(&now);
        agent.last_activity_at = Some(now.clone());
        agent.requires_attention = attention.is_some();
        agent.attention_reason = attention;
        agent.attention_timestamp = attention.map(|_| now.clone());
        agent.last_error.clone_from(&error);
    })
    .await;
    forget_turn(state, agent_id);

    // A turn that needs the human says so, with the timestamp the record just took. A cancelled
    // turn asks for nobody.
    if let (true, Some(reason), Some(agent)) = (settled, attention, updated) {
        crate::attention::announce(state, &agent, reason, &now);
    }

    let provider = CLAUDE.to_string();
    let turn_id = turn_id.to_string();
    notify(
        state,
        agent_id,
        match outcome {
            Outcome::Completed => AgentStreamEvent::TurnCompleted { provider, turn_id },
            Outcome::Failed(error) => AgentStreamEvent::TurnFailed {
                provider,
                turn_id,
                error,
            },
            Outcome::Canceled => AgentStreamEvent::TurnCanceled {
                provider,
                turn_id,
                reason: "Interrupted".to_string(),
            },
        },
    );
}
