//! The pure half of the forge surface: a remote URL to a web address, and a PR view to the wire
//! status.
//!
//! Nothing here performs I/O. `parse_remote` reads a string a caller already has, and
//! `status_from_view` projects the answer gh already printed. That keeps the mapping testable as a
//! table and keeps the process boundary in the gh module.
//!
//! See also: guidelines/33-client-parity-findings.md.

use paseo_proto::checkout::{CheckoutPrCheck, CheckoutPrStatus, ForgeMergeable, ForgeWeb};

use crate::gh::PrView;

/// A remote URL split into the host the forge lives on and the repository path under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// The lowercased host, with a non-default port still attached.
    pub host: String,
    /// The repository path, without leading or trailing slashes and without a trailing .git.
    pub path: String,
}

/// Split a remote URL into its host and repository path.
///
/// The scp-like form is tried first because a user can paste it straight from a clone command,
/// and it carries no transport to inspect. Everything else must name https, http or ssh: a
/// transport this daemon cannot turn into a web address is not a remote it reports.
pub fn parse_remote(url: &str) -> Option<Remote> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if let Some((host, path)) = parse_scp_like(url) {
        return finish_remote(host, path);
    }
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(
        scheme.to_ascii_lowercase().as_str(),
        "https" | "http" | "ssh"
    ) {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    finish_remote(authority, path)
}

/// The scp-like form: exactly one user before the first colon, which bounds the host.
fn parse_scp_like(url: &str) -> Option<(&str, &str)> {
    if url.contains("://") {
        return None;
    }
    let (authority, path) = url.split_once(':')?;
    let (user, host) = authority.split_once('@')?;
    if user.is_empty() || host.is_empty() || host.contains('@') {
        return None;
    }
    Some((host, path))
}

/// Normalize both halves, and refuse a remote that has nothing on either side.
fn finish_remote(host: &str, path: &str) -> Option<Remote> {
    let host = normalize_host(host);
    if host.is_empty() {
        return None;
    }
    let path = normalize_path(path);
    if path.is_empty() {
        return None;
    }
    Some(Remote { host, path })
}

/// Lowercase the host, drop its trailing dots, and keep only a meaningful port.
fn normalize_host(authority: &str) -> String {
    let (name, port) = split_port(authority.trim());
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    let port = port.filter(|port| !matches!(*port, "80" | "443" | "22"));
    port.map_or_else(|| name.clone(), |port| format!("{name}:{port}"))
}

/// Split a trailing port off an authority, when it really is a port.
fn split_port(authority: &str) -> (&str, Option<&str>) {
    match authority.rsplit_once(':') {
        Some((name, port))
            if !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            (name, Some(port))
        }
        _ => (authority, None),
    }
}

/// Decode, trim, and drop the .git suffix a clone URL carries.
fn normalize_path(raw: &str) -> String {
    let decoded = percent_decode(raw);
    let trimmed = decoded.trim_matches('/');
    trimmed.strip_suffix(".git").unwrap_or(trimmed).to_string()
}

/// Decode the %XX escapes a URL path can carry, leaving anything else alone.
///
/// A tiny helper instead of a crate: the payload is a repository path, and the only escape a
/// forge produces there is the percent-encoded space or separator in a name.
fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The value of one hexadecimal digit.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The forge brand a host belongs to, None for a host this daemon does not know.
pub fn brand_for_host(host: &str) -> Option<&'static str> {
    match host.to_ascii_lowercase().as_str() {
        "github.com" | "ssh.github.com" => Some("github"),
        "gitlab.com" => Some("gitlab"),
        "gitea.com" => Some("gitea"),
        "codeberg.org" => Some("codeberg"),
        _ => None,
    }
}

/// Whether the host is served by GitHub.
pub fn is_github(host: &str) -> bool {
    brand_for_host(host) == Some("github")
}

/// The web host a remote host maps to.
///
/// A cloud SSH alias answers a different name than it is dialed on; every other host is already
/// the web host, because a forge serves its repositories there.
pub fn web_host(host: &str) -> String {
    if host.eq_ignore_ascii_case("ssh.github.com") {
        "github.com".to_string()
    } else {
        host.to_string()
    }
}

/// The forgeWeb value a remote URL produces.
///
/// referenceRepository needs a network gh repo view, so this phase omits it (S10.2).
pub fn forge_web(remote_url: &str) -> Option<ForgeWeb> {
    let remote = parse_remote(remote_url)?;
    Some(ForgeWeb {
        host: web_host(&remote.host),
        reference_repository: None,
    })
}

/// Project one gh pr view answer onto the wire status.
pub fn status_from_view(view: &PrView, brand: &str) -> CheckoutPrStatus {
    let is_merged = view.merged_at.as_deref().is_some_and(|at| !at.is_empty());
    let state = if is_merged {
        "merged".to_string()
    } else {
        view.state.to_lowercase()
    };
    let halves = split_pr_url(&view.url);
    let project_path = halves
        .as_ref()
        .map(|(owner, name)| format!("{owner}/{name}"));
    let (repo_owner, repo_name) = match halves {
        Some((owner, name)) => (Some(owner), Some(name)),
        None => (None, None),
    };
    let checks = checks_from_rollup(view.status_check_rollup.as_ref());
    let checks_status = checks_status(&checks);
    CheckoutPrStatus {
        forge: Some(brand.to_string()),
        project_path,
        number: view.number,
        url: view.url.clone(),
        title: view.title.clone(),
        state,
        base_ref_name: view.base_ref_name.clone(),
        head_ref_name: view.head_ref_name.clone(),
        is_merged,
        is_draft: view.is_draft,
        mergeable: mergeable_from(view.mergeable.as_deref()),
        checks,
        checks_status,
        review_decision: review_decision(view.review_decision.as_deref()),
        repo_owner,
        repo_name,
    }
}

/// Gh's mergeability, as the wire enum spells it.
fn mergeable_from(raw: Option<&str>) -> ForgeMergeable {
    match raw {
        Some("MERGEABLE") => ForgeMergeable::Mergeable,
        Some("CONFLICTING") => ForgeMergeable::Conflicting,
        _ => ForgeMergeable::Unknown,
    }
}

/// Gh's review decision, as the wire spells it.
fn review_decision(raw: Option<&str>) -> Option<String> {
    match raw? {
        "APPROVED" => Some("approved".to_string()),
        "CHANGES_REQUESTED" => Some("changes_requested".to_string()),
        "REVIEW_REQUIRED" => Some("pending".to_string()),
        _ => None,
    }
}

/// Project a statusCheckRollup value onto the wire checks.
///
/// The rollup is an array on a current gh and an object with contexts on an older one, so both
/// are read. A duplicate name is a rerun of the same check: the newest entry wins, in the
/// position the name first appeared.
pub fn checks_from_rollup(rollup: Option<&serde_json::Value>) -> Vec<CheckoutPrCheck> {
    let Some(nodes) = rollup_nodes(rollup) else {
        return Vec::new();
    };
    let mut kept: Vec<(CheckoutPrCheck, Rank)> = Vec::new();
    for node in nodes {
        let Some((check, rank)) = check_from_node(node) else {
            continue;
        };
        match kept
            .iter()
            .position(|(existing, _)| existing.name == check.name)
        {
            Some(index) => {
                if rank.is_newer_than(&kept[index].1) {
                    kept[index] = (check, rank);
                }
            }
            None => kept.push((check, rank)),
        }
    }
    kept.into_iter().map(|(check, _)| check).collect()
}

/// The nodes of a rollup, whichever of the two shapes it has.
fn rollup_nodes(rollup: Option<&serde_json::Value>) -> Option<&[serde_json::Value]> {
    let value = rollup?;
    if let Some(items) = value.as_array() {
        return Some(items.as_slice());
    }
    value.get("contexts")?.as_array().map(Vec::as_slice)
}

/// One node of the rollup, when it is a check this daemon can describe.
fn check_from_node(node: &serde_json::Value) -> Option<(CheckoutPrCheck, Rank)> {
    let typename = node.get("__typename")?.as_str()?;
    let (name, status, url) = match typename {
        "CheckRun" => (
            node.get("name")?.as_str()?,
            check_run_status(conclusion_of(node)),
            node.get("detailsUrl").and_then(serde_json::Value::as_str),
        ),
        "StatusContext" => (
            node.get("context")?.as_str()?,
            status_context_status(state_of(node)),
            node.get("targetUrl").and_then(serde_json::Value::as_str),
        ),
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    Some((
        CheckoutPrCheck {
            name: name.to_string(),
            status: status.to_string(),
            url: url.map(str::to_string),
        },
        rank_of(node),
    ))
}

/// A `CheckRun`'s conclusion, as the wire spells it.
fn check_run_status(conclusion: Option<&str>) -> &'static str {
    match conclusion {
        Some("SUCCESS") => "success",
        Some("FAILURE" | "TIMED_OUT" | "ACTION_REQUIRED") => "failure",
        Some("CANCELLED") => "cancelled",
        Some("SKIPPED" | "NEUTRAL") => "skipped",
        _ => "pending",
    }
}

/// A `StatusContext`'s state, as the wire spells it.
///
/// PENDING and EXPECTED are pending, and so is a state this daemon does not model: a check the
/// forge is still deciding is not one it can call finished.
fn status_context_status(state: Option<&str>) -> &'static str {
    match state {
        Some("SUCCESS") => "success",
        Some("FAILURE" | "ERROR") => "failure",
        _ => "pending",
    }
}

/// The conclusion a `CheckRun` carries, when it printed one.
fn conclusion_of(node: &serde_json::Value) -> Option<&str> {
    node.get("conclusion").and_then(serde_json::Value::as_str)
}

/// The state a `StatusContext` carries, when it printed one.
fn state_of(node: &serde_json::Value) -> Option<&str> {
    node.get("state").and_then(serde_json::Value::as_str)
}

/// How new one entry is: the workflow run it belongs to, else when it started.
struct Rank {
    workflow_run_id: Option<u64>,
    at: Option<String>,
}

impl Rank {
    /// Whether this entry is newer than another of the same name.
    fn is_newer_than(&self, other: &Self) -> bool {
        if let (Some(mine), Some(theirs)) = (self.workflow_run_id, other.workflow_run_id) {
            return mine > theirs;
        }
        match (self.at.as_deref(), other.at.as_deref()) {
            (Some(mine), Some(theirs)) => mine > theirs,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// The rank one node carries, from the newest timestamp it printed.
fn rank_of(node: &serde_json::Value) -> Rank {
    Rank {
        workflow_run_id: node
            .get("workflowRunId")
            .and_then(serde_json::Value::as_u64),
        at: ["completedAt", "startedAt", "createdAt"]
            .iter()
            .find_map(|key| node.get(*key).and_then(serde_json::Value::as_str))
            .map(str::to_string),
    }
}

/// The worst outcome across the checks.
pub fn checks_status(checks: &[CheckoutPrCheck]) -> String {
    if checks.is_empty() {
        return "none".to_string();
    }
    if checks.iter().any(|check| check.status == "failure") {
        return "failure".to_string();
    }
    if checks.iter().any(|check| check.status == "pending") {
        return "pending".to_string();
    }
    "success".to_string()
}

/// The owner and name halves of a forge pull-request URL.
///
/// Only a path with owner, name, pull and a number answers: a forge also serves URLs whose path
/// happens to contain none of that, and guessing an owner from them would put a wrong name on the
/// wire.
pub fn split_pr_url(url: &str) -> Option<(String, String)> {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let path = url.split_once("://").map_or(url, |(_, rest)| rest);
    let path = path.split_once('/').map_or("", |(_, rest)| rest);
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let pull = segments.iter().position(|segment| *segment == "pull")?;
    if pull < 2 {
        return None;
    }
    let number = segments.get(pull + 1)?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some((
        segments[pull - 2].to_string(),
        segments[pull - 1].to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        brand_for_host, checks_from_rollup, checks_status, forge_web, is_github, parse_remote,
        split_pr_url, status_from_view, web_host, Remote,
    };
    use crate::gh::PrView;
    use paseo_proto::checkout::{CheckoutPrCheck, ForgeMergeable, ForgeWeb};

    fn remote(host: &str, path: &str) -> Remote {
        Remote {
            host: host.to_string(),
            path: path.to_string(),
        }
    }

    fn check(name: &str, status: &str, url: Option<&str>) -> CheckoutPrCheck {
        CheckoutPrCheck {
            name: name.to_string(),
            status: status.to_string(),
            url: url.map(str::to_string),
        }
    }

    #[test]
    fn a_remote_url_parses_to_host_and_path() {
        for (url, expected) in [
            (
                "git@github.com:acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com/acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com/acme/widget",
                remote("github.com", "acme/widget"),
            ),
            (
                "ssh://git@github.com:22/acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com:443/acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com:8443/acme/widget.git",
                remote("github.com:8443", "acme/widget"),
            ),
            (
                "HTTPS://GitHub.COM/acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://user:token@github.com/acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com/acme/widget/",
                remote("github.com", "acme/widget"),
            ),
            (
                "https://github.com/acme/my%20widget.git",
                remote("github.com", "acme/my widget"),
            ),
            (
                "https://github.com./acme/widget.git",
                remote("github.com", "acme/widget"),
            ),
            (
                "ssh://git@ssh.github.com:443/acme/widget.git",
                remote("ssh.github.com", "acme/widget"),
            ),
        ] {
            assert_eq!(parse_remote(url), Some(expected), "{url}");
        }
    }

    #[test]
    fn the_scp_like_form_needs_a_user_and_a_colon() {
        assert_eq!(
            parse_remote("user@host:acme/widget"),
            Some(remote("host", "acme/widget"))
        );
        // No user before the colon, so this is neither the scp form nor a URL.
        assert_eq!(parse_remote("github.com:acme/widget"), None);
    }

    #[test]
    fn a_remote_that_is_not_a_forge_url_does_not_parse() {
        for url in [
            "",
            " ",
            "garbage",
            "git://github.com/acme/widget.git",
            "https://github.com",
            "https://github.com/",
            "https:///acme/widget.git",
            "ssh://git@/acme/widget.git",
            "C:/repos/widget",
        ] {
            assert_eq!(parse_remote(url), None, "{url}");
        }
    }

    #[test]
    fn every_known_host_has_its_brand() {
        for (host, brand) in [
            ("github.com", Some("github")),
            ("ssh.github.com", Some("github")),
            ("gitlab.com", Some("gitlab")),
            ("gitea.com", Some("gitea")),
            ("codeberg.org", Some("codeberg")),
            ("git.example.com", None),
            ("bitbucket.org", None),
            ("", None),
        ] {
            assert_eq!(brand_for_host(host), brand, "{host}");
        }
    }

    #[test]
    fn the_web_host_maps_the_github_ssh_alias_and_passes_the_rest_through() {
        for (host, web) in [
            ("ssh.github.com", "github.com"),
            ("github.com", "github.com"),
            ("gitlab.com", "gitlab.com"),
            ("gitea.com", "gitea.com"),
            ("codeberg.org", "codeberg.org"),
            ("git.example.com", "git.example.com"),
            ("github.com:8443", "github.com:8443"),
        ] {
            assert_eq!(web_host(host), web, "{host}");
        }
    }

    #[test]
    fn only_github_counts_as_github() {
        assert!(is_github("github.com"));
        assert!(is_github("ssh.github.com"));
        assert!(!is_github("gitlab.com"));
        assert!(!is_github("git.example.com"));
    }

    #[test]
    fn a_remote_resolves_to_the_forge_web_address() {
        assert_eq!(
            forge_web("git@github.com:acme/widget.git"),
            Some(ForgeWeb {
                host: "github.com".to_string(),
                reference_repository: None,
            })
        );
        assert_eq!(
            forge_web("git@gitlab.com:acme/widget.git").map(|web| web.host),
            Some("gitlab.com".to_string())
        );
        assert_eq!(
            forge_web("https://codeberg.org/acme/widget.git").map(|web| web.host),
            Some("codeberg.org".to_string())
        );
        assert_eq!(
            forge_web("ssh://git@ssh.github.com:22/acme/widget.git").map(|web| web.host),
            Some("github.com".to_string())
        );
        assert_eq!(
            forge_web("https://git.example.com/acme/widget.git").map(|web| web.host),
            Some("git.example.com".to_string())
        );
        assert_eq!(forge_web("garbage"), None);
        assert_eq!(forge_web(""), None);
    }

    #[test]
    fn a_merged_view_reports_the_merged_state() {
        let view = PrView {
            number: Some(7),
            url: "https://github.com/acme/widget/pull/7".to_string(),
            title: "Add forge metadata".to_string(),
            state: "CLOSED".to_string(),
            base_ref_name: "main".to_string(),
            head_ref_name: "feat/forge".to_string(),
            merged_at: Some("2026-05-01T10:00:00Z".to_string()),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(status.state, "merged");
        assert!(status.is_merged);
        assert_eq!(status.forge.as_deref(), Some("github"));
        assert_eq!(status.number, Some(7));
        assert_eq!(status.url, "https://github.com/acme/widget/pull/7");
        assert_eq!(status.title, "Add forge metadata");
        assert_eq!(status.base_ref_name, "main");
        assert_eq!(status.head_ref_name, "feat/forge");
    }

    #[test]
    fn an_open_view_passes_its_lowercased_state_through() {
        let view = PrView {
            state: "OPEN".to_string(),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(status.state, "open");
        assert!(!status.is_merged);
        assert!(!status.is_draft);
    }

    #[test]
    fn an_empty_merged_at_is_not_merged() {
        let view = PrView {
            state: "Open".to_string(),
            merged_at: Some(String::new()),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(status.state, "open");
        assert!(!status.is_merged);
    }

    #[test]
    fn a_draft_view_reports_the_draft_flag() {
        let view = PrView {
            is_draft: true,
            ..PrView::default()
        };
        assert!(status_from_view(&view, "github").is_draft);
        assert!(!status_from_view(&PrView::default(), "github").is_draft);
    }

    #[test]
    fn mergeable_maps_the_three_known_values_and_defaults_the_rest() {
        for (raw, expected) in [
            (Some("MERGEABLE"), ForgeMergeable::Mergeable),
            (Some("CONFLICTING"), ForgeMergeable::Conflicting),
            (Some("UNKNOWN"), ForgeMergeable::Unknown),
            (Some("SOMETHING_ELSE"), ForgeMergeable::Unknown),
            (Some("mergeable"), ForgeMergeable::Unknown),
            (None, ForgeMergeable::Unknown),
        ] {
            let view = PrView {
                mergeable: raw.map(str::to_string),
                ..PrView::default()
            };
            assert_eq!(
                status_from_view(&view, "github").mergeable,
                expected,
                "{raw:?}"
            );
        }
    }

    #[test]
    fn review_decision_maps_the_three_known_values_and_drops_the_rest() {
        for (raw, expected) in [
            (Some("APPROVED"), Some("approved")),
            (Some("CHANGES_REQUESTED"), Some("changes_requested")),
            (Some("REVIEW_REQUIRED"), Some("pending")),
            (Some("WHATEVER"), None),
            (None, None),
        ] {
            let view = PrView {
                review_decision: raw.map(str::to_string),
                ..PrView::default()
            };
            assert_eq!(
                status_from_view(&view, "gitlab").review_decision.as_deref(),
                expected,
                "{raw:?}"
            );
        }
    }

    #[test]
    fn the_repository_halves_come_from_the_pr_url_path() {
        let view = PrView {
            url: "https://github.com/acme/widget/pull/42".to_string(),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(status.repo_owner.as_deref(), Some("acme"));
        assert_eq!(status.repo_name.as_deref(), Some("widget"));
        assert_eq!(status.project_path.as_deref(), Some("acme/widget"));
    }

    #[test]
    fn an_unparseable_pr_url_leaves_the_repository_halves_absent() {
        let view = PrView {
            url: "not-a-url".to_string(),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(status.repo_owner, None);
        assert_eq!(status.repo_name, None);
        assert_eq!(status.project_path, None);
    }

    #[test]
    fn a_full_rollup_projects_its_checks_and_their_status() {
        let view = PrView {
            status_check_rollup: Some(json!([
                {
                    "__typename": "CheckRun",
                    "name": "build",
                    "conclusion": "SUCCESS",
                    "detailsUrl": "https://ci/build"
                },
                {
                    "__typename": "StatusContext",
                    "context": "deploy",
                    "state": "PENDING",
                    "targetUrl": "https://ci/deploy"
                }
            ])),
            ..PrView::default()
        };
        let status = status_from_view(&view, "github");
        assert_eq!(
            status.checks,
            vec![
                check("build", "success", Some("https://ci/build")),
                check("deploy", "pending", Some("https://ci/deploy")),
            ]
        );
        assert_eq!(status.checks_status, "pending");
    }

    #[test]
    fn checks_status_reports_the_worst_outcome() {
        assert_eq!(checks_status(&[]), "none");
        assert_eq!(checks_status(&[check("x", "success", None)]), "success");
        assert_eq!(
            checks_status(&[check("x", "success", None), check("y", "pending", None)]),
            "pending"
        );
        assert_eq!(
            checks_status(&[check("x", "pending", None), check("y", "failure", None)]),
            "failure"
        );
        assert_eq!(
            checks_status(&[check("x", "cancelled", None), check("y", "skipped", None)]),
            "success"
        );
    }

    #[test]
    fn a_check_run_and_a_status_context_each_map_their_status() {
        let check_run = json!([{
            "__typename": "CheckRun",
            "name": "build",
            "conclusion": "SUCCESS",
            "detailsUrl": "https://ci/build"
        }]);
        assert_eq!(
            checks_from_rollup(Some(&check_run)),
            vec![check("build", "success", Some("https://ci/build"))]
        );

        let legacy = json!({
            "contexts": [{
                "__typename": "StatusContext",
                "context": "ci",
                "state": "SUCCESS",
                "targetUrl": "https://ci/ctx"
            }]
        });
        assert_eq!(
            checks_from_rollup(Some(&legacy)),
            vec![check("ci", "success", Some("https://ci/ctx"))]
        );
    }

    #[test]
    fn every_conclusion_and_state_maps_as_the_projection_says() {
        for (conclusion, expected) in [
            ("SUCCESS", "success"),
            ("FAILURE", "failure"),
            ("TIMED_OUT", "failure"),
            ("ACTION_REQUIRED", "failure"),
            ("CANCELLED", "cancelled"),
            ("SKIPPED", "skipped"),
            ("NEUTRAL", "skipped"),
            ("QUEUED", "pending"),
            ("", "pending"),
        ] {
            let rollup = json!([{
                "__typename": "CheckRun",
                "name": "c",
                "conclusion": conclusion
            }]);
            assert_eq!(
                checks_from_rollup(Some(&rollup))[0].status,
                expected,
                "{conclusion}"
            );
        }

        for (state, expected) in [
            ("SUCCESS", "success"),
            ("FAILURE", "failure"),
            ("ERROR", "failure"),
            ("PENDING", "pending"),
            ("EXPECTED", "pending"),
            ("WEIRD", "pending"),
        ] {
            let rollup = json!([{
                "__typename": "StatusContext",
                "context": "c",
                "state": state
            }]);
            assert_eq!(
                checks_from_rollup(Some(&rollup))[0].status,
                expected,
                "{state}"
            );
        }

        let no_conclusion = json!([{ "__typename": "CheckRun", "name": "c" }]);
        assert_eq!(
            checks_from_rollup(Some(&no_conclusion))[0].status,
            "pending"
        );
        let no_state = json!([{ "__typename": "StatusContext", "context": "c" }]);
        assert_eq!(checks_from_rollup(Some(&no_state))[0].status, "pending");
    }

    #[test]
    fn a_duplicate_name_keeps_the_newest_and_its_first_position() {
        let rollup = json!([
            {
                "__typename": "CheckRun",
                "name": "build",
                "conclusion": "FAILURE",
                "workflowRunId": 1
            },
            {
                "__typename": "CheckRun",
                "name": "lint",
                "conclusion": "SUCCESS"
            },
            {
                "__typename": "CheckRun",
                "name": "build",
                "conclusion": "SUCCESS",
                "workflowRunId": 2
            }
        ]);
        assert_eq!(
            checks_from_rollup(Some(&rollup)),
            vec![
                check("build", "success", None),
                check("lint", "success", None),
            ]
        );
    }

    #[test]
    fn a_duplicate_without_a_workflow_run_falls_back_to_the_latest_timestamp() {
        let rollup = json!([
            {
                "__typename": "StatusContext",
                "context": "ci",
                "state": "PENDING",
                "completedAt": "2026-01-01T00:00:00Z"
            },
            {
                "__typename": "StatusContext",
                "context": "ci",
                "state": "SUCCESS",
                "completedAt": "2026-02-01T00:00:00Z"
            },
            {
                "__typename": "StatusContext",
                "context": "ci",
                "state": "FAILURE",
                "startedAt": "2025-12-01T00:00:00Z"
            }
        ]);
        assert_eq!(
            checks_from_rollup(Some(&rollup)),
            vec![check("ci", "success", None)]
        );
    }

    #[test]
    fn a_duplicate_workflow_run_wins_over_a_later_timestamp() {
        let rollup = json!([
            {
                "__typename": "CheckRun",
                "name": "build",
                "conclusion": "SUCCESS",
                "workflowRunId": 9,
                "completedAt": "2026-01-01T00:00:00Z"
            },
            {
                "__typename": "CheckRun",
                "name": "build",
                "conclusion": "FAILURE",
                "workflowRunId": 3,
                "completedAt": "2026-02-01T00:00:00Z"
            }
        ]);
        assert_eq!(
            checks_from_rollup(Some(&rollup)),
            vec![check("build", "success", None)]
        );
    }

    #[test]
    fn a_missing_or_malformed_rollup_yields_no_checks() {
        let no_nodes: Vec<CheckoutPrCheck> = Vec::new();
        assert_eq!(checks_from_rollup(None), no_nodes);
        for value in [
            json!(null),
            json!([]),
            json!("x"),
            json!(7),
            json!({}),
            json!({ "contexts": "no" }),
            json!({ "nodes": [] }),
        ] {
            assert!(checks_from_rollup(Some(&value)).is_empty(), "{value}");
        }

        let unusable = json!([
            { "name": "no type" },
            { "__typename": "CheckRun" },
            { "__typename": "StatusContext" },
            { "__typename": "CheckRun", "name": "" },
            { "__typename": "Something", "name": "other" }
        ]);
        assert!(checks_from_rollup(Some(&unusable)).is_empty(), "{unusable}");
    }

    #[test]
    fn a_pr_url_splits_into_owner_and_name() {
        for url in [
            "https://github.com/acme/widget/pull/42",
            "https://github.com/acme/widget/pull/42/",
            "https://github.com/acme/widget/pull/42?diff=split",
            "https://github.com/acme/widget/pull/42#discussion_r1",
            "http://gitlab.com/acme/widget/pull/42",
            "github.com/acme/widget/pull/42",
        ] {
            assert_eq!(
                split_pr_url(url),
                Some(("acme".to_string(), "widget".to_string())),
                "{url}"
            );
        }
    }

    #[test]
    fn a_url_without_a_pull_path_splits_into_nothing() {
        for url in [
            "",
            "not-a-url",
            "https://github.com/acme/widget",
            "https://github.com/acme/pull/42",
            "https://github.com/acme/widget/pull/",
            "https://github.com/acme/widget/pull/nope",
            "/",
        ] {
            assert_eq!(split_pr_url(url), None, "{url}");
        }
    }
}
