//! The daemon configuration over a real socket.
//!
//! `get_daemon_config` reads the effective configuration; `set_daemon_config_request` patches it,
//! persists it atomically and announces the new value to every connected socket. A block this
//! daemon does not own is reported as its real, disabled value.

mod common;

use std::collections::BTreeMap;
use std::time::Duration;

use paseo_store::{DaemonConfig, McpConfig, ProviderConfig, ProviderPaseoToolsPolicy};
use serde_json::{json, Value};

use common::{handshake, handshake_owned, Harness, Ws};

#[tokio::test]
async fn daemon_config_reports_the_effective_defaults() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-1" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-1");

    let config = &payload["config"];
    assert_eq!(config["relay"]["enabled"], json!(false));
    assert_eq!(config["relay"]["requireProtectedSecurity"], json!(false));
    assert_eq!(config["relay"]["endpoint"], json!(null));
    assert_eq!(config["relay"]["publicEndpoint"], json!(null));
    assert_eq!(config["mcp"]["injectIntoAgents"], json!(false));
    assert_eq!(config["mcp"]["enabled"], json!(false));
    assert_eq!(config["providers"], json!({}));
    assert_eq!(config["browserTools"]["enabled"], json!(false));
    assert_eq!(config["metadataGeneration"]["providers"], json!([]));
    assert_eq!(config["autoArchiveAfterMerge"], json!(false));
    assert_eq!(config["enableTerminalAgentHooks"], json!(false));
    assert_eq!(config["appendSystemPrompt"], "");

    // Empty configured lists are omitted, not written as empty arrays.
    assert!(config.get("hostnames").is_none(), "config = {config}");
    assert!(config.get("cors").is_none(), "config = {config}");
}

#[tokio::test]
async fn daemon_config_reports_the_configured_mcp_flags() {
    let config = DaemonConfig {
        mcp: McpConfig {
            enabled: true,
            inject_into_agents: true,
        },
        ..Default::default()
    };
    let harness = Harness::start_with_config(config).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-mcp" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-mcp");

    let config = &payload["config"];
    assert_eq!(config["mcp"]["enabled"], json!(true));
    assert_eq!(config["mcp"]["injectIntoAgents"], json!(true));
}

#[tokio::test]
async fn daemon_config_reports_the_configured_provider_policies() {
    let mut providers = BTreeMap::new();
    providers.insert(
        "claude".to_string(),
        ProviderConfig {
            paseo_tools: Some(ProviderPaseoToolsPolicy {
                enabled: Some(true),
                disabled_tools: Some(vec![
                    "archive_workspace".to_string(),
                    "cancel_agent".to_string(),
                ]),
            }),
        },
    );
    let config = DaemonConfig {
        providers,
        ..Default::default()
    };
    let harness = Harness::start_with_config(config).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-providers" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-providers");

    let config = &payload["config"];
    assert_eq!(
        config["providers"]["claude"]["paseoTools"],
        json!({
            "enabled": true,
            "disabledTools": ["archive_workspace", "cancel_agent"]
        })
    );
}

/// The patch every write test drives: one provider policy list and one MCP flag.
fn example_patch() -> Value {
    json!({
        "providers": { "claude": { "paseoTools": { "disabledTools": ["archive_agent"] } } },
        "mcp": { "injectIntoAgents": false }
    })
}

/// Wraps a patch in the `set_daemon_config_request` envelope a client sends.
fn set_request(request_id: &str, config: &Value) -> Value {
    json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": request_id,
            "config": config
        }
    })
}

/// Wraps a `get_daemon_config_request` in the session envelope.
fn get_request(request_id: &str) -> Value {
    json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": request_id }
    })
}

/// The next answer the socket receives, skipping the events a socket is also pushed.
///
/// A push is not an answer to anything, so it must never satisfy a response assertion.
async fn answer(ws: &mut Ws) -> Value {
    loop {
        let message = ws.next_json().await["message"].clone();
        let kind = message["type"].as_str().unwrap_or_default().to_string();
        if kind.ends_with("_response") || kind == "rpc_error" {
            return message;
        }
    }
}

/// `config.json` as the daemon persists it, parsed.
///
/// Comparing parsed values is what proves the file both changed and still parses; a raw string
/// comparison would prove neither.
fn config_on_disk(harness: &Harness) -> Value {
    let path = harness.home.config_path();
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).expect("`config.json` parses")
}

/// When the daemon published the pid record this harness read, as a file modification time.
///
/// A start overwrites the record atomically, so a later mtime is how a test tells a restarted
/// daemon from the one that was stopped.
fn record_mtime(harness: &Harness) -> std::time::SystemTime {
    std::fs::metadata(harness.home.pid_path())
        .expect("a running daemon published a pid record")
        .modified()
        .expect("the pid record has a modification time")
}

/// Asserts a payload is the complete effective configuration, with the patched values and every
/// section the patch never named still present.
fn assert_full_config(config: &Value) {
    assert_eq!(
        config["providers"]["claude"]["paseoTools"]["disabledTools"],
        json!(["archive_agent"])
    );
    assert_eq!(config["mcp"]["injectIntoAgents"], json!(false));
    assert_eq!(config["relay"]["enabled"], json!(false));
    assert_eq!(config["relay"]["requireProtectedSecurity"], json!(false));
    assert!(config["relay"]["endpoint"].is_null(), "config = {config}");
    assert_eq!(config["mcp"]["enabled"], json!(false));
    assert_eq!(config["browserTools"]["enabled"], json!(false));
    assert_eq!(config["metadataGeneration"]["providers"], json!([]));
    assert_eq!(config["autoArchiveAfterMerge"], json!(false));
    assert_eq!(config["enableTerminalAgentHooks"], json!(false));
    assert_eq!(config["appendSystemPrompt"], "");
    assert!(config.get("hostnames").is_none(), "config = {config}");
    assert!(config.get("cors").is_none(), "config = {config}");
}

#[tokio::test]
async fn a_set_request_answers_the_full_effective_config_and_persists_it() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(set_request("cfg-set-1", &example_patch())).await;
    let reply = answer(&mut ws).await;

    assert_eq!(reply["type"], "set_daemon_config_response");
    assert_eq!(reply["payload"]["requestId"], "cfg-set-1");
    let config = reply["payload"]["config"].clone();
    assert_full_config(&config);

    // The answer is the effective configuration, not a patch echo: a read agrees with it.
    ws.send(get_request("cfg-get-1")).await;
    let got = answer(&mut ws).await;
    assert_eq!(got["type"], "get_daemon_config_response");
    assert_eq!(got["payload"]["config"], config);

    // The file holds the change and still parses, and it is the effective config.
    let disk = config_on_disk(&harness);
    assert_eq!(disk["mcp"]["injectIntoAgents"], json!(false));
    assert_eq!(
        disk["providers"]["claude"]["paseoTools"]["disabledTools"],
        json!(["archive_agent"])
    );
    let loaded = DaemonConfig::load(&harness.home.config_path()).expect("the persisted config");
    assert_eq!(
        serde_json::to_value(&loaded).expect("the config serializes"),
        disk
    );
}

#[tokio::test]
async fn a_changed_patch_reaches_every_socket_once_and_a_no_op_reaches_none() {
    let harness = Harness::start().await;
    let mut patcher = harness.connect().await;
    handshake(&mut patcher).await;
    let mut observer = harness.connect().await;
    handshake(&mut observer).await;

    patcher
        .send(set_request("cfg-set-2", &example_patch()))
        .await;

    // A second, independent socket hears exactly one announcement carrying the new config.
    let event = observer.next_json().await["message"].clone();
    assert_eq!(event["type"], "status", "event = {event}");
    assert_eq!(event["payload"]["status"], "daemon_config_changed");
    let announced = event["payload"]["config"].clone();
    assert_full_config(&announced);
    assert!(
        observer
            .try_next_json(Duration::from_millis(300))
            .await
            .is_none(),
        "a socket must hear the change once"
    );

    // The patching socket hears it too, and its answer carries the same configuration.
    let mut answered = None;
    let mut heard = None;
    for _ in 0..2 {
        let message = patcher.next_json().await["message"].clone();
        let kind = message["type"].as_str().unwrap_or_default().to_string();
        match kind.as_str() {
            "set_daemon_config_response" => answered = Some(message),
            "status" => {
                assert_eq!(message["payload"]["status"], "daemon_config_changed");
                heard = Some(message);
            }
            other => panic!("unexpected frame {other}: {message}"),
        }
    }
    let answered = answered.expect("the patching socket gets its answer");
    let heard = heard.expect("the patching socket is pushed the change");
    assert_eq!(heard["payload"]["config"], answered["payload"]["config"]);
    assert_eq!(answered["payload"]["config"], announced);
    assert!(
        patcher
            .try_next_json(Duration::from_millis(300))
            .await
            .is_none(),
        "the patching socket must hear the change once"
    );

    // A patch that changes nothing still answers the full config and announces nothing.
    patcher.send(set_request("cfg-set-3", &json!({}))).await;
    let no_op = patcher.next_json().await["message"].clone();
    assert_eq!(
        no_op["type"], "set_daemon_config_response",
        "a no-op patch must not announce before it answers: {no_op}"
    );
    assert_eq!(no_op["payload"]["config"], announced);
    assert!(
        patcher
            .try_next_json(Duration::from_millis(300))
            .await
            .is_none(),
        "a no-op patch announces nothing on the patching socket"
    );
    assert!(
        observer
            .try_next_json(Duration::from_millis(300))
            .await
            .is_none(),
        "a no-op patch announces nothing on another socket"
    );
}

#[tokio::test]
async fn an_invalid_patch_is_a_handler_error_and_leaves_the_config_alone() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    // A real change first, so "unchanged" describes an existing file rather than a missing one.
    ws.send(set_request("cfg-ok", &example_patch())).await;
    let accepted = answer(&mut ws).await;
    assert_eq!(accepted["type"], "set_daemon_config_response");
    let before = config_on_disk(&harness);

    // A blank `removeProviders` entry is rejected before anything is merged or written.
    ws.send(set_request("cfg-bad", &json!({ "removeProviders": [""] })))
        .await;
    let reply = answer(&mut ws).await;

    assert_eq!(reply["type"], "rpc_error", "reply = {reply}");
    let payload = &reply["payload"];
    assert_eq!(payload["requestId"], "cfg-bad");
    assert_eq!(payload["code"], "handler_error");
    assert_eq!(payload["requestType"], "set_daemon_config_request");
    assert!(
        payload["error"]
            .as_str()
            .is_some_and(|error| error.starts_with("Request failed: invalid daemon config patch")),
        "payload = {payload}"
    );

    assert_eq!(
        config_on_disk(&harness),
        before,
        "a rejected patch must not touch config.json"
    );

    ws.send(get_request("cfg-get-bad")).await;
    let got = answer(&mut ws).await;
    assert_eq!(got["type"], "get_daemon_config_response");
    assert_eq!(
        got["payload"]["config"], accepted["payload"]["config"],
        "memory keeps the last accepted configuration"
    );
}

/// An owned socket filters pushes by event name, so the change must travel under upstream's
/// `status.daemon_config_changed` name and carry the id of the subscription that named it.
#[tokio::test]
async fn an_owned_socket_hears_the_change_under_its_status_event_name() {
    let harness = Harness::start().await;
    let mut patcher = harness.connect().await;
    handshake(&mut patcher).await;

    let mut watcher = harness.connect().await;
    handshake_owned(&mut watcher).await;
    watcher
        .send(json!({
            "type": "session",
            "message": {
                "type": "session.events.set_subscription.request",
                "requestId": "events-1",
                "events": ["status.daemon_config_changed"]
            }
        }))
        .await;
    let subscribed = watcher.next_json().await["message"].clone();
    assert_eq!(
        subscribed["type"],
        json!("session.events.set_subscription.response")
    );
    let subscription_id = subscribed["payload"]["subscriptionId"]
        .as_str()
        .expect("the host names an owned subscription")
        .to_string();

    patcher
        .send(set_request("cfg-owned", &example_patch()))
        .await;
    let answered = answer(&mut patcher).await;
    let expected = answered["payload"]["config"].clone();

    let pushed = watcher.next_json().await["message"].clone();
    assert_eq!(pushed["type"], json!("status"));
    assert_eq!(pushed["payload"]["status"], json!("daemon_config_changed"));
    assert_eq!(pushed["payload"]["subscriptionId"], json!(subscription_id));
    assert_eq!(pushed["payload"]["config"], expected);
}

#[tokio::test]
async fn the_patched_config_survives_a_restart() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    ws.send(set_request("cfg-set-4", &example_patch())).await;
    let accepted = answer(&mut ws).await;
    assert_eq!(accepted["type"], "set_daemon_config_response");
    drop(ws);

    // The pid record is deleted before the replacement starts, so a record older than this
    // moment would mean the assertions below read the stopped daemon's memory, not the disk.
    let stopped_record = record_mtime(&harness);
    let harness = harness.restart().await;
    assert!(
        record_mtime(&harness) > stopped_record,
        "the daemon that answered must be the restarted one"
    );

    // The file is what the new process read, and it still parses.
    assert_eq!(
        config_on_disk(&harness)["providers"]["claude"]["paseoTools"]["disabledTools"],
        json!(["archive_agent"])
    );

    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    ws.send(get_request("cfg-after-restart")).await;
    let got = answer(&mut ws).await;

    assert_eq!(got["type"], "get_daemon_config_response");
    assert_eq!(got["payload"]["requestId"], "cfg-after-restart");
    assert_full_config(&got["payload"]["config"]);
    assert_eq!(got["payload"]["config"], accepted["payload"]["config"]);
}

#[tokio::test]
async fn daemon_config_reports_the_configured_terminal_hook_setting() {
    let config = DaemonConfig {
        enable_terminal_agent_hooks: true,
        ..Default::default()
    };
    let harness = Harness::start_with_config(config).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-hooks" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    assert_eq!(
        frame["message"]["payload"]["config"]["enableTerminalAgentHooks"],
        json!(true)
    );
}

#[tokio::test]
async fn a_terminal_hook_patch_persists_and_is_announced() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(set_request(
        "cfg-hooks-set",
        &json!({ "enableTerminalAgentHooks": true }),
    ))
    .await;

    let reply = answer(&mut ws).await;
    assert_eq!(reply["type"], "set_daemon_config_response");
    assert_eq!(
        reply["payload"]["config"]["enableTerminalAgentHooks"],
        json!(true)
    );
    assert_eq!(
        config_on_disk(&harness)["enableTerminalAgentHooks"],
        json!(true)
    );

    ws.send(get_request("cfg-hooks-get")).await;
    let got = answer(&mut ws).await;
    assert_eq!(
        got["payload"]["config"]["enableTerminalAgentHooks"],
        json!(true)
    );
}
