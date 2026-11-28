//! A stand-in for the `claude` CLI that the integration tests launch instead of the real one.
//!
//! The real binary talks to the Anthropic API with the user's credentials; this one reads the
//! same stream-json lines on stdin and answers with the same shapes, deterministically. Like the
//! real one it writes the conversation to `<CLAUDE_CONFIG_DIR>/projects/<cwd>/<session>.jsonl`,
//! announces the session with a `system/init` line, ends a turn with a `result` line and stays
//! alive until its stdin closes.
//!
//! What the prompt starts with picks the behaviour:
//! - `!slow`: never answers, so a test can cancel it;
//! - `!fail`: ends the turn with an error result;
//! - `!crash`: exits without a result;
//! - `!args`: answers with the command line it was started with;
//! - `!ask`: asks permission to write a file (when started with `--permission-prompt-tool=stdio`),
//!   waits for the answer and reports it;
//! - `!askhang`: asks the same and never goes on;
//! - `!askplan`: asks permission for `ExitPlanMode`, which the daemon refuses on its own;
//! - anything else: answers `echo: <prompt>`.

use std::fmt::Write as _;
use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn encode_cwd(cwd: &str) -> String {
    cwd.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect()
}

fn now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    format!("2026-11-28T00:00:{:02}.000Z", seconds % 60)
}

fn emit(value: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

/// Asks for permission to write a file and describes the answer in one line.
fn ask_permission(lines: &mut impl Iterator<Item = String>, hang: bool, plan: bool) -> String {
    let (tool, input) = if plan {
        ("ExitPlanMode", json!({ "plan": "ship it" }))
    } else {
        (
            "Write",
            json!({ "file_path": "probe.txt", "content": "hello" }),
        )
    };
    emit(&json!({
        "type": "control_request", "request_id": "req-1",
        "request": {
            "subtype": "can_use_tool", "tool_name": tool, "display_name": tool,
            "input": input,
            "description": "probe.txt",
            "permission_suggestions": [{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }],
            "tool_use_id": "tool-1"
        }
    }));
    if hang {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    for line in lines {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message["type"] != "control_response" {
            continue;
        }
        let response = &message["response"];
        let decision = &response["response"];
        let mut report = format!(
            "permission: {} request_id={}",
            decision["behavior"].as_str().unwrap_or("?"),
            response["request_id"].as_str().unwrap_or("?")
        );
        if decision["behavior"] == "allow" {
            let _ = write!(report, " updatedInput={}", decision["updatedInput"]);
            if !decision["updatedPermissions"].is_null() {
                let _ = write!(
                    report,
                    " updatedPermissions={}",
                    decision["updatedPermissions"]
                );
            }
        } else {
            let _ = write!(
                report,
                " message={} interrupt={}",
                decision["message"].as_str().unwrap_or(""),
                decision["interrupt"]
            );
        }
        return report;
    }
    "permission: no answer".to_string()
}

/// Appends the exchange to the transcript Claude Code would have written.
fn write_transcript(session_id: &str, prompt: &str, answer: &str) {
    if let Some(config) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        let cwd = std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        let dir = std::path::Path::new(&config)
            .join("projects")
            .join(encode_cwd(&cwd));
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{session_id}.jsonl")))
        {
            let stamp = now();
            let _ = writeln!(
                file,
                "{}",
                json!({ "type": "user", "uuid": format!("u-{stamp}"), "isSidechain": false,
                        "timestamp": stamp,
                        "message": { "role": "user", "content": [{ "type": "text", "text": prompt }] } })
            );
            let _ = writeln!(
                file,
                "{}",
                json!({ "type": "assistant", "uuid": format!("a-{stamp}"), "isSidechain": false,
                        "timestamp": stamp,
                        "message": { "role": "assistant", "content": [{ "type": "text", "text": answer }] } })
            );
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| {
        args.iter()
            .find_map(|arg| arg.strip_prefix(&format!("{name}=")).map(str::to_string))
    };
    let resumed = flag("--resume");
    let mode = flag("--permission-mode").unwrap_or_default();
    let model = flag("--model").unwrap_or_else(|| "fake-model".to_string());
    let asks = args
        .iter()
        .any(|arg| arg == "--permission-prompt-tool=stdio");
    let session_id = resumed.clone().unwrap_or_else(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        format!("fake-{nanos:x}")
    });

    let stdin = std::io::stdin();
    let mut lines = stdin.lock().lines().map_while(Result::ok);
    let mut prompt = None;
    for line in lines.by_ref() {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message["type"] == "user" {
            prompt = message["message"]["content"][0]["text"]
                .as_str()
                .map(str::to_string);
            break;
        }
    }
    let Some(prompt) = prompt else { return };

    emit(&json!({
        "type": "system", "subtype": "init", "session_id": session_id,
        "permissionMode": mode, "model": model
    }));

    if prompt.starts_with("!crash") {
        std::process::exit(3);
    }
    if prompt.starts_with("!slow") {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    let answer = if prompt.starts_with("!args") {
        format!("args: {}", args.join(" "))
    } else if prompt.starts_with("!ask") {
        if asks {
            ask_permission(
                &mut lines,
                prompt.starts_with("!askhang"),
                prompt.starts_with("!askplan"),
            )
        } else {
            "no permission asked".to_string()
        }
    } else {
        format!("echo: {prompt}")
    };

    write_transcript(&session_id, &prompt, &answer);

    if prompt.starts_with("!fail") {
        emit(&json!({
            "type": "result", "subtype": "success", "is_error": true,
            "result": "the fake turn failed", "session_id": session_id
        }));
    } else {
        emit(&json!({
            "type": "result", "subtype": "success", "is_error": false,
            "result": answer, "session_id": session_id
        }));
    }

    // Stay alive until the daemon closes stdin, as the real CLI does between turns.
    for _ in lines {}
}
