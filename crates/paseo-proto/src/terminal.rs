//! Terminal shell RPCs.
//!
//! Terminals are PTY-backed shells owned by the daemon. Their bytes never travel as JSON: the
//! client attaches with `subscribe_terminal_request`, learns a slot, and then exchanges
//! `[opcode][slot][payload]` frames (`crate::binary`). Everything else here is the JSON side: the
//! directory of terminals, the create/kill/capture/rename requests, and the stream attach answer.

use serde::{Deserialize, Serialize};

/// A terminal's activity state, as the directory reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalActivityState {
    /// Nothing is running.
    Idle,
    /// An agent is working.
    Working,
    /// The terminal wants the human.
    Attention,
}

/// Why a terminal wants the human.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAttentionReason {
    /// A turn or command finished.
    Finished,
    /// Someone is being asked for input.
    NeedsInput,
}

/// One terminal's activity (`TerminalActivitySchema`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalActivity {
    /// The current state.
    pub state: TerminalActivityState,
    /// Why it wants the human, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_reason: Option<TerminalAttentionReason>,
    /// When the state last changed, epoch milliseconds.
    pub changed_at: i64,
}

/// One terminal as the directory and the list report it.
///
/// `isScript` from the upstream schema is not modelled: this daemon runs no scripts in a terminal.
/// `activity` is absent while the terminal's activity is unknown, the way upstream's `null` is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    /// The terminal id the client uses in every later request.
    pub id: String,
    /// The display name.
    pub name: String,
    /// The directory the shell runs in.
    pub cwd: String,
    /// The workspace that owns the terminal, when it belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The title the shell reported, when it reported one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When the terminal was created, RFC-3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// What the terminal is doing, absent while unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<TerminalActivity>,
}

/// A PTY viewport size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSize {
    /// Rows.
    pub rows: u16,
    /// Columns.
    pub cols: u16,
}

/// `list_terminals_request`.
///
/// Only `requestId`, `cwd` and `workspaceId` are read; anything else is tolerated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTerminalsRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Directory whose terminals are requested; echoed back when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Workspace whose terminals are requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// `list_terminals_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListTerminalsResponse {
    /// The response body.
    pub payload: ListTerminalsPayload,
}

/// The body of a `list_terminals_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTerminalsPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the requested directory, omitted when the request did not carry one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The terminals that match, each carrying its own `cwd`.
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
}

impl ListTerminalsResponse {
    /// Builds an answer with no terminals, echoing `cwd` when present.
    #[must_use]
    pub fn empty(request_id: impl Into<String>, cwd: Option<String>) -> Self {
        Self::new(request_id, cwd, Vec::new())
    }

    /// Builds one answer, echoing `cwd` when present.
    #[must_use]
    pub fn new(
        request_id: impl Into<String>,
        cwd: Option<String>,
        terminals: Vec<TerminalInfo>,
    ) -> Self {
        Self {
            payload: ListTerminalsPayload {
                request_id: request_id.into(),
                cwd,
                terminals,
            },
        }
    }
}

/// `subscribe_terminals_request`: the directory of terminals for one scope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTerminalsRequest {
    /// Correlates the first snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The root to watch. Absent watches every terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The workspace to watch. Absent watches every workspace under `cwd`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// `unsubscribe_terminals_request`: releases one directory subscription. It carries no request id
/// and is never answered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeTerminalsRequest {
    /// The root the released subscription watched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The workspace the released subscription watched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// `terminals_changed`: the whole directory for one subscription.
///
/// It is the reply to `subscribe_terminals_request` (with the request id) and the push for every later
/// change (without one). The client replaces its cache with `terminals`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalsChanged {
    /// The push body.
    pub payload: TerminalsChangedPayload,
}

/// The body of a `terminals_changed`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalsChangedPayload {
    /// The owned subscription this push is tagged with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Present only on the reply to the subscribing request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Echo of the subscription's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Echo of the subscription's root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The whole matching directory.
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
}

/// `create_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTerminalRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Where the shell runs. Must be absolute.
    pub cwd: String,
    /// The owning workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// A display name. Absent means `Terminal N`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Agent-backed terminals are refused, as upstream refuses them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// The program to run instead of the default shell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments for `command`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    /// The initial viewport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<TerminalSize>,
}

/// `create_terminal_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateTerminalResponse {
    /// The response body.
    pub payload: CreateTerminalPayload,
}

/// The body of a `create_terminal_response`.
///
/// Both `terminal` and `error` are always present on the wire: one is `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTerminalPayload {
    /// The created terminal, or `null`.
    pub terminal: Option<TerminalInfo>,
    /// The failure, or `null`.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// How much screen a fresh attachment receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestoreMode {
    /// Only output produced after the attach.
    Live,
    /// The screen plus a bounded history window.
    VisibleSnapshot,
    /// The screen plus all retained history.
    FullSnapshot,
}

/// `subscribe_terminal_request.restore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalRestore {
    /// The restore mode.
    pub mode: RestoreMode,
    /// History lines to include for the snapshot modes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scrollback_lines: Option<u32>,
    /// The size a legacy client claims while attaching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<TerminalSize>,
}

/// `subscribe_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTerminalRequest {
    /// The terminal to attach to.
    pub terminal_id: String,
    /// Correlates the response.
    pub request_id: String,
    /// How much screen to restore before the live tail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<TerminalRestore>,
}

/// `subscribe_terminal_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscribeTerminalResponse {
    /// The response body.
    pub payload: SubscribeTerminalPayload,
}

/// The body of a `subscribe_terminal_response`.
///
/// A success carries `slot` and `subscriptionId` with `error: null`; a failure carries only
/// `error`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeTerminalPayload {
    /// The terminal that was asked for.
    pub terminal_id: String,
    /// The slot its frames carry, on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    /// The owned subscription the stream is tagged with, on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The failure, or `null` on success.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

impl SubscribeTerminalPayload {
    /// A successful attach.
    #[must_use]
    pub fn attached(
        terminal_id: impl Into<String>,
        slot: u8,
        subscription_id: Option<String>,
        request_id: impl Into<String>,
    ) -> Self {
        Self {
            terminal_id: terminal_id.into(),
            slot: Some(slot),
            subscription_id,
            error: None,
            request_id: request_id.into(),
        }
    }

    /// A refused attach.
    #[must_use]
    pub fn refused(
        terminal_id: impl Into<String>,
        error: impl Into<String>,
        request_id: impl Into<String>,
    ) -> Self {
        Self {
            terminal_id: terminal_id.into(),
            slot: None,
            subscription_id: None,
            error: Some(error.into()),
            request_id: request_id.into(),
        }
    }
}

/// `unsubscribe_terminal_request`: releases one stream. It carries no request id and is never
/// answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeTerminalRequest {
    /// The terminal whose stream is released.
    pub terminal_id: String,
}

/// One client message inside `terminal_input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TerminalClientMessage {
    /// Keystrokes.
    Input {
        /// UTF-8 text to write to the PTY.
        data: String,
    },
    /// A viewport claim.
    Resize {
        /// Rows.
        rows: u16,
        /// Columns.
        cols: u16,
        /// `claim` takes size ownership, `update` is ignored unless held.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<ResizeIntent>,
    },
    /// A mouse report. Accepted and ignored, as upstream ignores it.
    #[serde(other)]
    Other,
}

/// Who owns the PTY size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResizeIntent {
    /// Take ownership of the size.
    Claim,
    /// Change the size only while this client owns it.
    Update,
}

/// `terminal_input`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInputRequest {
    /// The terminal to write to.
    pub terminal_id: String,
    /// What to do with it.
    pub message: TerminalClientMessage,
}

/// `kill_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillTerminalRequest {
    /// The terminal to kill.
    pub terminal_id: String,
    /// Correlates the response.
    pub request_id: String,
}

/// `kill_terminal_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KillTerminalResponse {
    /// The response body.
    pub payload: KillTerminalPayload,
}

/// The body of a `kill_terminal_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KillTerminalPayload {
    /// The terminal that was asked for.
    pub terminal_id: String,
    /// Whether it was tracked and killed.
    pub success: bool,
    /// Echo of the request id.
    pub request_id: String,
}

/// `capture_terminal_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTerminalRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The terminal to read.
    pub terminal_id: String,
    /// First line, counting from the end when negative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<i64>,
    /// Last line, counting from the end when negative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<i64>,
    /// Whether to drop ANSI escapes. Defaults to `true`.
    #[serde(default = "default_true")]
    pub strip_ansi: bool,
}

const fn default_true() -> bool {
    true
}

/// `capture_terminal_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureTerminalResponse {
    /// The response body.
    pub payload: CaptureTerminalPayload,
}

/// The body of a `capture_terminal_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTerminalPayload {
    /// The terminal that was read.
    pub terminal_id: String,
    /// The requested lines.
    #[serde(default)]
    pub lines: Vec<String>,
    /// How many lines the terminal holds in total.
    pub total_lines: u64,
    /// Echo of the request id.
    pub request_id: String,
}

/// `terminal.rename.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameTerminalRequest {
    /// The terminal to rename.
    pub terminal_id: String,
    /// The new title.
    pub title: String,
    /// Correlates the response.
    pub request_id: String,
}

/// `terminal.rename.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameTerminalResponse {
    /// The response body.
    pub payload: RenameTerminalPayload,
}

/// The body of a `terminal.rename.response`.
///
/// `error` is always present: `null` on success.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameTerminalPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Whether the title changed.
    pub success: bool,
    /// The failure, or `null`.
    pub error: Option<String>,
}

/// `terminal_stream_exit`: one attachment ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalStreamExit {
    /// The push body.
    pub payload: TerminalStreamExitPayload,
}

/// The body of a `terminal_stream_exit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStreamExitPayload {
    /// The owned subscription that ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The terminal whose observation ended.
    pub terminal_id: String,
    /// Why the observation failed, when it failed. A PTY exit is not an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `terminal_attention_required`: a terminal wants the human while nobody is looking.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalAttentionRequired {
    /// The push body.
    pub payload: TerminalAttentionPayload,
}

/// The body of a `terminal_attention_required`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalAttentionPayload {
    /// The owned subscription this copy belongs to, when the socket named the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The daemon that knows the terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    /// The terminal that wants the human.
    pub terminal_id: String,
    /// Its directory, so a client can route without the directory list.
    pub cwd: String,
    /// The workspace that owns it, when it belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Why it wants the human.
    pub reason: TerminalAttentionReason,
    /// The notification title.
    pub title: String,
    /// The notification body.
    pub body: String,
    /// Whether the transition is worth a notification.
    pub should_notify: bool,
}

/// The JSON payload of a `ReplayBegin` frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayBeginPayload {
    /// Rows of the screen the replay describes.
    pub rows: u16,
    /// Columns of the screen the replay describes.
    pub cols: u16,
    /// How many history lines the replay preamble contains.
    pub retained_history_lines: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn terminal() -> TerminalInfo {
        TerminalInfo {
            id: "term_1".to_string(),
            name: "Terminal 1".to_string(),
            cwd: "H:/project".to_string(),
            workspace_id: None,
            title: None,
            created_at: None,
            activity: None,
        }
    }

    #[test]
    fn list_request_tolerates_unknown_fields() {
        let raw = json!({
            "type": "list_terminals_request",
            "cwd": "H:/project",
            "workspaceId": "wks_1",
            "requestId": "term-1",
            "someFutureField": true
        });
        let request: ListTerminalsRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.request_id, "term-1");
        assert_eq!(request.cwd.as_deref(), Some("H:/project"));
        assert_eq!(request.workspace_id.as_deref(), Some("wks_1"));
    }

    #[test]
    fn list_response_echoes_cwd_only_when_present_and_omits_absent_options() {
        let with_cwd =
            ListTerminalsResponse::new("term-1", Some("H:/project".into()), vec![terminal()]);
        assert_eq!(
            serde_json::to_value(&with_cwd).unwrap(),
            json!({
                "payload": {
                    "requestId": "term-1",
                    "cwd": "H:/project",
                    "terminals": [{
                        "id": "term_1",
                        "name": "Terminal 1",
                        "cwd": "H:/project"
                    }]
                }
            })
        );

        let without_cwd = ListTerminalsResponse::new("term-2", None, Vec::new());
        assert_eq!(
            serde_json::to_value(&without_cwd).unwrap(),
            json!({ "payload": { "requestId": "term-2", "terminals": [] } })
        );
    }

    #[test]
    fn create_request_reads_size_and_arguments() {
        let raw = json!({
            "type": "create_terminal_request",
            "requestId": "c-1",
            "cwd": "H:/project",
            "workspaceId": "wks_1",
            "command": "cmd.exe",
            "args": ["/c", "echo hi"],
            "size": { "rows": 40, "cols": 120 }
        });
        let request: CreateTerminalRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(
            request.size,
            Some(TerminalSize {
                rows: 40,
                cols: 120
            })
        );
        assert_eq!(
            request.args.as_deref(),
            Some(&["/c".to_string(), "echo hi".to_string()][..])
        );
        assert_eq!(request.command.as_deref(), Some("cmd.exe"));
    }

    #[test]
    fn create_response_always_carries_terminal_and_error() {
        let failed = CreateTerminalResponse {
            payload: CreateTerminalPayload {
                terminal: None,
                error: Some("workspaceId is required".to_string()),
                request_id: "c-1".to_string(),
            },
        };
        assert_eq!(
            serde_json::to_value(&failed).unwrap(),
            json!({
                "payload": {
                    "terminal": null,
                    "error": "workspaceId is required",
                    "requestId": "c-1"
                }
            })
        );
    }

    #[test]
    fn subscribe_terminal_restore_modes_are_kebab_case() {
        for (mode, wire) in [
            (RestoreMode::Live, "live"),
            (RestoreMode::VisibleSnapshot, "visible-snapshot"),
            (RestoreMode::FullSnapshot, "full-snapshot"),
        ] {
            let value = serde_json::to_value(mode).unwrap();
            assert_eq!(value, json!(wire));
        }
        let raw = json!({
            "type": "subscribe_terminal_request",
            "terminalId": "term_1",
            "requestId": "s-1",
            "restore": { "mode": "visible-snapshot", "scrollbackLines": 200 }
        });
        let request: SubscribeTerminalRequest = serde_json::from_value(raw).unwrap();
        let restore = request.restore.unwrap();
        assert_eq!(restore.mode, RestoreMode::VisibleSnapshot);
        assert_eq!(restore.scrollback_lines, Some(200));
    }

    #[test]
    fn subscribe_response_shapes_differ_between_success_and_failure() {
        let attached = SubscribeTerminalPayload::attached("term_1", 3, Some("sub-9".into()), "s-1");
        assert_eq!(
            serde_json::to_value(&attached).unwrap(),
            json!({
                "terminalId": "term_1",
                "slot": 3,
                "subscriptionId": "sub-9",
                "error": null,
                "requestId": "s-1"
            })
        );

        let refused = SubscribeTerminalPayload::refused("term_1", "Terminal not found", "s-2");
        assert_eq!(
            serde_json::to_value(&refused).unwrap(),
            json!({
                "terminalId": "term_1",
                "error": "Terminal not found",
                "requestId": "s-2"
            })
        );
    }

    #[test]
    fn terminals_changed_carries_the_request_id_only_on_the_first_snapshot() {
        let first = TerminalsChanged {
            payload: TerminalsChangedPayload {
                subscription_id: Some("sub-9".into()),
                request_id: Some("t-1".into()),
                workspace_id: None,
                cwd: Some("H:/project".into()),
                terminals: vec![terminal()],
            },
        };
        let value = serde_json::to_value(&first).unwrap();
        assert_eq!(value["payload"]["requestId"], json!("t-1"));
        assert_eq!(value["payload"]["subscriptionId"], json!("sub-9"));

        let later = TerminalsChanged {
            payload: TerminalsChangedPayload {
                subscription_id: Some("sub-9".into()),
                request_id: None,
                workspace_id: None,
                cwd: None,
                terminals: Vec::new(),
            },
        };
        let value = serde_json::to_value(&later).unwrap();
        assert!(value["payload"].get("requestId").is_none());
        assert!(value["payload"].get("cwd").is_none());
    }

    #[test]
    fn terminal_input_reads_input_resize_and_ignores_mouse() {
        let input: TerminalInputRequest = serde_json::from_value(json!({
            "terminalId": "term_1",
            "message": { "type": "input", "data": "ls\r" }
        }))
        .unwrap();
        assert_eq!(
            input.message,
            TerminalClientMessage::Input {
                data: "ls\r".to_string()
            }
        );

        let resize: TerminalInputRequest = serde_json::from_value(json!({
            "terminalId": "term_1",
            "message": { "type": "resize", "rows": 40, "cols": 120, "intent": "claim" }
        }))
        .unwrap();
        assert_eq!(
            resize.message,
            TerminalClientMessage::Resize {
                rows: 40,
                cols: 120,
                intent: Some(ResizeIntent::Claim)
            }
        );

        let mouse: TerminalInputRequest = serde_json::from_value(json!({
            "terminalId": "term_1",
            "message": { "type": "mouse", "row": 1, "col": 2, "button": 0, "action": "down" }
        }))
        .unwrap();
        assert_eq!(mouse.message, TerminalClientMessage::Other);
    }

    #[test]
    fn capture_defaults_to_stripping_ansi() {
        let raw = json!({
            "type": "capture_terminal_request",
            "requestId": "cap-1",
            "terminalId": "term_1"
        });
        let request: CaptureTerminalRequest = serde_json::from_value(raw).unwrap();
        assert!(request.strip_ansi);
        assert_eq!(request.start, None);

        let explicit: CaptureTerminalRequest = serde_json::from_value(json!({
            "requestId": "cap-2",
            "terminalId": "term_1",
            "start": -10,
            "end": -1,
            "stripAnsi": false
        }))
        .unwrap();
        assert!(!explicit.strip_ansi);
        assert_eq!((explicit.start, explicit.end), (Some(-10), Some(-1)));
    }

    #[test]
    fn capture_and_kill_and_rename_payloads_keep_their_shapes() {
        let capture = CaptureTerminalResponse {
            payload: CaptureTerminalPayload {
                terminal_id: "term_1".into(),
                lines: vec!["$ ls".into()],
                total_lines: 1,
                request_id: "cap-1".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&capture).unwrap(),
            json!({
                "payload": {
                    "terminalId": "term_1",
                    "lines": ["$ ls"],
                    "totalLines": 1,
                    "requestId": "cap-1"
                }
            })
        );

        let kill = KillTerminalResponse {
            payload: KillTerminalPayload {
                terminal_id: "term_1".into(),
                success: true,
                request_id: "k-1".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&kill).unwrap()["payload"]["success"],
            json!(true)
        );

        let rename = RenameTerminalResponse {
            payload: RenameTerminalPayload {
                request_id: "r-1".into(),
                success: false,
                error: Some("Title is required".into()),
            },
        };
        assert_eq!(
            serde_json::to_value(&rename).unwrap(),
            json!({
                "payload": {
                    "requestId": "r-1",
                    "success": false,
                    "error": "Title is required"
                }
            })
        );
    }

    #[test]
    fn stream_exit_omits_an_absent_error() {
        let exit = TerminalStreamExit {
            payload: TerminalStreamExitPayload {
                subscription_id: Some("sub-9".into()),
                terminal_id: "term_1".into(),
                error: None,
            },
        };
        let value = serde_json::to_value(&exit).unwrap();
        assert_eq!(value["payload"]["terminalId"], json!("term_1"));
        assert!(value["payload"].get("error").is_none());
    }

    #[test]
    fn activity_is_omitted_while_unknown_and_carries_epoch_millis_when_known() {
        let unknown = terminal();
        let value = serde_json::to_value(&unknown).unwrap();
        assert!(value.get("activity").is_none());

        let known = TerminalInfo {
            activity: Some(TerminalActivity {
                state: TerminalActivityState::Attention,
                attention_reason: Some(TerminalAttentionReason::NeedsInput),
                changed_at: 1_700_000_000_123,
            }),
            ..terminal()
        };
        let raw = json!({
            "state": "attention",
            "attentionReason": "needs_input",
            "changedAt": 1_700_000_000_123i64
        });
        assert_eq!(serde_json::to_value(&known).unwrap()["activity"], raw);
        let parsed: TerminalActivity = serde_json::from_value(raw).unwrap();
        assert_eq!(parsed.changed_at, 1_700_000_000_123);
        assert_eq!(
            parsed.attention_reason,
            Some(TerminalAttentionReason::NeedsInput)
        );
    }

    #[test]
    fn an_idle_activity_omits_the_attention_reason() {
        let idle = TerminalActivity {
            state: TerminalActivityState::Idle,
            attention_reason: None,
            changed_at: 7,
        };
        assert_eq!(
            serde_json::to_value(idle).unwrap(),
            json!({ "state": "idle", "changedAt": 7 })
        );
    }

    #[test]
    fn attention_round_trips_with_every_field() {
        let raw = json!({
            "payload": {
                "subscriptionId": "sub-3",
                "serverId": "srv_1",
                "terminalId": "term_1",
                "cwd": "H:/project",
                "workspaceId": "wks_1",
                "reason": "finished",
                "title": "Terminal finished",
                "body": "Terminal 1",
                "shouldNotify": true
            }
        });
        let message: TerminalAttentionRequired = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(message.payload.reason, TerminalAttentionReason::Finished);
        assert_eq!(message.payload.title, "Terminal finished");
        assert_eq!(message.payload.body, "Terminal 1");
        assert!(message.payload.should_notify);
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
    }

    #[test]
    fn attention_omits_the_optional_routing_fields() {
        let message = TerminalAttentionRequired {
            payload: TerminalAttentionPayload {
                subscription_id: None,
                server_id: None,
                terminal_id: "term_1".into(),
                cwd: "H:/project".into(),
                workspace_id: None,
                reason: TerminalAttentionReason::NeedsInput,
                title: "Terminal needs input".into(),
                body: "Terminal 1".into(),
                should_notify: true,
            },
        };
        let value = serde_json::to_value(&message).unwrap();
        for absent in ["subscriptionId", "serverId", "workspaceId"] {
            assert!(
                value["payload"].get(absent).is_none(),
                "{absent} must be absent"
            );
        }
        assert_eq!(value["payload"]["reason"], json!("needs_input"));
    }

    #[test]
    fn replay_begin_payload_is_camel_case() {
        let begin = ReplayBeginPayload {
            rows: 24,
            cols: 80,
            retained_history_lines: 12,
        };
        assert_eq!(
            serde_json::to_value(begin).unwrap(),
            json!({ "rows": 24, "cols": 80, "retainedHistoryLines": 12 })
        );
    }
}
