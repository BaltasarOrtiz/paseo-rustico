//! A stand-in for `codex app-server` that the integration tests launch instead of the real one.
//!
//! It reads the same newline-delimited JSON requests on stdin and writes the same responses and
//! notifications on stdout, deterministically. The prompt decides the behaviour: `!approve` asks
//! to run a command and waits for the decision, `!fail` ends the turn as failed, `!children`
//! spawns a child, reports its activity and one row of its conversation, `!slow` stays active
//! until `turn/interrupt`, and anything else answers two text chunks and completes.
//!
//! When `FAKE_CODEX_CAPTURE` names a file, every interesting event (argv, `thread/start` and
//! `turn/start` params, each decision, each interrupt) is appended to it as one JSON line, so a
//! test can assert the exact wire content the daemon sent.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// The thread this fake serves.
const THREAD_ID: &str = "thread-1";

/// The child thread the subagent fixtures spawn.
const CHILD_THREAD_ID: &str = "child-h1";

/// The turn this fake runs.
const TURN_ID: &str = "turn-1";

/// The id the fake uses for its command-approval request.
const APPROVAL_REQUEST: u64 = 900;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    capture("argv", json!({ "args": args }));
    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines().map_while(Result::ok);
    serve(&mut lines);
}

/// Answers requests and notifications until stdin closes.
fn serve(lines: &mut impl Iterator<Item = String>) {
    let mut thread: Option<String> = None;
    while let Some(line) = lines.next() {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            capture_decision(&message);
            continue;
        };
        match method {
            "initialize" => respond(&message, &json!({ "userAgent": "codex/0.150.0" })),
            "initialized" => {}
            "model/list" => respond(&message, &model_list()),
            "thread/start" => {
                capture("thread_start", json!({ "params": params_of(&message) }));
                thread = Some(THREAD_ID.to_string());
                respond(&message, &json!({ "thread": { "id": THREAD_ID } }));
            }
            "thread/read" => handle_thread_read(&message),
            "thread/fork" => {
                capture("thread_fork", json!({ "params": params_of(&message) }));
                thread = Some("thread-2".to_string());
                respond(
                    &message,
                    &json!({ "thread": { "id": "thread-2", "forkedFromId": THREAD_ID } }),
                );
            }
            "thread/items/list" => handle_items_list(&message),
            "thread/loaded/list" => {
                let data: Vec<Value> = thread.iter().map(|id| json!(id)).collect();
                respond(&message, &json!({ "data": data }));
            }
            "thread/resume" => {
                if archive_marker().exists() {
                    // The daemon is expected to unarchive and retry, like upstream.
                    emit(&json!({
                        "id": message.get("id").cloned().unwrap_or(Value::Null),
                        "error": {
                            "code": -32600,
                            "message": format!(
                                "session {THREAD_ID} is archived. Run `codex unarchive {THREAD_ID}` to restore it."
                            )
                        }
                    }));
                    continue;
                }
                let id = thread.clone().unwrap_or_else(|| THREAD_ID.to_string());
                respond(&message, &json!({ "thread": { "id": id } }));
            }
            "thread/archive" | "thread/unarchive" => {
                capture(
                    "thread_archive",
                    json!({
                        "method": method,
                        "params": params_of(&message)
                    }),
                );
                if method == "thread/archive" {
                    let _ = std::fs::write(archive_marker(), b"1");
                } else {
                    let _ = std::fs::remove_file(archive_marker());
                }
                respond(&message, &json!({}));
            }
            "turn/start" => handle_turn(lines, &message),
            "turn/interrupt" => {
                capture("interrupt", json!({ "params": params_of(&message) }));
                respond(&message, &json!({}));
                complete("interrupted");
            }
            _ => respond(&message, &json!({})),
        }
    }
}

/// Where this fake remembers that the thread is archived, shared by every child it starts.
fn archive_marker() -> std::path::PathBuf {
    let base = std::env::var_os("FAKE_CODEX_CAPTURE").map_or_else(
        || std::env::temp_dir().join("fake-codex"),
        std::path::PathBuf::from,
    );
    base.with_extension("archived")
}

fn params_of(message: &Value) -> Value {
    message.get("params").cloned().unwrap_or(Value::Null)
}

/// The items of one thread this fake reports, in order. A forked thread holds the first two.
fn history_items(thread_id: &str) -> Vec<Value> {
    // A spawned child has a thread of its own, so a loaded agent can replay it
    // (`codex-app-server-agent.ts:4496-4570`).
    if std::env::var("FAKE_CODEX_HISTORY_SUBAGENTS").as_deref() == Ok("1")
        && thread_id == CHILD_THREAD_ID
    {
        return vec![json!({
            "type": "agentMessage",
            "id": "msg-ch1",
            "text": "the child from history"
        })];
    }
    let all = vec![
        json!({
            "type": "userMessage",
            "id": "user-h1",
            "content": [{ "type": "text", "text": "first prompt" }]
        }),
        json!({ "type": "reasoning", "id": "reason-h1", "summary": ["thinking"] }),
        json!({
            "type": "commandExecution",
            "id": "call-h1",
            "command": "ls",
            "status": "completed",
            "aggregatedOutput": "file"
        }),
        json!({ "type": "agentMessage", "id": "msg-h1", "text": "first answer" }),
    ];
    let mut all = all;
    if std::env::var("FAKE_CODEX_HISTORY_IMAGES").as_deref() == Ok("1") {
        all.push(json!({ "type": "ImageView", "id": "img-h1", "path": "/tmp/paseo image.png" }));
        all.push(json!({
            "type": "ImageGeneration",
            "id": "img-h2",
            "savedPath": "/tmp/generated.png"
        }));
    }
    if std::env::var("FAKE_CODEX_HISTORY_SUBAGENTS").as_deref() == Ok("1") {
        all.push(json!({
            "type": "CollabAgentToolCall",
            "id": "collab-h1",
            "prompt": "investigate",
            "tool": "spawnAgent",
            "receiverThreadIds": [CHILD_THREAD_ID],
            "agentsStates": { (CHILD_THREAD_ID): { "status": "completed" } }
        }));
        all.push(json!({
            "type": "SubAgentActivity",
            "id": "act-h1",
            "kind": "started",
            "agentThreadId": CHILD_THREAD_ID,
            "agentPath": "/root/research"
        }));
    }
    if thread_id != "thread-2" {
        return all;
    }
    if std::env::var("FAKE_CODEX_EMPTY_FORK").as_deref() == Ok("1") {
        return Vec::new();
    }
    all[..2].to_vec()
}

/// Blocks the read until a test releases it, so a slow provider read is observable.
///
/// `FAKE_CODEX_HOLD_HISTORY` names a directory. The fake holds the read only once the test writes
/// `arm` there, then writes `started` and waits for `release`. The variable is read when the process
/// starts, so a test sets it before the child is launched and arms it later.
fn hold_if_asked() {
    let Ok(dir) = std::env::var("FAKE_CODEX_HOLD_HISTORY") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    if !dir.join("arm").exists() {
        return;
    }
    let _ = std::fs::write(dir.join("started"), b"1");
    let release = dir.join("release");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !release.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Serves a legacy thread whole, or only its mode, the way the app-server does.
fn handle_thread_read(request: &Value) {
    let params = params_of(request);
    capture("thread_read", json!({ "params": params.clone() }));
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or(THREAD_ID);
    if params.get("includeTurns").and_then(Value::as_bool) == Some(true) {
        hold_if_asked();
        respond(
            request,
            &json!({ "thread": { "turns": [{
                "id": "turn-h1",
                "startedAt": "2026-01-02T03:04:05Z",
                "completedAt": "2026-01-02T03:04:06Z",
                "items": history_items(thread_id)
            }] } }),
        );
        return;
    }
    let paginated = std::env::var("FAKE_CODEX_HISTORY_MODE").as_deref() == Ok("paginated");
    let thread = if paginated {
        json!({ "historyMode": "paginated" })
    } else {
        json!({})
    };
    respond(request, &json!({ "thread": thread }));
}

/// Serves the paginated thread in two pages, so the daemon has to follow the cursor.
fn handle_items_list(request: &Value) {
    let params = params_of(request);
    capture("thread_items_list", json!({ "params": params.clone() }));
    let thread_id = params
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or(THREAD_ID);
    let items = history_items(thread_id);
    let second = params.get("cursor").and_then(Value::as_str) == Some("page-2");
    let (rows, next) = if second {
        (items[2..].to_vec(), Value::Null)
    } else {
        (items[..2].to_vec(), json!("page-2"))
    };
    let data: Vec<Value> = rows
        .into_iter()
        .map(|item| {
            json!({
                "turnId": "turn-h1",
                "item": item,
                "startedAtMs": 1000,
                "completedAtMs": 2000
            })
        })
        .collect();
    respond(request, &json!({ "data": data, "nextCursor": next }));
}

fn model_list() -> Value {
    json!({ "data": [{
        "id": "gpt-5.4",
        "displayName": "gpt-5.4",
        "description": "Frontier model",
        "isDefault": true,
        "defaultReasoningEffort": "high",
        "supportedReasoningEfforts": [
            { "reasoningEffort": "low", "description": "Fast" },
            { "reasoningEffort": "high", "description": "Thorough" }
        ]
    }] })
}

fn prompt_of(params: &Value) -> String {
    params
        .pointer("/input/0/text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Acknowledges the turn, then plays the behaviour the prompt asked for.
fn handle_turn(lines: &mut impl Iterator<Item = String>, request: &Value) {
    let params = params_of(request);
    capture("turn_start", json!({ "params": params.clone() }));
    respond(request, &json!({ "turn": { "id": TURN_ID } }));
    notify(
        "turn/started",
        &json!({ "threadId": THREAD_ID, "turn": { "id": TURN_ID } }),
    );
    let prompt = prompt_of(&params);
    if prompt.starts_with("!approve") {
        if ask_command_approval(lines) {
            say();
            report_usage();
            complete("completed");
        } else {
            complete("interrupted");
        }
    } else if prompt.starts_with("!fail") {
        notify(
            "turn/completed",
            &json!({
                "threadId": THREAD_ID,
                "turn": { "status": "failed", "error": { "message": "the fake turn failed" } }
            }),
        );
    } else if prompt.starts_with("!warn") {
        notify(
            "warning",
            &json!({ "threadId": THREAD_ID, "message": "careful" }),
        );
        complete("completed");
    } else if prompt.starts_with("!compact") {
        notify(
            "item/completed",
            &json!({ "item": { "type": "contextCompaction", "id": "cmp-1" } }),
        );
        notify(
            "thread/compacted",
            &json!({ "threadId": THREAD_ID, "turnId": TURN_ID }),
        );
        complete("completed");
    } else if prompt.starts_with("!subagent") {
        notify(
            "item/completed",
            &json!({ "item": {
                "type": "collabAgentToolCall",
                "id": "collab-1",
                "prompt": "investigate",
                "tool": "spawnAgent",
                "agentsStates": { "child-1": { "status": "completed" } }
            } }),
        );
        complete("completed");
    } else if prompt.starts_with("!children") {
        spawn_children();
        complete("completed");
    } else if prompt.starts_with("!image") {
        notify(
            "item/completed",
            &json!({ "item": { "type": "ImageView", "id": "img-1", "path": "/tmp/paseo image.png" } }),
        );
        complete("completed");
    } else if prompt.starts_with("!slow") {
        wait_for_interrupt(lines);
    } else {
        say();
        report_usage();
        complete("completed");
    }
}

/// Plays a root spawn, the child's activity, a nested spawn emitted by that child and one row of
/// the child's own conversation, so the provider-subagent family has something to project.
fn spawn_children() {
    notify(
        "item/completed",
        &json!({
            "threadId": THREAD_ID,
            "item": {
                "type": "collabAgentToolCall",
                "id": "collab-c1",
                "prompt": "investigate the child",
                "tool": "spawnAgent",
                "receiverThreadIds": ["child-1"],
                "agentsStates": { "child-1": { "status": "running" } }
            }
        }),
    );
    notify(
        "item/completed",
        &json!({
            "threadId": THREAD_ID,
            "item": {
                "type": "subAgentActivity",
                "id": "act-c1",
                "kind": "started",
                "agentThreadId": "child-1",
                "agentPath": "/root/research"
            }
        }),
    );
    notify(
        "item/completed",
        &json!({
            "threadId": "child-1",
            "item": {
                "type": "collabAgentToolCall",
                "id": "collab-c2",
                "prompt": "deep dive",
                "tool": "spawnAgent",
                "receiverThreadIds": ["child-2"],
                "agentsStates": { "child-2": { "status": "running" } }
            }
        }),
    );
    notify(
        "item/completed",
        &json!({
            "threadId": "child-1",
            "item": { "type": "agentMessage", "id": "msg-c1", "text": "the child found it" }
        }),
    );
    notify(
        "turn/completed",
        &json!({ "threadId": "child-1", "turn": { "status": "completed" } }),
    );
}

fn say() {
    for chunk in ["Hello", " world"] {
        notify(
            "item/agentMessage/delta",
            &json!({ "itemId": "msg-1", "delta": chunk }),
        );
    }
    notify(
        "item/completed",
        &json!({ "item": { "type": "agentMessage", "id": "msg-1", "text": "Hello world" } }),
    );
}

fn report_usage() {
    notify(
        "thread/tokenUsage/updated",
        &json!({
            "threadId": THREAD_ID,
            "tokenUsage": {
                "last": { "inputTokens": 10, "outputTokens": 5, "total_tokens": 15 },
                "model_context_window": 400_000
            }
        }),
    );
}

fn complete(status: &str) {
    notify(
        "turn/completed",
        &json!({ "threadId": THREAD_ID, "turn": { "status": status } }),
    );
}

/// Asks for a command approval and waits for its answer; `false` when an interrupt ends it.
fn ask_command_approval(lines: &mut impl Iterator<Item = String>) -> bool {
    emit(&json!({
        "id": APPROVAL_REQUEST,
        "method": "item/commandExecution/requestApproval",
        "params": {
            "itemId": "item-approve",
            "threadId": THREAD_ID,
            "turnId": TURN_ID,
            "command": "rm -rf build",
            "cwd": "/tmp/project",
            "reason": "clear the build directory"
        }
    }));
    for line in lines.by_ref() {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method").and_then(Value::as_str) == Some("turn/interrupt") {
            capture("interrupt", json!({ "params": params_of(&message) }));
            respond(&message, &json!({}));
            return false;
        }
        if message.get("id").and_then(Value::as_u64) != Some(APPROVAL_REQUEST) {
            continue;
        }
        capture_decision(&message);
        return true;
    }
    false
}

fn wait_for_interrupt(lines: &mut impl Iterator<Item = String>) {
    for line in lines.by_ref() {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("method").and_then(Value::as_str) != Some("turn/interrupt") {
            continue;
        }
        capture("interrupt", json!({ "params": params_of(&message) }));
        respond(&message, &json!({}));
        complete("interrupted");
        return;
    }
}

fn respond(request: &Value, result: &Value) {
    emit(&json!({
        "id": request.get("id").cloned().unwrap_or(Value::Null),
        "result": result
    }));
}

fn notify(method: &str, params: &Value) {
    emit(&json!({ "method": method, "params": params }));
}

fn emit(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Appends one event to the capture file, when the environment names one.
fn capture(event: &str, fields: Value) {
    let Some(path) = std::env::var_os("FAKE_CODEX_CAPTURE") else {
        return;
    };
    let mut row = serde_json::Map::new();
    row.insert("event".to_string(), json!(event));
    if let Value::Object(fields) = fields {
        row.extend(fields);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let line = Value::Object(row);
    let _ = writeln!(file, "{line}");
}

fn capture_decision(message: &Value) {
    let Some(id) = message.get("id").and_then(Value::as_u64) else {
        return;
    };
    capture(
        "decision",
        json!({
            "requestId": id,
            "result": message.get("result").cloned().unwrap_or(Value::Null)
        }),
    );
}
