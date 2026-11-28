//! `workspace.label.list.request` reads the catalog file and nothing else.

mod common;

use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

async fn list(ws: &mut Ws, extra: Value) -> Value {
    let mut message = json!({ "type": "workspace.label.list.request", "requestId": "lab-1" });
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            message[key] = value;
        }
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "workspace.label.list.response",
        "expected a label list, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], "lab-1");
    frame["message"]["payload"].clone()
}

async fn connect(catalog: Option<&str>) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    if let Some(catalog) = catalog {
        let path = home.projects_path();
        let dir = path.parent().expect("a projects directory");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("workspace-labels.json"), catalog).unwrap();
    }
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

#[tokio::test]
async fn no_catalog_is_an_empty_snapshot() {
    let (_harness, mut ws) = connect(None).await;
    let payload = list(&mut ws, json!({})).await;

    assert_eq!(payload["labels"], json!([]));
    assert_eq!(payload["sync"]["mode"], "snapshot");
    assert_eq!(payload["sync"]["headSeq"], 0);
    assert_eq!(payload["sync"]["removals"], json!([]));
    assert!(payload["sync"]["generation"]
        .as_str()
        .is_some_and(|g| !g.is_empty()));
    assert!(payload.get("subscriptionId").is_none());
}

#[tokio::test]
async fn the_catalog_is_served_and_bad_colors_are_dropped() {
    let (_harness, mut ws) = connect(Some(
        r#"[{"name":"Important","color":"red"},{"name":"Odd","color":"chartreuse"},{"name":"Later","color":"sky"}]"#,
    ))
    .await;
    let payload = list(&mut ws, json!({})).await;

    assert_eq!(
        payload["labels"],
        json!([{"name":"Important","color":"red"},{"name":"Later","color":"sky"}])
    );
}

#[tokio::test]
async fn a_corrupt_catalog_is_an_empty_one() {
    let (_harness, mut ws) = connect(Some("{ not json")).await;
    let payload = list(&mut ws, json!({})).await;
    assert_eq!(payload["labels"], json!([]));
}

#[tokio::test]
async fn subscribing_echoes_an_id_and_the_generation_is_stable() {
    let (_harness, mut ws) = connect(None).await;
    let first = list(
        &mut ws,
        json!({ "subscribe": { "subscriptionId": "lab-sub" } }),
    )
    .await;
    assert_eq!(first["subscriptionId"], "lab-sub");

    let generated = list(&mut ws, json!({ "subscribe": {} })).await;
    assert!(generated["subscriptionId"]
        .as_str()
        .is_some_and(|id| id.starts_with("labels-")));
    assert_eq!(first["sync"]["generation"], generated["sync"]["generation"]);
}
