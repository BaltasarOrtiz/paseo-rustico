//! Integration tests for `paseo_ui::data` against an in-process `paseo-daemon`.
//!
//! Never touches the user's real `~/.paseo`, `~/.claude`, or real `claude`/`codex` binaries.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use paseo_proto::agents::AgentUpdatePayload;
use paseo_proto::diff::DiffEndpoint;
use paseo_proto::explorer::ExplorerMode;
use paseo_proto::hello::RejectReason;
use paseo_proto::timeline::TimelineDirection;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use paseo_ui::data::client::{
    ClientCommand, ClientHandle, DaemonEvent, ReconnectPolicy, WakeCallback,
};
use paseo_ui::data::diff::DiffEvent;
use paseo_ui::data::discovery::{EndpointConfig, EndpointSource, resolve_endpoint};
use paseo_ui::data::explorer::ExplorerOutcome;
use paseo_ui::data::terminal::TerminalEvent;
use serde_json::json;

/// Runs `paseo-daemon` on its own isolated Tokio runtime so stopping it aborts both the
/// listener and all spawned WebSocket handler tasks, just like a real daemon exit.
struct DaemonHarness {
    addr: String,
    home: PaseoHome,
    server_id: String,
    runtime: Option<tokio::runtime::Runtime>,
    remove_home_on_drop: bool,
}

impl DaemonHarness {
    fn scratch_home() -> PaseoHome {
        let root = std::env::temp_dir().join(format!("paseo-ui-it-{}", uuid::Uuid::new_v4()));
        PaseoHome::at(root)
    }

    fn absent_binary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("paseo-ui-absent-{name}-{}", uuid::Uuid::new_v4()))
    }

    async fn start(home: PaseoHome, password: Option<&str>, listen: &str) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("build daemon runtime");

        let password = password.map(ToOwned::to_owned);
        let listen = listen.to_string();
        let claude_dir = home.root().join("claude-empty");
        runtime.spawn({
            let home = home.clone();
            async move {
                let options = paseo_daemon::RunOptions {
                    home,
                    config: DaemonConfig::default(),
                    listen: Some(listen),
                    password,
                    claude_config_dir: Some(claude_dir),
                    claude_binary: Some(Self::absent_binary("claude")),
                };
                let _ = paseo_daemon::server::run_with_codex(
                    options,
                    Some(Self::absent_binary("codex")),
                )
                .await;
            }
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(
                Instant::now() <= deadline,
                "in-process daemon did not publish paseo.pid in time"
            );
            if let Ok(Some(record)) = PidRecord::read(&home.pid_path()) {
                return Self {
                    addr: record.listen,
                    home,
                    server_id: record.server_id,
                    runtime: Some(runtime),
                    remove_home_on_drop: true,
                };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn stop(mut self) -> (PaseoHome, String) {
        if let Some(runtime) = self.runtime.take() {
            tokio::task::spawn_blocking(move || {
                runtime.shutdown_timeout(Duration::from_millis(100));
            })
            .await
            .expect("shutdown daemon runtime");
        }
        let _ = PidRecord::remove(&self.home.pid_path());
        self.remove_home_on_drop = false;
        (self.home.clone(), self.addr.clone())
    }
}

impl Drop for DaemonHarness {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
        if self.remove_home_on_drop {
            let _ = std::fs::remove_dir_all(self.home.root());
        }
    }
}

fn wake_counter() -> (Arc<AtomicUsize>, WakeCallback) {
    let count = Arc::new(AtomicUsize::new(0));
    let cloned = Arc::clone(&count);
    let cb: WakeCallback = Arc::new(move || {
        cloned.fetch_add(1, Ordering::SeqCst);
    });
    (count, cb)
}

async fn next_event(client: &mut ClientHandle) -> DaemonEvent {
    tokio::time::timeout(Duration::from_secs(5), client.recv())
        .await
        .expect("timed out waiting for DaemonEvent")
        .expect("event channel closed unexpectedly")
}

async fn next_matching<F, T>(client: &mut ClientHandle, mut predicate: F) -> T
where
    F: FnMut(DaemonEvent) -> Option<T>,
{
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for expected event");
        let event = tokio::time::timeout(left, client.recv())
            .await
            .expect("timed out waiting for expected event")
            .expect("event channel closed before expected event");
        if let Some(found) = predicate(event) {
            return found;
        }
    }
}

fn seed_registry(home: &PaseoHome) -> String {
    let projects_dir = home.root().join("projects");
    let agents_dir = home.agents_path();
    std::fs::create_dir_all(&projects_dir).expect("create projects dir");
    std::fs::create_dir_all(&agents_dir).expect("create agents dir");

    let cwd = home.root().join("repo");
    std::fs::create_dir_all(&cwd).expect("create fake repo dir");
    let cwd_str = cwd.to_string_lossy().to_string();

    let projects = json!([{
        "projectId": "prj_demo",
        "rootPath": cwd_str,
        "kind": "non_git",
        "displayName": "Demo Project",
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z"
    }]);
    std::fs::write(home.projects_path(), projects.to_string()).expect("write projects.json");

    let workspaces = json!([{
        "workspaceId": "wks_demo",
        "projectId": "prj_demo",
        "cwd": cwd_str,
        "kind": "directory",
        "displayName": "Main Workspace",
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z"
    }]);
    std::fs::write(home.workspaces_path(), workspaces.to_string()).expect("write workspaces.json");

    write_agent_record(home, "agt_demo", "Demo Agent", &cwd_str);
    cwd_str
}

fn write_agent_record(home: &PaseoHome, id: &str, title: &str, cwd: &str) {
    let agent = json!({
        "id": id,
        "provider": "claude",
        "cwd": cwd,
        "workspaceId": "wks_demo",
        "title": title,
        "createdAt": "2026-12-01T00:00:00Z",
        "updatedAt": "2026-12-01T00:00:00Z",
        "lastStatus": "idle"
    });
    std::fs::write(
        home.agents_path().join(format!("{id}.json")),
        agent.to_string(),
    )
    .expect("write agent json");
}

#[tokio::test]
async fn discovers_pid_connects_bootstraps_and_invokes_wake_callback() {
    let home = DaemonHarness::scratch_home();
    let cwd = seed_registry(&home);
    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;

    let endpoint = resolve_endpoint(&EndpointConfig {
        home: Some(home.clone()),
        ..EndpointConfig::default()
    })
    .expect("discover pid endpoint");
    assert_eq!(endpoint.source, EndpointSource::PidRecord);
    assert_eq!(endpoint.ws_url, format!("ws://{}/ws", daemon.addr));

    let (wakes, wake_cb) = wake_counter();
    let mut client = ClientHandle::spawn(endpoint, wake_cb);

    let info = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(info.server_id, daemon.server_id);

    let mut got_workspaces = false;
    let mut got_agents = false;
    while !(got_workspaces && got_agents) {
        match next_event(&mut client).await {
            DaemonEvent::WorkspacesLoaded { entries, .. } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].id, "wks_demo");
                got_workspaces = true;
            }
            DaemonEvent::AgentsLoaded { entries } => {
                assert_eq!(entries.len(), 1);
                assert_eq!(entries[0].agent.id, "agt_demo");
                got_agents = true;
            }
            _ => {}
        }
    }

    // Prove owned directory subscription pushes live agent updates.
    write_agent_record(&home, "agt_live", "Live Agent", &cwd);
    let pushed_id = next_matching(&mut client, |ev| match ev {
        DaemonEvent::AgentUpdate(payload) => match *payload {
            AgentUpdatePayload::Upsert { agent, .. } if agent.id == "agt_live" => Some(agent.id),
            _ => None,
        },
        _ => None,
    })
    .await;
    assert_eq!(pushed_id, "agt_live");

    // The terminal directory subscription answers with the scope it was asked for and, since no
    // PTY was ever created, an empty list.
    assert!(client.send(ClientCommand::SubscribeTerminals {
        workspace_id: Some("wks_scope".into()),
        cwd: None,
    }));
    let directory = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Terminal(TerminalEvent::Directory {
            workspace_id,
            cwd,
            terminals,
        }) => Some((workspace_id, cwd, terminals)),
        _ => None,
    })
    .await;
    assert_eq!(directory.0.as_deref(), Some("wks_scope"));
    assert_eq!(directory.1, None);
    assert!(
        directory.2.is_empty(),
        "no terminal was created, so the directory must be empty"
    );

    assert!(
        wakes.load(Ordering::SeqCst) >= 4,
        "wake callback must fire for each emitted event"
    );
    assert!(client.send(ClientCommand::Disconnect));
}

#[tokio::test]
async fn password_rejection_stops_without_reconnecting_and_valid_password_connects() {
    let home = DaemonHarness::scratch_home();
    let daemon = DaemonHarness::start(home.clone(), Some("s3cr3t"), "127.0.0.1:0").await;

    let (_, cb1) = wake_counter();
    let no_pw = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(daemon.addr.clone()),
        ..EndpointConfig::default()
    })
    .expect("endpoint without password");
    let mut client1 = ClientHandle::spawn_on_with_policy(
        &tokio::runtime::Handle::current(),
        no_pw,
        cb1,
        ReconnectPolicy {
            initial: Duration::from_millis(50),
            max: Duration::from_millis(100),
        },
    );
    let reason = next_matching(&mut client1, |ev| match ev {
        DaemonEvent::AuthRejected { reason } => Some(reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, RejectReason::PasswordRequired);
    assert!(
        tokio::time::timeout(Duration::from_millis(250), client1.recv())
            .await
            .expect("client must terminate instead of spinning")
            .is_none(),
        "auth rejection must stop reconnecting"
    );

    let (_, cb2) = wake_counter();
    let wrong_pw = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(daemon.addr.clone()),
        env_password: Some("wrong".into()),
        ..EndpointConfig::default()
    })
    .expect("endpoint with wrong password");
    let mut client2 = ClientHandle::spawn(wrong_pw, cb2);
    let reason = next_matching(&mut client2, |ev| match ev {
        DaemonEvent::AuthRejected { reason } => Some(reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, RejectReason::IncorrectPassword);

    let (_, cb3) = wake_counter();
    let good_pw = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(daemon.addr.clone()),
        env_password: Some("s3cr3t".into()),
        ..EndpointConfig::default()
    })
    .expect("endpoint with valid password");
    let mut client3 = ClientHandle::spawn(good_pw, cb3);
    let info = next_matching(&mut client3, |ev| match ev {
        DaemonEvent::Connected(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(info.server_id, daemon.server_id);
    assert!(client3.send(ClientCommand::Disconnect));
}

#[tokio::test]
async fn timeline_fetch_send_message_correlation_and_cancel_round_trip() {
    let home = DaemonHarness::scratch_home();
    seed_registry(&home);
    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;

    let endpoint = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(daemon.addr.clone()),
        ..EndpointConfig::default()
    })
    .expect("resolve endpoint");
    let (_, cb) = wake_counter();
    let mut client = ClientHandle::spawn(endpoint, cb);

    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(_) => Some(()),
        _ => None,
    })
    .await;

    assert!(client.send(ClientCommand::SetTimelineSubscription {
        agent_ids: vec!["agt_demo".into()],
    }));
    assert!(client.send(ClientCommand::FetchTimeline {
        agent_id: "agt_demo".into(),
        direction: TimelineDirection::Tail,
        cursor: None,
        limit: Some(50),
    }));

    let timeline = next_matching(&mut client, |ev| match ev {
        DaemonEvent::TimelineLoaded(payload) => Some(payload),
        _ => None,
    })
    .await;
    assert_eq!(timeline.agent_id, "agt_demo");
    assert_eq!(timeline.error, None);

    assert!(client.send(ClientCommand::SendMessage {
        agent_id: "agt_demo".into(),
        text: "hello".into(),
        client_message_id: "cmid-42".into(),
        active_turn_behavior: None,
    }));
    let send_res = next_matching(&mut client, |ev| match ev {
        DaemonEvent::SendMessageResult {
            agent_id,
            client_message_id,
            accepted,
            error,
        } => Some((agent_id, client_message_id, accepted, error)),
        _ => None,
    })
    .await;
    assert_eq!(send_res.0, "agt_demo");
    assert_eq!(send_res.1, "cmid-42");
    assert!(!send_res.2, "absent claude binary must not accept turn");
    assert!(send_res.3.is_some());

    assert!(client.send(ClientCommand::CancelAgent {
        agent_id: "agt_demo".into(),
    }));
    let cancel_res = next_matching(&mut client, |ev| match ev {
        DaemonEvent::CancelAgentResult {
            agent_id,
            agent,
            error,
        } => Some((agent_id, agent, error)),
        _ => None,
    })
    .await;
    assert_eq!(cancel_res.0, "agt_demo");
    assert!(cancel_res.1.is_some());
    assert_eq!(cancel_res.2, None);

    assert!(client.send(ClientCommand::RefreshDirectory));
    let refreshed = next_matching(&mut client, |ev| match ev {
        DaemonEvent::AgentsLoaded { entries } => Some(entries),
        _ => None,
    })
    .await;
    assert_eq!(refreshed.len(), 1);
    assert!(client.send(ClientCommand::Disconnect));
}

#[tokio::test]
async fn reconnects_cleanly_after_daemon_restart() {
    let home = DaemonHarness::scratch_home();
    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;
    let first_server_id = daemon.server_id.clone();

    let endpoint = resolve_endpoint(&EndpointConfig {
        explicit_url: Some(daemon.addr.clone()),
        ..EndpointConfig::default()
    })
    .expect("resolve endpoint");
    let (_, cb) = wake_counter();
    let mut client = ClientHandle::spawn_on_with_policy(
        &tokio::runtime::Handle::current(),
        endpoint,
        cb,
        ReconnectPolicy {
            initial: Duration::from_millis(50),
            max: Duration::from_millis(150),
        },
    );

    let first = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(first.server_id, first_server_id);

    let (same_home, same_addr) = daemon.stop().await;
    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Disconnected { .. } => Some(()),
        _ => None,
    })
    .await;

    let _restarted = DaemonHarness::start(same_home, None, &same_addr).await;
    let second = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(second.server_id, first_server_id);
    assert!(client.send(ClientCommand::Disconnect));
    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Disconnected { .. } => Some(()),
        _ => None,
    })
    .await;
    // Drain any remaining queued events via try_recv and confirm channel closes cleanly.
    while client.try_recv().is_some() {}
}

#[tokio::test]
async fn explorer_lists_a_directory_and_reads_a_file_over_the_socket() {
    let home = DaemonHarness::scratch_home();
    let cwd = seed_registry(&home);
    std::fs::write(
        std::path::Path::new(&cwd).join("notes.txt"),
        "hello from the daemon",
    )
    .expect("write the file to read");
    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;

    let endpoint = resolve_endpoint(&EndpointConfig {
        home: Some(home.clone()),
        ..EndpointConfig::default()
    })
    .expect("discover pid endpoint");
    assert_eq!(endpoint.ws_url, format!("ws://{}/ws", daemon.addr));

    let (_, wake_cb) = wake_counter();
    let mut client = ClientHandle::spawn(endpoint, wake_cb);
    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(_) => Some(()),
        _ => None,
    })
    .await;

    assert!(client.send(ClientCommand::ReadDirectory {
        request_id: "explorer-loopback-list".to_string(),
        cwd: cwd.clone(),
        path: None,
    }));
    let listing = next_matching(&mut client, |ev| {
        let DaemonEvent::Explorer(answer) = ev else {
            return None;
        };
        if answer.mode != ExplorerMode::List {
            return None;
        }
        match answer.outcome {
            Ok(ExplorerOutcome::Directory(directory)) => Some(directory),
            _ => None,
        }
    })
    .await;
    assert!(
        listing
            .entries
            .iter()
            .any(|entry| entry.name == "notes.txt"),
        "the listing must carry the file that was written"
    );

    assert!(client.send(ClientCommand::ReadFile {
        request_id: "explorer-loopback-read".to_string(),
        cwd: cwd.clone(),
        path: "notes.txt".into(),
        max_bytes: None,
    }));
    let file = next_matching(&mut client, |ev| {
        let DaemonEvent::Explorer(answer) = ev else {
            return None;
        };
        if answer.mode != ExplorerMode::File {
            return None;
        }
        match answer.outcome {
            Ok(ExplorerOutcome::File(file)) => Some(file),
            Err(error) => panic!("the file read failed: {error}"),
            Ok(ExplorerOutcome::Directory(_)) => None,
        }
    })
    .await;
    assert_eq!(file.content.as_deref(), Some("hello from the daemon"));

    assert!(client.send(ClientCommand::Disconnect));
}

fn run_git(cwd: &str, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_AUTHOR_NAME", "Paseo Test")
        .env("GIT_AUTHOR_EMAIL", "test@paseo.invalid")
        .env("GIT_COMMITTER_NAME", "Paseo Test")
        .env("GIT_COMMITTER_EMAIL", "test@paseo.invalid")
        .status()
        .expect("git must be runnable");
    assert!(status.success(), "git {args:?} failed");
}

#[tokio::test]
async fn diff_subscription_delivers_a_worktree_revision_as_binary_frames() {
    let home = DaemonHarness::scratch_home();
    let cwd = seed_registry(&home);
    std::fs::write(std::path::Path::new(&cwd).join("tracked.txt"), "one\n")
        .expect("write the tracked file");
    run_git(&cwd, &["init"]);
    run_git(&cwd, &["add", "tracked.txt"]);
    run_git(&cwd, &["commit", "-m", "init"]);

    std::fs::write(std::path::Path::new(&cwd).join("tracked.txt"), "two\n")
        .expect("modify the tracked file");

    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;
    let endpoint = resolve_endpoint(&EndpointConfig {
        home: Some(home.clone()),
        ..EndpointConfig::default()
    })
    .expect("discover pid endpoint");
    assert_eq!(endpoint.ws_url, format!("ws://{}/ws", daemon.addr));

    let (_, wake_cb) = wake_counter();
    let mut client = ClientHandle::spawn(endpoint, wake_cb);
    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(_) => Some(()),
        _ => None,
    })
    .await;

    assert!(client.send(ClientCommand::SubscribeDiff {
        cwd: cwd.clone(),
        base: DiffEndpoint::Rev { rev: "HEAD".into() },
        head: DiffEndpoint::Worktree,
        merge_base: false,
        ignore_whitespace: false,
    }));
    let subscribed = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Diff(DiffEvent::Subscribed {
            subscription_id,
            slot,
        }) => Some((subscription_id, slot)),
        DaemonEvent::Diff(DiffEvent::Refused { message, .. }) => {
            panic!("diff refused: {message}")
        }
        _ => None,
    })
    .await;
    assert!(
        !subscribed.0.is_empty(),
        "the daemon names the stream itself, so the answer must carry a non-empty id"
    );

    let revision = next_matching(&mut client, |ev| match ev {
        DaemonEvent::Diff(DiffEvent::Revision(revision)) => Some(revision),
        _ => None,
    })
    .await;
    assert_eq!(revision.slot, subscribed.1);
    assert_eq!(revision.entries.len(), 1);
    assert_eq!(revision.entries[0].path, "tracked.txt");
    assert!(
        revision
            .hunks("tracked.txt")
            .is_some_and(|hunks| !hunks.is_empty()),
        "the revision must carry the hunks of the modified file"
    );
    assert!(!revision.diff_too_large);

    assert!(client.send(ClientCommand::Disconnect));
}

#[tokio::test]
async fn checkout_status_reports_the_repository_branch_and_dirt() {
    let home = DaemonHarness::scratch_home();
    let cwd = seed_registry(&home);
    let tracked = std::path::Path::new(&cwd).join("tracked.txt");
    std::fs::write(&tracked, "one\n").expect("write the tracked file");
    run_git(&cwd, &["init"]);
    run_git(&cwd, &["add", "tracked.txt"]);
    run_git(&cwd, &["commit", "-m", "init"]);
    std::fs::write(&tracked, "two\n").expect("dirty the tracked file");

    let daemon = DaemonHarness::start(home.clone(), None, "127.0.0.1:0").await;
    let endpoint = resolve_endpoint(&EndpointConfig {
        home: Some(home.clone()),
        ..EndpointConfig::default()
    })
    .expect("discover pid endpoint");
    assert_eq!(endpoint.ws_url, format!("ws://{}/ws", daemon.addr));

    let (_, wake_cb) = wake_counter();
    let mut client = ClientHandle::spawn(endpoint, wake_cb);
    next_matching(&mut client, |ev| match ev {
        DaemonEvent::Connected(_) => Some(()),
        _ => None,
    })
    .await;

    assert!(client.send(ClientCommand::CheckoutStatus { cwd: cwd.clone() }));
    let status = next_matching(&mut client, |ev| match ev {
        DaemonEvent::CheckoutStatus(status) => Some(status),
        _ => None,
    })
    .await;
    let paseo_proto::checkout::CheckoutStatusPayload::Git(git) = *status else {
        panic!("the scratch directory is a repository");
    };
    assert!(git.is_dirty, "the modified file must make the tree dirty");
    assert!(
        git.current_branch.is_some(),
        "a checked-out branch must be reported"
    );
    assert!(
        git.repo_root.len() > 3,
        "the repository root must be an absolute path"
    );

    assert!(client.send(ClientCommand::Disconnect));
}
