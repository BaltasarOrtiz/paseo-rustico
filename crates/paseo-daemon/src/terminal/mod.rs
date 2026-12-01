//! Terminals: the PTYs this daemon owns and the JSON surface around them.
//!
//! Upstream keeps PTYs in a detached worker process (guidelines/08-terminal.md:3-27). This daemon
//! runs them in process instead: a restart closes every shell, which the feature document records as
//! a deliberate divergence.

pub mod activity;
mod manager;
mod session;

pub use manager::{is_within, normalize_path, CreateSpec, TerminalEvent, TerminalManager};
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

/// The program, arguments and optional wrapper script a create request runs.
///
/// A `.cmd` or `.bat` target cannot be started by `CreateProcess` directly, so it becomes a generated
/// batch file and `cmd.exe /d /s /c <script>`. The line is built for cmd.exe, not for an argv parser:
/// portable-pty re-quotes every argument with MSVCRT rules, so a hand-quoted line passed as one
/// argument is corrupted again (`windows-command.ts:50-100`).
pub(crate) fn program_and_args(
    spec: &CreateSpec,
    script_dir: &Path,
    id: &str,
) -> Result<(String, Vec<String>, Option<std::path::PathBuf>), TerminalError> {
    let program = spec.command.clone().unwrap_or_else(default_shell);
    let args = spec.args.clone();
    if !cfg!(windows) || !is_command_script(&program) {
        return Ok((program, args, None));
    }
    let line = windows_script_line(&program, &args)?;
    std::fs::create_dir_all(script_dir).map_err(|error| TerminalError::Spawn(error.to_string()))?;
    let path = script_dir.join(format!("{id}.cmd"));
    if path
        .to_string_lossy()
        .chars()
        .any(|character| "&|<>^%!".contains(character))
    {
        return Err(TerminalError::Spawn(
            "the terminal script path carries a cmd.exe metacharacter".to_string(),
        ));
    }
    std::fs::write(&path, format!("@echo off\r\n{line}\r\n"))
        .map_err(|error| TerminalError::Spawn(error.to_string()))?;
    let shell = default_shell();
    let args = vec![
        "/d".to_string(),
        "/s".to_string(),
        "/c".to_string(),
        path.to_string_lossy().into_owned(),
    ];
    Ok((shell, args, Some(path)))
}

/// Whether the program is a batch script `ConPTY` cannot start on its own.
fn is_command_script(program: &str) -> bool {
    let path = Path::new(program);
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    })
}

/// The line a generated batch file runs for one program and its arguments.
///
/// Inside a batch file quotes make `&`, `|`, `<`, `>` and `^` literal and `%%` yields a literal
/// percent. An argument with a double quote cannot be quoted twice safely through `cmd.exe`, so it is
/// refused instead of silently split; upstream escapes it twice for its own `/c` line
/// (`windows-command.ts:50-61`).
fn windows_script_line(program: &str, args: &[String]) -> Result<String, TerminalError> {
    let mut tokens = vec![quote_script_argument(program)?];
    for argument in args {
        tokens.push(quote_script_argument(argument)?);
    }
    Ok(tokens.join(" "))
}

/// Quotes one argument for a batch file line, doubling any percent sign.
fn quote_script_argument(argument: &str) -> Result<String, TerminalError> {
    if argument.contains(['\r', '\n']) {
        return Err(TerminalError::Spawn(
            "cmd.exe cannot pass an argument with a line break".to_string(),
        ));
    }
    if argument.contains('"') {
        return Err(TerminalError::Spawn(
            "cmd.exe cannot pass an argument with a double quote".to_string(),
        ));
    }
    let escaped = argument.replace('%', "%%");
    let needs_quotes = escaped.is_empty()
        || escaped
            .chars()
            .any(|character| character.is_whitespace() || "&|<>^()".contains(character));
    Ok(if needs_quotes {
        format!("\"{escaped}\"")
    } else {
        escaped
    })
}
