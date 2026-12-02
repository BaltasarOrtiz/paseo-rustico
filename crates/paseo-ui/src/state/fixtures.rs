//! Deterministic scene fixtures for headless Rune verification (`--scene`).

use std::collections::BTreeMap;

use paseo_proto::agents::{
    ActiveTurn, AgentCapabilities, AgentDirectoryEntry, AgentSnapshot, CheckoutLite,
    ProjectPlacement,
};
use paseo_proto::project::{ProjectDescriptor, WireProjectKind};
use paseo_proto::timeline::{TodoItem, ToolCall, ToolCallStatus};
use paseo_proto::workspaces::{WireWorkspaceKind, WorkspaceDescriptor};
use serde_json::json;

use crate::state::timeline::{
    AgentTimelineState, StreamingHead, TimelineFreshness, TimelineRow, TimelineRowKind,
};
use crate::state::{AppState, ConnectionStatus, parse_wire_enum};

fn fixture_workspace(
    id: &str,
    project_id: &str,
    project_name: &str,
    name: &str,
    dir: &str,
    kind: WireWorkspaceKind,
    activity_at: &str,
) -> WorkspaceDescriptor {
    WorkspaceDescriptor {
        id: id.to_string(),
        project_id: project_id.to_string(),
        project_display_name: project_name.to_string(),
        project_custom_name: None,
        project_custom_icon_revision: None,
        project_root_path: dir.to_string(),
        project_kind: WireProjectKind::Git,
        workspace_directory: dir.to_string(),
        workspace_kind: kind,
        name: name.to_string(),
        title: None,
        pinned_at: None,
        labels: Vec::new(),
        created_at: "2026-12-01T08:00:00Z".to_string(),
        activity_at: Some(activity_at.to_string()),
        status: parse_wire_enum("done").expect("valid workspace bucket"),
        status_entered_at: None,
        scripts: Vec::new(),
    }
}

struct AgentFixtureSpec<'a> {
    id: &'a str,
    provider: &'a str,
    workspace_id: &'a str,
    cwd: &'a str,
    branch: &'a str,
    title: &'a str,
    model: &'a str,
    status: &'a str,
    updated_at: &'a str,
    requires_attention: bool,
    attention_reason: Option<&'a str>,
    pending_permission: bool,
}

fn fixture_agent(spec: &AgentFixtureSpec<'_>) -> AgentDirectoryEntry {
    let pending_permissions = if spec.pending_permission {
        vec![json!({
            "id": "perm_shell_1",
            "toolName": "shell",
            "summary": "Run cargo test --workspace"
        })]
    } else {
        Vec::new()
    };
    let active_turn = (spec.status == "running").then(|| ActiveTurn {
        turn_id: format!("turn_{}", spec.id),
        started_at: spec.updated_at.to_string(),
    });
    AgentDirectoryEntry {
        agent: AgentSnapshot {
            id: spec.id.to_string(),
            provider: spec.provider.to_string(),
            cwd: spec.cwd.to_string(),
            workspace_id: Some(spec.workspace_id.to_string()),
            model: Some(spec.model.to_string()),
            thinking_option_id: None,
            created_at: "2026-12-01T08:05:00Z".to_string(),
            updated_at: spec.updated_at.to_string(),
            last_user_message_at: Some(spec.updated_at.to_string()),
            status: parse_wire_enum(spec.status).expect("valid agent status"),
            active_turn,
            capabilities: AgentCapabilities::stored(),
            current_mode_id: Some("code".to_string()),
            available_modes: Vec::new(),
            pending_permissions,
            persistence: None,
            title: Some(spec.title.to_string()),
            requires_attention: spec.requires_attention,
            attention_reason: spec
                .attention_reason
                .map(|r| parse_wire_enum(r).expect("valid attention reason")),
            attention_timestamp: spec.requires_attention.then(|| spec.updated_at.to_string()),
            archived_at: None,
            internal: false,
            background: false,
            labels: BTreeMap::new(),
            metadata: serde_json::Map::new(),
        },
        project: ProjectPlacement {
            project_key: "prj_paseo".to_string(),
            project_name: "paseo-rustico".to_string(),
            workspace_name: Some(spec.branch.to_string()),
            checkout: CheckoutLite {
                cwd: spec.cwd.to_string(),
                is_git: true,
                current_branch: Some(spec.branch.to_string()),
                remote_url: None,
                is_paseo_owned_worktree: false,
                main_repo_root: None,
            },
        },
    }
}

fn demo_conversation_rows() -> Vec<TimelineRow> {
    let tool = ToolCall {
        call_id: "call_demo_1".to_string(),
        name: "shell".to_string(),
        detail: json!({
            "type": "shell",
            "command": "cargo test --lib state",
            "exitCode": 0
        }),
        status: ToolCallStatus::Completed,
        error: None,
    };
    vec![
        TimelineRow {
            id: "user:seq:10".to_string(),
            timestamp: "2026-12-02T03:00:00Z".to_string(),
            seq_start: Some(10),
            seq_end: Some(10),
            kind: TimelineRowKind::UserMessage {
                text: "Summarize the state reducer architecture and verify the tests.".to_string(),
                client_message_id: None,
                optimistic: false,
            },
        },
        TimelineRow {
            id: "reasoning:seq:11".to_string(),
            timestamp: "2026-12-02T03:00:02Z".to_string(),
            seq_start: Some(11),
            seq_end: Some(11),
            kind: TimelineRowKind::Reasoning {
                text: "Checking status bucket precedence and projected timeline invariants."
                    .to_string(),
            },
        },
        TimelineRow {
            id: format!("tool:{}", tool.call_id),
            timestamp: "2026-12-02T03:00:04Z".to_string(),
            seq_start: Some(12),
            seq_end: Some(12),
            kind: TimelineRowKind::ToolCall {
                call_id: tool.call_id,
                name: tool.name,
                status: "completed".to_string(),
                detail: tool.detail,
                error: None,
            },
        },
        TimelineRow {
            id: "assistant:seq:13".to_string(),
            timestamp: "2026-12-02T03:00:06Z".to_string(),
            seq_start: Some(13),
            seq_end: Some(13),
            kind: TimelineRowKind::AssistantMessage {
                text: "All **state reducer tests** passed.\n\n```rust\nlet bucket = derive_agent_bucket(&entry.agent);\n```"
                    .to_string(),
                message_id: Some("msg_demo_1".to_string()),
            },
        },
    ]
}

fn demo_meta_rows() -> Vec<TimelineRow> {
    vec![
        TimelineRow {
            id: "todo:latest".to_string(),
            timestamp: "2026-12-02T03:00:07Z".to_string(),
            seq_start: Some(14),
            seq_end: Some(14),
            kind: TimelineRowKind::Todo {
                items: vec![
                    TodoItem {
                        text: "Implement five-bucket status derivation".to_string(),
                        completed: true,
                        id: Some("todo-1".to_string()),
                        status: Some("completed".to_string()),
                        active_form: None,
                    },
                    TodoItem {
                        text: "Wire Opencode + OpenMono desktop shell".to_string(),
                        completed: false,
                        id: Some("todo-2".to_string()),
                        status: Some("in_progress".to_string()),
                        active_form: Some("Wiring desktop shell".to_string()),
                    },
                ],
            },
        },
        TimelineRow {
            id: "compaction:seq:15".to_string(),
            timestamp: "2026-12-02T03:00:08Z".to_string(),
            seq_start: Some(15),
            seq_end: Some(15),
            kind: TimelineRowKind::Compaction {
                status: "completed".to_string(),
                trigger: Some("auto".to_string()),
            },
        },
    ]
}

fn demo_timeline() -> AgentTimelineState {
    let mut tail = demo_conversation_rows();
    tail.extend(demo_meta_rows());
    AgentTimelineState {
        epoch: Some("epoch-demo-1".to_string()),
        start_seq: Some(10),
        end_seq: Some(15),
        has_older: true,
        freshness: TimelineFreshness::Fresh,
        loading_initial: false,
        loading_older: false,
        error: None,
        tail,
        head: None,
        next_local_id: 0,
    }
}

fn demo_workspaces() -> [WorkspaceDescriptor; 3] {
    [
        fixture_workspace(
            "ws_rune_ui",
            "prj_paseo",
            "paseo-rustico",
            "rune-ui",
            "/workspace/paseo-rustico",
            WireWorkspaceKind::Worktree,
            "2026-12-02T03:00:08Z",
        ),
        fixture_workspace(
            "ws_main",
            "prj_paseo",
            "paseo-rustico",
            "main",
            "/workspace/paseo-main",
            WireWorkspaceKind::LocalCheckout,
            "2026-12-02T01:20:00Z",
        ),
        fixture_workspace(
            "ws_docs",
            "prj_docs",
            "paseo-docs",
            "docs",
            "/workspace/paseo-docs",
            WireWorkspaceKind::LocalCheckout,
            "2026-12-01T22:15:00Z",
        ),
    ]
}

fn demo_agents() -> [AgentDirectoryEntry; 3] {
    [
        fixture_agent(&AgentFixtureSpec {
            id: "agt_ui",
            provider: "claude",
            workspace_id: "ws_rune_ui",
            cwd: "/workspace/paseo-rustico",
            branch: "rust-rewrite",
            title: "Native Rune UI slice",
            model: "claude-sonnet-4",
            status: "idle",
            updated_at: "2026-12-02T03:00:08Z",
            requires_attention: true,
            attention_reason: Some("finished"),
            pending_permission: false,
        }),
        fixture_agent(&AgentFixtureSpec {
            id: "agt_perm",
            provider: "claude",
            workspace_id: "ws_main",
            cwd: "/workspace/paseo-main",
            branch: "main",
            title: "Workspace test runner",
            model: "claude-sonnet-4",
            status: "idle",
            updated_at: "2026-12-02T01:20:00Z",
            requires_attention: true,
            attention_reason: Some("permission"),
            pending_permission: true,
        }),
        fixture_agent(&AgentFixtureSpec {
            id: "agt_docs",
            provider: "codex",
            workspace_id: "ws_docs",
            cwd: "/workspace/paseo-docs",
            branch: "main",
            title: "Protocol guide refresh",
            model: "gpt-5.3-codex",
            status: "error",
            updated_at: "2026-12-01T22:15:00Z",
            requires_attention: true,
            attention_reason: Some("error"),
            pending_permission: false,
        }),
    ]
}

pub(crate) fn build_demo_scene() -> AppState {
    let mut state = AppState {
        connection: ConnectionStatus::Online {
            server_id: "srv-demo-local".to_string(),
            hostname: Some("workstation".to_string()),
            version: Some("0.1.0".to_string()),
        },
        empty_projects: vec![ProjectDescriptor {
            project_id: "prj_scratch".to_string(),
            project_key: None,
            project_display_name: "scratch-lab".to_string(),
            project_custom_name: None,
            project_custom_icon_revision: None,
            project_icon_revision: None,
            project_root_path: "/workspace/scratch-lab".to_string(),
            project_kind: WireProjectKind::NonGit,
            sync_seq: None,
        }],
        ..AppState::default()
    };

    for ws in demo_workspaces() {
        state.workspaces.insert(ws.id.clone(), ws);
    }
    for entry in demo_agents() {
        state.agents.insert(entry.agent.id.clone(), entry);
    }

    state.selected_workspace_id = Some("ws_rune_ui".to_string());
    state.selected_agent_id = Some("agt_ui".to_string());
    state
        .timelines
        .insert("agt_ui".to_string(), demo_timeline());
    state
}

pub(crate) fn build_streaming_scene() -> AppState {
    let mut state = build_demo_scene();
    if let Some(entry) = state.agents.get_mut("agt_ui") {
        entry.agent.status = parse_wire_enum("running").expect("valid running status");
        entry.agent.requires_attention = false;
        entry.agent.attention_reason = None;
        entry.agent.active_turn = Some(ActiveTurn {
            turn_id: "turn_live_1".to_string(),
            started_at: "2026-12-02T03:05:00Z".to_string(),
        });
    }
    state.timelines.insert(
        "agt_ui".to_string(),
        AgentTimelineState {
            epoch: Some("epoch-stream-1".to_string()),
            start_seq: Some(1),
            end_seq: Some(3),
            has_older: false,
            freshness: TimelineFreshness::Fresh,
            loading_initial: false,
            loading_older: false,
            error: None,
            tail: vec![
                TimelineRow {
                    id: "user:seq:1".to_string(),
                    timestamp: "2026-12-02T03:05:00Z".to_string(),
                    seq_start: Some(1),
                    seq_end: Some(1),
                    kind: TimelineRowKind::UserMessage {
                        text: "Stream the live timeline diff for the UI shell.".to_string(),
                        client_message_id: None,
                        optimistic: false,
                    },
                },
                TimelineRow {
                    id: "tool:call_live_1".to_string(),
                    timestamp: "2026-12-02T03:05:01Z".to_string(),
                    seq_start: Some(2),
                    seq_end: Some(2),
                    kind: TimelineRowKind::ToolCall {
                        call_id: "call_live_1".to_string(),
                        name: "read".to_string(),
                        status: "running".to_string(),
                        detail: json!({ "path": "crates/paseo-ui/src/state.rs" }),
                        error: None,
                    },
                },
            ],
            head: Some(StreamingHead::AssistantMessage {
                message_id: Some("msg_live_1".to_string()),
                text: "Inspecting the projected timeline reducer and streaming chunks..."
                    .to_string(),
                timestamp: "2026-12-02T03:05:02Z".to_string(),
                seq_start: Some(3),
                seq_end: Some(3),
            }),
            next_local_id: 0,
        },
    );
    state
}

pub(crate) fn build_offline_scene() -> AppState {
    AppState {
        connection: ConnectionStatus::Offline {
            reason: "Connection refused (127.0.0.1:6767)".to_string(),
        },
        ..AppState::default()
    }
}

pub(crate) fn build_empty_scene() -> AppState {
    AppState {
        connection: ConnectionStatus::Online {
            server_id: "srv-empty-local".to_string(),
            hostname: Some("workstation".to_string()),
            version: Some("0.1.0".to_string()),
        },
        ..AppState::default()
    }
}
