//! A stand-in for `codex app-server` that the integration tests launch instead of the real one.
//!
//! It reads the same newline-delimited JSON requests on stdin and writes the same responses and
//! notifications on stdout, deterministically. The prompt decides the behaviour: `!approve` asks
//! to run a command and waits for the decision, `!fail` ends the turn as failed, `!slow` stays
//! active until `turn/interrupt`, and anything else answers two text chunks and completes.
//!
//! When `FAKE_CODEX_CAPTURE` names a file, every interesting event (argv, `thread/start` and
//! `turn/start` params, each decision, each interrupt) is appended to it as one JSON line, so a
//! test can assert the exact wire content the daemon sent.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// The thread this fake serves.
const THREAD_ID: &str = "thread-1";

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
            "thread/loaded/list" => {
                let data: Vec<Value> = thread.iter().map(|id| json!(id)).collect();
                respond(&message, &json!({ "data": data }));
            }
            "thread/resume" => {
                let id = thread.clone().unwrap_or_else(|| THREAD_ID.to_string());
                respond(&message, &json!({ "thread": { "id": id } }));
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

fn params_of(message: &Value) -> Value {
    message.get("params").cloned().unwrap_or(Value::Null)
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
    } else if prompt.starts_with("!slow") {
        wait_for_interrupt(lines);
    } else {
        say();
        report_usage();
        complete("completed");
    }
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
