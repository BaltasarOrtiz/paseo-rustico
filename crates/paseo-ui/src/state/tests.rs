use std::collections::BTreeMap;

use paseo_proto::agents::{
    AgentCapabilities, AgentDirectoryEntry, AgentSnapshot, AgentUpdatePayload, CheckoutLite,
    ProjectPlacement,
};
use paseo_proto::checkout::{CheckoutStatusGit, CheckoutStatusPayload};
use paseo_proto::diff::DiffEndpoint;
use paseo_proto::explorer::{
    ContentEncoding, EntryKind, ExplorerDirectory, ExplorerEntry, ExplorerFile, ExplorerMode,
};
use paseo_proto::files::{FileKind, FileVersion};
use paseo_proto::hello::RejectReason;
use paseo_proto::project::{ProjectDescriptor, WireProjectKind};
use paseo_proto::status::ServerInfo;
use paseo_proto::timeline::{
    AgentStreamEvent, AgentStreamPayload, FetchAgentTimelinePayload, TimelineCursor,
    TimelineDirection, TimelineEntry, TimelineItem, TimelineWindow, TodoItem, ToolCall,
    ToolCallStatus,
};
use paseo_proto::workspaces::{WireWorkspaceKind, WorkspaceDescriptor, WorkspaceUpdatePayload};
use serde_json::json;

use crate::data::client::{ActiveTurnBehavior, ClientCommand, DaemonEvent};
use crate::data::diff::{DiffEvent, Revision};
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};
use crate::data::files::FileSubscribed;
use crate::diff::state::DiffUpdate;
use crate::files::state::FileView;
use crate::git::state::GitStatus;
use crate::state::{
    AppState, ConnectionStatus, DEFAULT_TIMELINE_LIMIT, StatusBucket, StreamingHead,
    TimelineFreshness, TimelineRowKind, derive_agent_bucket, derive_workspace_bucket,
};

fn parse_enum<T: serde::de::DeserializeOwned>(wire: &str) -> T {
    serde_json::from_value(json!(wire)).expect("valid wire enum")
}

fn make_workspace(
    id: &str,
    project_id: &str,
    project_name: &str,
    name: &str,
    dir: &str,
    activity_at: Option<&str>,
    bucket: &str,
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
        workspace_kind: WireWorkspaceKind::Worktree,
        name: name.to_string(),
        title: None,
        pinned_at: None,
        labels: Vec::new(),
        created_at: "2026-12-01T00:00:00Z".to_string(),
        activity_at: activity_at.map(ToOwned::to_owned),
        status: parse_enum(bucket),
        status_entered_at: None,
        scripts: Vec::new(),
    }
}

fn make_agent(
    id: &str,
    workspace_id: Option<&str>,
    cwd: &str,
    status: &str,
    updated_at: &str,
) -> AgentDirectoryEntry {
    AgentDirectoryEntry {
        agent: AgentSnapshot {
            id: id.to_string(),
            provider: "claude".to_string(),
            cwd: cwd.to_string(),
            workspace_id: workspace_id.map(ToOwned::to_owned),
            model: Some("claude-sonnet-4".to_string()),
            thinking_option_id: None,
            created_at: "2026-12-01T00:00:00Z".to_string(),
            updated_at: updated_at.to_string(),
            last_user_message_at: None,
            status: parse_enum(status),
            active_turn: None,
            capabilities: AgentCapabilities::stored(),
            current_mode_id: Some("default".to_string()),
            available_modes: Vec::new(),
            pending_permissions: Vec::new(),
            persistence: None,
            title: Some(format!("Agent {id}")),
            requires_attention: false,
            attention_reason: None,
            attention_timestamp: None,
            archived_at: None,
            internal: false,
            background: false,
            labels: BTreeMap::new(),
            metadata: serde_json::Map::new(),
        },
        project: ProjectPlacement {
            project_key: "prj_1".to_string(),
            project_name: "paseo".to_string(),
            workspace_name: Some("main".to_string()),
            checkout: CheckoutLite {
                cwd: cwd.to_string(),
                is_git: true,
                current_branch: Some("main".to_string()),
                remote_url: None,
                is_paseo_owned_worktree: false,
                main_repo_root: None,
            },
        },
    }
}

fn timeline_entry(seq: u64, ts: &str, item: TimelineItem) -> TimelineEntry {
    TimelineEntry {
        provider: "claude".to_string(),
        item,
        timestamp: ts.to_string(),
        seq_start: seq,
        seq_end: seq,
        source_seq_ranges: Vec::new(),
        collapsed: Vec::new(),
    }
}

fn timeline_page(
    agent_id: &str,
    direction: TimelineDirection,
    epoch: &str,
    reset: bool,
    has_older: bool,
    entries: Vec<TimelineEntry>,
) -> FetchAgentTimelinePayload {
    let start_cursor = entries.first().map(|e| TimelineCursor {
        epoch: epoch.to_string(),
        seq: e.seq_start,
    });
    let end_cursor = entries.last().map(|e| TimelineCursor {
        epoch: epoch.to_string(),
        seq: e.seq_end,
    });
    let min_seq = entries.first().map_or(0, |e| e.seq_start);
    let max_seq = entries.last().map_or(0, |e| e.seq_end);
    FetchAgentTimelinePayload {
        request_id: "req-1".to_string(),
        agent_id: agent_id.to_string(),
        agent: None,
        direction,
        projection: "projected".to_string(),
        epoch: epoch.to_string(),
        reset,
        stale_cursor: false,
        gap: false,
        window: TimelineWindow {
            min_seq,
            max_seq,
            next_seq: max_seq + 1,
        },
        start_cursor,
        end_cursor,
        has_older,
        has_newer: false,
        merge_window: None,
        entries,
        error: None,
    }
}

fn directory_answer(
    request_id: &str,
    cwd: &str,
    path: &str,
    entries: &[(&str, EntryKind)],
) -> ExplorerAnswer {
    ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: cwd.to_string(),
        path: path.to_string(),
        mode: ExplorerMode::List,
        outcome: Ok(ExplorerOutcome::Directory(ExplorerDirectory {
            path: path.to_string(),
            entries: entries
                .iter()
                .map(|(name, kind)| ExplorerEntry {
                    name: (*name).to_string(),
                    path: if path == "." {
                        (*name).to_string()
                    } else {
                        format!("{path}/{name}")
                    },
                    kind: *kind,
                    size: 0,
                    modified_at: "2026-12-02T00:00:00Z".to_string(),
                })
                .collect(),
        })),
    }
}

fn file_answer(request_id: &str, cwd: &str, path: &str, content: &str) -> ExplorerAnswer {
    ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: cwd.to_string(),
        path: path.to_string(),
        mode: ExplorerMode::File,
        outcome: Ok(ExplorerOutcome::File(ExplorerFile {
            path: path.to_string(),
            kind: FileKind::Text,
            encoding: ContentEncoding::Utf8,
            content: Some(content.to_string()),
            mime_type: Some("text/plain".to_string()),
            size: content.len() as u64,
            modified_at: "2026-12-02T00:00:00Z".to_string(),
            revision: Some("1:1".to_string()),
        })),
    }
}

fn ready_version(cwd: &str, path: &str, revision: &str) -> FileVersion {
    FileVersion::Ready {
        cwd: cwd.to_string(),
        path: path.to_string(),
        size: 5,
        modified_at: "2026-12-02T00:00:00Z".to_string(),
        revision: revision.to_string(),
        kind: FileKind::Text,
        mime_type: "text/plain".to_string(),
    }
}

fn checkout_git(cwd: &str, branch: &str) -> CheckoutStatusPayload {
    CheckoutStatusPayload::Git(CheckoutStatusGit {
        cwd: cwd.to_string(),
        request_id: "checkout-status-1".to_string(),
        error: None,
        is_git: true,
        is_paseo_owned_worktree: false,
        repo_root: cwd.to_string(),
        current_branch: Some(branch.to_string()),
        is_dirty: false,
        base_ref: Some("main".to_string()),
        ahead_behind: None,
        ahead_of_origin: None,
        behind_of_origin: None,
        has_remote: false,
        remote_url: None,
        forge_web: None,
    })
}

fn empty_revision(slot: u8, number: u64) -> Revision {
    Revision {
        slot,
        revision: number,
        entries: Vec::new(),
        bodies: Vec::new(),
        diff_too_large: false,
        omitted: Vec::new(),
        error: None,
    }
}

fn stream_item(agent_id: &str, seq: u64, epoch: &str, ts: &str, item: TimelineItem) -> DaemonEvent {
    DaemonEvent::AgentStream(Box::new(AgentStreamPayload {
        agent_id: agent_id.to_string(),
        event: AgentStreamEvent::Timeline {
            provider: "claude".to_string(),
            item,
        },
        timestamp: ts.to_string(),
        seq: Some(seq),
        epoch: Some(epoch.to_string()),
        subscription_id: None,
    }))
}

#[test]
fn connection_status_transitions_online_offline_and_auth_rejected() {
    let mut state = AppState::new();
    assert!(!state.connection.is_online());

    state.apply_event(DaemonEvent::Connecting {
        url: "ws://127.0.0.1:6767/ws".to_string(),
        attempt: 2,
    });
    assert_eq!(
        state.connection,
        ConnectionStatus::Connecting {
            url: "ws://127.0.0.1:6767/ws".to_string(),
            attempt: 2,
        }
    );

    let mut info = ServerInfo::base("srv-1");
    info.hostname = Some("devbox".to_string());
    info.version = Some("0.2.0".to_string());
    state.apply_event(DaemonEvent::Connected(Box::new(info)));
    assert_eq!(
        state.connection,
        ConnectionStatus::Online {
            server_id: "srv-1".to_string(),
            hostname: Some("devbox".to_string()),
            version: Some("0.2.0".to_string()),
        }
    );
    assert!(state.connection.is_online());

    state.apply_event(DaemonEvent::Disconnected {
        reason: "eof".to_string(),
    });
    assert_eq!(
        state.connection,
        ConnectionStatus::Offline {
            reason: "eof".to_string()
        }
    );

    state.apply_event(DaemonEvent::AuthRejected {
        reason: RejectReason::IncorrectPassword,
    });
    assert_eq!(
        state.connection,
        ConnectionStatus::AuthRejected {
            reason: RejectReason::IncorrectPassword
        }
    );
}

/// Points every pane at one workspace and answers all but two requests, so the loss has work in
/// flight: the expanded directory's listing and the viewer's re-read. Returns their request ids.
fn panes_with_requests_in_flight(state: &mut AppState) -> (String, String) {
    let commands = state.explorer.open_scope("H:/w");
    let ClientCommand::ReadDirectory {
        request_id: root_request,
        ..
    } = commands[0].clone()
    else {
        panic!("opening a scope reads the root listing");
    };
    state.apply_event(DaemonEvent::Explorer(Box::new(directory_answer(
        &root_request,
        "H:/w",
        ".",
        &[("src", EntryKind::Directory), ("a.txt", EntryKind::File)],
    ))));
    let commands = state.explorer.toggle("src");
    let ClientCommand::ReadDirectory {
        request_id: src_request,
        ..
    } = commands[0].clone()
    else {
        panic!("expanding a directory reads it");
    };

    let commands = state.files.open("H:/w", "a.txt", None);
    let ClientCommand::ReadFile {
        request_id: file_request,
        ..
    } = commands[0].clone()
    else {
        panic!("opening a file reads it");
    };
    state.apply_event(DaemonEvent::Explorer(Box::new(file_answer(
        &file_request,
        "H:/w",
        "a.txt",
        "fn main() {}",
    ))));
    state.apply_event(DaemonEvent::FileSubscribed(Box::new(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready_version("H:/w", "a.txt", "1:1"),
    })));
    let commands = state
        .files
        .apply_changed("file-sub-1", &ready_version("H:/w", "a.txt", "2:2"));
    let ClientCommand::ReadFile {
        request_id: reread_request,
        ..
    } = commands[0].clone()
    else {
        panic!("a new revision reads the file again");
    };

    state.diff.open(
        "H:/w",
        DiffEndpoint::Rev {
            rev: "HEAD".to_string(),
        },
        DiffEndpoint::Worktree,
        false,
    );
    state.apply_event(DaemonEvent::Diff(DiffEvent::Subscribed {
        subscription_id: "diff-1".to_string(),
        slot: 3,
    }));
    state.apply_event(DaemonEvent::Diff(DiffEvent::Revision(empty_revision(3, 1))));
    state.git.refresh("H:/w");
    state.apply_event(DaemonEvent::CheckoutStatus(Box::new(checkout_git(
        "H:/w", "main",
    ))));
    (src_request, reread_request)
}

#[test]
fn a_lost_socket_never_merges_its_late_answers_into_the_panes() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-1"))));
    let (src_request, reread_request) = panes_with_requests_in_flight(&mut state);
    assert_eq!(state.explorer.rows().len(), 2);
    assert_eq!(state.diff.revision(), 1);
    assert!(matches!(state.git.status(), GitStatus::Repo(_)));

    state.apply_event(DaemonEvent::Disconnected {
        reason: "eof".to_string(),
    });

    assert_eq!(state.explorer.rows().len(), 2, "the tree stays visible");
    assert!(
        matches!(state.files.view(), FileView::Text { .. }),
        "the file stays readable"
    );
    assert!(
        matches!(state.diff.update(), DiffUpdate::Ready { .. }),
        "the comparison stays visible"
    );
    let GitStatus::Repo(git) = state.git.status() else {
        panic!("the repository status stays visible");
    };
    assert_eq!(git.current_branch.as_deref(), Some("main"));
    assert_eq!(
        state.diff.revision(),
        0,
        "the lost socket's slot and revision are invalidated"
    );

    state.apply_event(DaemonEvent::Explorer(Box::new(directory_answer(
        &src_request,
        "H:/w",
        "src",
        &[("lib.rs", EntryKind::File)],
    ))));
    assert!(
        !state.explorer.rows().iter().any(|row| row.name == "lib.rs"),
        "a late listing from the lost socket is dropped"
    );

    state.apply_event(DaemonEvent::Explorer(Box::new(file_answer(
        &reread_request,
        "H:/w",
        "a.txt",
        "stale",
    ))));
    let FileView::Text { content, .. } = state.files.view() else {
        panic!("the file stays readable");
    };
    assert_eq!(content, "fn main() {}", "a late read is dropped");

    let changed = state.apply_event(DaemonEvent::FileChanged {
        subscription_id: "file-sub-1".to_string(),
        version: ready_version("H:/w", "a.txt", "3:3"),
    });
    assert!(
        changed.is_empty(),
        "a late version change does not re-read the file"
    );

    state.apply_event(DaemonEvent::Diff(DiffEvent::Subscribed {
        subscription_id: "old-diff".to_string(),
        slot: 4,
    }));
    assert!(
        matches!(state.diff.update(), DiffUpdate::Ready { .. }),
        "a late subscription does not clear the comparison"
    );
    state.apply_event(DaemonEvent::Diff(DiffEvent::Revision(empty_revision(3, 2))));
    assert_eq!(
        state.diff.revision(),
        0,
        "a late revision from the lost slot is dropped"
    );

    state.apply_event(DaemonEvent::CheckoutStatus(Box::new(checkout_git(
        "H:/w", "stale",
    ))));
    let GitStatus::Repo(git) = state.git.status() else {
        panic!("the repository status stays visible");
    };
    assert_eq!(
        git.current_branch.as_deref(),
        Some("main"),
        "a late status from the lost socket is dropped"
    );
}

#[test]
fn a_lost_socket_marks_every_pane_for_one_reissue_and_a_fresh_connection_does_not() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::Connecting {
        url: "ws://127.0.0.1:6767/ws".to_string(),
        attempt: 1,
    });
    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-1"))));
    assert!(!state.explorer.reconnect_needed());
    assert!(!state.files.reconnect_needed());
    assert!(!state.diff.reconnect_needed());
    assert!(!state.git.reconnect_needed());

    state.explorer.open_scope("H:/w");
    state.files.open("H:/w", "a.txt", None);
    state.diff.open(
        "H:/w",
        DiffEndpoint::Rev {
            rev: "HEAD".to_string(),
        },
        DiffEndpoint::Worktree,
        false,
    );
    state.git.refresh("H:/w");
    assert!(
        !state.explorer.reconnect_needed(),
        "a live pane asks nothing again"
    );
    assert!(!state.files.reconnect_needed());
    assert!(!state.diff.reconnect_needed());
    assert!(!state.git.reconnect_needed());

    state.apply_event(DaemonEvent::Disconnected {
        reason: "eof".to_string(),
    });
    assert!(state.explorer.reconnect_needed());
    assert!(state.files.reconnect_needed());
    assert!(state.diff.reconnect_needed());
    assert!(state.git.reconnect_needed());

    assert_eq!(state.explorer.reissue().len(), 1, "the root listing");
    assert_eq!(
        state.files.reissue().len(),
        2,
        "the read and its version watch"
    );
    assert_eq!(state.diff.reissue().len(), 1, "the comparison");
    assert_eq!(state.git.reissue().len(), 2, "the status and its checks");
    assert!(!state.explorer.reconnect_needed());
    assert!(!state.files.reconnect_needed());
    assert!(!state.diff.reconnect_needed());
    assert!(!state.git.reconnect_needed());
    assert_eq!(
        state.explorer.reissue(),
        Vec::new(),
        "a second call asks nothing"
    );
    assert_eq!(state.files.reissue(), Vec::new());
    assert_eq!(state.diff.reissue(), Vec::new());
    assert_eq!(state.git.reissue(), Vec::new());
}

#[test]
fn derive_agent_bucket_covers_all_five_buckets_and_precedence() {
    let mut entry = make_agent("a1", None, "/repo", "idle", "2026-12-01T01:00:00Z");
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::Done);

    entry.agent.requires_attention = true;
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::Attention);

    entry.agent.status = parse_enum("running");
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::Running);

    entry.agent.status = parse_enum("error");
    entry.agent.requires_attention = false;
    assert_eq!(
        derive_agent_bucket(&entry.agent),
        StatusBucket::Done,
        "an acknowledged error is no longer an unread failure"
    );

    entry.agent.status = parse_enum("idle");
    entry.agent.requires_attention = true;
    entry.agent.attention_reason = Some(parse_enum("error"));
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::Failed);

    entry.agent.attention_reason = Some(parse_enum("permission"));
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::NeedsInput);

    entry.agent.attention_reason = None;
    entry.agent.pending_permissions.push(json!({ "id": "p1" }));
    assert_eq!(derive_agent_bucket(&entry.agent), StatusBucket::NeedsInput);
}

#[test]
fn derive_workspace_bucket_aggregates_agents_and_falls_back_to_descriptor() {
    let ws = make_workspace("ws_1", "prj_1", "paseo", "main", "/repo", None, "attention");
    assert_eq!(derive_workspace_bucket(&ws, &[]), StatusBucket::Attention);

    let done = make_agent("a1", Some("ws_1"), "/repo", "idle", "2026-12-01T01:00:00Z");
    let running = make_agent(
        "a2",
        Some("ws_1"),
        "/repo",
        "running",
        "2026-12-01T02:00:00Z",
    );
    let mut needs = make_agent("a3", Some("ws_1"), "/repo", "idle", "2026-12-01T03:00:00Z");
    needs
        .agent
        .pending_permissions
        .push(json!({ "id": "perm" }));

    assert_eq!(
        derive_workspace_bucket(&ws, &[&done, &running]),
        StatusBucket::Running
    );
    assert_eq!(
        derive_workspace_bucket(&ws, &[&done, &running, &needs]),
        StatusBucket::NeedsInput
    );
}

#[test]
fn project_groups_sort_by_activity_include_empty_projects_and_match_normalized_cwd() {
    let mut state = AppState::new();
    let ws_old = make_workspace(
        "ws_old",
        "prj_a",
        "Alpha",
        "old",
        "C:\\Repo\\Alpha\\",
        Some("2026-12-01T01:00:00Z"),
        "done",
    );
    let ws_new = make_workspace(
        "ws_new",
        "prj_b",
        "Beta",
        "new",
        "/repo/beta",
        Some("2026-12-02T05:00:00Z"),
        "done",
    );
    let empty = ProjectDescriptor {
        project_id: "prj_empty".to_string(),
        project_key: None,
        project_display_name: "Empty Project".to_string(),
        project_custom_name: None,
        project_custom_icon_revision: None,
        project_icon_revision: None,
        project_root_path: "/repo/empty".to_string(),
        project_kind: WireProjectKind::Git,
        sync_seq: None,
    };

    state.apply_event(DaemonEvent::WorkspacesLoaded {
        entries: vec![ws_old, ws_new],
        empty_projects: vec![empty],
    });
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![
            // Matched via normalized Windows path fallback (no workspace_id).
            make_agent(
                "a_cwd",
                None,
                "c:/Repo/Alpha",
                "running",
                "2026-12-01T02:00:00Z",
            ),
            // Matched via explicit workspace_id.
            make_agent(
                "a_id",
                Some("ws_new"),
                "/different",
                "idle",
                "2026-12-02T04:00:00Z",
            ),
        ],
    });

    let groups = state.project_groups();
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].project_id, "prj_b");
    assert_eq!(groups[1].project_id, "prj_a");
    assert_eq!(groups[2].project_id, "prj_empty");
    assert!(groups[2].workspaces.is_empty());

    assert_eq!(groups[1].workspaces[0].agents.len(), 1);
    assert_eq!(groups[1].workspaces[0].agents[0].agent.id, "a_cwd");
    assert_eq!(groups[1].workspaces[0].status, StatusBucket::Running);
    assert_eq!(groups[0].workspaces[0].agents[0].agent.id, "a_id");
}

#[test]
fn unassigned_agents_surface_agents_without_matching_workspace() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::WorkspacesLoaded {
        entries: vec![make_workspace(
            "ws_1",
            "prj_1",
            "Main",
            "main",
            "/repo/main",
            None,
            "done",
        )],
        empty_projects: Vec::new(),
    });
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![
            make_agent(
                "a_match",
                Some("ws_1"),
                "/repo/main",
                "idle",
                "2026-12-01T01:00:00Z",
            ),
            make_agent(
                "a_orphan",
                None,
                "/tmp/untracked",
                "idle",
                "2026-12-02T01:00:00Z",
            ),
        ],
    });

    let unassigned = state.unassigned_agents();
    assert_eq!(unassigned.len(), 1);
    assert_eq!(unassigned[0].agent.id, "a_orphan");
}

#[test]
fn auto_selects_most_recent_agent_and_switches_workspace_or_agent() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::WorkspacesLoaded {
        entries: vec![
            make_workspace("ws_1", "prj_1", "One", "ws1", "/r1", None, "done"),
            make_workspace("ws_2", "prj_1", "One", "ws2", "/r2", None, "done"),
        ],
        empty_projects: Vec::new(),
    });

    let cmds = state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![
            make_agent("a_old", Some("ws_1"), "/r1", "idle", "2026-12-01T01:00:00Z"),
            make_agent("a_new", Some("ws_2"), "/r2", "idle", "2026-12-02T01:00:00Z"),
        ],
    });
    assert_eq!(state.selected_agent_id.as_deref(), Some("a_new"));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws_2"));
    assert_eq!(
        cmds,
        vec![
            ClientCommand::SetTimelineSubscription {
                agent_ids: vec!["a_new".to_string()],
            },
            ClientCommand::FetchTimeline {
                agent_id: "a_new".to_string(),
                direction: TimelineDirection::Tail,
                cursor: None,
                limit: Some(DEFAULT_TIMELINE_LIMIT),
            },
        ]
    );

    // Switching workspace selects that workspace's top agent.
    let switch_cmds = state.select_workspace("ws_1");
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws_1"));
    assert_eq!(state.selected_agent_id.as_deref(), Some("a_old"));
    assert_eq!(switch_cmds.len(), 2);

    // Mark a_old loaded; selecting a_new then returning to a_old re-subscribes without refetching.
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a_old",
        TimelineDirection::Tail,
        "ep1",
        false,
        false,
        Vec::new(),
    ))));
    let _ = state.select_agent("a_new");
    let back_cmds = state.select_agent("a_old");
    assert_eq!(
        back_cmds,
        vec![ClientCommand::SetTimelineSubscription {
            agent_ids: vec!["a_old".to_string()],
        }]
    );
}

#[test]
fn agent_removal_auto_selects_next_or_clears_subscription() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![
            make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z"),
            make_agent("a2", None, "/r", "idle", "2026-12-02T01:00:00Z"),
        ],
    });
    assert_eq!(state.selected_agent_id.as_deref(), Some("a2"));

    let cmds = state.apply_event(DaemonEvent::AgentUpdate(Box::new(
        AgentUpdatePayload::Remove {
            subscription_id: None,
            agent_id: "a2".to_string(),
        },
    )));
    assert_eq!(state.selected_agent_id.as_deref(), Some("a1"));
    assert_eq!(cmds.len(), 2);

    let clear_cmds = state.apply_event(DaemonEvent::AgentUpdate(Box::new(
        AgentUpdatePayload::Remove {
            subscription_id: None,
            agent_id: "a1".to_string(),
        },
    )));
    assert_eq!(state.selected_agent_id, None);
    assert_eq!(
        clear_cmds,
        vec![ClientCommand::SetTimelineSubscription {
            agent_ids: Vec::new(),
        }]
    );
}

#[test]
fn streaming_deltas_concatenate_and_flush_on_kind_message_and_turn_events() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent(
            "a1",
            None,
            "/r",
            "running",
            "2026-12-01T01:00:00Z",
        )],
    });

    // Reasoning deltas merge in head.
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::Reasoning {
            text: "Think ".to_string(),
        },
    ));
    state.apply_event(stream_item(
        "a1",
        2,
        "ep1",
        "2026-12-01T01:00:02Z",
        TimelineItem::Reasoning {
            text: "hard.".to_string(),
        },
    ));
    assert!(matches!(
        state.timelines["a1"].head,
        Some(StreamingHead::Reasoning { ref text, .. }) if text == "Think hard."
    ));

    // Assistant chunks flush reasoning -> tail and concatenate for same message_id.
    state.apply_event(stream_item(
        "a1",
        3,
        "ep1",
        "2026-12-01T01:00:03Z",
        TimelineItem::AssistantMessage {
            text: "Hello ".to_string(),
            message_id: Some("m1".to_string()),
        },
    ));
    state.apply_event(stream_item(
        "a1",
        4,
        "ep1",
        "2026-12-01T01:00:04Z",
        TimelineItem::AssistantMessage {
            text: "world".to_string(),
            message_id: Some("m1".to_string()),
        },
    ));
    assert_eq!(state.timelines["a1"].tail.len(), 1);
    assert!(matches!(
        state.timelines["a1"].head,
        Some(StreamingHead::AssistantMessage { ref text, .. }) if text == "Hello world"
    ));

    // TurnFailed flushes assistant head -> tail and appends error notification.
    state.apply_event(DaemonEvent::AgentStream(Box::new(AgentStreamPayload {
        agent_id: "a1".to_string(),
        event: AgentStreamEvent::TurnFailed {
            provider: "claude".to_string(),
            turn_id: "t1".to_string(),
            error: "rate limited".to_string(),
        },
        timestamp: "2026-12-01T01:00:05Z".to_string(),
        seq: None,
        epoch: None,
        subscription_id: None,
    })));
    let tl = &state.timelines["a1"];
    assert!(tl.head.is_none());
    assert_eq!(tl.tail.len(), 3);
    assert!(matches!(
        tl.tail[1].kind,
        TimelineRowKind::AssistantMessage { ref text, .. } if text == "Hello world"
    ));
    assert!(matches!(
        tl.tail[2].kind,
        TimelineRowKind::Notification { ref level, ref message }
            if level == "error" && message == "rate limited"
    ));
}

#[test]
fn tool_call_updates_in_place_by_call_id() {
    let mut state = AppState::new();
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::ToolCall(ToolCall {
            call_id: "call_42".to_string(),
            name: "shell".to_string(),
            detail: json!({ "command": "cargo test" }),
            status: ToolCallStatus::Running,
            error: None,
        }),
    ));
    state.apply_event(stream_item(
        "a1",
        2,
        "ep1",
        "2026-12-01T01:00:05Z",
        TimelineItem::ToolCall(ToolCall {
            call_id: "call_42".to_string(),
            name: "shell".to_string(),
            detail: json!({ "command": "cargo test", "exitCode": 0 }),
            status: ToolCallStatus::Completed,
            error: None,
        }),
    ));

    let tl = &state.timelines["a1"];
    assert_eq!(tl.tail.len(), 1);
    assert_eq!(tl.tail[0].id, "tool:call_42");
    assert_eq!(tl.tail[0].seq_start, Some(1));
    assert_eq!(tl.tail[0].seq_end, Some(2));
    assert!(matches!(
        tl.tail[0].kind,
        TimelineRowKind::ToolCall { ref status, .. } if status == "completed"
    ));
}

#[test]
fn seq_dedup_drops_old_and_gap_triggers_after_catch_up() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Tail,
        "ep1",
        false,
        false,
        vec![timeline_entry(
            5,
            "2026-12-01T01:00:05Z",
            TimelineItem::Notification {
                level: "info".to_string(),
                message: "loaded".to_string(),
            },
        )],
    ))));

    // Duplicate seq <= end_seq is dropped.
    let dup_cmds = state.apply_event(stream_item(
        "a1",
        5,
        "ep1",
        "2026-12-01T01:00:05Z",
        TimelineItem::Notification {
            level: "info".to_string(),
            message: "duplicate".to_string(),
        },
    ));
    assert_eq!(dup_cmds, Vec::new());
    assert_eq!(state.timelines["a1"].tail.len(), 1);

    // Gap seq > end_seq + 1 triggers After catch-up without advancing end_seq.
    let gap_cmds = state.apply_event(stream_item(
        "a1",
        8,
        "ep1",
        "2026-12-01T01:00:08Z",
        TimelineItem::Notification {
            level: "info".to_string(),
            message: "future".to_string(),
        },
    ));
    assert_eq!(
        gap_cmds,
        vec![ClientCommand::FetchTimeline {
            agent_id: "a1".to_string(),
            direction: TimelineDirection::After,
            cursor: Some(TimelineCursor {
                epoch: "ep1".to_string(),
                seq: 5,
            }),
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    );
    assert_eq!(state.timelines["a1"].end_seq, Some(5));
    assert_eq!(state.timelines["a1"].tail.len(), 1);
}

#[test]
fn timeline_replacement_invalidates_and_refetches_selected_agent() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![
            make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z"),
            make_agent("a2", None, "/r", "idle", "2026-12-02T01:00:00Z"),
        ],
    });
    assert_eq!(state.selected_agent_id.as_deref(), Some("a2"));

    // Non-selected agent marks Stale without emitting a fetch.
    let cmds_other = state.apply_event(DaemonEvent::TimelineReplacement {
        agent_id: "a1".to_string(),
        epoch: "ep2".to_string(),
    });
    assert_eq!(cmds_other, Vec::new());
    assert_eq!(state.timelines["a1"].freshness, TimelineFreshness::Stale);

    // Selected agent triggers immediate Tail refetch.
    let cmds_sel = state.apply_event(DaemonEvent::TimelineReplacement {
        agent_id: "a2".to_string(),
        epoch: "ep3".to_string(),
    });
    assert_eq!(
        cmds_sel,
        vec![ClientCommand::FetchTimeline {
            agent_id: "a2".to_string(),
            direction: TimelineDirection::Tail,
            cursor: None,
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    );
}

#[test]
fn timeline_loaded_tail_preserves_unreconciled_optimistic_and_dedups_echoed() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.set_draft("First prompt");
    let cmds1 = state.submit_draft();
    let ClientCommand::SendMessage {
        client_message_id: cmid1,
        ..
    } = cmds1[0].clone()
    else {
        panic!("expected SendMessage");
    };
    state.set_draft("Second prompt");
    let cmds2 = state.submit_draft();
    let ClientCommand::SendMessage {
        client_message_id: cmid2,
        ..
    } = cmds2[0].clone()
    else {
        panic!("expected SendMessage");
    };

    // Tail page echoes cmid1 but does not yet include cmid2.
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Tail,
        "ep1",
        true,
        false,
        vec![timeline_entry(
            1,
            "2026-12-01T01:00:01Z",
            TimelineItem::UserMessage {
                text: "First prompt".to_string(),
                message_id: None,
                client_message_id: Some(cmid1),
            },
        )],
    ))));

    let tail = &state.timelines["a1"].tail;
    assert_eq!(tail.len(), 2);
    assert!(matches!(
        tail[0].kind,
        TimelineRowKind::UserMessage {
            ref text,
            optimistic: false,
            ..
        } if text == "First prompt"
    ));
    assert!(matches!(
        tail[1].kind,
        TimelineRowKind::UserMessage {
            ref text,
            client_message_id: Some(ref id),
            optimistic: true,
        } if text == "Second prompt" && id == &cmid2
    ));
}

#[test]
fn timeline_loaded_before_and_after_merge_without_duplicates() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Tail,
        "ep1",
        false,
        true,
        vec![timeline_entry(
            5,
            "2026-12-01T01:00:05Z",
            TimelineItem::Notification {
                level: "info".to_string(),
                message: "m5".to_string(),
            },
        )],
    ))));

    // Before page overlaps seq 5 (must dedup) and prepends seq 3 & 4.
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Before,
        "ep1",
        false,
        false,
        vec![
            timeline_entry(
                3,
                "2026-12-01T01:00:03Z",
                TimelineItem::Notification {
                    level: "info".to_string(),
                    message: "m3".to_string(),
                },
            ),
            timeline_entry(
                5,
                "2026-12-01T01:00:05Z",
                TimelineItem::Notification {
                    level: "info".to_string(),
                    message: "m5-dup".to_string(),
                },
            ),
        ],
    ))));
    assert_eq!(state.timelines["a1"].start_seq, Some(3));
    assert!(!state.timelines["a1"].has_older);
    assert_eq!(state.timelines["a1"].tail.len(), 2);

    // After page overlaps seq 5 (must dedup) and appends seq 6.
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::After,
        "ep1",
        false,
        false,
        vec![
            timeline_entry(
                5,
                "2026-12-01T01:00:05Z",
                TimelineItem::Notification {
                    level: "info".to_string(),
                    message: "m5-dup".to_string(),
                },
            ),
            timeline_entry(
                6,
                "2026-12-01T01:00:06Z",
                TimelineItem::Notification {
                    level: "info".to_string(),
                    message: "m6".to_string(),
                },
            ),
        ],
    ))));
    assert_eq!(state.timelines["a1"].end_seq, Some(6));
    assert_eq!(state.timelines["a1"].tail.len(), 3);
}

#[test]
fn load_older_for_selected_paginates_and_guards_double_fetch() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Tail,
        "ep1",
        false,
        true,
        vec![timeline_entry(
            10,
            "2026-12-01T01:00:10Z",
            TimelineItem::Notification {
                level: "info".to_string(),
                message: "ten".to_string(),
            },
        )],
    ))));

    let first = state.load_older_for_selected();
    assert_eq!(
        first,
        vec![ClientCommand::FetchTimeline {
            agent_id: "a1".to_string(),
            direction: TimelineDirection::Before,
            cursor: Some(TimelineCursor {
                epoch: "ep1".to_string(),
                seq: 10,
            }),
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    );
    assert!(state.timelines["a1"].loading_older);

    // Second call while in flight is a no-op.
    assert_eq!(state.load_older_for_selected(), Vec::new());
}

#[test]
fn optimistic_submit_echo_reconciles_without_duplicate() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.set_draft("Explain this diff");
    let cmds = state.submit_draft();
    assert_eq!(cmds.len(), 1);
    let ClientCommand::SendMessage {
        client_message_id,
        active_turn_behavior,
        ..
    } = cmds[0].clone()
    else {
        panic!("expected SendMessage");
    };
    assert_eq!(active_turn_behavior, None);
    assert_eq!(state.composer.draft, "");
    assert!(state.composer.sending);
    assert_eq!(state.timelines["a1"].tail.len(), 1);

    state.apply_event(DaemonEvent::SendMessageResult {
        agent_id: "a1".to_string(),
        client_message_id: client_message_id.clone(),
        accepted: true,
        error: None,
    });
    assert!(!state.composer.sending);

    // Echo arrives with message_id matching our client_message_id.
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::UserMessage {
            text: "Explain this diff".to_string(),
            message_id: Some(client_message_id),
            client_message_id: None,
        },
    ));
    assert_eq!(state.timelines["a1"].tail.len(), 1);
    assert!(matches!(
        state.timelines["a1"].tail[0].kind,
        TimelineRowKind::UserMessage {
            optimistic: false,
            ..
        }
    ));
}

#[test]
fn optimistic_submit_reconciles_live_stream_echo_without_client_id() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.set_draft("Explain this diff");
    let cmds = state.submit_draft();
    assert_eq!(cmds.len(), 1);
    let ClientCommand::SendMessage {
        client_message_id, ..
    } = cmds[0].clone()
    else {
        panic!("expected SendMessage");
    };
    assert_eq!(state.timelines["a1"].tail.len(), 1);

    // A live agent_stream echo carries the provider message id only: no client correlation id.
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::UserMessage {
            text: "Explain this diff".to_string(),
            message_id: Some("msg-provider-uuid".to_string()),
            client_message_id: None,
        },
    ));
    let rows = &state.timelines["a1"].tail;
    assert_eq!(rows.len(), 1, "the live echo replaces the optimistic row");
    assert!(matches!(
        rows[0].kind,
        TimelineRowKind::UserMessage {
            optimistic: false,
            ..
        }
    ));
    assert_eq!(
        rows[0].id,
        format!("user:cmid:{client_message_id}"),
        "the reconciled row keeps its stable key"
    );
}

#[test]
fn optimistic_submit_rejection_rolls_back_and_restores_draft() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.set_draft("Run tests please");
    let cmds = state.submit_draft();
    let ClientCommand::SendMessage {
        client_message_id, ..
    } = cmds[0].clone()
    else {
        panic!("expected SendMessage");
    };
    assert_eq!(state.timelines["a1"].tail.len(), 1);

    state.apply_event(DaemonEvent::SendMessageResult {
        agent_id: "a1".to_string(),
        client_message_id,
        accepted: false,
        error: Some("provider offline".to_string()),
    });
    assert_eq!(state.timelines["a1"].tail.len(), 0);
    assert_eq!(state.composer.draft, "Run tests please");
    assert_eq!(state.composer.error.as_deref(), Some("provider offline"));
    assert!(!state.composer.sending);
}

#[test]
fn submit_draft_interrupts_when_running_and_ignores_blank_draft() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent(
            "a1",
            None,
            "/r",
            "running",
            "2026-12-01T01:00:00Z",
        )],
    });

    state.set_draft("   \n\t ");
    assert_eq!(state.submit_draft(), Vec::new());

    state.set_draft("Stop and pivot");
    let cmds = state.submit_draft();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        cmds[0],
        ClientCommand::SendMessage {
            active_turn_behavior: Some(ActiveTurnBehavior::Interrupt),
            ..
        }
    ));
}

#[test]
fn cancel_selected_agent_only_emits_when_running() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    assert_eq!(state.cancel_selected_agent(), Vec::new());

    let mut running = make_agent("a1", None, "/r", "running", "2026-12-01T01:01:00Z");
    running.agent.status = parse_enum("running");
    state.apply_event(DaemonEvent::AgentUpdate(Box::new(
        AgentUpdatePayload::Upsert {
            subscription_id: None,
            agent: Box::new(running.agent),
            project: running.project,
        },
    )));
    assert_eq!(
        state.cancel_selected_agent(),
        vec![ClientCommand::CancelAgent {
            agent_id: "a1".to_string(),
        }]
    );
}

#[test]
fn permission_and_attention_events_update_agent_bucket() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.apply_event(DaemonEvent::PermissionRequested {
        agent_id: "a1".to_string(),
        request_id: "perm-1".to_string(),
    });
    assert_eq!(
        derive_agent_bucket(&state.agents["a1"].agent),
        StatusBucket::NeedsInput
    );

    state.apply_event(DaemonEvent::PermissionResolved {
        agent_id: "a1".to_string(),
        request_id: "perm-1".to_string(),
    });
    assert_eq!(
        derive_agent_bucket(&state.agents["a1"].agent),
        StatusBucket::Done
    );

    state.apply_event(DaemonEvent::AttentionRequired {
        agent_id: "a1".to_string(),
        reason: Some("error".to_string()),
    });
    assert_eq!(
        derive_agent_bucket(&state.agents["a1"].agent),
        StatusBucket::Failed
    );
}

#[test]
fn workspace_upsert_and_remove_update_directory_and_selection() {
    let mut state = AppState::new();
    let ws = make_workspace("ws_1", "prj_1", "One", "main", "/r", None, "done");
    state.apply_event(DaemonEvent::WorkspaceUpdate(Box::new(
        WorkspaceUpdatePayload::Upsert {
            workspace: Box::new(ws),
            subscription_id: None,
        },
    )));
    let _ = state.select_workspace("ws_1");
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws_1"));

    state.apply_event(DaemonEvent::WorkspaceUpdate(Box::new(
        WorkspaceUpdatePayload::Remove {
            id: "ws_1".to_string(),
            subscription_id: None,
        },
    )));
    assert!(state.workspaces.is_empty());
    assert_eq!(state.selected_workspace_id, None);
}

#[test]
fn todo_and_compaction_rows_project_cleanly() {
    let mut state = AppState::new();
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::Todo {
            items: vec![TodoItem {
                text: "Write tests".to_string(),
                completed: false,
                id: Some("t1".to_string()),
                status: Some("in_progress".to_string()),
                active_form: None,
            }],
        },
    ));
    state.apply_event(stream_item(
        "a1",
        2,
        "ep1",
        "2026-12-01T01:00:02Z",
        TimelineItem::Todo {
            items: vec![TodoItem {
                text: "Write tests".to_string(),
                completed: true,
                id: Some("t1".to_string()),
                status: Some("completed".to_string()),
                active_form: None,
            }],
        },
    ));
    state.apply_event(stream_item(
        "a1",
        3,
        "ep1",
        "2026-12-01T01:00:03Z",
        TimelineItem::Compaction {
            status: "completed".to_string(),
            trigger: Some("auto".to_string()),
            pre_tokens: Some(120_000),
            turn_id: None,
        },
    ));

    let tl = &state.timelines["a1"];
    assert_eq!(tl.tail.len(), 2);
    assert!(matches!(
        tl.tail[0].kind,
        TimelineRowKind::Todo { ref items } if items.len() == 1 && items[0].completed
    ));
    assert!(matches!(
        tl.tail[1].kind,
        TimelineRowKind::Compaction { ref status, ref trigger }
            if status == "completed" && trigger.as_deref() == Some("auto")
    ));
}

#[test]
fn scene_fixtures_build_deterministic_demo_streaming_offline_and_empty_states() {
    let demo = AppState::demo_scene();
    assert!(demo.connection.is_online());
    assert!(!demo.project_groups().is_empty());
    assert!(demo.selected_agent().is_some());
    assert!(demo.selected_timeline().expect("demo timeline").tail.len() >= 6);

    let streaming = AppState::streaming_scene();
    assert!(streaming.is_selected_agent_running());
    assert!(
        streaming
            .selected_timeline()
            .expect("streaming timeline")
            .head
            .is_some()
    );

    let offline = AppState::offline_scene();
    assert!(matches!(
        offline.connection,
        ConnectionStatus::Offline { .. }
    ));

    let empty = AppState::empty_scene();
    assert!(empty.connection.is_online());
    assert_eq!(empty.workspaces.len(), 0);
    assert_eq!(empty.agents.len(), 0);
}

#[test]
fn stream_epoch_change_refetches_selected_timeline() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.apply_event(DaemonEvent::TimelineLoaded(Box::new(timeline_page(
        "a1",
        TimelineDirection::Tail,
        "ep1",
        false,
        false,
        vec![timeline_entry(
            1,
            "2026-12-01T01:00:01Z",
            TimelineItem::Notification {
                level: "info".to_string(),
                message: "old".to_string(),
            },
        )],
    ))));

    let cmds = state.apply_event(stream_item(
        "a1",
        1,
        "ep2",
        "2026-12-01T01:00:02Z",
        TimelineItem::Notification {
            level: "info".to_string(),
            message: "new epoch".to_string(),
        },
    ));
    assert_eq!(
        cmds,
        vec![ClientCommand::FetchTimeline {
            agent_id: "a1".to_string(),
            direction: TimelineDirection::Tail,
            cursor: None,
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    );
    assert_eq!(state.timelines["a1"].freshness, TimelineFreshness::Stale);
}

#[test]
fn after_page_gap_triggers_tail_recovery() {
    let mut state = AppState::new();
    let mut page = timeline_page(
        "a1",
        TimelineDirection::After,
        "ep1",
        false,
        false,
        Vec::new(),
    );
    page.gap = true;

    let cmds = state.apply_event(DaemonEvent::TimelineLoaded(Box::new(page)));
    assert_eq!(
        cmds,
        vec![ClientCommand::FetchTimeline {
            agent_id: "a1".to_string(),
            direction: TimelineDirection::Tail,
            cursor: None,
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        }]
    );
}

#[test]
fn assistant_message_id_change_flushes_previous_head() {
    let mut state = AppState::new();
    state.apply_event(stream_item(
        "a1",
        1,
        "ep1",
        "2026-12-01T01:00:01Z",
        TimelineItem::AssistantMessage {
            text: "First".to_string(),
            message_id: Some("m1".to_string()),
        },
    ));
    state.apply_event(stream_item(
        "a1",
        2,
        "ep1",
        "2026-12-01T01:00:02Z",
        TimelineItem::AssistantMessage {
            text: "Second".to_string(),
            message_id: Some("m2".to_string()),
        },
    ));

    let tl = &state.timelines["a1"];
    assert_eq!(tl.tail.len(), 1);
    assert!(matches!(
        tl.tail[0].kind,
        TimelineRowKind::AssistantMessage { ref text, message_id: Some(ref id) }
            if text == "First" && id == "m1"
    ));
    assert!(matches!(
        tl.head,
        Some(StreamingHead::AssistantMessage { ref text, message_id: Some(ref id), .. })
            if text == "Second" && id == "m2"
    ));
}

#[test]
fn send_rejection_preserves_new_draft_when_user_already_typed() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::AgentsLoaded {
        entries: vec![make_agent("a1", None, "/r", "idle", "2026-12-01T01:00:00Z")],
    });
    state.set_draft("Original prompt");
    let cmds = state.submit_draft();
    let ClientCommand::SendMessage {
        client_message_id, ..
    } = cmds[0].clone()
    else {
        panic!("expected SendMessage");
    };
    state.set_draft("User started typing something else");

    state.apply_event(DaemonEvent::SendMessageResult {
        agent_id: "a1".to_string(),
        client_message_id,
        accepted: false,
        error: Some("rejected".to_string()),
    });
    assert_eq!(state.timelines["a1"].tail.len(), 0);
    assert_eq!(state.composer.draft, "User started typing something else");
    assert_eq!(state.composer.error.as_deref(), Some("rejected"));
}

#[test]
fn every_new_daemon_session_bumps_the_socket_epoch() {
    let mut state = AppState::new();
    let first = state.socket_epoch;

    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-1"))));
    assert_eq!(state.socket_epoch, first + 1, "a session starts an epoch");

    state.apply_event(DaemonEvent::Disconnected {
        reason: "eof".to_string(),
    });
    assert_eq!(
        state.socket_epoch,
        first + 1,
        "a loss alone is no new session"
    );

    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-2"))));
    assert_eq!(
        state.socket_epoch,
        first + 2,
        "a reconnect is a new session"
    );
}

#[test]
fn a_daemon_error_outlives_the_socket_and_clears_when_the_connection_returns() {
    let mut state = AppState::new();
    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-1"))));
    state.apply_event(DaemonEvent::RpcError {
        request_id: "req-1".to_string(),
        error: "read_directory failed".to_string(),
    });
    assert_eq!(state.last_error.as_deref(), Some("read_directory failed"));

    state.apply_event(DaemonEvent::Disconnected {
        reason: "eof".to_string(),
    });
    assert_eq!(
        state.last_error.as_deref(),
        Some("read_directory failed"),
        "losing the socket keeps the last failure on screen"
    );

    state.apply_event(DaemonEvent::Connected(Box::new(ServerInfo::base("srv-2"))));
    assert_eq!(
        state.last_error, None,
        "the returning connection clears the failure"
    );
}
