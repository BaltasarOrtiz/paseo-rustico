//! A read-only `gh` behind a closed argv whitelist and a trait tests can fake.
//!
//! The PR surfaces this daemon serves are reads, so the adapter can only spell three shapes:
//! `gh pr view --json <FIELDS>`, `gh pr list --state all --head <head> --limit 10 --json <FIELDS>`
//! and `gh auth status --hostname <host>`. There is no builder for `pr create`, `pr merge`,
//! `pr edit`, `api` or any `-X`, and no caller-supplied flag: a refused argument never reaches a
//! process. No shell, one `Vec<String>` argument list, prompting impossible, and a bounded run that
//! is killed when it outlives the timeout.
//!
//! See also: `guidelines/33-client-parity-findings.md`.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

/// The JSON fields one PR answer carries.
///
/// Fixed and shared by both readers so a field cannot be asked for by a caller, and so the two
/// answers stay the same shape.
pub const STATUS_FIELDS: &str = "number,url,title,state,isDraft,baseRefName,headRefName,headRefOid,updatedAt,mergedAt,reviewDecision,mergeable,headRepositoryOwner,statusCheckRollup";

/// How long one `gh` invocation may take before it is killed.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The list read never asks for more than this many candidates.
const LIST_LIMIT: &str = "10";

/// One pull request, as `gh pr view` and `gh pr list` print it.
///
/// Every key is optional on the wire: a missing key takes its default instead of failing the
/// parse, because the app can render a PR whose review state is unknown.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PrView {
    /// The PR number.
    pub number: Option<u64>,
    /// Its URL on the forge, empty when gh printed none.
    pub url: String,
    /// Its title, empty when gh printed none.
    pub title: String,
    /// `OPEN`, `CLOSED` or `MERGED`, as gh spells it.
    pub state: String,
    /// Whether it is a draft; `false` when gh printed `null` or nothing.
    #[serde(deserialize_with = "bool_or_false")]
    pub is_draft: bool,
    /// The branch it targets.
    pub base_ref_name: String,
    /// The branch it comes from.
    pub head_ref_name: String,
    /// The head commit, when gh resolved one.
    pub head_ref_oid: Option<String>,
    /// When it was last touched, as gh prints the timestamp.
    pub updated_at: Option<String>,
    /// When it was merged, `None` while it is not.
    pub merged_at: Option<String>,
    /// Gh's review decision, when it has one.
    pub review_decision: Option<String>,
    /// Gh's mergeability, when it has a verdict.
    pub mergeable: Option<String>,
    /// The raw status rollup; the status projection owns its meaning, not this adapter.
    pub status_check_rollup: Option<serde_json::Value>,
}

/// `gh pr view --json <FIELDS>`: the current branch's PR.
pub fn view_argv() -> Vec<String> {
    vec![
        "pr".to_string(),
        "view".to_string(),
        "--json".to_string(),
        STATUS_FIELDS.to_string(),
    ]
}

/// `gh pr list --state all --head <head> --limit 10 --json <FIELDS>`: the fallback read.
///
/// `head` is a branch name that arrives from a client, so it is validated before it can become an
/// argument: a name that starts with a dash would be read by gh as an option.
pub fn list_argv(head: &str) -> Result<Vec<String>, GhError> {
    validate_head(head)?;
    Ok(vec![
        "pr".to_string(),
        "list".to_string(),
        "--state".to_string(),
        "all".to_string(),
        "--head".to_string(),
        head.to_string(),
        "--limit".to_string(),
        LIST_LIMIT.to_string(),
        "--json".to_string(),
        STATUS_FIELDS.to_string(),
    ])
}

/// `gh auth status --hostname <host>`: whether gh holds a token for the forge.
///
/// The host is lowercased so `GitHub.COM` and `github.com` probe the same account.
pub fn auth_argv(host: &str) -> Result<Vec<String>, GhError> {
    let valid = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !valid || host.starts_with('-') {
        return Err(GhError::Refused {
            message: format!("refusing a forge host: {host:?}"),
        });
    }
    Ok(vec![
        "auth".to_string(),
        "status".to_string(),
        "--hostname".to_string(),
        host.to_ascii_lowercase(),
    ])
}

/// A branch name is only accepted when it cannot be read as an option or a range.
fn validate_head(head: &str) -> Result<(), GhError> {
    let valid = !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if !valid || head.starts_with('-') || head.contains("..") {
        return Err(GhError::Refused {
            message: format!("refusing a head ref: {head:?}"),
        });
    }
    Ok(())
}

/// One JSON object, `None` when it names no PR.
pub fn parse_view(stdout: &str) -> Result<Option<PrView>, GhError> {
    let value: serde_json::Value =
        serde_json::from_str(stdout).map_err(|error| GhError::Failed {
            message: format!("gh printed no PR: {error}"),
        })?;
    // A struct with every field defaulted would also accept a zero-element sequence; this answer
    // is required to be the object gh prints.
    if !value.is_object() {
        return Err(GhError::Failed {
            message: "gh printed no PR: not a JSON object".to_string(),
        });
    }
    let view: PrView = serde_json::from_value(value).map_err(|error| GhError::Failed {
        message: format!("gh printed no PR: {error}"),
    })?;
    Ok(with_identity(view))
}

/// A JSON array, entries without a URL or a title dropped.
pub fn parse_list(stdout: &str) -> Result<Vec<PrView>, GhError> {
    let list: Vec<PrView> = serde_json::from_str(stdout).map_err(|error| GhError::Failed {
        message: format!("gh printed no PR list: {error}"),
    })?;
    Ok(list.into_iter().filter_map(with_identity).collect())
}

/// The one rule both readers share: a PR the app cannot link to or name is not a PR.
fn with_identity(view: PrView) -> Option<PrView> {
    if view.url.is_empty() || view.title.is_empty() {
        None
    } else {
        Some(view)
    }
}

/// The best candidate for `head`: same branch, open first, then newest, then highest number.
pub fn pick_candidate(candidates: Vec<PrView>, head: &str) -> Option<PrView> {
    let mut matching: Vec<PrView> = candidates
        .into_iter()
        .filter(|candidate| candidate.head_ref_name == head)
        .collect();
    matching.sort_by(|left, right| {
        let openness = is_open(right).cmp(&is_open(left));
        if openness == std::cmp::Ordering::Equal {
            let updated = right.updated_at.cmp(&left.updated_at);
            if updated == std::cmp::Ordering::Equal {
                return right.number.cmp(&left.number);
            }
            updated
        } else {
            openness
        }
    });
    matching.into_iter().next()
}

/// Whether gh calls this PR open.
fn is_open(view: &PrView) -> bool {
    view.state.eq_ignore_ascii_case("open")
}

/// Whether the local `gh` can answer for a forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    /// A token for the host was found.
    Authenticated,
    /// gh ran and holds no usable token for the host.
    Unauthenticated,
    /// No `gh` program could be started.
    Missing,
}

/// Why a `gh` read produced no usable answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GhError {
    /// No `gh` program could be started.
    #[error("gh is not available")]
    Missing,
    /// The invocation failed, timed out, or printed something unusable.
    #[error("gh failed: {message}")]
    Failed {
        /// What went wrong, in the words of gh or of the runner.
        message: String,
    },
    /// The argument would not have been one of the three accepted shapes.
    #[error("{message}")]
    Refused {
        /// What was refused.
        message: String,
    },
}

/// A `gh` executed with one argument vector and a bounded wait.
#[derive(Debug, Clone)]
pub struct Gh {
    program: PathBuf,
    timeout: Duration,
}

impl Default for Gh {
    fn default() -> Self {
        Self {
            program: PathBuf::from("gh"),
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

impl Gh {
    /// The same adapter, pointed at another program: a fixture in a test, never a network remote.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = program.into();
        self
    }

    /// Runs one already-whitelisted argv in `cwd`, with prompting impossible.
    async fn run(&self, cwd: Option<&Path>, argv: &[String]) -> Result<Output, GhError> {
        let mut command = tokio::process::Command::new(&self.program);
        command
            .args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1");
        if let Some(directory) = cwd {
            command.current_dir(directory);
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let child = command.spawn().map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => GhError::Missing,
            _ => GhError::Failed {
                message: format!("gh could not be started: {error}"),
            },
        })?;
        let collected = tokio::time::timeout(self.timeout, child.wait_with_output())
            .await
            .map_err(|_| GhError::Failed {
                message: format!(
                    "gh did not answer within {} seconds",
                    self.timeout.as_secs()
                ),
            })?;
        let output = collected.map_err(|error| GhError::Failed {
            message: format!("gh could not be read: {error}"),
        })?;
        Ok(Output {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

/// What one invocation wrote.
struct Output {
    success: bool,
    stdout: String,
    stderr: String,
}

impl Output {
    /// The failure message: gh's own words, or a plain one when it wrote none.
    fn message(&self) -> String {
        if self.stderr.is_empty() {
            "gh exited with a failure".to_string()
        } else {
            self.stderr.clone()
        }
    }
}

/// The PR reads, behind a trait so a test never spawns `gh`.
pub trait GhApi: Send + Sync {
    /// The current branch's PR, or the best candidate for `head` when the view answers nothing.
    fn pr_view<'a>(
        &'a self,
        cwd: &'a Path,
        head: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PrView>, GhError>> + Send + 'a>>;

    /// Whether gh holds a token for `host`.
    fn auth_status<'a>(
        &'a self,
        host: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AuthState, GhError>> + Send + 'a>>;
}

impl GhApi for Gh {
    fn pr_view<'a>(
        &'a self,
        cwd: &'a Path,
        head: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PrView>, GhError>> + Send + 'a>> {
        Box::pin(async move {
            let argv = view_argv();
            let from_view = match self.run(Some(cwd), &argv).await {
                Ok(output) if output.success => parse_view(&output.stdout).ok().flatten(),
                _ => None,
            };
            if let Some(view) = from_view {
                return Ok(Some(view));
            }
            // The view answers nothing on a checkout whose branch has no PR record; list is the
            // documented fallback, and a list failure is the failure the caller hears about. A
            // detached head has no branch to list for, so the fallback is skipped instead of
            // refusing a request that already has its answer.
            let Ok(argv) = list_argv(head) else {
                return Ok(None);
            };
            match self.run(Some(cwd), &argv).await {
                Ok(output) if output.success => {
                    parse_list(&output.stdout).map(|candidates| pick_candidate(candidates, head))
                }
                Ok(output) => Err(GhError::Failed {
                    message: output.message(),
                }),
                Err(GhError::Missing) => Err(GhError::Failed {
                    message: "gh is not available".to_string(),
                }),
                Err(error) => Err(error),
            }
        })
    }

    fn auth_status<'a>(
        &'a self,
        host: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AuthState, GhError>> + Send + 'a>> {
        Box::pin(async move {
            let argv = auth_argv(host)?;
            match self.run(None, &argv).await {
                Ok(output) if output.success => Ok(AuthState::Authenticated),
                Ok(_) => Ok(AuthState::Unauthenticated),
                Err(GhError::Missing) => Ok(AuthState::Missing),
                Err(error) => Err(error),
            }
        })
    }
}

/// Reads a `bool` and turns gh's `null` into `false`.
fn bool_or_false<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(<Option<bool> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(head: &str, state: &str, updated: Option<&str>, number: u64) -> PrView {
        PrView {
            number: Some(number),
            url: format!("https://github.com/o/r/pull/{number}"),
            title: format!("PR {number}"),
            state: state.to_string(),
            head_ref_name: head.to_string(),
            updated_at: updated.map(str::to_string),
            ..PrView::default()
        }
    }

    const VIEW: &str = r#"{"number":12,"url":"https://github.com/o/r/pull/12","title":"Fix it","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"feature/x","headRefOid":"abc123","updatedAt":"2026-01-02T00:00:00Z","mergedAt":null,"reviewDecision":"APPROVED","mergeable":"MERGEABLE","headRepositoryOwner":{"login":"o"},"statusCheckRollup":[{"name":"ci"}]}"#;

    #[test]
    fn the_field_list_is_the_one_upstream_asks_for() {
        assert_eq!(
            STATUS_FIELDS,
            "number,url,title,state,isDraft,baseRefName,headRefName,headRefOid,updatedAt,mergedAt,reviewDecision,mergeable,headRepositoryOwner,statusCheckRollup"
        );
    }

    #[test]
    fn the_view_argv_is_exactly_one_read() {
        assert_eq!(
            view_argv(),
            vec![
                "pr".to_string(),
                "view".to_string(),
                "--json".to_string(),
                STATUS_FIELDS.to_string()
            ]
        );
    }

    #[test]
    fn the_list_argv_pins_its_flags() {
        assert_eq!(
            list_argv("feature/x").expect("a valid head"),
            vec![
                "pr".to_string(),
                "list".to_string(),
                "--state".to_string(),
                "all".to_string(),
                "--head".to_string(),
                "feature/x".to_string(),
                "--limit".to_string(),
                "10".to_string(),
                "--json".to_string(),
                STATUS_FIELDS.to_string()
            ]
        );
    }

    #[test]
    fn the_auth_argv_lowercases_the_host() {
        assert_eq!(
            auth_argv("GitHub.COM").expect("a valid host"),
            vec![
                "auth".to_string(),
                "status".to_string(),
                "--hostname".to_string(),
                "github.com".to_string()
            ]
        );
    }

    #[test]
    fn a_refused_head_never_reaches_a_process() {
        for head in [
            "-oops",
            "a..b",
            "with space",
            "semi;colon",
            "pipe|x",
            "back`tick`",
            "amp&and",
            "dollar$(x)",
            "",
            "tab\tchar",
            "newline\nchar",
        ] {
            let refused = matches!(list_argv(head), Err(GhError::Refused { .. }));
            assert!(refused, "head {head:?} must be refused");
        }
    }

    #[test]
    fn a_refused_host_never_reaches_a_process() {
        for host in [
            "github.com/x",
            "host:443",
            "-github.com",
            "",
            "host name",
            "a@b",
        ] {
            let refused = matches!(auth_argv(host), Err(GhError::Refused { .. }));
            assert!(refused, "host {host:?} must be refused");
        }
    }

    #[test]
    fn the_whitelist_holds_three_read_shapes_and_nothing_mutating() {
        let shapes = vec![
            view_argv(),
            list_argv("main").expect("a valid head"),
            auth_argv("github.com").expect("a valid host"),
        ];
        assert_eq!(shapes.len(), 3);
        for argv in &shapes {
            let verb = format!("{} {}", argv[0], argv[1]);
            assert!(
                matches!(verb.as_str(), "pr view" | "pr list" | "auth status"),
                "{verb} is not an accepted shape"
            );
            for word in argv {
                assert!(
                    !["create", "merge", "edit", "api"].contains(&word.as_str()),
                    "{word} must never be a word of an accepted argv"
                );
                assert!(!word.starts_with("-X"), "-X must never be accepted");
            }
        }
        // The fixed flags survive a valid head: nothing about the head can rewrite the query.
        let argv = list_argv("main").expect("a valid head");
        assert!(argv.windows(2).any(|pair| pair == ["--state", "all"]));
        assert!(argv.windows(2).any(|pair| pair == ["--limit", "10"]));
    }

    #[test]
    fn a_view_parses_every_field() {
        let parsed = parse_view(VIEW).expect("valid JSON").expect("a PR");
        assert_eq!(parsed.number, Some(12));
        assert_eq!(parsed.url, "https://github.com/o/r/pull/12");
        assert_eq!(parsed.title, "Fix it");
        assert_eq!(parsed.state, "OPEN");
        assert!(!parsed.is_draft);
        assert_eq!(parsed.base_ref_name, "main");
        assert_eq!(parsed.head_ref_name, "feature/x");
        assert_eq!(parsed.head_ref_oid.as_deref(), Some("abc123"));
        assert_eq!(parsed.updated_at.as_deref(), Some("2026-01-02T00:00:00Z"));
        assert_eq!(parsed.merged_at, None);
        assert_eq!(parsed.review_decision.as_deref(), Some("APPROVED"));
        assert_eq!(parsed.mergeable.as_deref(), Some("MERGEABLE"));
        assert!(parsed.status_check_rollup.is_some());
    }

    #[test]
    fn a_view_keeps_sensible_defaults_when_keys_are_missing() {
        let parsed = parse_view(r#"{"url":"u","title":"t"}"#)
            .expect("valid JSON")
            .expect("a PR");
        assert_eq!(parsed.number, None);
        assert_eq!(parsed.state, "");
        assert!(!parsed.is_draft);
        assert_eq!(parsed.base_ref_name, "");
        assert_eq!(parsed.head_ref_name, "");
        assert_eq!(parsed.head_ref_oid, None);
        assert_eq!(parsed.updated_at, None);
        assert_eq!(parsed.merged_at, None);
        assert_eq!(parsed.review_decision, None);
        assert_eq!(parsed.mergeable, None);
        assert_eq!(parsed.status_check_rollup, None);

        // gh writes null for a draft that is not one and for a merged date that never happened.
        let nulls = parse_view(r#"{"url":"u","title":"t","isDraft":null,"mergedAt":null}"#)
            .expect("valid JSON")
            .expect("a PR");
        assert!(!nulls.is_draft);
        assert_eq!(nulls.merged_at, None);
    }

    #[test]
    fn a_view_without_a_url_or_a_title_is_no_pr() {
        assert_eq!(
            parse_view(r#"{"title":"only a title"}"#).expect("valid JSON"),
            None
        );
        assert_eq!(
            parse_view(r#"{"url":"only a url"}"#).expect("valid JSON"),
            None
        );
        assert_eq!(parse_view(r"{}").expect("valid JSON"), None);
    }

    #[test]
    fn a_view_that_is_not_json_fails() {
        assert!(matches!(
            parse_view("not json"),
            Err(GhError::Failed { .. })
        ));
        assert!(matches!(parse_view(""), Err(GhError::Failed { .. })));
        assert!(matches!(parse_view("[]"), Err(GhError::Failed { .. })));
    }

    #[test]
    fn a_list_drops_entries_without_a_url_or_a_title() {
        let stdout = r#"[{"number":1,"url":"u1","title":"t1","headRefName":"a"},
                         {"number":2,"url":"","title":"t2"},
                         {"number":3,"url":"u3","title":""}]"#;
        let parsed = parse_list(stdout).expect("valid JSON");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].number, Some(1));
    }

    #[test]
    fn an_empty_list_is_an_empty_answer() {
        assert_eq!(parse_list("[]").expect("valid JSON"), Vec::<PrView>::new());
        assert!(matches!(parse_list("{}"), Err(GhError::Failed { .. })));
    }

    #[test]
    fn a_candidate_must_match_the_head() {
        let candidates = vec![view("other", "OPEN", Some("2026-01-01"), 1)];
        assert!(pick_candidate(candidates, "feature/x").is_none());
    }

    #[test]
    fn an_open_candidate_beats_a_closed_one() {
        let candidates = vec![
            view("feature/x", "MERGED", Some("2026-01-05"), 9),
            view("feature/x", "OPEN", Some("2026-01-01"), 1),
        ];
        let picked = pick_candidate(candidates, "feature/x").expect("a candidate");
        assert_eq!(picked.number, Some(1));
    }

    #[test]
    fn the_newest_update_wins_within_one_state() {
        let candidates = vec![
            view("feature/x", "OPEN", Some("2026-01-01T00:00:00Z"), 1),
            view("feature/x", "OPEN", Some("2026-02-01T00:00:00Z"), 2),
            view("feature/x", "OPEN", None, 3),
        ];
        let picked = pick_candidate(candidates, "feature/x").expect("a candidate");
        assert_eq!(picked.number, Some(2));
    }

    #[test]
    fn the_highest_number_breaks_a_tie() {
        let candidates = vec![
            view("feature/x", "OPEN", Some("2026-01-01"), 4),
            view("feature/x", "OPEN", Some("2026-01-01"), 7),
        ];
        let picked = pick_candidate(candidates, "feature/x").expect("a candidate");
        assert_eq!(picked.number, Some(7));
    }

    #[test]
    fn no_candidate_is_none() {
        assert!(pick_candidate(Vec::new(), "feature/x").is_none());
    }
}
