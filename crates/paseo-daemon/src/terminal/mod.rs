//! Terminals: the PTYs this daemon owns and the JSON surface around them.
//!
//! Upstream keeps PTYs in a detached worker process (guidelines/08-terminal.md:3-27). This daemon
//! runs them in process instead: a restart closes every shell, which the feature document records as
//! a deliberate divergence.

mod manager;
mod session;

pub use manager::{is_within, CreateSpec, TerminalEvent, TerminalManager};
pub use session::{Terminal, TerminalError, DEFAULT_COLS, DEFAULT_ROWS, SCROLLBACK_ROWS};

use std::path::Path;

/// The shell used when a create request names no command.
#[must_use]
pub fn default_shell() -> String {
    if cfg!(windows) {
        std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .unwrap_or_else(|_| "C:\\Windows\\System32\\cmd.exe".to_string())
    } else {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
    }
}

/// The program and arguments a create request runs.
fn program_and_args(spec: &CreateSpec) -> (String, Vec<String>) {
    let program = spec.command.clone().unwrap_or_else(default_shell);
    let args = spec.args.clone();
    if cfg!(windows) && is_command_script(&program) {
        let mut line = quote(&program);
        for argument in &args {
            line.push(' ');
            line.push_str(&quote(argument));
        }
        let shell = default_shell();
        return (
            shell,
            vec!["/d".to_string(), "/s".to_string(), "/c".to_string(), line],
        );
    }
    (program, args)
}

/// Whether the program is a batch script `ConPTY` cannot start on its own.
fn is_command_script(program: &str) -> bool {
    let path = Path::new(program);
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

/// Quotes one token for a cmd.exe command line, doubling embedded quotes.
fn quote(token: &str) -> String {
    if token.is_empty() || token.contains([' ', '\t', '"']) {
        return format!("\"{}\"", token.replace('"', "\"\""));
    }
    token.to_string()
}
