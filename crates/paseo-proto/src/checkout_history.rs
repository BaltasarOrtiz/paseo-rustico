//! The read-only git the changes panel still needs: a branch's commits, a repository's worktrees, one
//! file of one commit, whether a branch exists, and branch suggestions.
//!
//! The first three carry the checkout error enum (four codes), the last two a plain string: the
//! schemas disagree with each other, and each payload follows its own. Nullable fields are always
//! written, because the schemas want the key.

use serde::{Deserialize, Serialize};

use crate::checkout::{CheckoutError, ParsedDiffFile};

macro_rules! request_with_cwd {
    ($(#[$doc:meta])* $name:ident { $($(#[$fdoc:meta])* $field:ident : $ty:ty),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            /// Correlates the answer.
            pub request_id: String,
            /// The workspace directory.
            pub cwd: String,
            $($(#[$fdoc])* pub $field: $ty,)*
        }
    };
}

request_with_cwd! {
    /// `checkout.commits.list.request`.
    CheckoutCommitsListRequest {}
}

request_with_cwd! {
    /// `checkout.worktrees.list.request`.
    CheckoutWorktreesListRequest {}
}

request_with_cwd! {
    /// `checkout.commits.file_diff.request`.
    CheckoutCommitFileDiffRequest {
        /// The commit.
        sha: String,
        /// The file, relative to the repository.
        path: String,
    }
}

request_with_cwd! {
    /// `validate_branch_request`.
    ValidateBranchRequest {
        /// The branch to look for.
        branch_name: String,
    }
}

/// `branch_suggestions_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSuggestionsRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// Keep branches whose name contains this, ignoring case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// At most this many.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Accepted and ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_mode: Option<String>,
}

/// One file of a commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitFile {
    /// The path after the commit.
    pub path: String,
    /// Added lines.
    pub additions: u64,
    /// Removed lines.
    pub deletions: u64,
    /// How the file changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// One commit of a branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    /// The commit id.
    pub sha: String,
    /// The abbreviated id.
    pub short_sha: String,
    /// The first line of the message.
    pub subject: String,
    /// The author's name.
    pub author_name: String,
    /// The author date, ISO 8601.
    pub author_date: String,
    /// False for a commit no remote-tracking ref holds.
    pub is_on_remote: bool,
    /// True for the base's own history, false for the branch's commits.
    pub is_on_base: bool,
    /// The files it changed.
    pub files: Vec<CommitFile>,
}

/// `checkout.commits.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutCommitsListResponse {
    /// The answer body.
    pub payload: CheckoutCommitsListPayload,
}

/// The body of a `checkout.commits.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCommitsListPayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// What the commits were compared against, `null` when there is nothing to compare with.
    pub base_ref: Option<String>,
    /// The commits.
    pub commits: Vec<Commit>,
    /// Why the list is unavailable.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// One worktree of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worktree {
    /// Where it lives.
    pub path: String,
    /// The branch checked out, `null` for a detached head.
    pub branch_name: Option<String>,
    /// The checked-out commit.
    pub head: Option<String>,
    /// When the directory was created, ISO 8601.
    pub created_at: String,
    /// Whether the request's directory is inside it.
    pub contains_cwd: bool,
}

/// `checkout.worktrees.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutWorktreesListResponse {
    /// The answer body.
    pub payload: CheckoutWorktreesListPayload,
}

/// The body of a `checkout.worktrees.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutWorktreesListPayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// The worktrees.
    pub worktrees: Vec<Worktree>,
    /// Why the list is unavailable.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout.commits.file_diff.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutCommitFileDiffResponse {
    /// The answer body.
    pub payload: CheckoutCommitFileDiffPayload,
}

/// The body of a `checkout.commits.file_diff.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCommitFileDiffPayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Echo of the commit.
    pub sha: String,
    /// Echo of the path.
    pub path: String,
    /// The file's patch, `null` when the commit does not touch it.
    pub file: Option<ParsedDiffFile>,
    /// Why the diff is unavailable.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `validate_branch_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateBranchResponse {
    /// The answer body.
    pub payload: ValidateBranchPayload,
}

/// The body of a `validate_branch_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateBranchPayload {
    /// Whether the branch exists, locally or on `origin`.
    pub exists: bool,
    /// The ref that resolved, `null` when none did.
    pub resolved_ref: Option<String>,
    /// Whether it exists only as a remote-tracking branch.
    pub is_remote: bool,
    /// Why the name was refused.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// One suggested branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchDetail {
    /// The branch name.
    pub name: String,
    /// The committer date of its tip, unix seconds.
    pub committer_date: i64,
    /// Whether a local branch has this name.
    pub has_local: bool,
    /// Whether `origin` has a branch with this name.
    pub has_remote: bool,
}

/// `branch_suggestions_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchSuggestionsResponse {
    /// The answer body.
    pub payload: BranchSuggestionsPayload,
}

/// The body of a `branch_suggestions_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchSuggestionsPayload {
    /// The names, in the same order as the details.
    pub branches: Vec<String>,
    /// The names with what is known about each.
    pub branch_details: Vec<BranchDetail>,
    /// Why there are no suggestions.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_commit_uses_the_wire_names() {
        let commit = Commit {
            sha: "a".repeat(40),
            short_sha: "aaaaaaa".into(),
            subject: "s".into(),
            author_name: "n".into(),
            author_date: "2026-11-28T00:00:00Z".into(),
            is_on_remote: false,
            is_on_base: true,
            files: vec![CommitFile {
                path: "x".into(),
                additions: 1,
                deletions: 2,
                status: Some("modified".into()),
            }],
        };
        let value = serde_json::to_value(&commit).unwrap();
        assert_eq!(value["shortSha"], "aaaaaaa");
        assert_eq!(value["isOnRemote"], false);
        assert_eq!(value["isOnBase"], true);
        assert_eq!(value["files"][0]["status"], "modified");
    }

    #[test]
    fn an_unavailable_list_writes_its_nulls() {
        let answer = CheckoutCommitsListResponse {
            payload: CheckoutCommitsListPayload {
                cwd: "c".into(),
                base_ref: None,
                commits: vec![],
                error: None,
                request_id: "r".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({ "payload": { "cwd": "c", "baseRef": null, "commits": [], "error": null, "requestId": "r" } })
        );
    }

    #[test]
    fn requests_read_their_optional_fields() {
        let request: BranchSuggestionsRequest = serde_json::from_value(
            json!({ "requestId": "r", "cwd": "c", "query": "x", "limit": 5, "refMode": "exact" }),
        )
        .unwrap();
        assert_eq!(request.limit, Some(5));
        let validate: ValidateBranchRequest =
            serde_json::from_value(json!({ "requestId": "r", "cwd": "c", "branchName": "b" }))
                .unwrap();
        assert_eq!(validate.branch_name, "b");
    }
}
