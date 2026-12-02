//! The provider-subagent RPCs.
//!
//! `agent.provider_subagents.list.request` answers the provider-owned children of one agent,
//! `agent.provider_subagents.timeline.get.request` answers one child's own conversation, and the
//! `update` stream reaches only a socket that advertised `provider_subagents`.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{handshake, handshake_with, Harness, Ws};
use paseo_daemon::provider_subagents::{Event, ProviderSubagents, Upsert};
use paseo_daemon::DaemonState;
use paseo_proto::timeline::TimelineItem;
use paseo_store::DaemonConfig;
use serde_json::{json, Value};

/// Sends one request and returns the session message it earned.
async fn request(ws: &mut Ws, message: Value, wanted: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(std::time::Instant::now() < deadline, "no {wanted} arrived");
        let message = ws.next_json().await["message"].clone();
        if message["type"] == wanted {
            return message;
        }
    }
}

#[tokio::test]
async fn a_list_request_answers_the_children_of_that_agent() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "list-1",
            "parentAgentId": "agt_nobody"
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    assert_eq!(answer["payload"]["requestId"], json!("list-1"));
    assert_eq!(answer["payload"]["parentAgentId"], json!("agt_nobody"));
    assert_eq!(answer["payload"]["subagents"], json!([]));
    assert_eq!(answer["payload"]["error"], json!(null));
}

/// Seeds one child with two rows, through the store's public API and no provider at all.
fn seed(store: &ProviderSubagents) {
    store.apply(
        "agt_1",
        "codex",
        Event::Upsert(Upsert {
            id: "child-1".into(),
            ..Upsert::default()
        }),
    );
    for text in ["first", "second"] {
        store.apply(
            "agt_1",
            "codex",
            Event::Timeline {
                id: "child-1".into(),
                item: TimelineItem::AssistantMessage {
                    text: text.into(),
                    // Its own id keeps the projection from merging the two rows.
                    message_id: Some(format!("m-{text}")),
                },
                timestamp: Some("2026-01-02T03:04:05Z".into()),
            },
        );
    }
}

/// A daemon whose store the test seeded, plus the scratch home to drop when it stops.
struct SeededDaemon {
    /// The WebSocket endpoint of the real server.
    url: String,
    /// The serving task.
    task: tokio::task::JoinHandle<()>,
    /// The scratch home the daemon created.
    root: std::path::PathBuf,
}

impl SeededDaemon {
    /// Stops the daemon and removes the home it ran on.
    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A daemon on a scratch home whose provider-subagent store the test seeded first, so the socket
/// talks to the real server without any provider behind it.
async fn seeded_daemon() -> SeededDaemon {
    let home = Harness::scratch_home();
    let root = home.root().to_path_buf();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("the bound address");
    let state = DaemonState::new(
        home,
        DaemonConfig::default(),
        addr.to_string(),
        None,
        None,
        None,
    );
    seed(&state.provider_subagents);
    let agent: paseo_model::agent::StoredAgent = serde_json::from_value(json!({
        "id": "agt_1",
        "provider": "codex",
        "cwd": "H:/work/app",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": "agt_1",
        "config": {},
    }))
    .expect("a stored agent");
    paseo_daemon::records::write_record(&state.home, &agent).expect("write the record");
    state.agents.write().await.push(agent);
    let task = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            if let Err(error) = paseo_daemon::server::serve(listener, state).await {
                eprintln!("provider-subagent test daemon stopped: {error:#}");
            }
        }
    });
    SeededDaemon {
        url: format!("ws://{addr}/ws"),
        task,
        root,
    }
}

#[tokio::test]
async fn a_timeline_request_answers_the_rows_of_one_child() {
    let daemon = seeded_daemon().await;
    let (socket, _) = tokio_tungstenite::connect_async(daemon.url.as_str())
        .await
        .expect("ws connect");
    let mut ws = Ws { socket };
    handshake_with(
        &mut ws,
        json!({ "provider_subagents": true, "projected_subagent_timeline": true }),
    )
    .await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "timeline-1",
            "parentAgentId": "agt_1",
            "subagentId": "child-1",
            "direction": "tail"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    daemon.stop().await;

    let payload = &answer["payload"];
    assert_eq!(payload["requestId"], json!("timeline-1"));
    assert_eq!(payload["parentAgentId"], json!("agt_1"));
    assert_eq!(payload["subagentId"], json!("child-1"));
    assert_eq!(payload["provider"], json!("codex"));
    assert_eq!(payload["direction"], json!("tail"));
    assert_eq!(payload["projection"], json!("projected"));
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["hasOlder"], json!(false));
    assert_eq!(payload["hasNewer"], json!(false));
    assert_eq!(
        payload["window"],
        json!({ "minSeq": 1, "maxSeq": 2, "nextSeq": 3 })
    );
    let rows = payload["rows"].as_array().expect("rows");
    let texts: Vec<&Value> = rows.iter().map(|row| &row["item"]["text"]).collect();
    assert_eq!(texts, vec![&json!("first"), &json!("second")]);
    assert_eq!(rows[0]["seq"], json!(1));
    assert_eq!(rows[1]["seq"], json!(2));
    let epoch = payload["epoch"].as_str().expect("an epoch");
    assert_eq!(payload["startCursor"], json!({ "epoch": epoch, "seq": 1 }));
    assert_eq!(payload["endCursor"], json!({ "epoch": epoch, "seq": 2 }));
}

#[tokio::test]
async fn a_socket_without_the_projected_capability_gets_the_upgrade_row() {
    let daemon = seeded_daemon().await;
    let (socket, _) = tokio_tungstenite::connect_async(daemon.url.as_str())
        .await
        .expect("ws connect");
    let mut ws = Ws { socket };
    // The client understands the provider-subagent family but not the projected child rows.
    handshake_with(&mut ws, json!({ "provider_subagents": true })).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "timeline-old",
            "parentAgentId": "agt_1",
            "subagentId": "child-1",
            "direction": "tail"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    daemon.stop().await;

    let payload = &answer["payload"];
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["hasOlder"], json!(false));
    assert_eq!(payload["hasNewer"], json!(false));
    let rows = payload["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "rows = {rows:?}");
    assert_eq!(rows[0]["item"]["type"], json!("assistant_message"));
    assert_eq!(
        rows[0]["item"]["text"],
        json!("Please upgrade the Paseo app to view this subagent conversation.")
    );
    // The row sits at the end of the conversation it refused to project.
    assert_eq!(rows[0]["seq"], json!(2));
}

#[tokio::test]
async fn a_timeline_request_for_an_unknown_child_answers_an_error() {
    let daemon = seeded_daemon().await;
    let (socket, _) = tokio_tungstenite::connect_async(daemon.url.as_str())
        .await
        .expect("ws connect");
    let mut ws = Ws { socket };
    handshake_with(&mut ws, json!({ "provider_subagents": true })).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "timeline-2",
            "parentAgentId": "agt_1",
            "subagentId": "child-nobody"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    daemon.stop().await;

    let payload = &answer["payload"];
    assert_eq!(payload["requestId"], json!("timeline-2"));
    assert_eq!(payload["rows"], json!([]));
    assert_eq!(payload["error"], json!("Provider subagent not found"));
    assert_eq!(payload["provider"], json!(null));
}

#[tokio::test]
async fn a_capable_socket_still_gets_the_plain_answer() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake_with(&mut ws, json!({ "provider_subagents": true })).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "list-2",
            "parentAgentId": "agt_nobody"
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    assert_eq!(answer["payload"]["subagents"], json!([]));
}

/// Reads `ws` until a message of type `wanted` arrives, returning it and every message type seen
/// on the way.
async fn read_until(ws: &mut Ws, wanted: &str) -> (Value, Vec<String>) {
    let mut seen = Vec::new();
    loop {
        let frame = ws.try_next_json(Duration::from_secs(5)).await;
        let message = frame.expect("no frame arrived")["message"].clone();
        let kind = message["type"].as_str().unwrap_or_default().to_string();
        seen.push(kind.clone());
        if kind == wanted {
            return (message, seen);
        }
    }
}

/// Removes agent `agt_1` with `removal` and checks who hears the children go.
async fn removal_forgets_the_children(removal: Value) {
    let daemon = seeded_daemon().await;
    let connect = || tokio_tungstenite::connect_async(daemon.url.as_str());
    let mut capable = Ws {
        socket: connect().await.expect("ws connect").0,
    };
    handshake_with(&mut capable, json!({ "provider_subagents": true })).await;
    let mut plain = Ws {
        socket: connect().await.expect("ws connect").0,
    };
    handshake(&mut plain).await;

    capable
        .send(json!({ "type": "session", "message": removal }))
        .await;
    let (update, _) = read_until(&mut capable, "agent.provider_subagents.update").await;
    assert_eq!(update["payload"]["kind"], json!("remove"));
    assert_eq!(update["payload"]["parentAgentId"], json!("agt_1"));
    assert_eq!(update["payload"]["subagentId"], json!("child-1"));
    let list = json!({
        "type": "agent.provider_subagents.list.request",
        "requestId": "after",
        "parentAgentId": "agt_1"
    });
    let answer = request(
        &mut capable,
        list.clone(),
        "agent.provider_subagents.list.response",
    )
    .await;
    assert_eq!(answer["payload"]["subagents"], json!([]));

    // The positive control: this socket answers, and nothing it heard first was an update.
    plain
        .send(json!({ "type": "session", "message": list }))
        .await;
    let (_, seen) = read_until(&mut plain, "agent.provider_subagents.list.response").await;
    daemon.stop().await;
    assert!(
        !seen
            .iter()
            .any(|kind| kind == "agent.provider_subagents.update"),
        "a socket without the capability heard {seen:?}"
    );
}

#[tokio::test]
async fn deleting_an_agent_removes_its_children_for_a_capable_socket_only() {
    removal_forgets_the_children(json!({
        "type": "delete_agent_request",
        "requestId": "del",
        "agentId": "agt_1"
    }))
    .await;
}

#[tokio::test]
async fn archiving_an_agent_removes_its_children_for_a_capable_socket_only() {
    removal_forgets_the_children(json!({
        "type": "archive_agent_request",
        "requestId": "arch",
        "agentId": "agt_1"
    }))
    .await;
}
