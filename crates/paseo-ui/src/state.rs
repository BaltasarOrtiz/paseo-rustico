//! Pure, Rune-independent domain state machine and projected timeline reducer.

pub(crate) mod fixtures;
mod timeline;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};

use paseo_proto::agents::{ActiveTurn, AgentDirectoryEntry, AgentSnapshot, AgentUpdatePayload};
use paseo_proto::hello::RejectReason;
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::timeline::{AgentStreamEvent, TimelineCursor, TimelineDirection};
use paseo_proto::workspaces::{WorkspaceDescriptor, WorkspaceUpdatePayload};

use crate::data::client::{ActiveTurnBehavior, ClientCommand, DaemonEvent};
use crate::diff::state::DiffState;
use crate::explorer::state::ExplorerState;
use crate::files::state::FileState;
use crate::git::state::GitState;
use crate::terminal::state::TerminalState;

pub use self::timeline::{
    AgentTimelineState, StreamingHead, TimelineFreshness, TimelineRow, TimelineRowKind,
};

/// Default page size requested when fetching projected timeline pages.
pub const DEFAULT_TIMELINE_LIMIT: u64 = 40;

/// Connection lifecycle state between the UI and the local daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// Dialing or handshaking with the daemon.
    Connecting {
        /// Normalized WebSocket URL.
        url: String,
        /// 1-based connection attempt number.
        attempt: u32,
    },
    /// Handshake completed and session subscriptions are active.
    Online {
        /// Stable daemon identifier.
        server_id: String,
        /// Hostname reported by the daemon.
        hostname: Option<String>,
        /// Daemon version string.
        version: Option<String>,
    },
    /// Disconnected from the daemon.
    Offline {
        /// Human-readable disconnection reason.
        reason: String,
    },
    /// Daemon rejected `hello`; client will not spin-reconnect.
    AuthRejected {
        /// Rejection reason from the daemon.
        reason: RejectReason,
    },
}

impl Default for ConnectionStatus {
    fn default() -> Self {
        Self::Offline {
            reason: "Not connected".to_string(),
        }
    }
}

impl ConnectionStatus {
    /// Whether the UI currently holds an active daemon session.
    pub const fn is_online(&self) -> bool {
        matches!(self, Self::Online { .. })
    }

    /// Concise status label for sidebar/header badges.
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Connecting { .. } => "Connecting",
            Self::Online { .. } => "Online",
            Self::Offline { .. } => "Offline",
            Self::AuthRejected { .. } => "Auth required",
        }
    }
}

/// Five-bucket semantic status matching upstream `deriveAgentStateBucket`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StatusBucket {
    /// Agent is waiting on user input (e.g. pending permission request).
    NeedsInput,
    /// Agent encountered an error.
    Failed,
    /// Agent is actively executing a turn.
    Running,
    /// Agent finished or wants non-blocking attention.
    Attention,
    /// Idle / settled.
    Done,
}

impl StatusBucket {
    /// Priority rank (lower is higher urgency).
    pub const fn priority(self) -> u8 {
        match self {
            Self::NeedsInput => 0,
            Self::Failed => 1,
            Self::Running => 2,
            Self::Attention => 3,
            Self::Done => 4,
        }
    }

    /// Combines two buckets, returning whichever has higher priority.
    #[must_use]
    pub const fn combine(self, other: Self) -> Self {
        if self.priority() <= other.priority() {
            self
        } else {
            other
        }
    }

    /// Human-readable label for badges and accessibility.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs input",
            Self::Failed => "Failed",
            Self::Running => "Running",
            Self::Attention => "Attention",
            Self::Done => "Done",
        }
    }
}

pub(crate) fn wire_enum_str<T: serde::Serialize>(value: T) -> Option<String> {
    serde_json::to_value(value)
        .ok()
        .and_then(|val| val.as_str().map(ToOwned::to_owned))
}

pub(crate) fn parse_wire_enum<T: serde::de::DeserializeOwned>(wire: &str) -> Option<T> {
    serde_json::from_value(serde_json::Value::String(wire.to_string())).ok()
}

/// Derives the five-bucket status for an individual agent snapshot.
pub fn derive_agent_bucket(agent: &AgentSnapshot) -> StatusBucket {
    let reason = agent.attention_reason.and_then(wire_enum_str);
    let status = wire_enum_str(agent.status);

    if !agent.pending_permissions.is_empty() || reason.as_deref() == Some("permission") {
        return StatusBucket::NeedsInput;
    }
    if agent.requires_attention && reason.as_deref() == Some("error") {
        return StatusBucket::Failed;
    }
    if status.as_deref() == Some("running") {
        return StatusBucket::Running;
    }
    if agent.requires_attention {
        return StatusBucket::Attention;
    }
    StatusBucket::Done
}

/// Derives the aggregate status bucket for a workspace from its agents, falling back to the
/// descriptor's wire bucket when no agents match.
pub fn derive_workspace_bucket(
    workspace: &WorkspaceDescriptor,
    agents: &[&AgentDirectoryEntry],
) -> StatusBucket {
    if agents.is_empty() {
        return match wire_enum_str(workspace.status).as_deref() {
            Some("needs_input") => StatusBucket::NeedsInput,
            Some("failed") => StatusBucket::Failed,
            Some("running") => StatusBucket::Running,
            Some("attention") => StatusBucket::Attention,
            _ => StatusBucket::Done,
        };
    }
    agents
        .iter()
        .map(|entry| derive_agent_bucket(&entry.agent))
        .fold(StatusBucket::Done, StatusBucket::combine)
}

/// Returns whether the agent snapshot is currently in the `running` lifecycle state.
pub fn is_agent_running(agent: &AgentSnapshot) -> bool {
    wire_enum_str(agent.status).as_deref() == Some("running")
}

/// Returns a stable lowercase lifecycle status string for display.
pub fn agent_status_label(agent: &AgentSnapshot) -> &'static str {
    match wire_enum_str(agent.status).as_deref() {
        Some("initializing") => "initializing",
        Some("running") => "running",
        Some("error") => "error",
        Some("closed") => "closed",
        _ => "idle",
    }
}

/// Returns a display title for an agent (custom title when present, otherwise provider + short id).
pub fn agent_display_title(agent: &AgentSnapshot) -> String {
    if let Some(title) = agent.title.as_deref().map(str::trim)
        && !title.is_empty()
    {
        return title.to_string();
    }
    let short_id: String = agent.id.chars().take(8).collect();
    format!("{} ({short_id})", agent.provider)
}

/// One workspace projected for sidebar rendering, with its derived bucket and matched agents.
#[derive(Debug, Clone)]
pub struct WorkspaceItem<'a> {
    /// Underlying workspace descriptor.
    pub workspace: &'a WorkspaceDescriptor,
    /// Aggregate semantic status bucket.
    pub status: StatusBucket,
    /// Agents matched to this workspace, newest first.
    pub agents: Vec<&'a AgentDirectoryEntry>,
    /// Effective latest activity timestamp across workspace and its agents.
    pub activity_at: Option<&'a str>,
}

/// One project section in the sidebar, grouping its workspaces by activity.
#[derive(Debug, Clone)]
pub struct ProjectGroup<'a> {
    /// Stable daemon project id.
    pub project_id: String,
    /// Resolved project display name.
    pub display_name: String,
    /// Absolute project root path on the daemon host.
    pub root_path: String,
    /// Workspaces belonging to this project, sorted by activity descending.
    pub workspaces: Vec<WorkspaceItem<'a>>,
    /// Most recent activity timestamp across workspaces in this project.
    pub activity_at: Option<String>,
}

/// Prompt composer state including optimistic submission rollback tracking.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ComposerState {
    /// Current editable prompt text.
    pub draft: String,
    /// True while one or more optimistic submissions are awaiting daemon acknowledgement.
    pub sending: bool,
    /// Last submission or cancellation error shown near the composer.
    pub error: Option<String>,
    /// Original draft text keyed by `client_message_id` for rollback on rejection.
    pub pending_drafts: BTreeMap<String, String>,
}

/// Root deterministic UI state machine.
#[derive(Debug, Default)]
pub struct AppState {
    /// Current daemon connection state.
    pub connection: ConnectionStatus,
    /// Monotonic counter bumped every time a daemon session comes online, so consumers holding
    /// a handle from an earlier socket can tell it apart from the current one.
    pub socket_epoch: u64,
    /// Known workspaces keyed by workspace id.
    pub workspaces: BTreeMap<String, WorkspaceDescriptor>,
    /// Projects that currently have zero workspaces.
    pub empty_projects: Vec<ProjectDescriptor>,
    /// Known agents keyed by agent id.
    pub agents: BTreeMap<String, AgentDirectoryEntry>,
    /// Currently selected workspace id.
    pub selected_workspace_id: Option<String>,
    /// Currently selected agent id.
    pub selected_agent_id: Option<String>,
    /// Projected timelines keyed by agent id.
    pub timelines: BTreeMap<String, AgentTimelineState>,
    /// Prompt composer state.
    pub composer: ComposerState,
    /// Last general daemon/RPC error.
    pub last_error: Option<String>,
    /// Terminal directory, sessions and the active attachment.
    pub terminal: TerminalState,
    /// File explorer listings, expansion, pagination and selection.
    pub explorer: ExplorerState,
    /// The open file, its content and its version stream.
    pub files: FileState,
    /// The open comparison and its latest revision.
    pub diff: DiffState,
    /// The workspace's repository status and forge checks.
    pub git: GitState,
}

impl AppState {
    /// Creates a new disconnected empty state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one repository status.
    fn checkout_status(
        &mut self,
        payload: paseo_proto::checkout::CheckoutStatusPayload,
    ) -> Vec<ClientCommand> {
        self.git.apply_status(payload);
        Vec::new()
    }

    /// Records one pull request status and its checks.
    fn checkout_pr_status(
        &mut self,
        payload: paseo_proto::checkout::CheckoutPrStatusPayload,
    ) -> Vec<ClientCommand> {
        self.git.apply_pr(payload);
        Vec::new()
    }

    /// Records a connection that is not up and invalidates every pane's socket handles.
    ///
    /// Each pane keeps what it rendered: only the ids and slots a new socket must not answer are
    /// dropped, and each pane reports that it needs one reissue once the connection returns.
    fn apply_connection_loss(&mut self, status: ConnectionStatus) -> Vec<ClientCommand> {
        self.connection = status;
        self.terminal.drop_attachments();
        self.explorer.invalidate();
        self.files.invalidate();
        self.diff.invalidate();
        self.git.invalidate();
        Vec::new()
    }

    /// Routes one explorer answer to the tree and to the viewer, which each decide whether it is
    /// theirs.
    fn apply_explorer(
        &mut self,
        answer: crate::data::explorer::ExplorerAnswer,
    ) -> Vec<ClientCommand> {
        self.explorer.apply(answer.clone());
        self.files.apply_explorer(answer)
    }

    /// Applies one incoming [`DaemonEvent`] and returns any follow-up [`ClientCommand`]s.
    pub fn apply_event(&mut self, event: DaemonEvent) -> Vec<ClientCommand> {
        match event {
            DaemonEvent::Connecting { url, attempt } => {
                self.apply_connection_loss(ConnectionStatus::Connecting { url, attempt })
            }
            DaemonEvent::Connected(info) => {
                self.connection = ConnectionStatus::Online {
                    server_id: info.server_id,
                    hostname: info.hostname,
                    version: info.version,
                };
                self.socket_epoch += 1;
                self.last_error = None;
                self.commands_on_reconnect()
            }
            DaemonEvent::AuthRejected { reason } => {
                self.apply_connection_loss(ConnectionStatus::AuthRejected { reason })
            }
            DaemonEvent::Disconnected { reason } => {
                self.apply_connection_loss(ConnectionStatus::Offline { reason })
            }
            DaemonEvent::WorkspacesLoaded {
                entries,
                empty_projects,
            } => {
                self.apply_workspaces_loaded(entries, empty_projects);
                Vec::new()
            }
            DaemonEvent::WorkspaceUpdate(payload) => {
                self.apply_workspace_update(*payload);
                Vec::new()
            }
            DaemonEvent::AgentsLoaded { entries } => self.apply_agents_loaded(entries),
            DaemonEvent::AgentUpdate(payload) => self.apply_agent_update(*payload),
            DaemonEvent::TimelineLoaded(payload) => self.apply_timeline_loaded(*payload),
            DaemonEvent::AgentStream(payload) => self.apply_agent_stream(*payload),
            DaemonEvent::TimelineReplacement { agent_id, epoch } => {
                self.apply_timeline_replacement(agent_id, epoch)
            }
            DaemonEvent::SendMessageResult {
                agent_id,
                client_message_id,
                accepted,
                error,
            } => {
                self.apply_send_result(&agent_id, &client_message_id, accepted, error);
                Vec::new()
            }
            DaemonEvent::CancelAgentResult {
                agent_id,
                agent,
                error,
            } => {
                self.apply_cancel_result(&agent_id, agent.map(|b| *b), error);
                Vec::new()
            }
            DaemonEvent::AttentionRequired { agent_id, reason } => {
                self.apply_attention_required(&agent_id, reason.as_deref());
                Vec::new()
            }
            DaemonEvent::PermissionRequested {
                agent_id,
                request_id,
            } => {
                self.apply_permission_requested(&agent_id, &request_id);
                Vec::new()
            }
            DaemonEvent::PermissionResolved {
                agent_id,
                request_id,
            } => {
                self.apply_permission_resolved(&agent_id, &request_id);
                Vec::new()
            }
            DaemonEvent::Terminal(event) => {
                self.terminal.apply(event);
                Vec::new()
            }
            DaemonEvent::Explorer(answer) => self.apply_explorer(*answer),
            DaemonEvent::FileSubscribed(subscribed) => {
                self.files.apply_subscribed(*subscribed);
                Vec::new()
            }
            DaemonEvent::FileChanged {
                subscription_id,
                version,
            } => self.files.apply_changed(&subscription_id, &version),
            DaemonEvent::Diff(event) => {
                self.diff.apply(event);
                Vec::new()
            }
            DaemonEvent::CheckoutStatus(payload) => self.checkout_status(*payload),
            DaemonEvent::CheckoutPrStatus(payload) => self.checkout_pr_status(*payload),
            DaemonEvent::FileUnsubscribed { .. } => Vec::new(),
            DaemonEvent::RpcError { error, .. } => {
                self.last_error = Some(error);
                Vec::new()
            }
        }
    }

    /// Groups workspaces (and empty projects) by `project_id`, sorted by activity descending.
    pub fn project_groups(&self) -> Vec<ProjectGroup<'_>> {
        let mut by_ws: BTreeMap<&str, Vec<&AgentDirectoryEntry>> = BTreeMap::new();
        for entry in self.agents.values() {
            if let Some(ws_id) = self.match_workspace_id(&entry.agent) {
                by_ws.entry(ws_id).or_default().push(entry);
            }
        }
        for agents in by_ws.values_mut() {
            sort_agents_desc(agents);
        }

        let mut grouped: BTreeMap<&str, ProjectGroup<'_>> = BTreeMap::new();
        for ws in self.workspaces.values() {
            let agents = by_ws.remove(ws.id.as_str()).unwrap_or_default();
            let status = derive_workspace_bucket(ws, &agents);
            let activity_at = effective_workspace_activity(ws, &agents);
            let item = WorkspaceItem {
                workspace: ws,
                status,
                agents,
                activity_at,
            };
            let group = grouped
                .entry(ws.project_id.as_str())
                .or_insert_with(|| ProjectGroup {
                    project_id: ws.project_id.clone(),
                    display_name: ws.project_display_name.clone(),
                    root_path: ws.project_root_path.clone(),
                    workspaces: Vec::new(),
                    activity_at: None,
                });
            group.workspaces.push(item);
        }

        for project in &self.empty_projects {
            grouped
                .entry(project.project_id.as_str())
                .or_insert_with(|| ProjectGroup {
                    project_id: project.project_id.clone(),
                    display_name: project.project_display_name.clone(),
                    root_path: project.project_root_path.clone(),
                    workspaces: Vec::new(),
                    activity_at: None,
                });
        }

        let mut groups: Vec<ProjectGroup<'_>> = grouped.into_values().collect();
        for group in &mut groups {
            group.workspaces.sort_by(compare_workspace_items);
            group.activity_at = group
                .workspaces
                .iter()
                .filter_map(|item| item.activity_at)
                .max()
                .map(ToOwned::to_owned);
        }
        groups.sort_by(compare_project_groups);
        groups
    }

    /// Returns agents whose `workspace_id` and normalized `cwd` do not match any workspace.
    pub fn unassigned_agents(&self) -> Vec<&AgentDirectoryEntry> {
        let mut unassigned: Vec<&AgentDirectoryEntry> = self
            .agents
            .values()
            .filter(|entry| self.match_workspace_id(&entry.agent).is_none())
            .collect();
        sort_agents_desc(&mut unassigned);
        unassigned
    }

    /// Selects a workspace and, if needed, selects its top agent and subscribes/fetches timeline.
    pub fn select_workspace(&mut self, workspace_id: &str) -> Vec<ClientCommand> {
        if !self.workspaces.contains_key(workspace_id) {
            return Vec::new();
        }
        self.selected_workspace_id = Some(workspace_id.to_string());

        let mut ws_agents: Vec<&AgentDirectoryEntry> = self
            .agents
            .values()
            .filter(|entry| self.match_workspace_id(&entry.agent) == Some(workspace_id))
            .collect();
        sort_agents_desc(&mut ws_agents);

        if let Some(current_id) = self.selected_agent_id.as_deref()
            && ws_agents.iter().any(|entry| entry.agent.id == current_id)
        {
            return Vec::new();
        }
        if let Some(top_id) = ws_agents.first().map(|entry| entry.agent.id.clone()) {
            return self.select_agent(&top_id);
        }
        Vec::new()
    }

    /// Selects an agent (and its workspace if matched) and subscribes/fetches its timeline.
    pub fn select_agent(&mut self, agent_id: &str) -> Vec<ClientCommand> {
        let Some(entry) = self.agents.get(agent_id) else {
            return Vec::new();
        };
        let was_selected = self.selected_agent_id.as_deref() == Some(agent_id);
        let matched_ws = self.match_workspace_id(&entry.agent).map(ToOwned::to_owned);

        self.selected_agent_id = Some(agent_id.to_string());
        if let Some(ws_id) = matched_ws {
            self.selected_workspace_id = Some(ws_id);
        }

        let timeline = self.timelines.entry(agent_id.to_string()).or_default();
        let needs_fetch = timeline.freshness != TimelineFreshness::Fresh;

        if was_selected && !needs_fetch {
            return Vec::new();
        }

        let mut cmds = vec![ClientCommand::SetTimelineSubscription {
            agent_ids: vec![agent_id.to_string()],
        }];
        if needs_fetch && !timeline.loading_initial {
            timeline.loading_initial = true;
            timeline.error = None;
            cmds.push(ClientCommand::FetchTimeline {
                agent_id: agent_id.to_string(),
                direction: TimelineDirection::Tail,
                cursor: None,
                limit: Some(DEFAULT_TIMELINE_LIMIT),
            });
        }
        cmds
    }

    /// Requests the next older page of the selected agent's timeline.
    pub fn load_older_for_selected(&mut self) -> Vec<ClientCommand> {
        let Some(agent_id) = self.selected_agent_id.clone() else {
            return Vec::new();
        };
        let Some(timeline) = self.timelines.get_mut(&agent_id) else {
            return Vec::new();
        };
        if !timeline.has_older || timeline.loading_older {
            return Vec::new();
        }
        let (Some(epoch), Some(start_seq)) = (timeline.epoch.clone(), timeline.start_seq) else {
            return Vec::new();
        };
        timeline.loading_older = true;
        vec![ClientCommand::FetchTimeline {
            agent_id,
            direction: TimelineDirection::Before,
            cursor: Some(TimelineCursor {
                epoch,
                seq: start_seq,
            }),
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    }

    /// Updates the composer draft text.
    pub fn set_draft(&mut self, draft: impl Into<String>) {
        self.composer.draft = draft.into();
    }

    /// Optimistically submits the current composer draft to the selected agent.
    pub fn submit_draft(&mut self) -> Vec<ClientCommand> {
        let trimmed = self.composer.draft.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Some(agent_id) = self.selected_agent_id.clone() else {
            return Vec::new();
        };

        let original = std::mem::take(&mut self.composer.draft);
        let text = original.trim().to_string();
        let client_message_id = uuid::Uuid::new_v4().to_string();
        let active_turn_behavior = self
            .agents
            .get(&agent_id)
            .filter(|entry| is_agent_running(&entry.agent))
            .map(|_| ActiveTurnBehavior::Interrupt);

        let timeline = self.timelines.entry(agent_id.clone()).or_default();
        timeline.push_optimistic_user_message(text.clone(), client_message_id.clone());

        self.composer
            .pending_drafts
            .insert(client_message_id.clone(), original);
        self.composer.error = None;
        self.composer.sending = true;

        vec![ClientCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            active_turn_behavior,
        }]
    }

    /// Requests cancellation of the selected agent's running turn, if any.
    pub fn cancel_selected_agent(&mut self) -> Vec<ClientCommand> {
        let Some(agent_id) = self.selected_agent_id.clone() else {
            return Vec::new();
        };
        if self
            .agents
            .get(&agent_id)
            .is_some_and(|entry| is_agent_running(&entry.agent))
        {
            vec![ClientCommand::CancelAgent { agent_id }]
        } else {
            Vec::new()
        }
    }

    /// Returns the currently selected workspace descriptor, if any.
    pub fn selected_workspace(&self) -> Option<&WorkspaceDescriptor> {
        self.selected_workspace_id
            .as_deref()
            .and_then(|id| self.workspaces.get(id))
    }

    /// Returns the currently selected agent directory entry, if any.
    pub fn selected_agent(&self) -> Option<&AgentDirectoryEntry> {
        self.selected_agent_id
            .as_deref()
            .and_then(|id| self.agents.get(id))
    }

    /// Returns the projected timeline for the currently selected agent, if any.
    pub fn selected_timeline(&self) -> Option<&AgentTimelineState> {
        self.selected_agent_id
            .as_deref()
            .and_then(|id| self.timelines.get(id))
    }

    /// Whether the currently selected agent is running a turn.
    pub fn is_selected_agent_running(&self) -> bool {
        self.selected_agent()
            .is_some_and(|entry| is_agent_running(&entry.agent))
    }

    /// Deterministic multi-project demo scene for headless Rune rendering.
    pub fn demo_scene() -> Self {
        fixtures::build_demo_scene()
    }

    /// Deterministic live-streaming scene for headless Rune rendering.
    pub fn streaming_scene() -> Self {
        fixtures::build_streaming_scene()
    }

    /// Deterministic offline daemon scene for headless Rune rendering.
    pub fn offline_scene() -> Self {
        fixtures::build_offline_scene()
    }

    /// Deterministic connected-but-empty scene for headless Rune rendering.
    pub fn empty_scene() -> Self {
        fixtures::build_empty_scene()
    }

    fn commands_on_reconnect(&mut self) -> Vec<ClientCommand> {
        let Some(agent_id) = self.selected_agent_id.clone() else {
            return Vec::new();
        };
        let timeline = self.timelines.entry(agent_id.clone()).or_default();
        timeline.loading_initial = true;
        vec![
            ClientCommand::SetTimelineSubscription {
                agent_ids: vec![agent_id.clone()],
            },
            ClientCommand::FetchTimeline {
                agent_id,
                direction: TimelineDirection::Tail,
                cursor: None,
                limit: Some(DEFAULT_TIMELINE_LIMIT),
            },
        ]
    }

    fn apply_workspaces_loaded(
        &mut self,
        entries: Vec<WorkspaceDescriptor>,
        empty_projects: Vec<ProjectDescriptor>,
    ) {
        self.workspaces.clear();
        for ws in entries {
            self.workspaces.insert(ws.id.clone(), ws);
        }
        self.empty_projects = empty_projects;
        self.reconcile_selected_workspace();
    }

    fn apply_workspace_update(&mut self, payload: WorkspaceUpdatePayload) {
        match payload {
            WorkspaceUpdatePayload::Upsert { workspace, .. } => {
                let project_id = workspace.project_id.clone();
                self.empty_projects
                    .retain(|project| project.project_id != project_id);
                self.workspaces.insert(workspace.id.clone(), *workspace);
                self.reconcile_selected_workspace();
            }
            WorkspaceUpdatePayload::Remove { id, .. } => {
                self.workspaces.remove(&id);
                if self.selected_workspace_id.as_deref() == Some(id.as_str()) {
                    self.selected_workspace_id = None;
                }
                self.reconcile_selected_workspace();
            }
        }
    }

    fn apply_agents_loaded(&mut self, entries: Vec<AgentDirectoryEntry>) -> Vec<ClientCommand> {
        let valid_ids: HashSet<String> = entries.iter().map(|e| e.agent.id.clone()).collect();
        self.agents.clear();
        for entry in entries {
            self.agents.insert(entry.agent.id.clone(), entry);
        }
        self.timelines.retain(|id, _| valid_ids.contains(id));
        self.ensure_selected_agent()
    }

    fn apply_agent_update(&mut self, payload: AgentUpdatePayload) -> Vec<ClientCommand> {
        match payload {
            AgentUpdatePayload::Upsert { agent, project, .. } => {
                let id = agent.id.clone();
                self.agents.insert(
                    id,
                    AgentDirectoryEntry {
                        agent: *agent,
                        project,
                    },
                );
                self.ensure_selected_agent()
            }
            AgentUpdatePayload::Remove { agent_id, .. } => {
                self.agents.remove(&agent_id);
                self.timelines.remove(&agent_id);
                if self.selected_agent_id.as_deref() == Some(agent_id.as_str()) {
                    self.selected_agent_id = None;
                    let cmds = self.ensure_selected_agent();
                    if cmds.is_empty() {
                        return vec![ClientCommand::SetTimelineSubscription {
                            agent_ids: Vec::new(),
                        }];
                    }
                    return cmds;
                }
                Vec::new()
            }
        }
    }

    fn apply_timeline_loaded(
        &mut self,
        payload: paseo_proto::timeline::FetchAgentTimelinePayload,
    ) -> Vec<ClientCommand> {
        if let Some(ref snapshot) = payload.agent
            && let Some(entry) = self.agents.get_mut(&payload.agent_id)
        {
            entry.agent = (**snapshot).clone();
        }
        let timeline = self.timelines.entry(payload.agent_id.clone()).or_default();
        timeline.apply_loaded_page(payload)
    }

    fn apply_agent_stream(
        &mut self,
        payload: paseo_proto::timeline::AgentStreamPayload,
    ) -> Vec<ClientCommand> {
        self.apply_stream_agent_side_effects(&payload);
        let is_selected = self.selected_agent_id.as_deref() == Some(payload.agent_id.as_str());
        let timeline = self.timelines.entry(payload.agent_id.clone()).or_default();
        timeline.apply_stream_event(payload, is_selected)
    }

    fn apply_stream_agent_side_effects(
        &mut self,
        payload: &paseo_proto::timeline::AgentStreamPayload,
    ) {
        let Some(entry) = self.agents.get_mut(&payload.agent_id) else {
            return;
        };
        match &payload.event {
            AgentStreamEvent::TurnStarted { turn_id, .. } => {
                if let Some(running) = parse_wire_enum("running") {
                    entry.agent.status = running;
                }
                entry.agent.active_turn = Some(ActiveTurn {
                    turn_id: turn_id.clone(),
                    started_at: payload.timestamp.clone(),
                });
            }
            AgentStreamEvent::TurnCompleted { .. } | AgentStreamEvent::TurnCanceled { .. } => {
                if let Some(idle) = parse_wire_enum("idle") {
                    entry.agent.status = idle;
                }
                entry.agent.active_turn = None;
            }
            AgentStreamEvent::TurnFailed { .. } => {
                if let Some(err_status) = parse_wire_enum("error") {
                    entry.agent.status = err_status;
                }
                entry.agent.active_turn = None;
            }
            AgentStreamEvent::PermissionRequested { request, .. } => {
                self.apply_permission_requested(&payload.agent_id, &request.id);
            }
            AgentStreamEvent::PermissionResolved { request_id, .. } => {
                self.apply_permission_resolved(&payload.agent_id, request_id);
            }
            AgentStreamEvent::Timeline { .. } | AgentStreamEvent::UsageUpdated { .. } => {}
        }
    }

    fn apply_timeline_replacement(
        &mut self,
        agent_id: String,
        epoch: String,
    ) -> Vec<ClientCommand> {
        let is_selected = self.selected_agent_id.as_deref() == Some(agent_id.as_str());
        let timeline = self.timelines.entry(agent_id.clone()).or_default();
        timeline.epoch = Some(epoch);
        timeline.freshness = TimelineFreshness::Stale;
        if is_selected {
            timeline.loading_initial = true;
            vec![ClientCommand::FetchTimeline {
                agent_id,
                direction: TimelineDirection::Tail,
                cursor: None,
                limit: Some(DEFAULT_TIMELINE_LIMIT),
            }]
        } else {
            Vec::new()
        }
    }

    fn apply_send_result(
        &mut self,
        agent_id: &str,
        client_message_id: &str,
        accepted: bool,
        error: Option<String>,
    ) {
        let original = self.composer.pending_drafts.remove(client_message_id);
        self.composer.sending = !self.composer.pending_drafts.is_empty();
        if accepted {
            return;
        }
        if let Some(timeline) = self.timelines.get_mut(agent_id) {
            timeline.remove_optimistic_user_message(client_message_id);
        }
        if self.composer.draft.is_empty()
            && let Some(restored) = original
        {
            self.composer.draft = restored;
        }
        self.composer.error = Some(error.unwrap_or_else(|| "Failed to send message".to_string()));
    }

    fn apply_cancel_result(
        &mut self,
        agent_id: &str,
        agent: Option<AgentSnapshot>,
        error: Option<String>,
    ) {
        if let Some(snapshot) = agent
            && let Some(entry) = self.agents.get_mut(agent_id)
        {
            entry.agent = snapshot;
        }
        if let Some(err) = error {
            if self.selected_agent_id.as_deref() == Some(agent_id) {
                self.composer.error = Some(err);
            } else {
                self.last_error = Some(err);
            }
        }
    }

    fn apply_attention_required(&mut self, agent_id: &str, reason: Option<&str>) {
        let Some(entry) = self.agents.get_mut(agent_id) else {
            return;
        };
        entry.agent.requires_attention = true;
        if let Some(reason_str) = reason {
            entry.agent.attention_reason = parse_wire_enum(reason_str);
        }
    }

    fn apply_permission_requested(&mut self, agent_id: &str, request_id: &str) {
        let Some(entry) = self.agents.get_mut(agent_id) else {
            return;
        };
        let exists = entry
            .agent
            .pending_permissions
            .iter()
            .any(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(request_id));
        if !exists {
            entry
                .agent
                .pending_permissions
                .push(serde_json::json!({ "id": request_id }));
        }
        entry.agent.requires_attention = true;
        entry.agent.attention_reason = parse_wire_enum("permission");
    }

    fn apply_permission_resolved(&mut self, agent_id: &str, request_id: &str) {
        let Some(entry) = self.agents.get_mut(agent_id) else {
            return;
        };
        entry
            .agent
            .pending_permissions
            .retain(|item| item.get("id").and_then(serde_json::Value::as_str) != Some(request_id));
        if entry.agent.pending_permissions.is_empty()
            && entry
                .agent
                .attention_reason
                .and_then(wire_enum_str)
                .as_deref()
                == Some("permission")
        {
            entry.agent.attention_reason = None;
            entry.agent.requires_attention = false;
        }
    }

    fn ensure_selected_agent(&mut self) -> Vec<ClientCommand> {
        if let Some(current) = self.selected_agent_id.as_deref()
            && self.agents.contains_key(current)
        {
            self.reconcile_selected_workspace();
            return Vec::new();
        }
        self.selected_agent_id = None;
        let mut all: Vec<&AgentDirectoryEntry> = self.agents.values().collect();
        sort_agents_desc(&mut all);
        if let Some(top_id) = all.first().map(|entry| entry.agent.id.clone()) {
            return self.select_agent(&top_id);
        }
        self.reconcile_selected_workspace();
        Vec::new()
    }

    fn reconcile_selected_workspace(&mut self) {
        if let Some(ws_id) = self.selected_workspace_id.as_deref()
            && !self.workspaces.contains_key(ws_id)
        {
            self.selected_workspace_id = None;
        }
        if self.selected_workspace_id.is_none()
            && let Some(agent_id) = self.selected_agent_id.as_deref()
            && let Some(entry) = self.agents.get(agent_id)
            && let Some(ws_id) = self.match_workspace_id(&entry.agent)
        {
            self.selected_workspace_id = Some(ws_id.to_string());
        }
    }

    fn match_workspace_id(&self, agent: &AgentSnapshot) -> Option<&str> {
        if let Some(ws_id) = agent.workspace_id.as_deref()
            && let Some((key, _)) = self.workspaces.get_key_value(ws_id)
        {
            return Some(key.as_str());
        }
        let target_cwd = normalize_path(&agent.cwd);
        self.workspaces
            .values()
            .find(|ws| normalize_path(&ws.workspace_directory) == target_cwd)
            .map(|ws| ws.id.as_str())
    }
}

fn normalize_path(raw: &str) -> String {
    let mut normalized = raw.trim().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        let is_drive_root = normalized.len() == 3 && normalized.as_bytes()[1] == b':';
        if is_drive_root {
            break;
        }
        normalized.pop();
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let mut chars = normalized.chars();
        if let Some(drive) = chars.next() {
            let mut out = String::with_capacity(normalized.len());
            out.push(drive.to_ascii_lowercase());
            out.push_str(chars.as_str());
            return out;
        }
    }
    normalized
}

fn effective_workspace_activity<'a>(
    workspace: &'a WorkspaceDescriptor,
    agents: &[&'a AgentDirectoryEntry],
) -> Option<&'a str> {
    let agent_max = agents
        .iter()
        .map(|entry| entry.agent.updated_at.as_str())
        .max();
    match (workspace.activity_at.as_deref(), agent_max) {
        (Some(ws_ts), Some(ag_ts)) => Some(ws_ts.max(ag_ts)),
        (Some(ws_ts), None) => Some(ws_ts),
        (None, Some(ag_ts)) => Some(ag_ts),
        (None, None) => None,
    }
}

fn sort_agents_desc(agents: &mut [&AgentDirectoryEntry]) {
    agents.sort_by(|a, b| {
        b.agent
            .updated_at
            .cmp(&a.agent.updated_at)
            .then_with(|| a.agent.id.cmp(&b.agent.id))
    });
}

fn compare_opt_ts_desc(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (Some(ts_a), Some(ts_b)) => ts_b.cmp(ts_a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

fn compare_workspace_items(a: &WorkspaceItem<'_>, b: &WorkspaceItem<'_>) -> Ordering {
    compare_opt_ts_desc(a.activity_at, b.activity_at)
        .then_with(|| {
            a.workspace
                .name
                .to_ascii_lowercase()
                .cmp(&b.workspace.name.to_ascii_lowercase())
        })
        .then_with(|| a.workspace.id.cmp(&b.workspace.id))
}

fn compare_project_groups(a: &ProjectGroup<'_>, b: &ProjectGroup<'_>) -> Ordering {
    compare_opt_ts_desc(a.activity_at.as_deref(), b.activity_at.as_deref())
        .then_with(|| {
            a.display_name
                .to_ascii_lowercase()
                .cmp(&b.display_name.to_ascii_lowercase())
        })
        .then_with(|| a.project_id.cmp(&b.project_id))
}

#[cfg(test)]
mod tests;
