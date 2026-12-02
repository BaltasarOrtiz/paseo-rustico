//! Shared daemon state.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use paseo_model::agent::StoredAgent;
use paseo_model::project::Project;
use paseo_model::workspace::Workspace;
use paseo_proto::permissions::PermissionKind;
use paseo_proto::session::SessionMessage;
use paseo_proto::status::{
    Features, ServerCapabilities, ServerInfo, VoiceCapabilities, VoiceFeature,
};
use paseo_proto::timeline::AgentStreamEvent;
use paseo_store::{DaemonConfig, PaseoHome};
use serde_json::Value;
use tokio::sync::{broadcast, RwLock};

/// How many unread agent changes a socket may fall behind before it starts missing some.
const AGENT_CHANGE_BACKLOG: usize = 256;

/// A reading of a transcript, kept until the transcript changes.
pub struct CachedTimeline {
    /// Size of the transcript when it was read.
    pub len: u64,
    /// Modification time of the transcript when it was read.
    pub modified: Option<SystemTime>,
    /// What was built from it.
    pub snapshot: Arc<crate::history::TimelineSnapshot>,
}

/// A Codex thread's reading, kept until the agent runs another turn or rewinds.
pub struct CachedCodexHistory {
    /// What was built from the last read.
    pub snapshot: Arc<crate::history::TimelineSnapshot>,
    /// Whether the thread may have changed since that read.
    pub stale: bool,
    /// When a failed read may be retried; `None` means the last read ended well.
    pub retry_after: Option<std::time::Instant>,
}

/// A live event of an agent that is not a transcript row, such as the start of a turn.
#[derive(Debug, Clone)]
pub struct AgentNotice {
    /// The agent it concerns.
    pub agent_id: String,
    /// What happened.
    pub event: AgentStreamEvent,
}

/// How a permission question was answered, in the terms Claude Code takes.
pub enum PermissionDecision {
    /// Run the tool, with these arguments.
    Allow {
        /// The arguments to run with.
        updated_input: Value,
        /// Rules to remember, when the app sent any.
        updated_permissions: Option<Vec<Value>>,
    },
    /// Refuse the tool.
    Deny {
        /// What to tell the model.
        message: String,
        /// Whether to stop the turn.
        interrupt: bool,
    },
}

/// A permission question waiting for the app.
pub struct PendingPermission {
    /// The agent that asks.
    pub agent_id: String,
    /// Claude Code's own id for the request, which the answer must carry.
    pub cli_request_id: String,
    /// What is asked, which decides how the answer is translated.
    pub kind: PermissionKind,
    /// The arguments Claude Code asked about, as the app was shown them.
    pub input: Value,
    /// Hands the answer to the task that writes it to Claude Code.
    pub decide: tokio::sync::oneshot::Sender<PermissionDecision>,
}

/// A turn in progress.
pub struct RunningTurn {
    /// Cancels the turn when sent on. Taken by the first cancel.
    pub cancel: Option<tokio::sync::oneshot::Sender<()>>,
}

/// A message a caller sent: the text it started a turn with, and the id the caller gave it.
///
/// Claude Code writes the transcript's user row itself and knows nothing of that id, so the pair is
/// what lets the projection put it back by text and order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentMessage {
    /// The text the turn was started with, trimmed as it was sent.
    pub text: String,
    /// The id the caller gave it.
    pub client_message_id: String,
    /// Whether the provider already acknowledged it with a turn.
    pub acknowledged: bool,
}

/// Marks the oldest prompt of the agent the provider had not acknowledged as acknowledged.
fn acknowledge_oldest(messages: &mut HashMap<String, Vec<SentMessage>>, agent_id: &str) {
    if let Some(entry) = messages.get_mut(agent_id) {
        if let Some(message) = entry.iter_mut().find(|message| !message.acknowledged) {
            message.acknowledged = true;
        }
    }
}

/// Drops the bookkeeping that only means something while an agent exists.
///
/// Both maps are keyed by agent, and neither is worth keeping once the record is gone: the ids would
/// accumulate for the life of the process and no row would ever ask for them again.
fn forget_agent_bookkeeping(
    messages: &mut HashMap<String, Vec<SentMessage>>,
    receipts: &mut HashSet<String>,
    agent_id: &str,
) {
    messages.remove(agent_id);
    let prefix = format!("{agent_id}:");
    receipts.retain(|receipt| !receipt.starts_with(&prefix));
}

/// One agent whose stored record was added, changed or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentChanged {
    /// The agent's id.
    pub id: String,
    /// The record before the change, `None` for a new agent. A subscriber needs it to tell an
    /// agent it was shown from one the directory never listed.
    pub before: Option<Box<StoredAgent>>,
}

/// The feature flag that says subscriptions are named by the host and released by id.
///
/// The client enters owned mode only when this is claimed **and** it sent the `owned_subscriptions`
/// capability. This daemon claims it unconditionally, so the capability alone decides a socket; a
/// daemon that stopped claiming it would have to stop reading the capability too, or its sockets would
/// name subscriptions the client then ignores.
pub const OWNED_SUBSCRIPTIONS: &str = "ownedSubscriptions";

/// Everything a request handler may read.
pub struct DaemonState {
    /// Where state lives.
    pub home: PaseoHome,
    /// Effective configuration.
    ///
    /// Read it per action, never once at startup: a live patch swaps this value and the next
    /// turn or request must observe it. Writers hold [`Self::config_write`] from the candidate
    /// merge through the swap.
    pub config: RwLock<DaemonConfig>,
    /// Daemon identity.
    pub server_id: String,
    /// The bound listen target, as advertised to clients.
    pub listen: String,
    /// Daemon version.
    pub version: String,
    /// When this daemon started, RFC-3339.
    pub started_at: String,
    /// Registered projects. A registry write goes through this lock, serially.
    pub projects: RwLock<Vec<Project>>,
    /// Registered workspaces, loaded from the persisted registry.
    pub workspaces: RwLock<Vec<Workspace>>,
    /// Stored agents, loaded from the per-agent record directory.
    pub agents: RwLock<Vec<StoredAgent>>,
    /// Announces each agent whose stored record changed. A socket turns it into an
    /// `agent_update` against the state as it stands when the event arrives.
    pub agent_changes: broadcast::Sender<AgentChanged>,
    /// Announces what an agent did that is not a transcript row.
    pub agent_events: broadcast::Sender<AgentNotice>,
    /// Messages every connected socket receives, such as permission questions.
    pub push_events: broadcast::Sender<SessionMessage>,
    /// Permission questions waiting for an answer, by permission id.
    pub permissions: Mutex<HashMap<String, PendingPermission>>,
    /// Serializes every change to an agent record, and the store poller with it.
    pub agent_write: tokio::sync::Mutex<()>,
    /// Serializes every change to the workspace registry.
    pub workspace_write: tokio::sync::Mutex<()>,
    /// Serializes a configuration patch, from the candidate merge through the memory swap.
    pub config_write: tokio::sync::Mutex<()>,
    /// Serializes a worktree create or archive, which choose paths and branches from what is on disk.
    pub worktree_write: tokio::sync::Mutex<()>,
    /// Serializes the git writes of `checkout_write`: a commit, a branch switch and a discard all
    /// rewrite the checked-out tree. Worktree create and archive keep `worktree_write`.
    pub git_write: tokio::sync::Mutex<()>,
    /// The turns in progress, by agent id.
    pub turns: Mutex<HashMap<String, RunningTurn>>,
    /// The ids callers sent with their messages, by agent id. In memory only: a restart forgets the
    /// association and the rows come back without one.
    pub sent_messages: Mutex<HashMap<String, Vec<SentMessage>>>,
    /// Messages already accepted, as `agent:message`, so one id runs once.
    pub message_receipts: Mutex<HashSet<String>>,
    /// Identifies this process's timelines. A cursor from another epoch is stale; upstream
    /// draws a fresh one on every load.
    pub timeline_epoch: String,
    /// The directory replica generation this process serves. A client cursor from another
    /// generation cannot be resumed, so the answer is a snapshot.
    pub directory_generation: String,
    /// Where Claude Code keeps its sessions, `None` when no home directory is known.
    pub claude_config_dir: Option<PathBuf>,
    /// The `claude` executable to launch, or `None` to look for one on `PATH` when needed.
    pub claude_binary: Option<PathBuf>,
    /// The `codex` executable to launch, or `None` to look for one on `PATH` when needed.
    pub codex_binary: Option<PathBuf>,
    /// The probed Codex model catalog, kept until it goes stale.
    pub codex_catalog: tokio::sync::Mutex<Option<crate::providers::CachedCodexCatalog>>,
    /// The long-lived Codex app-server child of each agent, by agent id.
    ///
    /// One child serves every turn of one agent; a session whose child went away is dropped and
    /// replaced on the next turn.
    pub codex_sessions: Mutex<HashMap<String, crate::codex::session::SharedSession>>,
    /// Codex's pending permission questions, by agent id and permission id.
    ///
    /// The agent is part of the key because the permission id is derived from the child's own item
    /// id, which two agents can repeat. Kept apart from `permissions` on purpose: that registry
    /// answers through Claude Code's stdin, and neither provider may answer the other's request.
    pub codex_permissions:
        Mutex<HashMap<(String, String), crate::codex::permissions::PendingCodexPermission>>,
    /// Projections already built from a transcript, so paging one does not re-read the file.
    pub timelines: Mutex<HashMap<String, CachedTimeline>>,
    /// Codex thread readings, by agent id. A reading is served until the agent's thread changes.
    pub codex_timelines: Mutex<HashMap<String, CachedCodexHistory>>,
    /// Per-agent async locks that serialize cold Codex history reads so concurrent readers share
    /// one `thread/read` sequence without duplicating child rows.
    pub codex_history_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// The PTYs this daemon owns, and the events their changes produce.
    pub terminals: crate::terminal::TerminalManager,
    /// The password, when one is configured. `None` means the daemon is open, which is only
    /// acceptable on loopback.
    pub password: Option<String>,
    /// Unspent download tokens. A token is the only credential the download route takes.
    pub downloads: crate::transfer::DownloadTokens,
    /// The provider-owned children this daemon has observed, in memory only.
    pub provider_subagents: crate::provider_subagents::ProviderSubagents,
    /// The capability token `/mcp/agents` accepts for this run. It reaches nothing but the
    /// per-turn injected MCP config file, so it is private: no projection, log line or debug dump
    /// may ever carry it. Read it with [`Self::mcp_token`].
    mcp_token: String,
}

impl DaemonState {
    /// Builds the state for a starting daemon, looking for Codex on `PATH` when a turn needs it.
    #[must_use]
    pub fn new(
        home: PaseoHome,
        config: DaemonConfig,
        listen: String,
        password: Option<String>,
        claude_config_dir: Option<PathBuf>,
        claude_binary: Option<PathBuf>,
    ) -> Arc<Self> {
        Self::build(
            home,
            config,
            listen,
            password,
            claude_config_dir,
            claude_binary,
            None,
        )
    }

    /// Builds the state for a starting daemon with both provider executables chosen by the caller.
    #[must_use]
    pub fn new_with_codex(
        home: PaseoHome,
        config: DaemonConfig,
        listen: String,
        password: Option<String>,
        claude_config_dir: Option<PathBuf>,
        claude_binary: Option<PathBuf>,
        codex_binary: Option<PathBuf>,
    ) -> Arc<Self> {
        Self::build(
            home,
            config,
            listen,
            password,
            claude_config_dir,
            claude_binary,
            codex_binary,
        )
    }

    fn build(
        home: PaseoHome,
        config: DaemonConfig,
        listen: String,
        password: Option<String>,
        claude_config_dir: Option<PathBuf>,
        claude_binary: Option<PathBuf>,
        codex_binary: Option<PathBuf>,
    ) -> Arc<Self> {
        let server_id = home.server_id().unwrap_or_else(|error| {
            tracing::warn!(%error, "could not read the server id; falling back to a random one");
            uuid::Uuid::new_v4().to_string()
        });
        let terminal_scripts = home.root().join("terminal-scripts");
        Arc::new(Self {
            home,
            config: RwLock::new(config),
            server_id,
            listen,
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at: now_rfc3339(),
            projects: RwLock::new(Vec::new()),
            workspaces: RwLock::new(Vec::new()),
            agents: RwLock::new(Vec::new()),
            agent_changes: broadcast::channel(AGENT_CHANGE_BACKLOG).0,
            agent_events: broadcast::channel(AGENT_CHANGE_BACKLOG).0,
            push_events: broadcast::channel(AGENT_CHANGE_BACKLOG).0,
            permissions: Mutex::new(HashMap::new()),
            agent_write: tokio::sync::Mutex::new(()),
            workspace_write: tokio::sync::Mutex::new(()),
            config_write: tokio::sync::Mutex::new(()),
            worktree_write: tokio::sync::Mutex::new(()),
            git_write: tokio::sync::Mutex::new(()),
            turns: Mutex::new(HashMap::new()),
            sent_messages: Mutex::new(HashMap::new()),
            message_receipts: Mutex::new(HashSet::new()),
            timeline_epoch: uuid::Uuid::new_v4().to_string(),
            directory_generation: uuid::Uuid::new_v4().to_string(),
            claude_config_dir: claude_config_dir.or_else(crate::history::claude::config_dir),
            claude_binary,
            codex_binary,
            codex_catalog: tokio::sync::Mutex::new(None),
            codex_sessions: Mutex::new(HashMap::new()),
            codex_permissions: Mutex::new(HashMap::new()),
            timelines: Mutex::new(HashMap::new()),
            codex_timelines: Mutex::new(HashMap::new()),
            codex_history_locks: Mutex::new(HashMap::new()),
            terminals: crate::terminal::TerminalManager::at(terminal_scripts),
            password: password.filter(|value| !value.is_empty()),
            downloads: crate::transfer::DownloadTokens::new(),
            provider_subagents: crate::provider_subagents::ProviderSubagents::default(),
            mcp_token: uuid::Uuid::new_v4().to_string(),
        })
    }

    /// Builds the `server_info` payload this daemon advertises.
    ///
    /// Every claim here is a promise: a client gates on it once and stops checking. Claim only
    /// what is implemented.
    pub async fn server_info(&self) -> ServerInfo {
        // Read, copy the two fields this payload answers, drop: no guard crosses an await.
        let (desktop_managed, require_protected_security) = {
            let config = self.config.read().await;
            (
                config.desktop_managed,
                config.relay.require_protected_security,
            )
        };
        let mut info = ServerInfo::base(self.server_id.clone());
        info.hostname = hostname();
        info.version = Some(self.version.clone());
        info.listen = Some(self.listen.clone());
        info.desktop_managed = Some(desktop_managed);
        info.capabilities = Some(ServerCapabilities {
            voice: Some(VoiceCapabilities {
                dictation: false,
                voice: VoiceFeature {
                    enabled: false,
                    reason: Some("not_implemented".into()),
                },
            }),
        });

        let mut features = Features::new();
        // Directory and status surface. Claim a flag only when the RPC behind it exists.
        features.claim("projectList");
        features.claim("workspaceMultiplicity");
        features.claim("daemonStatusRpc");
        // The client sends the timeline subscription only to a daemon that claims this.
        features.claim("selectiveAgentTimeline");
        features.claim("providersSnapshot");
        // Every subscription kind this daemon serves is named by the host and released by id.
        features.claim(OWNED_SUBSCRIPTIONS);
        // The modern diff protocol: the client prefers it to the legacy checkout stream once this is set.
        features.claim("diffSubscription");
        // The directory carries a `sync` cursor, but this daemon answers snapshots only: no delta
        // log, so a client replaces its replica from each snapshot.
        features.claim("directorySync");
        // Both `project.icon.get` (with the automatic fallback) and `project.icon.set` are served.
        features.claim("projectCustomIcon");
        // The terminal collection RPCs, the byte stream and capture are served (P2); the client gates
        // `observeTerminals` on this flag.
        features.claim("terminalCollection");
        features.claim_if("relayProtectedSecurity", require_protected_security);
        // Provider-owned children: the descriptor family, the child timeline page and the nesting
        // marker are all served (\`agent.provider_subagents.*\`), so the client may render its
        // subagent track and the child pane (\`websocket-server.ts:2271-2281\`).
        features.claim("providerSubagents");
        features.claim("providerSubagentNesting");
        features.claim("projectedSubagentTimeline");
        info.features = Some(features);
        info
    }

    /// Answers a copy of the effective configuration for callers that need the whole value.
    pub async fn config_snapshot(&self) -> DaemonConfig {
        self.config.read().await.clone()
    }

    /// Remembers the id a caller gave a message, so the projection can put it back on the user row.
    ///
    /// An empty id says nothing about the message and is ignored.
    pub fn remember_client_message(
        &self,
        agent_id: &str,
        text: &str,
        client_message_id: Option<&str>,
    ) {
        let Some(client_message_id) = client_message_id.filter(|id| !id.is_empty()) else {
            return;
        };
        self.sent_messages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(agent_id.to_string())
            .or_default()
            .push(SentMessage {
                text: text.to_string(),
                client_message_id: client_message_id.to_string(),
                acknowledged: false,
            });
    }

    /// Marks the oldest submitted prompt the provider had not acknowledged as acknowledged.
    ///
    /// A rewind to a prompt that already ran must not read as one still in flight, which is why
    /// the turn boundary is the acknowledgement and not the row still being in the thread.
    pub fn acknowledge_client_message(&self, agent_id: &str) {
        acknowledge_oldest(
            &mut self
                .sent_messages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            agent_id,
        );
    }

    /// Whether an HTTP bearer token grants access. Always true when no password is configured,
    /// which `run` only allows on loopback.
    #[must_use]
    pub fn authorizes_bearer(&self, token: Option<&str>) -> bool {
        match (self.password.as_deref(), token) {
            (None, _) => true,
            (Some(expected), Some(token)) => {
                crate::ws::constant_time_eq(token.as_bytes(), expected.as_bytes())
            }
            (Some(_), None) => false,
        }
    }

    /// Whether an HTTP bearer token grants the `/mcp/agents` capability.
    ///
    /// The daemon password never does: that route is exempt from the password gate exactly like
    /// `/api/files/download`, so this per-run token is its only credential.
    #[must_use]
    pub fn authorizes_mcp(&self, provided: Option<&str>) -> bool {
        provided.is_some_and(|token| {
            crate::ws::constant_time_eq(token.as_bytes(), self.mcp_token.as_bytes())
        })
    }

    /// The capability token a turn must present to `/mcp/agents`.
    ///
    /// This is the only way the token leaves [`DaemonState`], and its one caller writes it to the
    /// agent's private MCP config file. Never log it, never project it, never echo it in a
    /// response, never put it in a command line.
    #[must_use]
    pub fn mcp_token(&self) -> &str {
        &self.mcp_token
    }

    /// Announces one provider-subagent change to every socket that understands it.
    pub fn push_provider_subagent(
        &self,
        payload: paseo_proto::provider_subagents::ProviderSubagentUpdatePayload,
    ) {
        let update = paseo_proto::provider_subagents::ProviderSubagentUpdate { payload };
        let _ = self.push_events.send(SessionMessage::Known(
            paseo_proto::session::KnownMessage::ProviderSubagentUpdate(Box::new(update)),
        ));
    }

    /// Drops every provider-subagent child an agent owned and tells the sockets, one `remove` per
    /// child (`agent-manager.ts:5032-5040`).
    pub fn forget_provider_subagents(&self, agent_id: &str) {
        for payload in self.provider_subagents.delete_parent(agent_id) {
            self.push_provider_subagent(payload);
        }
    }

    /// Forgets the per-agent bookkeeping an agent that no longer exists cannot use.
    pub fn forget_bookkeeping(&self, agent_id: &str) {
        {
            let mut messages = self
                .sent_messages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut receipts = self
                .message_receipts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            forget_agent_bookkeeping(&mut messages, &mut receipts, agent_id);
        }
        self.codex_history_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(agent_id);
    }
}

pub(crate) fn now_rfc3339() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "unknown".to_string())
}

fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use paseo_store::{McpConfig, ProviderConfig, ProviderPaseoToolsPolicy, RelayConfig};

    use super::*;

    #[tokio::test]
    async fn readers_observe_a_config_written_under_the_write_lock() {
        let dir = std::env::temp_dir().join(format!("paseo-state-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create scratch directory");
        let state = DaemonState::new(
            PaseoHome::at(dir.clone()),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
        );

        let before = state.server_info().await;
        assert_eq!(before.desktop_managed, Some(false));
        assert!(!state.config_snapshot().await.desktop_managed);
        assert!(!before
            .features
            .as_ref()
            .expect("features")
            .has("relayProtectedSecurity"));

        let mut providers = std::collections::BTreeMap::new();
        providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(ProviderPaseoToolsPolicy {
                    enabled: Some(false),
                    disabled_tools: Some(vec!["archive_workspace".to_string()]),
                }),
            },
        );
        let replacement = DaemonConfig {
            desktop_managed: true,
            relay: RelayConfig {
                require_protected_security: true,
                ..RelayConfig::default()
            },
            mcp: McpConfig {
                enabled: true,
                inject_into_agents: true,
            },
            providers,
            ..DaemonConfig::default()
        };

        // The one writer: a patch handler will take this same lock, then swap the value.
        {
            let _guard = state.config_write.lock().await;
            *state.config.write().await = replacement.clone();
        }

        assert_eq!(state.config_snapshot().await, replacement);
        let after = state.server_info().await;
        assert_eq!(after.desktop_managed, Some(true));
        assert!(after
            .features
            .as_ref()
            .expect("features")
            .has("relayProtectedSecurity"));

        std::fs::remove_dir_all(&dir).expect("remove scratch directory");
    }

    fn sent(text: &str, id: &str) -> SentMessage {
        SentMessage {
            text: text.to_string(),
            client_message_id: id.to_string(),
            acknowledged: false,
        }
    }

    #[test]
    fn the_oldest_unacknowledged_prompt_is_the_one_a_turn_acknowledges() {
        let mut messages = HashMap::from([(
            "agt_a".to_string(),
            vec![sent("one", "client-1"), sent("two", "client-2")],
        )]);
        acknowledge_oldest(&mut messages, "agt_a");
        assert!(messages["agt_a"][0].acknowledged);
        assert!(!messages["agt_a"][1].acknowledged);
        acknowledge_oldest(&mut messages, "agt_a");
        assert!(messages["agt_a"][1].acknowledged);
        // An agent with nothing sent, or one that is gone, is not a panic.
        acknowledge_oldest(&mut messages, "agt_missing");
    }

    #[test]
    fn an_agent_that_is_gone_takes_its_ids_with_it() {
        let mut messages = HashMap::from([
            ("agt_a".to_string(), vec![sent("hello", "client-1")]),
            ("agt_b".to_string(), vec![sent("hello", "client-2")]),
        ]);
        let mut receipts =
            HashSet::from(["agt_a:client-1".to_string(), "agt_b:client-2".to_string()]);

        forget_agent_bookkeeping(&mut messages, &mut receipts, "agt_a");

        assert_eq!(messages.keys().collect::<Vec<_>>(), ["agt_b"]);
        assert_eq!(receipts, HashSet::from(["agt_b:client-2".to_string()]));
    }
}
