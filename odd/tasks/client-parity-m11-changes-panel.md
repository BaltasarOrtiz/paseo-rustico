# Client parity M11 — the changes panel

Objective: the app can show what a workspace changed and read the patch. This is the first family that
runs `git`, so the shape of the safety rule matters more than the coverage. Branch `rust-rewrite`. One
conventional commit per unit; no push and no pull request. Test runner `cargo test --workspace --locked`.

## Slices

The family upstream is four requests plus pushed updates, and it is too big for one unit without
guessing. The slices, in the order they will be built:

1. **This document:** a read-only `git` adapter, `checkout_status_request`, and
   `checkout.diff.get.request` with the `uncommitted` and `base` comparisons.
2. `subscribe_checkout_diff_request` / `unsubscribe_checkout_diff_request` and `checkout_diff_update`.
3. `fs.file.subscribe.request`.
4. `workspace.label.list.request`.
5. Not planned here, and recorded: `checkout_commit_request`, `checkout_merge_request`,
   `checkout_pull_request`, `checkout_push_request`, worktree creation and deletion, and the forge/PR
   metadata (`forgeWeb`, `CheckoutPrStatus*`).

## Specs

S1. Scope, quoting the user's ask verbatim: "arranca por el panel de cambios", after the mission's
    pending item "Panel de cambios y archivos: `checkout_status`, `checkout.diff.get.request`,
    `fs.file.subscribe.request`, `workspace.label.list.request`". Slice 1 is the two read-only requests
    that make the panel render anything at all.

S2. Upstream is the authority. `messages.ts` `CheckoutStatusRequestSchema` (:2560),
    `CheckoutStatusResponseSchema` (:5969-5975), `CheckoutStatusCommonSchema` (:5883-5891),
    `CheckoutStatusNotGitSchema` (:5925-5936), `CheckoutStatusGitNonPaseoSchema` (:5939-5952),
    `CheckoutDiffGetRequestSchema` (:2574), `CheckoutDiffCompareSchema` (:2509-2513),
    `CheckoutDiffGetResponseSchema` (:6136-6141), `CheckoutDiffSubscriptionPayloadSchema`
    (:6129-6135), `ParsedDiffFileSchema` (:3104-3117), `DiffHunkSchema` (:3085-3091),
    `DiffLineSchema` (:3079-3083), `AheadBehindSchema` (:5880-5883), `CheckoutErrorSchema` (:2505).

S3. The git adapter runs `git` directly, never through a shell, with a fixed argument list and
    `-C <root>`. It runs only these subcommands: `rev-parse`, `status`, `diff`, `rev-list` and
    `remote`. Nothing that writes the index, the working tree, refs, stashes or configuration, and no
    `-c` overrides that could. The environment is cleared of `GIT_TERMINAL_PROMPT` and friends and set
    to `GIT_OPTIONAL_LOCKS=0`, so a status read never takes the index lock a running agent might need.
    Every invocation has a timeout, and a timeout is an error, not an empty answer.

S4. The `cwd` of a checkout request must be a known workspace directory. Before any `git` runs, the
    path is canonicalized and matched against the registered workspaces' `cwd` and `worktree_root`. A
    request naming anything else is refused, because an unanchored `git -C <anything>` turns the daemon
    into a reader of every repository on the machine. Upstream takes the path as given; this daemon
    tightens it deliberately and records the divergence.

S5. `checkout_status_request` answers the `git` variant this daemon can honestly fill
    (`isGit: true, isPaseoOwnedWorktree: false`): `cwd`, `requestId`, `error: null`, `repoRoot` from
    `git rev-parse --show-toplevel`, `currentBranch` from `--abbrev-ref HEAD` with a detached head
    reported as `null`, `isDirty` from a non-empty `git status --porcelain`, `hasRemote` and
    `remoteUrl` from `git remote get-url origin`, `baseRef` from the workspace record's `base_branch`,
    and `aheadBehind` / `aheadOfOrigin` / `behindOfOrigin` from
    `git rev-list --count --left-right @{upstream}...HEAD`, all three `null` when the branch tracks
    nothing. The optional fields this daemon cannot fill (`baseRefExact`, `comparisonBaseRef`,
    `upstreamRef`, `upstreamState`, `pullRemote`, `pushRemote`, `firstPushRemote`, `forgeWeb`,
    `mainRepoRoot`) are omitted rather than guessed.

S6. A `cwd` that is a known workspace but not inside a git repository answers the not-git variant:
    `isGit: false`, `isPaseoOwnedWorktree: false`, `repoRoot`, `currentBranch`, `isDirty`, `baseRef`,
    `aheadBehind`, `aheadOfOrigin`, `behindOfOrigin` and `remoteUrl` all `null`, `hasRemote` from the
    repository's remotes when it has any. This is a report about the workspace, not an error.

S7. `checkout.diff.get.request` answers `files: ParsedDiffFile[]` parsed from the unified patch:
    `path`, `oldPath` for a rename, `isNew`, `isDeleted`, `additions`, `deletions`, the hunks with
    their `oldStart`/`oldCount`/`newStart`/`newCount` and their lines typed `add`, `remove`, `context`
    or `header`. `status` is `binary` for a file git calls binary and `too_large` for a file whose patch
    exceeded the per-file cap; `ok` is the default and is written. `tokens` are never produced: they are
    the app's syntax highlighter, and this daemon does not ship one.

S8. Two comparisons work: `uncommitted` is `git diff HEAD` (index and working tree against the last
    commit, which is what the panel's default view shows), and `base` is `git diff <baseRef>` where
    `baseRef` falls back to the workspace's `base_branch` and a missing one is an error. `all` is
    answered with `error: {code: "INVALID_COMPARE"}` and a message saying it is not implemented yet,
    because its meaning upstream is not established by the schemas and this daemon does not guess.
    `ignoreWhitespace` maps to `-w`.

S9. A patch is capped twice: a per-file cap that marks the file `too_large`, and a total cap that
    stops the walk and answers what it has with `diffTooLarge: true`, so a repository with a generated
    directory cannot make the daemon allocate unbounded memory or send a frame the transport refuses.

S10. Errors are the payload's own field, never an `rpc_error`: `NOT_GIT_REPO` when there is no
    repository, `REF_NOT_FOUND` when `baseRef` does not resolve, `INVALID_COMPARE` for the comparison of
    S8, and `UNKNOWN` for anything else, each with a message. Both responses carry `error: null` on
    success, because the schema wants the key.

S11. No feature flag is claimed. The client falls back to `observeCheckoutDiff` when
    `subscribe_checkout_diff_request` is unsupported, and nothing gates `checkout_status_request` or
    `checkout.diff.get.request`.

S12. The RED tests come first and are observed failing, against a throwaway repository the tests build
    themselves (init, commit, modify, add untracked, add a binary file, add a rename), so no test
    touches this repository's own working tree.

S13. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T15.1 | Wire types for both requests and their responses | S2, S5-S8 | delegated writer | done `8a7e224fd` |
| T15.2 | The read-only git adapter and the workspace anchor | S3, S4 | delegated writer | done `f36a731cb` |
| T15.3 | `checkout_status_request` | S5, S6, S10 | delegated writer | done `d5b882b05` |
| T15.4 | `checkout.diff.get.request` and the patch parser | S7, S8, S9 | delegated writer | done `7f8a33b8d` |
| T15.5 | Record the findings in `guidelines/33` | S4, S8 | inline | done |

Route declaration: the five units build one adapter and one request path, so they are not independent
units for parallel writers; they run through one delegated writer, one commit per unit.

## Log

L1 (2026-11-28, user): "arranca por el panel de cambios".
L2 (2026-11-28): baseline for this unit is the M10 tree: fmt clean, clippy 0 warnings, 258 tests
    passing.
L3 (2026-11-28): the recon that was meant to be delegated failed twice at launch and was done inline,
    which already produced two scoping facts worth writing down: the checkout status is a three-variant
    union with around fifteen fields each plus forge and PR metadata, and the diff travels as parsed
    hunks with typed lines, not as text. Both make the family two or three units rather than one, hence
    the slices at the top.
L4 (2026-11-28): the git binary is present (2.56.1) and `git status --porcelain=v2 --branch` already
    answers the branch, the head and the dirty state of this very repository, so the adapter has a
    workable primitive set without a crate dependency.
L5 (2026-11-28): three deliberate tightenings versus upstream are in the specs. The `cwd` must be a
    known workspace (S4), because `git -C` on an arbitrary path is a file reader for the whole machine.
    `all` is refused rather than guessed (S8). And the optional status fields this daemon cannot fill are
    omitted instead of invented (S5), so a client that reads them sees "absent", not a lie.
L6 (2026-11-28): RED observed per unit: the proto target failed to compile on missing types and the
    session tests reported `"checkout_status_request" is not modelled`; the adapter failed to compile on
    seven missing items; and the two integration targets answered
    `{"code":"unsupported_request","error":"... is not implemented yet"}` for every case (7 and 10
    failures). GREEN: proto 62, `checkout_status.rs` 7, `checkout_diff.rs` 12, plus 17 unit tests (9 for
    the adapter, 8 for the patch parser).
L7 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings after a `cargo clean -p` of every workspace crate so nothing was replayed
    from cache, and `cargo test --workspace` 306 passed and 0 failed. 306 - 48 = 258, which is exactly
    the baseline in L2.
L8 (2026-11-28): the probe changed the plan, which is why it exists. `parity-probe-changes.mjs` passed
    every status check against the real client and then died on the diff: the client's `DiffStreamRouter`
    prefers `diff.subscribe.request` and falls back to `subscribe_checkout_diff_request`, and when both
    are unsupported it throws an unhandled rejection that kills the process instead of degrading. So the
    panel's diff needs a subscription family, and the modern one is slot-based with two endpoints and a
    response that carries no files at all. Slice 1's `checkout.diff.get.request` is correct and verified
    by tests, but it is not what makes the panel visible; slice 2 is now a decision, not a detail.

Risk: item 3 (two new request/answer pairs are contract) and item 5 (the daemon now launches `git` as a
child process, which is a new process surface, bounded to five read-only subcommands behind a workspace
anchor). No mutating git command exists in the daemon.

## Slice 2A — the legacy diff subscription

S14. The user's decision, verbatim: "dale vamos por el A", choosing the legacy family
     (`subscribe_checkout_diff_request`) over the modern slot protocol, because it reuses the adapter and
     the parser slice 1 built and is the path the client falls back to.

S15. Wire, quoting `messages.ts`: `SubscribeCheckoutDiffRequestSchema` (:2566-2572)
     `{type, subscriptionId?, cwd, compare, requestId}`, `SubscribeCheckoutDiffResponseSchema`
     (:6130-6135) `{payload: {subscriptionId, cwd, files, error, diffTooLarge?, requestId}}`,
     `UnsubscribeCheckoutDiffRequestSchema` (:2581-2584) `{type, subscriptionId}` with **no** `requestId`,
     and `CheckoutDiffUpdateSchema` (:6143-6146) `{payload: {subscriptionId, cwd, files, error,
     diffTooLarge?}}`, also with no `requestId`.

S16. The subscription id is echoed when the client sends one and generated as `diff-<uuid>` when it does
     not, because this daemon owns no subscriptions yet and the schema makes the field optional.

S17. A subscription belongs to the socket that asked for it. It is registered together with the payload
     the answer carried, as its baseline, so the first update cannot repeat what the answer already said.

S18. While a socket has at least one subscription it polls: every second each watched subscription
     recomputes its payload and, when the serialized payload differs from the last one that socket was
     sent for it, pushes a `checkout_diff_update`. The poll stops when the socket's last subscription is
     released. The cost is one `git diff` per subscription per second, which is acceptable for a
     single-user daemon with a panel open and is recorded here so nobody measures it later and calls it a
     surprise.

S19. `unsubscribe_checkout_diff_request` has no `requestId`, so it is answered with nothing at all: not a
     response, and not the `rpc_error` the unimplemented tail would otherwise emit for a request-shaped
     message with no id. An unknown subscription id is ignored.

S20. Every payload rule of slice 1 holds unchanged: the workspace anchor, the two comparisons, the `all`
     refusal, the caps and the error object. A subscription whose payload is an error still subscribes and
     still pushes when that error changes.

S21. No feature flag is claimed.

S22. The RED tests come first and are observed failing.

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T16.1 | Wire types for subscribe, unsubscribe and the update | S15 | inline | done `7c0ffc815` |
| T16.2 | Per-socket subscriptions and the poller | S16-S18 | inline | done `7c0ffc815` |
| T16.3 | Release, and no answer for the unsubscribe | S19 | inline | done `7c0ffc815` |
| T16.4 | Report the errors with the codes the client accepts | S20 | inline | done `135b50b43` |
| T16.5 | Record the slice in `guidelines/33` | S17, S18 | inline | done |

Route declaration: one request path and one poller, so one delegated writer and one commit per unit.

L9 (2026-11-28, user): "dale vamos por el A" — the legacy family, chosen over the modern slot protocol
    because it reuses slice 1 and is the path the client itself falls back to.

L10 (2026-11-28): T16.1-T16.3 were delegated twice to a writer that failed to start both times, so they
    were implemented inline. RED was observed by stubbing the subscribe arm to answer nothing: all eight
    integration tests failed with the harness timing out (`common/mod.rs:137`), and they went green when
    the arm was restored. The wire unit has no such RED: its types and tests were written together, so
    the only failure observed was a compile error on one field type.
L11 (2026-11-28): two test bugs found while going green, neither in the daemon. Releasing a stream raced
    the poll — the file changed before the daemon had read the unsubscribe and the update it then sent was
    correct — so the test now drains to a pong, which is answered in order, before touching the file. And
    two subscriptions on one socket arrive in map order, so waiting for one id and then the other dropped
    an update; the test now accepts either order.
L12 (2026-11-28): the first probe run failed with `Response validation failed for
    subscribe_checkout_diff_response`, and the Zod detail named the reason: the payload's error enum is
    `NOT_GIT_REPO|NOT_ALLOWED|MERGE_CONFLICT|UNKNOWN`, not the diff-family enum slice 1 had invented.
    Fixed in `135b50b43`; the codes are now the four the client accepts, with `UNKNOWN` carrying a missing
    ref and `NOT_ALLOWED` the refused comparison.
L13 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings (after moving the new socket helpers above the test module, which clippy
    flagged as items after a test module), and `cargo test --workspace` 318 passed and 0 failed.
L14 (2026-11-28): `parity-probe-changes.mjs` passed end to end: the status, the uncommitted diff with
    typed hunks, the base comparison, the `all` refusal, the missing ref, the refused outside directory,
    and through the client's own `observeCheckoutDiff` the stream's first payload and its release. The
    daemon was stopped by the pid that listened on the port and no `fake-claude` survived.

Risk: item 3 (four new message types are contract) and item 5 (a polled stream runs `git diff` once per
subscription per second while a panel is open). The stream is per socket, read-only, and released by the
client; nothing it does writes the repository.
