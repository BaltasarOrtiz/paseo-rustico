//! `paseo hooks <agent> <event>`: the activity reporter an installed agent hook runs.
//!
//! Upstream's command is two positionals, driven only by the environment, and silent on every
//! failure (`packages/cli/src/commands/hooks.ts:21-116`). It never resolves a Paseo home and never
//! reports an error, because a hook must not break the agent that spawned it.

use std::io::{IsTerminal, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// How long a hook may spend reporting before it gives up.
const BUDGET: Duration = Duration::from_millis(500);

/// How long the one provider that reads stdin waits for it.
const STDIN_BUDGET: Duration = Duration::from_millis(100);

/// The state a provider/event pair reports, in the route's vocabulary.
#[must_use]
pub fn state_for(agent: &str, event: &str) -> Option<&'static str> {
    match agent.to_ascii_lowercase().as_str() {
        "claude" => match event {
            "UserPromptSubmit" => Some("running"),
            "Stop" | "StopFailure" | "SessionEnd" => Some("idle"),
            _ => None,
        },
        "codex" => match event {
            "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => Some("running"),
            "PermissionRequest" => Some("needs-input"),
            "Stop" => Some("idle"),
            _ => None,
        },
        _ => None,
    }
}

/// Claude's `Notification` reports only when it is the idle prompt.
#[must_use]
pub fn notification_state(input: &str) -> Option<&'static str> {
    let value: serde_json::Value = serde_json::from_str(input).ok()?;
    (value.get("notification_type")?.as_str()? == "idle_prompt").then_some("needs-input")
}

/// Whether this pair is the one event that has to read stdin.
fn is_claude_notification(agent: &str, event: &str) -> bool {
    agent.eq_ignore_ascii_case("claude") && event == "Notification"
}

/// Runs one hook report. Every failure is a silent exit 0.
pub fn run(agent: &str, event: &str) {
    // The environment is the gate: without it nothing is read, not even stdin.
    let Some((terminal_id, token, url)) = target() else {
        return;
    };
    let state = if is_claude_notification(agent, event) {
        read_stdin(STDIN_BUDGET).and_then(|input| notification_state(&input))
    } else {
        state_for(agent, event)
    };
    let Some(state) = state else {
        return;
    };
    let body = serde_json::json!({
        "terminalId": terminal_id,
        "token": token,
        "state": state,
    })
    .to_string();
    let _ = post(&url, &body, BUDGET);
}

/// The three values a terminal bakes into the shell, all required and non-empty.
fn target() -> Option<(String, String, String)> {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    Some((
        read("PASEO_TERMINAL_ID")?,
        read("PASEO_ACTIVITY_TOKEN")?,
        read("PASEO_TERMINAL_ACTIVITY_URL")?,
    ))
}

/// Reads stdin at most `budget`, because a terminal's stdin may never close.
fn read_stdin(budget: Duration) -> Option<String> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut input = String::new();
        let _ = std::io::stdin().read_to_string(&mut input);
        let _ = sender.send(input);
    });
    receiver.recv_timeout(budget).ok()
}

/// The parts of the activity URL the reporter needs.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    /// The authority exactly as the client should name it in `Host`.
    host_header: String,
    /// The bare host handed to the resolver.
    host: String,
    /// The port, 80 when the URL omits it.
    port: u16,
    /// The request target, always starting with `/`.
    path: String,
}

/// Parses the loopback HTTP URL a terminal bakes. Anything else is not reportable.
fn parse_target(url: &str) -> Option<Target> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.is_empty() {
        return None;
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let (host, tail) = inner.split_once(']')?;
        let port = tail
            .strip_prefix(':')
            .and_then(|port| port.parse().ok())
            .unwrap_or(80);
        (host.to_string(), port)
    } else if let Some((host, port)) = authority
        .rsplit_once(':')
        .and_then(|(host, port)| port.parse::<u16>().ok().map(|port| (host, port)))
    {
        (host.to_string(), port)
    } else {
        (authority.to_string(), 80)
    };
    Some(Target {
        host_header: authority.to_string(),
        host,
        port,
        path: format!("/{path}"),
    })
}

/// Resolves a host inside the budget, because a name lookup can block on its own.
fn resolve(host: &str, port: u16, budget: Duration) -> Option<SocketAddr> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let host = host.to_string();
    std::thread::spawn(move || {
        let address = (host.as_str(), port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut addresses| addresses.next());
        let _ = sender.send(address);
    });
    receiver.recv_timeout(budget).ok().flatten()
}

/// Posts the report with a hand-written HTTP/1.1 exchange, ignoring the answer.
fn post(url: &str, body: &str, budget: Duration) -> Option<()> {
    let target = parse_target(url)?;
    let deadline = Instant::now() + budget;
    let remaining = deadline.checked_duration_since(Instant::now())?;
    let address = resolve(&target.host, target.port, remaining)?;
    let remaining = deadline.checked_duration_since(Instant::now())?;
    if remaining.is_zero() {
        return None;
    }
    let mut stream = TcpStream::connect_timeout(&address, remaining).ok()?;
    stream.set_write_timeout(Some(remaining)).ok()?;
    stream.set_read_timeout(Some(remaining)).ok()?;
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
        target.path,
        target.host_header,
        body.len(),
        body
    );
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut sink = [0_u8; 256];
    let _ = stream.read(&mut sink);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_events_map_to_upstream_states() {
        assert_eq!(state_for("claude", "UserPromptSubmit"), Some("running"));
        assert_eq!(state_for("Claude", "UserPromptSubmit"), Some("running"));
        for event in ["Stop", "StopFailure", "SessionEnd"] {
            assert_eq!(state_for("claude", event), Some("idle"), "{event}");
        }
        assert_eq!(state_for("claude", "Notification"), None);
        assert_eq!(state_for("claude", "stop"), None);
    }

    #[test]
    fn codex_events_map_to_upstream_states() {
        for event in ["UserPromptSubmit", "PreToolUse", "PostToolUse"] {
            assert_eq!(state_for("codex", event), Some("running"), "{event}");
        }
        assert_eq!(state_for("codex", "PermissionRequest"), Some("needs-input"));
        assert_eq!(state_for("codex", "Stop"), Some("idle"));
    }

    #[test]
    fn an_unknown_provider_or_event_reports_nothing() {
        assert_eq!(state_for("gemini", "Stop"), None);
        assert_eq!(state_for("opencode", "session.status.idle"), None);
        assert_eq!(state_for("claude", "PreToolUse"), None);
    }

    #[test]
    fn only_the_idle_prompt_notification_reports() {
        assert_eq!(
            notification_state(r#"{"notification_type":"idle_prompt"}"#),
            Some("needs-input")
        );
        assert_eq!(
            notification_state(r#"{"notification_type":"permission_request"}"#),
            None
        );
        assert_eq!(notification_state("not json"), None);
        assert_eq!(notification_state("{}"), None);
    }

    #[test]
    fn the_url_parser_handles_both_families_and_rejects_https() {
        let v4 = parse_target("http://127.0.0.1:6767/api/terminal-activity").expect("v4 URL");
        assert_eq!((v4.host.as_str(), v4.port), ("127.0.0.1", 6767));
        assert_eq!(v4.host_header, "127.0.0.1:6767");
        assert_eq!(v4.path, "/api/terminal-activity");

        let v6 = parse_target("http://[::1]:6767/api/terminal-activity").expect("v6 URL");
        assert_eq!((v6.host.as_str(), v6.port), ("::1", 6767));
        assert_eq!(v6.host_header, "[::1]:6767");

        let default_port = parse_target("http://127.0.0.1/x").expect("default port");
        assert_eq!(default_port.port, 80);
        assert_eq!(default_port.path, "/x");

        assert_eq!(parse_target("https://127.0.0.1:6767/x"), None);
        assert_eq!(parse_target("http://"), None);
    }
}
