//! The providers this daemon can drive. Only Claude Code, launched as a subprocess.

use std::path::{Path, PathBuf};

use paseo_proto::providers::{
    GetProvidersSnapshotRequest, GetProvidersSnapshotResponse, ProviderEntry, ProviderMode,
    ProviderModel, ProviderStatus, ProvidersSnapshotPayload, ThinkingOption,
};

/// The provider id of Claude Code.
pub const CLAUDE: &str = "claude";

/// The permission modes Claude Code takes, in the order the composer lists them.
///
/// `auto` is fourth, where upstream's own catalog puts it. It is advertised because it was verified
/// against the installed CLI, not assumed: `--permission-mode=auto` runs a turn to completion on this
/// account.
pub const CLAUDE_MODES: [&str; 5] = [
    "plan",
    "default",
    "acceptEdits",
    "auto",
    "bypassPermissions",
];

/// The mode a new Claude agent starts in: every tool that needs permission asks.
pub const CLAUDE_DEFAULT_MODE: &str = "default";

/// The thinking levels Claude Code takes, in the order the composer lists them, with the label it
/// shows and whether it is the model's default.
///
/// One source of truth: the providers snapshot offers these and `set_agent_thinking_request`
/// accepts exactly these.
pub const CLAUDE_THINKING_LEVELS: [(&str, &str, bool); 5] = [
    ("low", "Low", false),
    ("medium", "Medium", true),
    ("high", "High", false),
    ("xhigh", "Extra High", false),
    ("max", "Max", false),
];

/// The ids of [`CLAUDE_THINKING_LEVELS`], for validating a request and for writing the error that
/// lists what is accepted.
pub fn claude_thinking_option_ids() -> Vec<&'static str> {
    CLAUDE_THINKING_LEVELS
        .iter()
        .map(|(id, _, _)| *id)
        .collect()
}

/// Finds the `claude` executable: the configured path if there is one, else the first match on
/// `PATH`. `None` when it is not there.
#[must_use]
pub fn find_claude(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return path.is_file().then(|| path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    // Windows installs `claude.exe`; a script install can be `.cmd`.
    let names: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude"]
    } else {
        &["claude"]
    };
    std::env::split_paths(&path_var)
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
}

fn mode(
    id: &str,
    label: &str,
    icon: &str,
    color_tier: &str,
    description: Option<&str>,
) -> ProviderMode {
    ProviderMode {
        id: id.to_string(),
        label: label.to_string(),
        description: description.map(ToString::to_string),
        icon: icon.to_string(),
        color_tier: color_tier.to_string(),
    }
}

/// The permission modes a Claude agent offers, in the order the composer lists them.
///
/// One source of truth for both catalogs: the providers snapshot and every Claude agent's
/// `availableModes`, which is where the app's mode control reads from.
#[must_use]
pub fn claude_modes() -> Vec<ProviderMode> {
    vec![
        mode("plan", "Plan Mode", "ShieldEllipsis", "planning", None),
        mode("default", "Always Ask", "Shield", "safe", None),
        mode(
            "acceptEdits",
            "Accept File Edits",
            "ShieldPlus",
            "moderate",
            None,
        ),
        mode(
            "auto",
            "Auto mode",
            "ShieldCheck",
            "moderate",
            Some("Uses a model classifier to review permission prompts automatically"),
        ),
        mode(
            "bypassPermissions",
            "Bypass",
            "ShieldOff",
            "dangerous",
            None,
        ),
    ]
}

fn model(id: &str, label: &str, is_default: bool) -> ProviderModel {
    let thinking_options = CLAUDE_THINKING_LEVELS
        .iter()
        .map(|(option_id, option_label, option_default)| ThinkingOption {
            id: (*option_id).to_string(),
            label: (*option_label).to_string(),
            is_default: *option_default,
        })
        .collect();
    ProviderModel {
        provider: CLAUDE.to_string(),
        id: id.to_string(),
        label: label.to_string(),
        description: label.to_string(),
        is_default,
        context_window_max_tokens: 1_000_000,
        thinking_options,
        default_thinking_option_id: "medium".to_string(),
    }
}

/// The Claude entry. `ready` only when the executable can be found.
#[must_use]
pub fn claude_entry(binary: Option<&Path>) -> ProviderEntry {
    let found = find_claude(binary);
    let (status, error) = match &found {
        Some(_) => (ProviderStatus::Ready, None),
        None => (
            ProviderStatus::Unavailable,
            Some(match binary {
                Some(path) => format!("the claude executable {} does not exist", path.display()),
                None => "the claude executable was not found on PATH".to_string(),
            }),
        ),
    };
    ProviderEntry {
        provider: CLAUDE.to_string(),
        status,
        enabled: true,
        error,
        label: "Claude".to_string(),
        description: "Anthropic's Claude Code, launched from the claude executable".to_string(),
        default_mode_id: Some(CLAUDE_DEFAULT_MODE.to_string()),
        modes: claude_modes(),
        models: vec![
            model("claude-sonnet-5-5", "Sonnet 5.5", true),
            model("claude-opus-5-5", "Opus 5.5", false),
            model("claude-fable-5-2", "Fable 5.2", false),
            model("claude-haiku-4-5", "Haiku 4.5", false),
        ],
    }
}

/// Answers one `get_providers_snapshot_request`.
#[must_use]
pub fn snapshot(
    request: &GetProvidersSnapshotRequest,
    binary: Option<&Path>,
    generated_at: String,
) -> GetProvidersSnapshotResponse {
    GetProvidersSnapshotResponse {
        payload: ProvidersSnapshotPayload {
            request_id: request.request_id.clone(),
            cwd: request.cwd.clone(),
            entries: vec![claude_entry(binary)],
            generated_at,
        },
    }
}

/// The snapshot as the message that answers the request.
#[must_use]
pub fn snapshot_message(
    request: &GetProvidersSnapshotRequest,
    binary: Option<&Path>,
) -> paseo_proto::session::SessionMessage {
    use paseo_proto::session::{KnownMessage, SessionMessage};
    SessionMessage::Known(KnownMessage::GetProvidersSnapshotResponse(Box::new(
        snapshot(request, binary, crate::state::now_rfc3339()),
    )))
}
