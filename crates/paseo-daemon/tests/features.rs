//! `status.server_info` feature flags.
//!
//! A flag is a promise: a client gates on it once at the connection boundary and never
//! re-checks, so `server_info` must not claim an RPC the daemon does not answer.

use serde_json::Value;

mod common;

use common::{hello, Harness};

/// Whether a feature flag is present and set to `true`.
fn claimed(features: &Value, name: &str) -> bool {
    features.get(name).and_then(Value::as_bool).unwrap_or(false)
}

#[tokio::test]
async fn server_info_claims_only_implemented_rpcs() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;

    ws.send(hello(1)).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "status");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["status"], "server_info");

    let features = &payload["features"];
    assert!(
        claimed(features, "daemonStatusRpc"),
        "daemon.get_status is implemented, so the flag is a promise kept; features = {features}"
    );
    assert!(
        !claimed(features, "daemonDiagnostics"),
        "daemonDiagnostics has no RPC behind it; features = {features}"
    );
    assert!(
        claimed(features, "projectList"),
        "projectList is implemented and must stay claimed; features = {features}"
    );
    // Without this flag the client never sends `agent.timeline.set_subscription.request` and
    // waits for the daemon to push every agent's stream, so the stream could never reach it.
    assert!(
        claimed(features, "selectiveAgentTimeline"),
        "the timeline subscription is implemented and must be claimed; features = {features}"
    );
    // Every subscription kind is named by the host and released by id; a client that sees this flag
    // and sends the capability switches to owned mode.
    assert!(
        claimed(features, "ownedSubscriptions"),
        "owned subscriptions are implemented for every kind served; features = {features}"
    );
    // `diffSubscription` makes the client prefer the modern diff protocol, served since M14.
    assert!(
        claimed(features, "diffSubscription"),
        "the modern diff protocol is implemented; features = {features}"
    );
    // Provider-owned children: the descriptor family, the child timeline page and nesting are all
    // answered, so the client's subagent track and child pane are backed by real RPCs.
    for implemented in [
        "providerSubagents",
        "providerSubagentNesting",
        "projectedSubagentTimeline",
    ] {
        assert!(
            claimed(features, implemented),
            "{implemented} is implemented and must be claimed; features = {features}"
        );
    }
    for unimplemented in ["wholeTurnTimeline", "timelineFreshnessCheck"] {
        assert!(
            !claimed(features, unimplemented),
            "{unimplemented} has no implementation behind it; features = {features}"
        );
    }

    drop(ws);
    drop(harness);
}
