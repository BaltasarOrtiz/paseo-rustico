#![forbid(unsafe_code)]
//! The `paseo` binary.
//!
//! Four jobs today: start the daemon in the foreground, report what the daemon would do with its
//! configuration, report the version, and report terminal activity from an installed agent hook.
//! The full command surface (agents, terminals, workspaces, network, plugins) is described in
//! `guidelines/02-cli.md`.

mod hooks;

use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use paseo_store::{DaemonConfig, PaseoHome};

/// Local-first control plane for AI coding agents.
#[derive(Debug, Parser)]
#[command(name = "paseo", version, about, long_about = None)]
struct Cli {
    /// Override the state directory. Beats `PASEO_HOME`.
    #[arg(long, global = true, value_name = "DIR")]
    home: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run and inspect the local daemon.
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Inspect the effective configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Record agent hook activity.
    Hooks {
        /// Agent hook source.
        #[arg(value_name = "agent")]
        agent: String,
        /// Agent hook event.
        #[arg(value_name = "event")]
        event: String,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonAction {
    /// Run the daemon in the foreground.
    Run {
        /// Listen target, e.g. `127.0.0.1:6767`.
        #[arg(long, value_name = "ADDR")]
        listen: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigAction {
    /// Print the effective configuration as JSON.
    Show,
}

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // A hook is driven only by the environment: it must not need a home, and it must never fail.
    if let Command::Hooks { agent, event } = &cli.command {
        hooks::run(agent, event);
        return Ok(());
    }

    let home = resolve_home(cli.home.as_deref())?;
    match cli.command {
        Command::Hooks { .. } => Ok(()),
        Command::Daemon { action } => match action {
            DaemonAction::Run { listen } => {
                let config = DaemonConfig::load(&home.config_path())
                    .with_context(|| format!("cannot load {}", home.config_path().display()))?;
                paseo_daemon::server::run_with_codex(
                    paseo_daemon::RunOptions {
                        home,
                        config,
                        listen,
                        password: std::env::var("PASEO_PASSWORD")
                            .ok()
                            .filter(|value| !value.is_empty()),
                        claude_config_dir: None,
                        claude_binary: std::env::var_os("PASEO_CLAUDE_BINARY")
                            .filter(|value| !value.is_empty())
                            .map(std::path::PathBuf::from),
                    },
                    std::env::var_os("PASEO_CODEX_BINARY")
                        .filter(|value| !value.is_empty())
                        .map(std::path::PathBuf::from),
                )
                .await
            }
        },
        Command::Config { action } => match action {
            ConfigAction::Show => {
                let config = DaemonConfig::load(&home.config_path())
                    .with_context(|| format!("cannot load {}", home.config_path().display()))?;
                println!("{}", serde_json::to_string_pretty(&config)?);
                Ok(())
            }
        },
    }
}

fn resolve_home(override_value: Option<&str>) -> anyhow::Result<PaseoHome> {
    match override_value {
        Some(path) => Ok(PaseoHome::at(path)),
        None => PaseoHome::resolve().context("cannot determine the Paseo home directory"),
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;

    let filter = EnvFilter::try_from_env("PASEO_LOG_LEVEL")
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap_or_else(|_| EnvFilter::new("info"));

    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}
