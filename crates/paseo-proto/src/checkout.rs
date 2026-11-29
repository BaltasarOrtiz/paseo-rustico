//! The checkout surface: what a workspace changed, and what the patch says.
//!
//! Two read-only requests make the changes panel render: `checkout_status_request` describes a
//! workspace, and `checkout.diff.get.request` answers the parsed patch. Neither mutates anything:
//! the daemon runs `git` as a reader and this module models exactly what it can answer.
//!
//! Two deliberate tighteningings versus upstream are visible in the types. The status payload
//! carries only the two variants this daemon fills, with the optional fields it cannot fill
//! omitted rather than guessed, and the comparison `all` exists here only so the daemon can refuse
//! it with an `unknown` error. See `guidelines/33-client-parity-findings.md`.

use serde::{Deserialize, Serialize};

/// `checkout_status_request`.
///
/// The workspace the app asks about. Its `cwd` must be a registered workspace directory; anything
/// else is refused before `git` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutStatusRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The working directory the app asks about.
    pub cwd: String,
}

/// `checkout_status_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutStatusResponse {
    /// The status report.
    pub payload: CheckoutStatusPayload,
}

/// The two status variants this daemon answers.
///
/// Upstream's union has a third arm for a Paseo-owned worktree. This daemon never creates one, so
/// it never reports one, and the arm it cannot honestly fill is not modelled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CheckoutStatusPayload {
    /// The workspace is a directory that is not inside a git repository.
    NotGit(CheckoutStatusNotGit),
    /// The workspace is inside a git repository.
    Git(CheckoutStatusGit),
}

/// How a branch relates to the ref it tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AheadBehind {
    /// Commits the branch has that its upstream does not.
    pub ahead: u64,
    /// Commits its upstream has that the branch does not.
    pub behind: u64,
}

/// A failed checkout operation, carried in the payload instead of as an `rpc_error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutError {
    /// Stable machine code. Message text is not stable.
    pub code: CheckoutErrorCode,
    /// Human-readable reason.
    pub message: String,
}

/// The error codes this daemon reports.
///
/// Upstream splits them over two schemas: `CheckoutErrorCodeSchema` names `NOT_GIT_REPO`,
/// `NOT_ALLOWED`, `MERGE_CONFLICT` and `UNKNOWN`, and `DiffErrorSchema` adds `REF_NOT_FOUND` and
/// `INVALID_COMPARE`. The four here are the ones a read-only daemon can produce, so a client that
/// matches on them sees no code this daemon can never send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CheckoutErrorCode {
    /// The directory is not inside a git repository.
    NotGitRepo,
    /// The daemon will not read this directory, or will not answer this comparison.
    NotAllowed,
    /// A merge left the checkout with conflicts.
    MergeConflict,
    /// Anything else, including a base ref that does not resolve.
    ///
    /// The payload's schema accepts exactly these four codes, so a missing ref travels as `unknown`
    /// with a message that names it. `REF_NOT_FOUND` and `INVALID_COMPARE` belong to `DiffErrorSchema`,
    /// which the modern slot protocol uses, not this one.
    Unknown,
}

/// The status report for a workspace that is not a git repository.
///
/// Every field git would answer is `null` and written, because the schema wants the key: this is a
/// report about the workspace, not an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutStatusNotGit {
    /// The directory the app asked about, echoed.
    pub cwd: String,
    /// Echo of the request id.
    pub request_id: String,
    /// Why the report could not be filled, `null` when the directory simply is not a repository.
    pub error: Option<CheckoutError>,
    /// Always `false` for this variant; it is what selects the variant on the wire.
    #[serde(deserialize_with = "deserialize_false")]
    pub is_git: bool,
    /// This daemon never reports a Paseo-owned worktree.
    pub is_paseo_owned_worktree: bool,
    /// Always `null`.
    pub repo_root: Option<String>,
    /// Always `null`.
    pub current_branch: Option<String>,
    /// Always `null`.
    pub is_dirty: Option<bool>,
    /// Always `null`.
    pub base_ref: Option<String>,
    /// Always `null`.
    pub ahead_behind: Option<AheadBehind>,
    /// Always `null`.
    pub ahead_of_origin: Option<u64>,
    /// Always `null`.
    pub behind_of_origin: Option<u64>,
    /// Whether the repository has any remote. A directory that is not a repository has none.
    pub has_remote: bool,
    /// Always `null`.
    pub remote_url: Option<String>,
    /// The forge web address of `origin`, absent because a directory that is not a repository has
    /// no remote to parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_web: Option<ForgeWeb>,
}

impl CheckoutStatusNotGit {
    /// The not-git report for one request.
    #[must_use]
    pub fn new(
        cwd: impl Into<String>,
        request_id: impl Into<String>,
        error: Option<CheckoutError>,
    ) -> Self {
        Self {
            cwd: cwd.into(),
            request_id: request_id.into(),
            error,
            is_git: false,
            is_paseo_owned_worktree: false,
            repo_root: None,
            current_branch: None,
            is_dirty: None,
            base_ref: None,
            ahead_behind: None,
            ahead_of_origin: None,
            behind_of_origin: None,
            has_remote: false,
            remote_url: None,
            forge_web: None,
        }
    }
}

/// The status report for a workspace inside a git repository.
///
/// The four booleans are the wire contract, not a state machine: each one is a separate fact the
/// client reads on its own.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutStatusGit {
    /// The directory the app asked about, echoed.
    pub cwd: String,
    /// Echo of the request id.
    pub request_id: String,
    /// Always `null` on a successful report.
    pub error: Option<CheckoutError>,
    /// Always `true` for this variant; it is what selects the variant on the wire.
    #[serde(deserialize_with = "deserialize_true")]
    pub is_git: bool,
    /// This daemon never reports a Paseo-owned worktree.
    pub is_paseo_owned_worktree: bool,
    /// The repository's top level, from `git rev-parse --show-toplevel`.
    pub repo_root: String,
    /// The checked-out branch, `null` on a detached head.
    pub current_branch: Option<String>,
    /// Whether `git status --porcelain` reported anything.
    pub is_dirty: bool,
    /// The workspace record's base branch, `null` when it has none.
    pub base_ref: Option<String>,
    /// How the branch relates to its upstream, `null` when it tracks nothing.
    pub ahead_behind: Option<AheadBehind>,
    /// Commits ahead of the upstream, `null` when the branch tracks nothing.
    pub ahead_of_origin: Option<u64>,
    /// Commits behind the upstream, `null` when the branch tracks nothing.
    pub behind_of_origin: Option<u64>,
    /// Whether `git remote get-url origin` answered.
    pub has_remote: bool,
    /// `origin`'s URL, `null` when there is no such remote.
    pub remote_url: Option<String>,
    /// The forge web address `origin` parses to, absent when it does not parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_web: Option<ForgeWeb>,
}

/// `checkout_pr_status_request`.
///
/// The workspace whose pull request the app asks about. Like the status request, the `cwd` must be
/// a registered workspace directory; anything else is refused before `git` or `gh` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPrStatusRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The working directory the app asks about.
    pub cwd: String,
}

/// `checkout_pr_status_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutPrStatusResponse {
    /// The report.
    pub payload: CheckoutPrStatusPayload,
}

/// The body of a `checkout_pr_status_response`.
///
/// `status` is `null` whenever no pull request could be described, and `error` is written always,
/// `null` on success. `forge` is written only when it was resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPrStatusPayload {
    /// The directory the app asked about, echoed.
    pub cwd: String,
    /// The pull request, `null` when there is none or it could not be read.
    pub status: Option<CheckoutPrStatus>,
    /// Whether the GitHub features can work: a supported forge was resolved and `gh` answered.
    pub github_features_enabled: bool,
    /// How far the forge CLI got.
    pub auth_state: ForgeAuthState,
    /// The forge brand the remote resolved to, absent when no remote parsed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<String>,
    /// Why the pull request could not be read, `null` on success.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// How far the forge CLI got, as the wire spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeAuthState {
    /// The CLI answered and the host is authenticated.
    Authenticated,
    /// The CLI answered and the host is not authenticated.
    Unauthenticated,
    /// The CLI program is not installed.
    CliMissing,
    /// The repository has no remote to resolve, or it did not parse.
    NoRemote,
    /// The probe could not run at all.
    Error,
}

/// One pull request, projected from `gh pr view`.
///
/// Upstream's schema also carries `github` merge facts and a `forgeSpecific` blob. This daemon
/// fills neither, so neither is modelled; both keys are optional on the wire (S10.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPrStatus {
    /// The forge brand, absent when it was not resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<String>,
    /// `owner/name`, absent unless both halves are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// The pull request number, absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    /// The pull request's web address.
    pub url: String,
    /// The pull request title.
    pub title: String,
    /// `merged`, or the lowercased `gh` state; empty when both are empty.
    pub state: String,
    /// The branch the pull request targets.
    pub base_ref_name: String,
    /// The branch the pull request carries.
    pub head_ref_name: String,
    /// Whether the pull request has been merged.
    pub is_merged: bool,
    /// Whether the pull request is a draft. Absent on the wire means `false`.
    #[serde(default)]
    pub is_draft: bool,
    /// `gh`'s mergeability, `UNKNOWN` when it said nothing this daemon understands.
    #[serde(default)]
    pub mergeable: ForgeMergeable,
    /// The checks `gh` reported, empty when it reported none.
    #[serde(default)]
    pub checks: Vec<CheckoutPrCheck>,
    /// `none`, `failure`, `pending` or `success`, derived from `checks`.
    #[serde(default)]
    pub checks_status: String,
    /// `approved`, `changes_requested`, `pending`, or `null` when there is no decision.
    pub review_decision: Option<String>,
    /// The owner half of the pull request URL's path, absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_owner: Option<String>,
    /// The name half of the pull request URL's path, absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
}

/// How mergeable `gh` says a pull request is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ForgeMergeable {
    /// It can merge.
    Mergeable,
    /// It conflicts with its base.
    Conflicting,
    /// `gh` did not say, or said something this daemon does not model.
    #[default]
    Unknown,
}

/// One check of a pull request.
///
/// Upstream also carries `workflow`, `duration`, `checkRunId`, `workflowRunId` and `traits`.
/// This daemon fills none of them, so none is modelled; all are optional on the wire (S10.6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPrCheck {
    /// The check's name, from a `CheckRun`'s `name` or a `StatusContext`'s `context`.
    pub name: String,
    /// `success`, `failure`, `cancelled`, `skipped` or `pending`.
    pub status: String,
    /// Where the check reports, `null` when it reports nowhere.
    pub url: Option<String>,
}

/// The forge web address a remote parses to.
///
/// `reference_repository` needs a network `gh repo view`, which this phase does not call, so the
/// daemon writes only `host` (S10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgeWeb {
    /// The web host, lowercased.
    pub host: String,
    /// The upstream repository the fork references, absent when it was not resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_repository: Option<String>,
}

/// Rejects anything but `false`, so an untagged union cannot pick the wrong arm.
fn deserialize_false<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = bool::deserialize(deserializer)?;
    if value {
        return Err(serde::de::Error::invalid_value(
            serde::de::Unexpected::Bool(true),
            &"isGit: false",
        ));
    }
    Ok(false)
}

/// Rejects anything but `true`, so an untagged union cannot pick the wrong arm.
fn deserialize_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = bool::deserialize(deserializer)?;
    if !value {
        return Err(serde::de::Error::invalid_value(
            serde::de::Unexpected::Bool(false),
            &"isGit: true",
        ));
    }
    Ok(true)
}

/// `checkout.diff.get.request`.
///
/// Like the status request, the `cwd` must be a registered workspace directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiffGetRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The working directory the app asks about.
    pub cwd: String,
    /// What to compare.
    pub compare: CheckoutDiffCompare,
}

/// The comparison one diff request asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiffCompare {
    /// Which files to compare.
    pub mode: CheckoutDiffMode,
    /// The base of the `base` mode, when the app names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Whether to ignore whitespace, which maps to `git diff -w`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_whitespace: Option<bool>,
}

/// The comparison modes upstream names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutDiffMode {
    /// Index and working tree against the last commit: the panel's default view.
    Uncommitted,
    /// The working tree against a base ref.
    Base,
    /// A comparison whose upstream meaning the schemas do not establish. Refused.
    All,
}

/// `checkout.diff.get.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutDiffGetResponse {
    /// The answer.
    pub payload: CheckoutDiffGetPayload,
}

/// The body of a `checkout.diff.get.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiffGetPayload {
    /// The directory the app asked about, echoed.
    pub cwd: String,
    /// The files the comparison found, in git's order.
    #[serde(default)]
    pub files: Vec<ParsedDiffFile>,
    /// Why the diff could not be produced, `null` on success.
    pub error: Option<CheckoutError>,
    /// Set when the total cap stopped the walk, so the app knows the file list is short.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_too_large: Option<bool>,
    /// Echo of the request id.
    pub request_id: String,
}

/// One file of a parsed patch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedDiffFile {
    /// The path after the change, or before it for a deleted file.
    pub path: String,
    /// The path before the change, written only for a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Whether git created the file.
    pub is_new: bool,
    /// Whether git deleted the file.
    pub is_deleted: bool,
    /// Added lines.
    pub additions: u64,
    /// Removed lines.
    pub deletions: u64,
    /// The hunks, empty for a binary or capped file.
    #[serde(default)]
    pub hunks: Vec<DiffHunk>,
    /// Whether the patch is text, binary, or was not read because it was too large.
    pub status: DiffFileStatus,
}

/// What kind of patch a file carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffFileStatus {
    /// A text patch, fully parsed.
    Ok,
    /// Git calls the file binary, so there are no hunks.
    Binary,
    /// The file's patch exceeded the per-file cap, so it was not parsed.
    TooLarge,
}

/// One contiguous region of changed lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffHunk {
    /// First line of the region in the old file.
    pub old_start: u64,
    /// Line count of the region in the old file.
    pub old_count: u64,
    /// First line of the region in the new file.
    pub new_start: u64,
    /// Line count of the region in the new file.
    pub new_count: u64,
    /// The lines, the `@@` header first.
    #[serde(default)]
    pub lines: Vec<DiffLine>,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    /// What the line is.
    #[serde(rename = "type")]
    pub kind: DiffLineKind,
    /// The line without its leading marker.
    pub content: String,
}

/// The kinds of line a hunk carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    /// A line only the new file has.
    Add,
    /// A line only the old file has.
    Remove,
    /// A line both have.
    Context,
    /// The hunk header.
    Header,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        AheadBehind, CheckoutDiffCompare, CheckoutDiffGetPayload, CheckoutDiffGetRequest,
        CheckoutDiffGetResponse, CheckoutDiffMode, CheckoutError, CheckoutErrorCode,
        CheckoutStatusGit, CheckoutStatusNotGit, CheckoutStatusPayload, CheckoutStatusRequest,
        CheckoutStatusResponse, DiffFileStatus, DiffHunk, DiffLine, DiffLineKind, ParsedDiffFile,
    };

    #[test]
    fn the_status_request_round_trips_without_a_type_tag() {
        let raw = json!({
            "type": "checkout_status_request",
            "cwd": "H:/ws",
            "requestId": "cs-1"
        });
        let request: CheckoutStatusRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.cwd, "H:/ws");
        assert_eq!(request.request_id, "cs-1");
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "cwd": "H:/ws", "requestId": "cs-1" })
        );
    }

    #[test]
    fn the_diff_request_round_trips_and_omits_absent_options() {
        let raw = json!({
            "type": "checkout.diff.get.request",
            "cwd": "H:/ws",
            "compare": {
                "mode": "base",
                "baseRef": "origin/main",
                "ignoreWhitespace": true
            },
            "requestId": "d-1"
        });
        let request: CheckoutDiffGetRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.cwd, "H:/ws");
        assert_eq!(request.request_id, "d-1");
        assert_eq!(request.compare.mode, CheckoutDiffMode::Base);
        assert_eq!(request.compare.base_ref.as_deref(), Some("origin/main"));
        assert_eq!(request.compare.ignore_whitespace, Some(true));
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "cwd": "H:/ws",
                "compare": {
                    "mode": "base",
                    "baseRef": "origin/main",
                    "ignoreWhitespace": true
                },
                "requestId": "d-1"
            })
        );

        let bare: CheckoutDiffGetRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "compare": { "mode": "uncommitted" },
            "requestId": "d-2"
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&bare).unwrap()["compare"],
            json!({ "mode": "uncommitted" })
        );
    }

    #[test]
    fn the_compare_modes_are_the_three_upstream_names() {
        for (mode, text) in [
            (CheckoutDiffMode::Uncommitted, "uncommitted"),
            (CheckoutDiffMode::Base, "base"),
            (CheckoutDiffMode::All, "all"),
        ] {
            assert_eq!(serde_json::to_value(mode).unwrap(), json!(text));
            let parsed: CheckoutDiffMode = serde_json::from_value(json!(text)).unwrap();
            assert_eq!(parsed, mode);
        }
        let compare = CheckoutDiffCompare {
            mode: CheckoutDiffMode::Uncommitted,
            base_ref: None,
            ignore_whitespace: None,
        };
        assert_eq!(
            serde_json::to_value(&compare).unwrap(),
            json!({ "mode": "uncommitted" })
        );
    }

    #[test]
    fn the_error_codes_are_the_four_the_daemon_reports() {
        for (code, text) in [
            (CheckoutErrorCode::NotGitRepo, "NOT_GIT_REPO"),
            (CheckoutErrorCode::NotAllowed, "NOT_ALLOWED"),
            (CheckoutErrorCode::MergeConflict, "MERGE_CONFLICT"),
            (CheckoutErrorCode::Unknown, "UNKNOWN"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), json!(text));
        }
        let error = CheckoutError {
            code: CheckoutErrorCode::Unknown,
            message: "origin/nope does not resolve".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({ "code": "UNKNOWN", "message": "origin/nope does not resolve" })
        );
    }

    fn not_git() -> CheckoutStatusPayload {
        CheckoutStatusPayload::NotGit(CheckoutStatusNotGit {
            cwd: "H:/ws".to_string(),
            request_id: "cs-1".to_string(),
            error: None,
            is_git: false,
            is_paseo_owned_worktree: false,
            repo_root: None,
            current_branch: None,
            is_dirty: None,
            base_ref: None,
            ahead_behind: None,
            ahead_of_origin: None,
            behind_of_origin: None,
            has_remote: false,
            remote_url: None,
            forge_web: None,
        })
    }

    fn git() -> CheckoutStatusPayload {
        CheckoutStatusPayload::Git(CheckoutStatusGit {
            cwd: "H:/ws".to_string(),
            request_id: "cs-1".to_string(),
            error: None,
            is_git: true,
            is_paseo_owned_worktree: false,
            repo_root: "H:/ws".to_string(),
            current_branch: Some("main".to_string()),
            is_dirty: true,
            base_ref: Some("main".to_string()),
            ahead_behind: Some(AheadBehind {
                ahead: 2,
                behind: 1,
            }),
            ahead_of_origin: Some(2),
            behind_of_origin: Some(1),
            has_remote: true,
            remote_url: Some("git@example.com:x/y.git".to_string()),
            forge_web: None,
        })
    }

    #[test]
    fn the_not_git_response_pins_its_exact_json() {
        let response = CheckoutStatusResponse { payload: not_git() };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            json!({
                "payload": {
                    "cwd": "H:/ws",
                    "requestId": "cs-1",
                    "error": null,
                    "isGit": false,
                    "isPaseoOwnedWorktree": false,
                    "repoRoot": null,
                    "currentBranch": null,
                    "isDirty": null,
                    "baseRef": null,
                    "aheadBehind": null,
                    "aheadOfOrigin": null,
                    "behindOfOrigin": null,
                    "hasRemote": false,
                    "remoteUrl": null
                }
            })
        );

        let payload: CheckoutStatusPayload =
            serde_json::from_value(value["payload"].clone()).unwrap();
        assert!(matches!(payload, CheckoutStatusPayload::NotGit(_)));
    }

    #[test]
    fn the_git_response_pins_its_exact_json_and_omits_what_the_daemon_cannot_fill() {
        let response = CheckoutStatusResponse { payload: git() };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            json!({
                "payload": {
                    "cwd": "H:/ws",
                    "requestId": "cs-1",
                    "error": null,
                    "isGit": true,
                    "isPaseoOwnedWorktree": false,
                    "repoRoot": "H:/ws",
                    "currentBranch": "main",
                    "isDirty": true,
                    "baseRef": "main",
                    "aheadBehind": { "ahead": 2, "behind": 1 },
                    "aheadOfOrigin": 2,
                    "behindOfOrigin": 1,
                    "hasRemote": true,
                    "remoteUrl": "git@example.com:x/y.git"
                }
            })
        );

        // A client that reads one of these sees "absent", not a guess.
        for absent in [
            "baseRefExact",
            "comparisonBaseRef",
            "upstreamRef",
            "upstreamState",
            "pullRemote",
            "pushRemote",
            "firstPushRemote",
            "forgeWeb",
            "mainRepoRoot",
        ] {
            assert!(
                value["payload"].get(absent).is_none(),
                "{absent} must be absent: {value}"
            );
        }

        let payload: CheckoutStatusPayload =
            serde_json::from_value(value["payload"].clone()).unwrap();
        assert!(matches!(payload, CheckoutStatusPayload::Git(_)));
    }

    #[test]
    fn the_is_git_discriminator_decides_the_arm() {
        let report = serde_json::to_value(not_git()).unwrap();
        assert!(matches!(
            serde_json::from_value::<CheckoutStatusPayload>(report).unwrap(),
            CheckoutStatusPayload::NotGit(_)
        ));

        // The flag decides, not the set of fields present: flipping it alone moves the payload to
        // the other arm instead of silently reading as one.
        let mut flipped = serde_json::to_value(git()).unwrap();
        flipped
            .as_object_mut()
            .unwrap()
            .insert("isGit".to_string(), json!(false));
        assert!(matches!(
            serde_json::from_value::<CheckoutStatusPayload>(flipped).unwrap(),
            CheckoutStatusPayload::NotGit(_)
        ));

        let mut unreadable = serde_json::to_value(not_git()).unwrap();
        unreadable
            .as_object_mut()
            .unwrap()
            .insert("isGit".to_string(), json!("no"));
        assert!(
            serde_json::from_value::<CheckoutStatusPayload>(unreadable).is_err(),
            "a non-boolean isGit is not a status payload"
        );
    }

    fn one_file_diff() -> CheckoutDiffGetResponse {
        CheckoutDiffGetResponse {
            payload: CheckoutDiffGetPayload {
                cwd: "H:/ws".to_string(),
                files: vec![ParsedDiffFile {
                    path: "a.txt".to_string(),
                    old_path: None,
                    is_new: false,
                    is_deleted: false,
                    additions: 1,
                    deletions: 1,
                    hunks: vec![DiffHunk {
                        old_start: 1,
                        old_count: 1,
                        new_start: 1,
                        new_count: 1,
                        lines: vec![
                            DiffLine {
                                kind: DiffLineKind::Header,
                                content: "@@ -1 +1 @@".to_string(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Remove,
                                content: "before".to_string(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Add,
                                content: "after".to_string(),
                            },
                        ],
                    }],
                    status: DiffFileStatus::Ok,
                }],
                error: None,
                diff_too_large: None,
                request_id: "d-1".to_string(),
            },
        }
    }

    #[test]
    fn the_one_file_diff_response_pins_its_exact_json() {
        let value = serde_json::to_value(one_file_diff()).unwrap();
        assert_eq!(
            value,
            json!({
                "payload": {
                    "cwd": "H:/ws",
                    "files": [
                        {
                            "path": "a.txt",
                            "isNew": false,
                            "isDeleted": false,
                            "additions": 1,
                            "deletions": 1,
                            "hunks": [
                                {
                                    "oldStart": 1,
                                    "oldCount": 1,
                                    "newStart": 1,
                                    "newCount": 1,
                                    "lines": [
                                        { "type": "header", "content": "@@ -1 +1 @@" },
                                        { "type": "remove", "content": "before" },
                                        { "type": "add", "content": "after" }
                                    ]
                                }
                            ],
                            "status": "ok"
                        }
                    ],
                    "error": null,
                    "requestId": "d-1"
                }
            })
        );
        assert!(value["payload"].get("diffTooLarge").is_none());
    }

    #[test]
    fn a_renamed_binary_or_capped_file_keeps_its_optional_fields_apart() {
        let renamed = ParsedDiffFile {
            path: "b.txt".to_string(),
            old_path: Some("a.txt".to_string()),
            is_new: false,
            is_deleted: false,
            additions: 0,
            deletions: 0,
            hunks: Vec::new(),
            status: DiffFileStatus::Binary,
        };
        let value = serde_json::to_value(&renamed).unwrap();
        assert_eq!(value["oldPath"], "a.txt");
        assert_eq!(value["status"], "binary");
        assert_eq!(value["hunks"], json!([]));

        let capped = ParsedDiffFile {
            status: DiffFileStatus::TooLarge,
            ..renamed.clone()
        };
        assert_eq!(
            serde_json::to_value(&capped).unwrap()["status"],
            "too_large"
        );

        let plain = ParsedDiffFile {
            old_path: None,
            status: DiffFileStatus::Ok,
            ..renamed
        };
        assert!(
            serde_json::to_value(&plain)
                .unwrap()
                .get("oldPath")
                .is_none(),
            "oldPath is only written for a rename"
        );
    }

    #[test]
    fn an_error_and_a_total_cap_travel_in_the_payload() {
        let response = CheckoutDiffGetResponse {
            payload: CheckoutDiffGetPayload {
                cwd: "H:/ws".to_string(),
                files: Vec::new(),
                error: Some(CheckoutError {
                    code: CheckoutErrorCode::NotAllowed,
                    message: "the all comparison is not implemented yet".to_string(),
                }),
                diff_too_large: Some(true),
                request_id: "d-3".to_string(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value["payload"]["error"],
            json!({ "code": "NOT_ALLOWED", "message": "the all comparison is not implemented yet" })
        );
        assert_eq!(value["payload"]["diffTooLarge"], json!(true));
    }
}

/// `subscribe_checkout_diff_request`: watch one comparison and receive it again whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeCheckoutDiffRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The id the app wants the stream under. Generated when absent, because this daemon owns no
    /// subscriptions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The working directory the app asks about.
    pub cwd: String,
    /// What to compare.
    pub compare: CheckoutDiffCompare,
}

/// `subscribe_checkout_diff_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeCheckoutDiffResponse {
    /// The answer, which is the first payload of the stream.
    pub payload: CheckoutDiffSubscriptionPayload,
}

/// The body of a `subscribe_checkout_diff_response` and of every update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiffSubscriptionPayload {
    /// The id every update of this stream carries.
    pub subscription_id: String,
    /// The directory the app asked about, echoed.
    pub cwd: String,
    /// The files the comparison found, in git's order.
    #[serde(default)]
    pub files: Vec<ParsedDiffFile>,
    /// Why the diff could not be produced, `null` on success.
    pub error: Option<CheckoutError>,
    /// Set when the total cap stopped the walk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_too_large: Option<bool>,
    /// Echo of the request id, written only on the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// `unsubscribe_checkout_diff_request`: release a stream.
///
/// It carries no request id, so nothing answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsubscribeCheckoutDiffRequest {
    /// The stream to release.
    pub subscription_id: String,
}

/// `checkout_diff_update`: the stream's payload changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutDiffUpdate {
    /// The changed payload.
    pub payload: CheckoutDiffSubscriptionPayload,
}

#[cfg(test)]
mod subscription_tests {
    use super::*;

    fn one_file() -> Vec<ParsedDiffFile> {
        vec![ParsedDiffFile {
            path: "a.txt".to_string(),
            old_path: None,
            is_new: false,
            is_deleted: false,
            additions: 1,
            deletions: 0,
            hunks: Vec::new(),
            status: DiffFileStatus::Ok,
        }]
    }

    #[test]
    fn the_subscribe_request_round_trips_without_a_subscription_id() {
        let request = SubscribeCheckoutDiffRequest {
            request_id: "r1".to_string(),
            subscription_id: None,
            cwd: "/repo".to_string(),
            compare: CheckoutDiffCompare {
                mode: CheckoutDiffMode::Uncommitted,
                base_ref: None,
                ignore_whitespace: None,
            },
        };
        let wire = serde_json::to_value(&request).expect("serialises");
        assert!(wire.get("subscriptionId").is_none(), "wire = {wire}");
        assert_eq!(
            serde_json::from_value::<SubscribeCheckoutDiffRequest>(wire).expect("reads"),
            request
        );
    }

    #[test]
    fn the_answer_carries_the_subscription_id_and_the_request_id() {
        let response = SubscribeCheckoutDiffResponse {
            payload: CheckoutDiffSubscriptionPayload {
                subscription_id: "diff-1".to_string(),
                cwd: "/repo".to_string(),
                files: one_file(),
                error: None,
                diff_too_large: None,
                request_id: Some("r1".to_string()),
            },
        };
        let wire = serde_json::to_value(&response).expect("serialises");
        assert_eq!(wire["payload"]["subscriptionId"], "diff-1");
        assert_eq!(wire["payload"]["requestId"], "r1");
        assert!(
            wire["payload"].get("diffTooLarge").is_none(),
            "wire = {wire}"
        );
    }

    #[test]
    fn an_update_carries_no_request_id() {
        let update = CheckoutDiffUpdate {
            payload: CheckoutDiffSubscriptionPayload {
                subscription_id: "diff-1".to_string(),
                cwd: "/repo".to_string(),
                files: one_file(),
                error: None,
                diff_too_large: None,
                request_id: None,
            },
        };
        let wire = serde_json::to_value(&update).expect("serialises");
        assert!(wire["payload"].get("requestId").is_none(), "wire = {wire}");
        assert_eq!(wire["payload"]["subscriptionId"], "diff-1");
    }

    #[test]
    fn the_unsubscribe_request_is_just_an_id() {
        let request = UnsubscribeCheckoutDiffRequest {
            subscription_id: "diff-1".to_string(),
        };
        let wire = serde_json::to_value(&request).expect("serialises");
        assert_eq!(wire, serde_json::json!({ "subscriptionId": "diff-1" }),);
    }
}

#[cfg(test)]
mod forge_pr_tests {
    use serde_json::json;

    use super::{
        CheckoutError, CheckoutErrorCode, CheckoutPrCheck, CheckoutPrStatus,
        CheckoutPrStatusPayload, CheckoutPrStatusRequest, CheckoutPrStatusResponse,
        CheckoutStatusGit, CheckoutStatusNotGit, CheckoutStatusPayload, ForgeAuthState,
        ForgeMergeable, ForgeWeb,
    };

    fn full_status() -> CheckoutPrStatus {
        CheckoutPrStatus {
            forge: Some("github".to_string()),
            project_path: Some("o/r".to_string()),
            number: Some(7),
            url: "https://github.com/o/r/pull/7".to_string(),
            title: "Add forge metadata".to_string(),
            state: "open".to_string(),
            base_ref_name: "main".to_string(),
            head_ref_name: "feat/pr".to_string(),
            is_merged: false,
            is_draft: true,
            mergeable: ForgeMergeable::Mergeable,
            checks: vec![CheckoutPrCheck {
                name: "build".to_string(),
                status: "success".to_string(),
                url: None,
            }],
            checks_status: "success".to_string(),
            review_decision: None,
            repo_owner: Some("o".to_string()),
            repo_name: Some("r".to_string()),
        }
    }

    fn full_payload() -> CheckoutPrStatusPayload {
        CheckoutPrStatusPayload {
            cwd: "H:/ws".to_string(),
            status: Some(full_status()),
            github_features_enabled: true,
            auth_state: ForgeAuthState::Authenticated,
            forge: Some("github".to_string()),
            error: None,
            request_id: "pr-1".to_string(),
        }
    }

    fn git_status() -> CheckoutStatusGit {
        CheckoutStatusGit {
            cwd: "H:/ws".to_string(),
            request_id: "pr-1".to_string(),
            error: None,
            is_git: true,
            is_paseo_owned_worktree: false,
            repo_root: "H:/ws".to_string(),
            current_branch: Some("feat/pr".to_string()),
            is_dirty: false,
            base_ref: Some("main".to_string()),
            ahead_behind: None,
            ahead_of_origin: None,
            behind_of_origin: None,
            has_remote: true,
            remote_url: Some("git@github.com:o/r.git".to_string()),
            forge_web: None,
        }
    }

    #[test]
    fn the_pr_status_request_and_the_full_response_round_trip() {
        let request = CheckoutPrStatusRequest {
            request_id: "pr-1".to_string(),
            cwd: "H:/ws".to_string(),
        };
        let wire = serde_json::to_value(&request).unwrap();
        assert_eq!(wire, json!({ "requestId": "pr-1", "cwd": "H:/ws" }));
        assert_eq!(
            serde_json::from_value::<CheckoutPrStatusRequest>(wire).unwrap(),
            request
        );

        let response = CheckoutPrStatusResponse {
            payload: full_payload(),
        };
        let wire = serde_json::to_value(&response).unwrap();
        assert_eq!(
            serde_json::from_value::<CheckoutPrStatusResponse>(wire).unwrap(),
            response
        );
    }

    #[test]
    fn the_full_payload_pins_its_exact_json() {
        let response = CheckoutPrStatusResponse {
            payload: full_payload(),
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            json!({
                "payload": {
                    "cwd": "H:/ws",
                    "status": {
                        "forge": "github",
                        "projectPath": "o/r",
                        "number": 7,
                        "url": "https://github.com/o/r/pull/7",
                        "title": "Add forge metadata",
                        "state": "open",
                        "baseRefName": "main",
                        "headRefName": "feat/pr",
                        "isMerged": false,
                        "isDraft": true,
                        "mergeable": "MERGEABLE",
                        "checks": [
                            { "name": "build", "status": "success", "url": null }
                        ],
                        "checksStatus": "success",
                        "reviewDecision": null,
                        "repoOwner": "o",
                        "repoName": "r"
                    },
                    "githubFeaturesEnabled": true,
                    "authState": "authenticated",
                    "forge": "github",
                    "error": null,
                    "requestId": "pr-1"
                }
            })
        );
        // S10.1: the merge facts and the forge-specific blob are deliberately absent.
        assert!(
            value["payload"]["status"].get("github").is_none(),
            "{value}"
        );
        assert!(
            value["payload"]["status"].get("forgeSpecific").is_none(),
            "{value}"
        );
    }

    #[test]
    fn a_status_without_the_optional_fields_uses_the_wire_defaults() {
        let status: CheckoutPrStatus = serde_json::from_value(json!({
            "url": "https://example.com/o/r/pull/1",
            "title": "t",
            "state": "open",
            "baseRefName": "main",
            "headRefName": "feat",
            "isMerged": false
        }))
        .unwrap();
        assert!(!status.is_draft);
        assert_eq!(status.mergeable, ForgeMergeable::Unknown);
        assert_eq!(status.checks, []);
        assert_eq!(status.checks_status, "");

        let wire = serde_json::to_value(&status).unwrap();
        assert_eq!(wire["isDraft"], json!(false));
        assert_eq!(wire["mergeable"], json!("UNKNOWN"));
        assert_eq!(wire["checks"], json!([]));
        assert_eq!(wire["reviewDecision"], serde_json::Value::Null);
        for absent in ["forge", "projectPath", "number", "repoOwner", "repoName"] {
            assert!(
                wire.get(absent).is_none(),
                "{absent} must stay absent: {wire}"
            );
        }
    }

    #[test]
    fn the_auth_state_and_mergeable_wire_values_are_pinned() {
        for (state, text) in [
            (ForgeAuthState::Authenticated, "authenticated"),
            (ForgeAuthState::Unauthenticated, "unauthenticated"),
            (ForgeAuthState::CliMissing, "cli_missing"),
            (ForgeAuthState::NoRemote, "no_remote"),
            (ForgeAuthState::Error, "error"),
        ] {
            assert_eq!(serde_json::to_value(state).unwrap(), json!(text));
            assert_eq!(
                serde_json::from_value::<ForgeAuthState>(json!(text)).unwrap(),
                state
            );
        }

        for (mergeable, text) in [
            (ForgeMergeable::Mergeable, "MERGEABLE"),
            (ForgeMergeable::Conflicting, "CONFLICTING"),
            (ForgeMergeable::Unknown, "UNKNOWN"),
        ] {
            assert_eq!(serde_json::to_value(mergeable).unwrap(), json!(text));
            assert_eq!(
                serde_json::from_value::<ForgeMergeable>(json!(text)).unwrap(),
                mergeable
            );
        }
        assert_eq!(ForgeMergeable::default(), ForgeMergeable::Unknown);
    }

    #[test]
    fn forge_is_written_only_when_it_is_resolved() {
        let mut payload = full_payload();
        payload.forge = None;
        let wire = serde_json::to_value(&payload).unwrap();
        assert!(wire.get("forge").is_none(), "wire = {wire}");
        let read: CheckoutPrStatusPayload = serde_json::from_value(wire).unwrap();
        assert_eq!(read.forge, None);

        let wire = serde_json::to_value(full_payload()).unwrap();
        assert_eq!(wire["forge"], json!("github"));
        let read: CheckoutPrStatusPayload = serde_json::from_value(wire).unwrap();
        assert_eq!(read.forge.as_deref(), Some("github"));
    }

    #[test]
    fn forge_web_is_a_status_key_only_when_origin_parsed() {
        let wire = serde_json::to_value(CheckoutStatusPayload::Git(git_status())).unwrap();
        assert!(wire.get("forgeWeb").is_none(), "wire = {wire}");
        assert!(matches!(
            serde_json::from_value::<CheckoutStatusPayload>(wire).unwrap(),
            CheckoutStatusPayload::Git(CheckoutStatusGit {
                forge_web: None,
                ..
            })
        ));

        let git = CheckoutStatusGit {
            forge_web: Some(ForgeWeb {
                host: "github.com".to_string(),
                reference_repository: None,
            }),
            ..git_status()
        };
        let wire = serde_json::to_value(CheckoutStatusPayload::Git(git)).unwrap();
        assert_eq!(wire["forgeWeb"], json!({ "host": "github.com" }));
        assert!(matches!(
            serde_json::from_value::<CheckoutStatusPayload>(wire).unwrap(),
            CheckoutStatusPayload::Git(CheckoutStatusGit {
                forge_web: Some(ForgeWeb { ref host, .. }),
                ..
            }) if host == "github.com"
        ));

        let wire = serde_json::to_value(CheckoutStatusPayload::NotGit(CheckoutStatusNotGit::new(
            "H:/ws", "pr-1", None,
        )))
        .unwrap();
        assert!(wire.get("forgeWeb").is_none(), "wire = {wire}");
        assert!(matches!(
            serde_json::from_value::<CheckoutStatusPayload>(wire).unwrap(),
            CheckoutStatusPayload::NotGit(CheckoutStatusNotGit {
                forge_web: None,
                ..
            })
        ));

        let with_reference = ForgeWeb {
            host: "github.com".to_string(),
            reference_repository: Some("o/r".to_string()),
        };
        assert_eq!(
            serde_json::to_value(&with_reference).unwrap(),
            json!({ "host": "github.com", "referenceRepository": "o/r" })
        );
        let bare = ForgeWeb {
            host: "github.com".to_string(),
            reference_repository: None,
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "host": "github.com" })
        );
        assert_eq!(
            serde_json::from_value::<ForgeWeb>(json!({ "host": "github.com" })).unwrap(),
            bare
        );
    }

    #[test]
    fn the_pr_status_payload_reuses_the_checkout_error_shape() {
        let payload: CheckoutPrStatusPayload = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "status": null,
            "githubFeaturesEnabled": false,
            "authState": "no_remote",
            "error": { "code": "NOT_ALLOWED", "message": "not a registered workspace" },
            "requestId": "pr-1"
        }))
        .unwrap();
        let error: CheckoutError = payload.error.clone().expect("an error");
        assert_eq!(error.code, CheckoutErrorCode::NotAllowed);
        assert_eq!(error.message, "not a registered workspace");
        assert!(payload.status.is_none());
        assert!(payload.forge.is_none());
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({ "code": "NOT_ALLOWED", "message": "not a registered workspace" })
        );
    }
}
