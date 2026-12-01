//! The @@paseo hooks@@ contract, driven through the real binary.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_paseo");

/// A listener that accepts one request and answers 204, returning the raw request.
fn one_shot() -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("listener address").port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept the hook");
        let raw = read_request(&mut stream);
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\n\r\n");
        raw
    });
    (
        format!("http://127.0.0.1:{port}/api/terminal-activity"),
        handle,
    )
}

/// Reads one HTTP request, headers and declared body.
fn read_request(stream: &mut std::net::TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("set the read timeout");
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        let read = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        raw.extend_from_slice(&chunk[..read]);
        if let Some(end) = header_end(&raw) {
            let body = body_length(&raw[..end]);
            if raw.len() >= end + 4 + body {
                break;
            }
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|window| window == b"\r\n\r\n")
}

fn body_length(headers: &[u8]) -> usize {
    String::from_utf8_lossy(headers)
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0)
}

/// Runs the binary with a clean activity environment.
fn hook(agent: &str, event: &str, url: Option<&str>, stdin: Option<&str>) -> std::process::Output {
    let mut command = Command::new(BIN);
    command
        .args(["hooks", agent, event])
        .env_remove("PASEO_TERMINAL_ID")
        .env_remove("PASEO_ACTIVITY_TOKEN")
        .env_remove("PASEO_TERMINAL_ACTIVITY_URL")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(url) = url {
        command
            .env("PASEO_TERMINAL_ID", "term_test")
            .env("PASEO_ACTIVITY_TOKEN", "token_test")
            .env("PASEO_TERMINAL_ACTIVITY_URL", url);
    }
    let mut child = command.spawn().expect("spawn the paseo binary");
    if let Some(stdin) = stdin {
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(stdin.as_bytes())
            .expect("write hook input");
    }
    child.wait_with_output().expect("wait for the hook")
}

fn request_body(raw: &str) -> serde_json::Value {
    let end = raw.find("\r\n\r\n").expect("request headers");
    serde_json::from_str(&raw[end + 4..]).expect("the hook body is JSON")
}

/// Whether a listener sees a connection within the budget.
fn sees_connection(
    agent: &str,
    event: &str,
    stdin: Option<&str>,
    budget: Duration,
) -> (bool, bool) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback listener");
    let port = listener.local_addr().expect("listener address").port();
    listener
        .set_nonblocking(true)
        .expect("set nonblocking mode");
    let output = hook(
        agent,
        event,
        Some(&format!("http://127.0.0.1:{port}/api/terminal-activity")),
        stdin,
    );
    let deadline = Instant::now() + budget;
    let mut accepted = false;
    while Instant::now() < deadline {
        match listener.accept() {
            Ok(_) => {
                accepted = true;
                break;
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    (accepted, output.status.success())
}

#[test]
fn a_claude_prompt_submit_reports_running() {
    let (url, server) = one_shot();
    let output = hook("claude", "UserPromptSubmit", Some(&url), None);
    assert!(output.status.success(), "a hook must exit 0");
    let raw = server.join().expect("server thread");
    assert!(
        raw.starts_with("POST /api/terminal-activity HTTP/1.1\r\n"),
        "{raw}"
    );
    assert!(
        raw.to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{raw}"
    );
    let body = request_body(&raw);
    assert_eq!(body["terminalId"], "term_test");
    assert_eq!(body["token"], "token_test");
    assert_eq!(body["state"], "running");
}

#[test]
fn a_claude_stop_reports_idle() {
    let (url, server) = one_shot();
    let output = hook("claude", "Stop", Some(&url), None);
    assert!(output.status.success());
    assert_eq!(
        request_body(&server.join().expect("server"))["state"],
        "idle"
    );
}

#[test]
fn codex_permission_request_reports_needs_input() {
    let (url, server) = one_shot();
    let output = hook("codex", "PermissionRequest", Some(&url), None);
    assert!(output.status.success());
    assert_eq!(
        request_body(&server.join().expect("server"))["state"],
        "needs-input"
    );
}

#[test]
fn a_claude_idle_prompt_notification_reports_needs_input() {
    let (url, server) = one_shot();
    let output = hook(
        "claude",
        "Notification",
        Some(&url),
        Some(r#"{"notification_type":"idle_prompt"}"#),
    );
    assert!(output.status.success());
    assert_eq!(
        request_body(&server.join().expect("server"))["state"],
        "needs-input"
    );
}

#[test]
fn another_claude_notification_reports_nothing() {
    let (accepted, success) = sees_connection(
        "claude",
        "Notification",
        Some(r#"{"notification_type":"permission_request"}"#),
        Duration::from_millis(300),
    );
    assert!(success, "a hook must exit 0 even when it posts nothing");
    assert!(!accepted, "an unrelated notification must not post");
    let (control, _) = sees_connection(
        "claude",
        "UserPromptSubmit",
        None,
        Duration::from_millis(1000),
    );
    assert!(
        control,
        "the control must connect, or the absence proves nothing"
    );
}

#[test]
fn an_unknown_agent_or_event_posts_nothing() {
    for (agent, event) in [("claude", "NoSuchEvent"), ("gemini", "Stop")] {
        let (accepted, success) = sees_connection(agent, event, None, Duration::from_millis(300));
        assert!(success, "{agent}/{event} must exit 0");
        assert!(!accepted, "{agent}/{event} must not post");
    }
    let (control, _) = sees_connection(
        "claude",
        "UserPromptSubmit",
        None,
        Duration::from_millis(1000),
    );
    assert!(
        control,
        "the control must connect, or the absence proves nothing"
    );
}

#[test]
fn a_missing_environment_posts_nothing_and_exits_zero() {
    let output = hook("claude", "Stop", None, None);
    assert!(output.status.success(), "a hook must never fail the agent");
}

#[test]
fn an_unreachable_url_exits_zero_without_hanging() {
    let started = Instant::now();
    let output = hook("claude", "Stop", Some("http://127.0.0.1:9/x"), None);
    assert!(output.status.success());
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the hook must not hang: {:?}",
        started.elapsed()
    );
}

#[test]
fn the_help_names_both_positionals() {
    let output = Command::new(BIN)
        .args(["hooks", "--help"])
        .output()
        .expect("run --help");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("<agent>"), "{text}");
    assert!(text.contains("<event>"), "{text}");
}

#[test]
fn an_empty_environment_variable_posts_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a listener");
    let port = listener.local_addr().expect("address").port();
    listener.set_nonblocking(true).expect("nonblocking");
    let output = Command::new(BIN)
        .args(["hooks", "claude", "Stop"])
        .env("PASEO_TERMINAL_ID", "")
        .env("PASEO_ACTIVITY_TOKEN", "token_test")
        .env(
            "PASEO_TERMINAL_ACTIVITY_URL",
            format!("http://127.0.0.1:{port}/api/terminal-activity"),
        )
        .stdin(Stdio::null())
        .output()
        .expect("run the hook");
    assert!(output.status.success());
    assert!(
        !accepts_within(&listener, Duration::from_millis(300)),
        "an empty variable must not post"
    );
}

#[test]
fn the_hook_needs_no_home() {
    let (url, server) = one_shot();
    let output = Command::new(BIN)
        .args(["hooks", "claude", "Stop"])
        .env_remove("PASEO_HOME")
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .env("PASEO_TERMINAL_ID", "term_test")
        .env("PASEO_ACTIVITY_TOKEN", "token_test")
        .env("PASEO_TERMINAL_ACTIVITY_URL", url)
        .stdin(Stdio::null())
        .output()
        .expect("run the hook");
    assert!(output.status.success());
    assert_eq!(
        request_body(&server.join().expect("server"))["state"],
        "idle"
    );
}

#[test]
fn the_budget_holds_when_a_listener_accepts_and_never_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a listener");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        std::thread::sleep(Duration::from_secs(3));
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
    });

    let started = Instant::now();
    let output = hook(
        "claude",
        "Stop",
        Some(&format!("http://127.0.0.1:{port}/api/terminal-activity")),
        None,
    );
    assert!(output.status.success());
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "the budget must bound a silent peer: {:?}",
        started.elapsed()
    );
}

/// Whether a listener accepts a connection within the budget.
fn accepts_within(listener: &TcpListener, budget: Duration) -> bool {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if listener.accept().is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}
