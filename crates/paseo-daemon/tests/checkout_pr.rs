//! `checkout_pr_status_request` against a fake forge CLI.
//!
//! The handler takes the read-only `gh` adapter as a trait object, so every test here injects a
//! fake that answers from memory and records what it was asked: no process is spawned and no
//! network address is ever named. The one socket test runs over a workspace that is not a git
//! repository, so the real daemon cannot reach `gh` either.

mod common;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Mutex;

use common::git_repo::{register_workspace, scratch, Repo};
use common::{handshake, Harness, Ws};
use paseo_daemon::gh::{AuthState, GhApi, GhError, PrView};
use paseo_proto::checkout::CheckoutPrStatusRequest;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_store::DaemonConfig;
use serde_json::{json, Value};

/// A forge CLI that never runs anything: every call is answered and recorded.
struct FakeGh {
    auth: Result<AuthState, GhError>,
    view: Result<Option<PrView>, GhError>,
    calls: Mutex<Vec<String>>,
}

impl FakeGh {
    fn authenticated(view: Result<Option<PrView>, GhError>) -> Self {
        Self::with_auth(Ok(AuthState::Authenticated)).and_view(view)
    }

    fn with_auth(auth: Result<AuthState, GhError>) -> Self {
        Self {
            auth,
            view: Ok(None),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn and_view(mut self, view: Result<Option<PrView>, GhError>) -> Self {
        self.view = view;
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("the fake's call log").clone()
    }
}

impl GhApi for FakeGh {
    fn pr_view<'a>(
        &'a self,
        cwd: &'a Path,
        head: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<PrView>, GhError>> + Send + 'a>> {
        self.calls
            .lock()
            .expect("the fake's call log")
            .push(format!("pr_view {} {head}", cwd.display()));
        let answer = self.view.clone();
        Box::pin(async move { answer })
    }

    fn auth_status<'a>(
        &'a self,
        host: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<AuthState, GhError>> + Send + 'a>> {
        self.calls
            .lock()
            .expect("the fake's call log")
            .push(format!("auth_status {host}"));
        let answer = self.auth.clone();
        Box::pin(async move { answer })
    }
}

/// The workspace record shape the registry writes, built without touching a registry file.
fn workspace(cwd: &Path) -> paseo_model::workspace::Workspace {
    serde_json::from_value(json!({
        "workspaceId": "wks_checkout_pr",
        "projectId": "prj_1",
        "cwd": cwd.to_string_lossy(),
        "kind": "local_checkout",
        "displayName": "checkout-pr-tests",
        "branch": "main",
        "baseBranch": null,
        "createdAt": "2026-11-28T00:00:00Z",
        "updatedAt": "2026-11-28T00:00:00Z",
        "archivedAt": null
    }))
    .expect("a workspace record")
}

/// A daemon state whose only registered workspace is `cwd`.
async fn state_over(cwd: &Path) -> std::sync::Arc<paseo_daemon::DaemonState> {
    let home = Harness::scratch_home();
    let state = paseo_daemon::DaemonState::new(
        home,
        DaemonConfig::default(),
        "127.0.0.1:0".to_string(),
        None,
        None,
        None,
    );
    state.workspaces.write().await.push(workspace(cwd));
    state
}

/// Asks the handler for `cwd` and returns the serialized payload.
async fn ask(state: &paseo_daemon::DaemonState, cwd: &Path, fake: &FakeGh) -> Value {
    let message = SessionMessage::Known(KnownMessage::CheckoutPrStatusRequest(
        CheckoutPrStatusRequest {
            request_id: "pr-1".to_string(),
            cwd: cwd.to_string_lossy().into_owned(),
        },
    ));
    let answer = paseo_daemon::checkout_pr::serve(state, &message, fake)
        .await
        .expect("a pr status request is answered");
    let SessionMessage::Known(KnownMessage::CheckoutPrStatusResponse(response)) = answer else {
        panic!("expected a checkout_pr_status_response");
    };
    serde_json::to_value(response.payload).expect("the payload serializes")
}

/// A repository with a github origin, and no history the test does not need.
fn github_repo(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/widget.git",
    ]);
    repo
}

/// Asserts the whole no-remote answer: no status, no error, no github features.
fn assert_no_remote(payload: &Value) {
    assert_eq!(payload["status"], json!(null), "{payload}");
    assert_eq!(payload["error"], json!(null), "{payload}");
    assert_eq!(payload["authState"], json!("no_remote"), "{payload}");
    assert_eq!(payload["githubFeaturesEnabled"], json!(false), "{payload}");
    assert!(
        payload.get("forge").is_none(),
        "forge must be absent: {payload}"
    );
}

#[tokio::test]
async fn an_unregistered_cwd_is_refused_before_anything_runs() {
    let registered = Repo::new("pr-registered");
    let stranger = Repo::new("pr-stranger");
    let state = state_over(registered.root()).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Authenticated));

    let payload = ask(&state, stranger.root(), &fake).await;

    assert_eq!(payload["error"]["code"], json!("NOT_ALLOWED"), "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("a refusal message")
            .contains("is not a registered workspace directory"),
        "the refusal must say why: {payload}"
    );
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["authState"], json!("no_remote"));
    assert_eq!(payload["githubFeaturesEnabled"], json!(false));
    assert!(payload.get("forge").is_none());
    assert_eq!(payload["cwd"], json!(stranger.root().to_string_lossy()));
    assert_eq!(payload["requestId"], json!("pr-1"));
    assert!(
        fake.calls().is_empty(),
        "gh must not be asked: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_registered_directory_that_is_not_a_repository_has_no_remote() {
    let directory = scratch("pr-plain");
    let state = state_over(&directory).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Authenticated));

    let payload = ask(&state, &directory, &fake).await;

    assert_no_remote(&payload);
    assert!(
        fake.calls().is_empty(),
        "gh must not be asked: {:?}",
        fake.calls()
    );

    std::fs::remove_dir_all(&directory).expect("remove the scratch directory");
}

#[tokio::test]
async fn a_repository_without_an_origin_has_no_remote() {
    let repo = Repo::new("pr-no-origin");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Authenticated));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_no_remote(&payload);
    assert!(
        fake.calls().is_empty(),
        "gh must not be asked: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_gitlab_origin_answers_its_brand_without_probing_gh() {
    let repo = Repo::new("pr-gitlab");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://gitlab.com/acme/widget.git",
    ]);
    let state = state_over(repo.root()).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Authenticated));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["forge"], json!("gitlab"), "{payload}");
    assert_eq!(payload["authState"], json!("unauthenticated"), "{payload}");
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["githubFeaturesEnabled"], json!(false));
    assert!(
        fake.calls().is_empty(),
        "gh must not be asked: {:?}",
        fake.calls()
    );
}

#[tokio::test]
async fn a_missing_gh_cli_is_reported_as_cli_missing() {
    let repo = github_repo("pr-cli-missing");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Missing));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["authState"], json!("cli_missing"), "{payload}");
    assert_eq!(payload["githubFeaturesEnabled"], json!(false));
    assert_eq!(payload["forge"], json!("github"));
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"], json!(null));
}

#[tokio::test]
async fn an_unauthenticated_gh_cli_is_reported_as_unauthenticated() {
    let repo = github_repo("pr-unauthenticated");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::with_auth(Ok(AuthState::Unauthenticated));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["authState"], json!("unauthenticated"), "{payload}");
    assert_eq!(payload["githubFeaturesEnabled"], json!(false));
    assert_eq!(payload["forge"], json!("github"));
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"], json!(null));
}

#[tokio::test]
async fn a_probe_that_cannot_run_is_an_unknown_error_with_features_on() {
    let repo = github_repo("pr-probe-error");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::with_auth(Err(GhError::Failed {
        message: "gh could not be read: permission denied".to_string(),
    }));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["authState"], json!("error"), "{payload}");
    assert_eq!(payload["githubFeaturesEnabled"], json!(true));
    assert_eq!(payload["forge"], json!("github"));
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"]["code"], json!("UNKNOWN"), "{payload}");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("an error message")
            .contains("permission denied"),
        "the probe's words must be carried: {payload}"
    );
}

#[tokio::test]
async fn an_authenticated_branch_without_a_pull_request_has_no_status() {
    let repo = github_repo("pr-none");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::authenticated(Ok(None));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["authState"], json!("authenticated"));
    assert_eq!(payload["githubFeaturesEnabled"], json!(true));
    assert_eq!(payload["forge"], json!("github"));
    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"], json!(null));
    let calls = fake.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("auth_status github.com"), "{calls:?}");
    assert!(calls[1].starts_with("pr_view "), "{calls:?}");
}

#[tokio::test]
async fn an_authenticated_pull_request_projects_every_field() {
    let repo = github_repo("pr-full");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::authenticated(Ok(Some(PrView {
        number: Some(42),
        url: "https://github.com/acme/widget/pull/42".to_string(),
        title: "Add forge metadata".to_string(),
        state: "OPEN".to_string(),
        is_draft: false,
        base_ref_name: "main".to_string(),
        head_ref_name: "main".to_string(),
        merged_at: None,
        review_decision: Some("APPROVED".to_string()),
        mergeable: Some("MERGEABLE".to_string()),
        status_check_rollup: Some(json!([{
            "__typename": "CheckRun",
            "name": "build",
            "conclusion": "SUCCESS",
            "detailsUrl": "https://ci/build"
        }])),
        ..PrView::default()
    })));

    let payload = ask(&state, repo.root(), &fake).await;
    let status = &payload["status"];

    assert_eq!(payload["cwd"], json!(repo.root().to_string_lossy()));
    assert_eq!(payload["requestId"], json!("pr-1"));
    assert_eq!(payload["authState"], json!("authenticated"));
    assert_eq!(payload["githubFeaturesEnabled"], json!(true));
    assert_eq!(payload["error"], json!(null));

    assert_eq!(status["number"], json!(42), "{payload}");
    assert_eq!(
        status["url"],
        json!("https://github.com/acme/widget/pull/42")
    );
    assert_eq!(status["title"], json!("Add forge metadata"));
    assert_eq!(status["state"], json!("open"));
    assert_eq!(status["baseRefName"], json!("main"));
    assert_eq!(status["headRefName"], json!("main"));
    assert_eq!(status["isMerged"], json!(false));
    assert_eq!(status["isDraft"], json!(false));
    assert_eq!(status["mergeable"], json!("MERGEABLE"));
    assert_eq!(
        status["checks"],
        json!([{
            "name": "build",
            "status": "success",
            "url": "https://ci/build"
        }])
    );
    assert_eq!(status["checksStatus"], json!("success"));
    assert_eq!(status["reviewDecision"], json!("approved"));
    assert_eq!(status["repoOwner"], json!("acme"));
    assert_eq!(status["repoName"], json!("widget"));
    assert_eq!(status["projectPath"], json!("acme/widget"));
    assert_eq!(status["forge"], json!("github"));
}

#[tokio::test]
async fn a_pull_request_read_that_fails_is_an_unknown_error() {
    let repo = github_repo("pr-read-error");
    let state = state_over(repo.root()).await;
    let fake = FakeGh::authenticated(Err(GhError::Failed {
        message: "gh pr list failed: HTTP 403".to_string(),
    }));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"]["code"], json!("UNKNOWN"), "{payload}");
    assert_eq!(payload["authState"], json!("authenticated"));
    assert_eq!(payload["githubFeaturesEnabled"], json!(true));
    assert_eq!(payload["forge"], json!("github"));
}

#[tokio::test]
async fn a_detached_head_has_no_branch_to_ask_about() {
    let repo = github_repo("pr-detached");
    repo.git(&["checkout", "-q", "--detach"]);
    let state = state_over(repo.root()).await;
    let fake = FakeGh::authenticated(Ok(Some(PrView {
        number: Some(7),
        ..PrView::default()
    })));

    let payload = ask(&state, repo.root(), &fake).await;

    assert_eq!(payload["status"], json!(null));
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["authState"], json!("authenticated"));
    let calls = fake.calls();
    assert!(
        calls.iter().all(|call| !call.starts_with("pr_view ")),
        "a detached head must not ask for a PR: {calls:?}"
    );
}

#[tokio::test]
async fn the_socket_answers_a_pr_status_request() {
    let directory = scratch("pr-socket");
    let home = Harness::scratch_home();
    register_workspace(&home, &directory, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws: Ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "checkout_pr_status_request",
            "cwd": directory.to_string_lossy(),
            "requestId": "pr-ws"
        }
    }))
    .await;
    let frame = ws.next_json().await;

    assert_eq!(
        frame["message"]["type"], "checkout_pr_status_response",
        "expected a pr status response, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], "pr-ws");
    assert_eq!(
        frame["message"]["payload"]["authState"], "no_remote",
        "a non-git workspace can never reach gh: {frame}"
    );
    assert_eq!(
        frame["message"]["payload"]["githubFeaturesEnabled"],
        json!(false)
    );

    std::fs::remove_dir_all(&directory).expect("remove the scratch directory");
}
