//! The read-only pull-request surface: the PR the app shows for one workspace.
//!
//! One request answers from one git read and, on github.com, one `gh` probe. The forge CLI is a
//! trait, so the socket path injects the real `gh` and the handler tests inject a fake; nothing
//! here writes, creates a PR, or caches an answer between requests.
//!
//! See also: guidelines/33-client-parity-findings.md (P5.2).

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{
    CheckoutError, CheckoutErrorCode, CheckoutPrStatus, CheckoutPrStatusPayload,
    CheckoutPrStatusRequest, CheckoutPrStatusResponse, ForgeAuthState,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::checkout::unknown;
use crate::forge::{self, Remote};
use crate::gh::{AuthState, GhApi};
use crate::git::{anchor, Anchor, AnchorError, Git};
use crate::state::DaemonState;

/// The forge host every GitHub route is probed against.
const GITHUB_HOST: &str = "github.com";

/// Answers one `checkout_pr_status_request`, and ignores every other message.
///
/// The answer always carries the request's own `cwd` and `request_id`; a refusal travels in the
/// payload's `error`, never as a dropped request. Nothing is queued as a notice.
pub async fn serve(
    state: &DaemonState,
    message: &SessionMessage,
    gh: &dyn GhApi,
) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::CheckoutPrStatusRequest(request)) = message else {
        return None;
    };
    // The registry lock is released before anything is awaited on the filesystem.
    let workspaces = state.workspaces.read().await.clone();
    let payload = payload(&workspaces, request, gh).await;
    Some(SessionMessage::Known(
        KnownMessage::CheckoutPrStatusResponse(Box::new(CheckoutPrStatusResponse { payload })),
    ))
}

/// Builds the report for one anchored workspace.
async fn payload(
    workspaces: &[Workspace],
    request: &CheckoutPrStatusRequest,
    gh: &dyn GhApi,
) -> CheckoutPrStatusPayload {
    let anchored = match anchor(workspaces, &request.cwd) {
        Ok(anchored) => anchored,
        // Outside every registered workspace this daemon reads nothing, and says so.
        Err(error) => return refused(request, &error),
    };
    let Some(remote) = remote(&anchored).await else {
        return success(request, ForgeAuthState::NoRemote, None, false);
    };
    forge_payload(request, &anchored, &remote, gh).await
}

/// The parsed `origin` remote, when the workspace is a repository with one.
///
/// A directory that is not a repository, a repository without `origin`, and a URL this daemon
/// cannot turn into a host are all the same answer: there is no remote to report from.
async fn remote(anchor: &Anchor) -> Option<Remote> {
    let git = Git::default();
    if git.rev_parse_toplevel(&anchor.cwd).await.is_err() {
        return None;
    }
    let url = git.remote_url(&anchor.cwd, "origin").await.ok().flatten()?;
    forge::parse_remote(&url)
}

/// The answer for a resolvable remote: either a GitHub probe or a brand with no probe.
async fn forge_payload(
    request: &CheckoutPrStatusRequest,
    anchor: &Anchor,
    remote: &Remote,
    gh: &dyn GhApi,
) -> CheckoutPrStatusPayload {
    match forge::brand_for_host(&remote.host) {
        Some("github") => github_payload(request, anchor, gh).await,
        // A known forge this daemon cannot speak to is unauthenticated, never probed.
        Some(brand) => success(request, ForgeAuthState::Unauthenticated, Some(brand), false),
        // An unknown host is still reported by its own name; only the brand is missing.
        None => success(
            request,
            ForgeAuthState::Unauthenticated,
            Some(remote.host.as_str()),
            false,
        ),
    }
}

/// The answer on github.com: the probe first, then the current branch's PR.
async fn github_payload(
    request: &CheckoutPrStatusRequest,
    anchor: &Anchor,
    gh: &dyn GhApi,
) -> CheckoutPrStatusPayload {
    match gh.auth_status(GITHUB_HOST).await {
        Ok(AuthState::Authenticated) => pull_request(request, anchor, gh).await,
        Ok(AuthState::Unauthenticated) => success(
            request,
            ForgeAuthState::Unauthenticated,
            Some("github"),
            false,
        ),
        Ok(AuthState::Missing) => {
            success(request, ForgeAuthState::CliMissing, Some("github"), false)
        }
        Err(error) => failure(request, error, ForgeAuthState::Error, Some("github"), true),
    }
}

/// The answer once `gh` holds a token: the branch's PR, or nothing to ask about.
async fn pull_request(
    request: &CheckoutPrStatusRequest,
    anchor: &Anchor,
    gh: &dyn GhApi,
) -> CheckoutPrStatusPayload {
    let git = Git::default();
    let branch = git.current_branch(&anchor.cwd).await.ok().flatten();
    let Some(branch) = branch else {
        // A detached head has no branch whose PR could be looked up.
        return success(request, ForgeAuthState::Authenticated, Some("github"), true);
    };
    match gh.pr_view(&anchor.cwd, &branch).await {
        Ok(Some(view)) => build(
            request,
            Some(forge::status_from_view(&view, "github")),
            None,
            ForgeAuthState::Authenticated,
            Some("github"),
            true,
        ),
        Ok(None) => success(request, ForgeAuthState::Authenticated, Some("github"), true),
        Err(error) => failure(
            request,
            error,
            ForgeAuthState::Authenticated,
            Some("github"),
            true,
        ),
    }
}

/// The payload for a refused `cwd`: not allowed, and no forge was reached.
fn refused(request: &CheckoutPrStatusRequest, error: &AnchorError) -> CheckoutPrStatusPayload {
    build(
        request,
        None,
        Some(CheckoutError {
            code: CheckoutErrorCode::NotAllowed,
            message: error.to_string(),
        }),
        ForgeAuthState::NoRemote,
        None,
        false,
    )
}

/// A success payload: no status and no error, at the given auth state.
fn success(
    request: &CheckoutPrStatusRequest,
    auth_state: ForgeAuthState,
    forge: Option<&str>,
    github_features_enabled: bool,
) -> CheckoutPrStatusPayload {
    build(
        request,
        None,
        None,
        auth_state,
        forge,
        github_features_enabled,
    )
}

/// A failure payload for anything that is not one of the named codes.
fn failure(
    request: &CheckoutPrStatusRequest,
    reason: impl std::fmt::Display,
    auth_state: ForgeAuthState,
    forge: Option<&str>,
    github_features_enabled: bool,
) -> CheckoutPrStatusPayload {
    build(
        request,
        None,
        Some(unknown(reason)),
        auth_state,
        forge,
        github_features_enabled,
    )
}

/// The one payload constructor: every branch differs only in its status, error and forge state.
fn build(
    request: &CheckoutPrStatusRequest,
    status: Option<CheckoutPrStatus>,
    error: Option<CheckoutError>,
    auth_state: ForgeAuthState,
    forge: Option<&str>,
    github_features_enabled: bool,
) -> CheckoutPrStatusPayload {
    CheckoutPrStatusPayload {
        cwd: request.cwd.clone(),
        status,
        github_features_enabled,
        auth_state,
        forge: forge.map(str::to_string),
        error,
        request_id: request.request_id.clone(),
    }
}
