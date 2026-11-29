# Client parity P5.2 - forge and pull-request metadata

Objective: serve the read-only pull-request status the app shows for a workspace (checkout_pr_status_request),
add forgeWeb to checkout_status, and provide an injectable, read-only gh adapter with a closed argv whitelist.
No mutation, no PR creation, no network in tests.
Branch: rust-rewrite. Delivery: one commit per work unit; no push, PR or merge without asking. Test runner:
cargo test --workspace.

## Specs

S1. Scope, quoted verbatim from the handoff:

    Default scope for this phase is item 1, read-only: the PR status the app displays for a workspace
    (branch/PR URL, forge web URL, status fields) and an injectable, read-only gh adapter. Creating a PR
    (checkout_pr_create_request, gh pr create) is a mutation against a real remote: it is OUT of scope
    unless the user explicitly authorizes it and the call targets a local bare remote or a throwaway
    repository. Do not call GitHub in tests.

    and the user's answer: "Forge/PR read-only (Recomendado)".

    Therefore checkout_pr_create_request, checkout_pr_merge_request, checkout.forge.set_auto_merge,
    checkout.forge.get_check_details, forge.search and every legacy checkout.github.* twin stay out of this
    phase. Nothing in this phase writes to git, to the registry, or to the network outside a real gh call made
    by a real daemon at the client's request.

S2. Wire shapes, quoted verbatim from upstream packages/protocol/src/messages.ts:

    type: "checkout_pr_status_request"   { type, cwd: string, requestId: string }
    type: "checkout_pr_status_response"  { type, payload: CheckoutPrStatusPayload }

    CheckoutPrStatusPayload {
      cwd: string,
      status: CheckoutPrStatus | null,
      githubFeaturesEnabled: boolean,
      authState: ForgeAuthState (open on the wire; the known values are the union below),
      forge?: string,            // default "github" on parse; omitted on success when unresolved
      error: { code, message } | null,
      requestId: string,
    }

    ForgeAuthState = "authenticated" | "unauthenticated" | "cli_missing" | "no_remote" | "error"

    CheckoutPrStatus {
      forge?: string,            // default "github" on parse
      projectPath?: string,
      number?: number,
      url: string,
      title: string,
      state: string,
      baseRefName: string,
      headRefName: string,
      isMerged: boolean,
      isDraft?: boolean,         // default false
      mergeable?: "MERGEABLE" | "CONFLICTING" | "UNKNOWN",  // default UNKNOWN
      checks?: { name: string, status: string, url: string | null,
                 workflow?: string, duration?: string, checkRunId?: number,
                 workflowRunId?: number, traits?: string[] }[],   // default []
      checksStatus?: string,
      reviewDecision?: string | null,
      repoOwner?: string,
      repoName?: string,
      github?: { ... GraphQL merge facts ... },
      forgeSpecific?: unknown,
    }

    ForgeWeb = { host: string, referenceRepository?: string }

    CheckoutStatusCommonSchema gains: forgeWeb?: ForgeWeb

S3. Status mapping, taken from upstream github-service.ts and status-projection.ts:
    - state: "merged" when mergedAt is a non-empty string, else the lowercased state; empty when both are
      empty.
    - isMerged: mergedAt is present and non-null. isDraft: isDraft ?? false.
    - mergeable: the gh value when it is one of the three; anything else is "UNKNOWN".
    - repoOwner/repoName: from the PR URL path /<owner>/<name>/pull/<n>. projectPath is owner/name when both
      are known.
    - Checks: a CheckRun maps its conclusion (SUCCESS to success; FAILURE, TIMED_OUT, ACTION_REQUIRED to
      failure; CANCELLED to cancelled; SKIPPED, NEUTRAL to skipped; anything else to pending); a StatusContext
      maps its state (SUCCESS to success; FAILURE, ERROR to failure; PENDING, EXPECTED to pending). Name is
      name (CheckRun) or context (StatusContext); url is detailsUrl or targetUrl. Duplicate names keep the
      newest entry (highest workflowRunId, else the latest timestamp).
    - checksStatus: "none" when empty, "failure" when any check failed, "pending" when any is pending, else
      "success".
    - reviewDecision: APPROVED to "approved", CHANGES_REQUESTED to "changes_requested", REVIEW_REQUIRED to
      "pending", anything else to null.
    - number is the PR number; url, title, baseRefName, headRefName are passed through.

S4. Forge resolution, auth and error paths (upstream checkout-session.ts, workspace-git-service.ts,
    status-projection.ts):
    - The handler anchors cwd first. A directory outside every registered workspace is NOT_ALLOWED here,
      with status: null, error: {code:"NOT_ALLOWED", message}, authState: "no_remote" and
      githubFeaturesEnabled: false. This is a deliberate divergence: upstream auto-creates a target for any
      path, and this daemon never reads outside a registered workspace.
    - Not a git repository, or no origin remote, or a remote that does not parse: success payload with
      status: null, error: null, authState: "no_remote", githubFeaturesEnabled: false, no forge.
    - A resolvable remote whose host is not a supported cloud forge still gets forge (the known brand for
      gitlab.com, gitea.com, codeberg.org; the bare hostname for anything else), status: null, error: null,
      authState: "unauthenticated", no gh call.
    - github.com / ssh.github.com: probe gh auth status --hostname github.com. Missing program is
      authState: "cli_missing"; a non-zero probe is "unauthenticated"; a probe that cannot run is "error" with
      error: {code:"UNKNOWN", message} and githubFeaturesEnabled: true. All three keep status: null and
      forge: "github".
    - Authenticated: githubFeaturesEnabled: true. No PR found is a success with status: null and error: null.
      A gh failure answering the PR is status: null with error: {code:"UNKNOWN", message} and the auth state
      unchanged.
    - On a success payload forge is present only when resolved; on the error payloads above it is present
      whenever known. error is serialized always (null on success), like every other checkout response.

S5. The gh adapter is read-only and injectable (upstream github-service.ts, forge-cli-command.ts):
    - Accepted argv, exactly: gh pr view --json <FIELDS>; gh pr list --state all --head <head> --limit 10
      --json <FIELDS>; gh auth status --hostname <host>. Any other verb, any -X, any api, any pr create /
      pr merge / pr edit, and any extra flag is refused before a process exists.
    - FIELDS is the constant
      number,url,title,state,isDraft,baseRefName,headRefName,headRefOid,updatedAt,mergedAt,reviewDecision,mergeable,headRepositoryOwner,statusCheckRollup
    - <head> must match ^[A-Za-z0-9._/-]+$, must not start with -, and must not contain ..; a refused head
      never reaches a process. <host> must match ^[A-Za-z0-9._-]+$ and is lowercased.
    - The program path is overridable (with_program); the real one is gh from PATH. 30 s timeout,
      GIT_TERMINAL_PROMPT=0, GH_PROMPT_DISABLED=1, GIT_ASKPASS/SSH_ASKPASS cleared, no shell, one Vec<String>
      argument list. A timed-out process is killed.
    - The PR routes are behind a small trait so tests inject a fake and never spawn gh or touch the network.
    - pr view answers the current branch's PR; when it fails, pr list --state all --head <head> is the
      fallback and its candidates are filtered to headRefName == head, preferring open, then the newest
      updatedAt, then the highest number. No candidate is a success with no PR.

S6. forgeWeb derivation, taken from forge-web.ts and git-remote.ts:
    - scp-like form user@host:path is tried first; otherwise a URL parse with transport https, http or ssh
      only (git:// rejected). The path drops leading/trailing slashes, URI-decodes and strips a trailing .git.
      The host is lowercased, trailing dots are stripped, and a default port (80, 443, 22) is dropped.
    - The web host maps a cloud SSH alias to its cloud web host (ssh.github.com to github.com); every other
      host passes through. A forgeWeb is present on checkout_status when origin parses.
    - referenceRepository requires gh repo view (a network call); this phase omits the key, so the shape is
      exactly {host}. Deliberate divergence, recorded below.

S7. Architecture and wiring (mandatory):
    - Proto types live in crates/paseo-proto/src/checkout.rs because upstream keeps them in the checkout
      family. Two messages need the four session.rs points: the KnownMessage variant with an explicit
      #[serde(rename)], the TYPES entry, later_type and later_request_id. A modelled request missing from
      request_id is dropped.
    - The read-only gh runner is crates/paseo-daemon/src/gh.rs; the pure derivation is
      crates/paseo-daemon/src/forge.rs; the handler is crates/paseo-daemon/src/checkout_pr.rs, routed from
      ws.rs::dispatch_reads after checkout_write::serve, returning Option<SessionMessage> because it never
      queues a notice.
    - checkout_status gains forgeWeb in crates/paseo-daemon/src/checkout.rs; the descriptor keeps no branch
      field, and the branch still reaches the client through checkout_status.
    - No cache and no background poll: each request answers from one git read and, on github.com, one gh
      invocation. The app requests on demand and its own query is staleTime: Infinity. Deliberate divergence
      from upstream's 30 s snapshot cache.

S8. Build rules, quoted from the user: "Rust MSRV 1.89, lints `all` + `pedantic` as warnings, **max 100 lines
    per function**, no `unsafe`." Zero clippy warnings, no new dependency, no unsafe.

S9. Tests. RED first: write the failing test, observe it fail, then implement. Success and each named refusal
    are covered. Tests never call GitHub, never name a network remote, never read PASEO_HOME outside the temp
    directory, and never spawn the real gh (the adapter is faked). Handler tests use temp repositories and a
    fake gh; the socket path is exercised only with a request that cannot reach gh.

S10. Deliberate divergences (recorded, not accidents):
    1. No GraphQL merge facts: github and forgeSpecific are absent; mergeable still carries the gh pr view
       value. The wire schema makes both keys optional.
    2. No referenceRepository in forgeWeb (requires a network gh repo view).
    3. No glab/tea support: a non-github forge answers unauthenticated without a probe.
    4. No 30 s snapshot cache: one read per request.
    5. No statusCheckRollup permission retry: a gh failure is UNKNOWN with status: null.
    6. No workflow, duration, checkRunId, workflowRunId or traits on a check; name, status and url are filled.
       All are optional on the wire.
    7. An unregistered cwd is NOT_ALLOWED instead of upstream's auto-created target.

## Tasks

T1. Proto types and session wiring. S2, S3, S7, S8. Route: delegated (writer), parallel with T2.
    Status: done (`7e2efd760`).
    Files: crates/paseo-proto/src/checkout.rs, crates/paseo-proto/src/session.rs.

T2. Read-only gh adapter and its argv whitelist. S5, S8. Route: delegated (writer), parallel with T1.
    Status: done (`5d2cc36a5`).
    Files: crates/paseo-daemon/src/gh.rs (new), crates/paseo-daemon/src/lib.rs.

T3. Pure forge derivation and status mapping. S3, S6, S8. Route: delegated (writer), sequential after T1 and T2.
    Status: done (`6f76dc1e8`).
    Files: crates/paseo-daemon/src/forge.rs (new), crates/paseo-daemon/src/lib.rs.

T4. Handler, routing and forgeWeb. S4, S6, S7, S9. Route: delegated (writer), sequential after T3.
    Status: done (`81709f3e9`).
    Files: crates/paseo-daemon/src/checkout_pr.rs (new), crates/paseo-daemon/src/ws.rs,
    crates/paseo-daemon/src/checkout.rs, crates/paseo-daemon/src/lib.rs,
    crates/paseo-daemon/tests/checkout_pr.rs (new), crates/paseo-daemon/tests/checkout_status.rs.

T5. Docs, probe and review. Route: inline (parent). guidelines/33-client-parity-findings.md section P5.2,
    parity-probe-pr-status.mjs in the upstream checkout, and an independent read-only review of the diff
    because the Risk line names items 2 and 3.
    Status: done (this commit).

## Log

L1 (user request, verbatim):
"# Handoff - Paseo daemon Rust rewrite, phase P5.2 (forge and pull-request metadata)
...
Default scope for this phase is item 1, read-only: the PR status the app displays for a workspace
(branch/PR URL, forge web URL, status fields) and an injectable, read-only gh adapter. Creating a PR
(checkout_pr_create_request, gh pr create) is a mutation against a real remote: it is OUT of scope
unless the user explicitly authorizes it and the call targets a local bare remote or a throwaway
repository. Do not call GitHub in tests."

L2 (user answer, verbatim): "Forge/PR read-only (Recomendado)". The smaller P5 gaps were explicitly left out
of this phase.

L3 (evidence): baseline at 137a80134 - cargo fmt --all --check clean, clippy 0 warnings,
cargo test --workspace --no-fail-fast 535 passed / 0 failed; .gitignore still modified and uncommitted.
Upstream shapes read from packages/protocol/src/messages.ts (ForgeWeb 4484, payload 6089, status 6031),
packages/server/src/server/session/checkout/checkout-session.ts (1167-1195),
packages/server/src/server/checkout/status-projection.ts (110-180),
packages/server/src/server/forge-web.ts (20-79),
packages/protocol/src/git-remote.ts (55-135) and packages/server/src/services/github-service.ts
(545-547, 4384-4630).

L4 (deliberate divergences): S10 items 1-7. No mutation, no PR create, no network in tests.

L5 (commits and checks): `6aa9b50af` opened the document; `7e2efd760` the proto types; `0e33f02d9` the
empty forgeWeb literal that unblocked the workspace; `5d2cc36a5` the gh adapter; `17e5d8145` the detached-head
fallback fix; `6f76dc1e8` the derivation; `81709f3e9` the handler and routing. `cargo fmt --all --check` clean,
clippy 0 warnings, `cargo test --workspace --no-fail-fast` 601 passed / 0 failed (535 before).

L6 (probe and review): `parity-probe-pr-status.mjs` with `run-pr-status-probe.ps1` passed 22 of 22 checks
against the real client with a fake `gh` and the fake `claude`, on a temp repository and a dedicated
`PASEO_HOME`; no real `gh`, no network, the daemon stopped by the pid that owned port 6874, and no
`fake-claude` survived. The independent read-only review found no blockers. Advisories recorded: a branch the
S5 charset rejects answers a silent no PR; `is_merged` also requires a non-empty `mergedAt`; a non-default
port stays in the `forge` of an unknown host; `workflowRunId` is usually absent from the rollup, so duplicate
checks fall back to timestamps; worst-case latency is the 30 s probe plus 30 s view plus 30 s list, and `gh`
does not receive `GIT_OPTIONAL_LOCKS=0`; the tests name a GitHub URL as parse input only, with no reachable
remote.

Risk: item 2 (a client-supplied cwd and branch reach a credential-bearing CLI; prompt suppression and a closed
argv whitelist are the control) and item 3 (two new messages and a new forgeWeb key on the checkout status
contract other clients consume). No stored data, no new concurrency, no dependency and no release change.
