# Client parity M18 — the worktree lifecycle

Objective: the Paseo worktree family. The app can list the worktrees a repository already has, create one
(branch-off) and archive it, with the workspace record and the sidebar kept in step. This is the daemon's first
mutating git, so the unit is bounded to two verbs (`worktree add`, `worktree remove`) that only ever touch
`<repoRoot>/.worktrees/`. Branch `rust-rewrite`. One conventional commit per slice; no push and no pull request.
Test runner `cargo test --workspace --locked`.

## Specs

S1. The user's decision, verbatim: "Dale continua con lo proximo recomendado", choosing the option "Worktrees
    crear/borrar: Hoy el adaptador solo permite 'worktree list'. Crear y borrar worktrees es git mutante acotado,
    con menos superficie que un merge o un push." The session's standing rule still applies: nothing talks to a
    remote, and nothing is pushed anywhere.

S2. Wire, from `messages.ts`: `paseo_worktree_list_request` (:2878) `{cwd?, repoRoot?, requestId}` and
    `paseo_worktree_list_response` (:6676) `{worktrees: [{worktreePath, createdAt, branchName|null, head|null}],
    error: CheckoutError|null, requestId}`; `paseo_worktree_archive_request` (:2885)
    `{worktreePath?, repoRoot?, branchName?, workspaceId?, scope?: "workspace"|"worktree" (default
    "workspace"), deleteWorktreeFromDisk?: bool (ignored), requestId}` and `paseo_worktree_archive_response`
    (:6685) `{success, removedAgents?: string[], error: CheckoutError|null, requestId}`;
    `create_paseo_worktree_request` (:2914) `{cwd, projectId?, worktreeSlug?, nameContext?, attachments?,
    firstAgentContext?, refName?, action?: "branch-off"|"checkout", checkoutSource?, githubPrNumber?,
    requestId}` and `create_paseo_worktree_response` (:6695) `{workspace: descriptor|null, error: string|null,
    errorCode?: string, setupTerminalId: string|null, setupSkippedReason?: string, requestId}`; and
    `workspace_update` (:4806), a union on `kind`: `{kind:"upsert", workspace, subscriptionId?}` or
    `{kind:"remove", id, subscriptionId?}`.

S3. Every `cwd`/`repoRoot` is anchored to a registered workspace before git runs; a refusal travels in the
    answer's own error (`NOT_ALLOWED` for a directory outside every workspace), never an `rpc_error`.

S4. `paseo_worktree_list_request`: the repository root is `repoRoot` when sent, else `cwd`; neither is
    `UNKNOWN` `cwd or repoRoot is required`. It runs `git worktree list --porcelain` and keeps only the entries
    whose path is inside `<repoRoot>/.worktrees/`, answering the directory's creation time as `createdAt`.

S5. `create_paseo_worktree_request` serves `action: "branch-off"` only, which is what the app sends to create a
    worktree from the current branch. `action: "checkout"`, a `checkoutSource`, or a `githubPrNumber` is
    refused with `errorCode: "unknown"` and a message that says it, with nothing run against git. `firstAgentContext`, `attachments` and
    `nameContext` are accepted and not acted on: no agent is started and no branch is auto-named.

S6. The slug is upstream's: lowercased, every run of characters outside `[a-z0-9]` becomes `-`, leading and
    trailing `-` are trimmed, and the result is cut to 50 characters at a hyphen boundary when it is longer.
    A missing slug is slugified from the workspace directory's name (the last component of `cwd`), else
    `worktree`. The slug is then validated with upstream's messages, verbatim: `Branch name cannot be empty`,
    `Branch name too long (max 100 characters)`, `Branch name must contain only lowercase letters, numbers,
    hyphens, and forward slashes`, `Branch name cannot start or end with a hyphen`, `Branch name cannot have
    consecutive hyphens`. A refusal touches nothing and carries upstream's `errorCode` vocabulary: `unknown`` for everything upstream throws as a plain error, and `unknown_branch` for a base ref it does not
    resolve.

S7. The repository root is `git rev-parse --show-toplevel` at the anchored cwd. The worktree path is
    `<repoRoot>/.worktrees/<slug>`; when that exists, `<slug>-1`, `<slug>-2` and so on, as upstream does.

S8. The base is `refName` when sent (a safe ref: no leading `-`, no `..`, no at-brace sequence, no whitespace)
    else `HEAD`. The branch is the slug; when a local branch already has that name the branch becomes
    `<slug>-2`, `<slug>-3` and so on, so the worktree is never refused for a name the user reuses. Creation is
    one command: `git worktree add -b <branch> <path> <base>` run at the repository root.

S9. The workspace record is appended to `<home>/projects/workspaces.json` atomically, under the registry lock,
    with `workspaceId: ws_<uuid>`, the request's `projectId` when the registry knows it else the project whose
    `rootPath` contains the repository root, `kind: "worktree"`, `displayName` the slug, `cwd` and
    `worktreeRoot` the new path, `branch` the new branch, `baseBranch` the base's branch name (the current
    branch for `HEAD`), `mainRepoRoot` the repository root, `isPaseoOwnedWorktree: true`, `background: false`
    and `archivedAt: null`. The answer carries the descriptor and a `workspace_update` upsert is pushed.

S10. A failed step after the directory exists rolls back: `git worktree remove --force` and the directory are
    undone, and the answer is the error. Nothing half-created is left listed.

S11. `paseo_worktree_archive_request` resolves its target from `worktreePath`, else `workspaceId` (that
    record's `cwd`), else `repoRoot` + `branchName` through the worktree list. Paseo owns a directory when it is
    inside a known repository's `.worktrees` and a workspace record names it; anything else is `NOT_ALLOWED`
    `Worktree is not a Paseo-owned worktree` for `scope: "worktree"`.

S12. `scope: "workspace"` archives that one record and its agents, and removes the directory only when no other
    active record uses it and the directory is Paseo-owned. `scope: "worktree"` archives every active record
    whose `cwd` is that directory, then removes it. Archiving a record sets `archivedAt` and keeps the rest, and
    a `workspace_update` remove is pushed per archived workspace.

S13. Removal is `git worktree remove --force <path>` at the repository root. When that fails and the path is
    still provably a strict child of `<repoRoot>/.worktrees/`, the directory is removed recursively instead. The
    repository root, the `.worktrees` root itself, anything outside it, and anything not named by a record are
    never removed.

S14. Every agent whose `workspaceId` is archived is archived too (a running turn is cancelled first) and its id
    is reported in `removedAgents`.

S15. The git adapter gains `worktree add` (exactly `add -b <branch> <path> <base>`) and `worktree remove`
    (exactly `remove --force <path>`, or `remove <path>`). Every other verb, and every other flag, stays
    refused by the adapter itself, and a test pins it.

S16. No feature flag is claimed.

S17. RED first, observed failing; every test builds its own repository and its own `PASEO_HOME`.

S18. Conventional commits; no push or PR. The user's own rule forbids `Co-Authored-By` lines.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T24.1 | Wire types, `workspace_update`, and the worktree list | S2-S4 | inline | done |
| T24.2 | Create: slug, path, branch, record and the push | S5-S10 | inline | done |
| T24.3 | Archive: records, agents and the directory | S11-S14 | inline | done |

Route declaration: three sequential slices, each one module plus its wiring and tests, all inline. The Writer
trigger does not hold: the slices build on the same module in order, so there is no independent pair. Forecast:
about 1100 authored lines with tests, in three commits.

## Log

L1 (2026-11-29, user): "Dale continua con lo proximo recomendado", after the recommendation of worktree creation
    and deletion over the remaining P5 items.
L2 (2026-11-29): baseline after M17: fmt clean, clippy 0 warnings, 470 tests passing.
L3 (2026-11-29): upstream mapped. Creation is `createWorktreeCore` + `createPaseoWorktree` + a workspace record;
    the default path is `<worktreesRoot>/<slug>` with a numeric suffix, and the branch is the slug
    (`worktree-core.ts:88-212`, `utils/worktree.ts:1858`). Archive resolves a target, proves Paseo ownership and
    archives by scope (`worktree/commands.ts:121-206`). Setup commands, the first agent and PR checkout are
    separate machinery and stay out.
L4 (2026-11-29): T24.1 RED observed with the family's dispatch disabled: five tests answered
    `unsupported_request`. GREEN: the list reuses `checkout_history`'s worktree reader and its timestamp helper,
    keeps only the entries under `<repoRoot>/.worktrees`, and resolves a linked worktree's own root back to its
    main repository. `workspace_update` is modelled (upsert/remove, optional `subscriptionId`) but not pushed
    until creation needs it.
L5 (2026-11-29): T24.2 RED observed with the create arm disabled: two tests answered `unsupported_request`.
    GREEN: the slug, path and branch follow upstream's rules, the record is appended atomically under a new
    `workspace_write` lock, and a failed write undoes the worktree. The `workspace_update` upsert rides a new
    socket `notices` queue so it always follows the answer. Upstream's errorCode vocabulary is kept
    (`unknown`, `unknown_branch`); this unit adds no code of its own because the client only displays it.
L6 (2026-11-29): T24.3 RED observed with the archive arm disabled: the archive tests answered
    `unsupported_request`. GREEN: the target resolves from the path, the id or the branch; ownership needs a
    `.worktrees` component and a Paseo-owned record; the last reference removes the directory and a second
    record keeps it. Two real defects surfaced while probing. (1) `for agent in state.agents.read().await.clone()`
    kept the read guard alive for the whole loop, so the write inside deadlocked the socket: the clone is now
    bound to a variable first. (2) Ownership demanded a resolvable repository root before refusing a directory,
    so a plain checkout answered `UNKNOWN` instead of `NOT_ALLOWED`; the root is now optional and only removal
    needs it.
L7 (2026-11-29): `parity-probe-worktrees.mjs` against the real client with the fake `claude`: all 11 checks
    passed — the empty list, a created worktree, a repeated slug taking `-1` and branch `-2`, both listed, one
    archived by id, the other by path with `scope: worktree`, the list empty again, and a plain checkout refused
    with `NOT_ALLOWED`. The probe removed both directories and pruned; the branches it cut were deleted by hand
    (an archive leaves them, as upstream does). Section M18 was added to guideline 33, whose file also had
    invalid UTF-8 from an earlier session's append (three em dashes, an en dash and two ellipses); the bytes were
    repaired while appending so the document is editable again.
L8 (2026-11-29): an independent review of `ed971e943..HEAD` found one blocker and seven advisories. The blocker:
    a registry that could not be read or parsed was treated as empty and then overwritten, which would have
    replaced every workspace record with one (create) or with nothing (archive). Fixed, with two tests that
    corrupt the file and assert it is byte-identical afterwards. Fixed with it: ownership now requires the path
    to sit under the known root's `.worktrees`; a request's `repoRoot` is used only when it anchors; the
    adapter pins `worktree list` to bare or `--porcelain`; a create's rollback removes the directory with the
    archive's guard; the base branch is read from the request's own checkout; creates and archives serialize on
    a `worktree_write` lock; the branch search is bounded. Kept as advisories: the branch a rolled-back create
    cut, and `workspace_update` reaching only the asking socket.
L9 (2026-11-29): the recheck reached the fix: `read_registry` propagates every read and parse error, both writers
    reach the atomic write only on success, and only those two production writers touch the file. The recheck
    noted one residual, recorded as advisory 12: a registry deleted while the daemon runs counts as empty. Final
    suite: 490 passed, 0 failed.
Risk: item 1 (the persisted workspace registry is written and directories are deleted), item 3 (six new messages
are contract, including `workspace_update`, which M13 recorded as never pushed) and item 5 (git gains its first
mutating verbs, `worktree add` and `worktree remove`).
