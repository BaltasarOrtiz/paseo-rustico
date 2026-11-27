#![forbid(unsafe_code)]
//! Repository automation.
//!
//! `cargo xtask` tasks. Run with `cargo run -p xtask -- <task>`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    match task.as_deref() {
        Some("check") | None => check(),
        Some(other) => {
            eprintln!("unknown task: {other}");
            eprintln!("tasks: check");
            ExitCode::FAILURE
        }
    }
}

fn check() -> ExitCode {
    println!("xtask: nothing to do yet (see guidelines/30-rust-rewrite-plan.md)");
    ExitCode::SUCCESS
}
