# Client parity M16 — the read-only git the changes panel still needs

Objective: the rest of the changes panel's read side: the commits of a branch, the worktrees of a repository,
one file of one commit, whether a branch exists, and branch suggestions. Everything here is read-only git.
Branch `rust-rewrite`. One conventional commit; no push and no pull request. Test runner
`cargo test --workspace --locked`.

## Specs

S1. The user's decision, verbatim: "Termina con P5 y al final dame el prompt para continuar en una nueva sesión con
    todo el contexto". M15 took the file explorer; this unit takes P5's read-only git. Everything that changes a
    repository or talks to a remote stays out, and is handed over as pending.

S2. Wire, from `messages.ts`: `checkout.commits.list.request` (:2690) and its response (:6264) `{cwd, baseRef | null,
    commits, error | null, requestId}` where a commit is `{sha, shortSha, subject, authorName, authorDate,
    isOnRemote, isOnBase?, files: [{path, additions, deletions, status?}]}`; `checkout.worktrees.list.request`
    (:2696) and response (:6285) with `{path, branchName | null, head | null, createdAt, containsCwd}`;
    `checkout.commits.file_diff.request` (:2702) and response (:6295) with `file: ParsedDiffFile | null`;
    `validate_branch_request` (:2760) and response (:6590) `{exists, resolvedRef | null, isRemote, error |
    null, requestId}`; `branch_suggestions_request` (:2805) and response (:6601) `{branches, branchDetails?,
    error | null, requestId}`. The first three carry the **checkout** error enum (four codes), the last two a
    plain string, as the schemas say.

S3. Every `cwd` is anchored to a registered workspace as the other checkout requests are; a refusal travels in the
    answer's own error field, never an `rpc_error`.

S4. Commits. The comparison base is the workspace record's `baseBranch`; when the record has none, the first of
    `main` and `master` that exists. A detached head answers `baseRef: null` and no commits, as upstream does.
    A branch with no resolvable base, or that is the base itself, answers `baseRef: null` and lists its own
    last 20 commits as base history (`isOnBase: true`), which is what upstream does when nothing is compared.
    Otherwise: the commits of `<base>..HEAD` first (`isOnBase: false`), then up to 20 commits at and before
    the merge base (`isOnBase: true`). `isOnRemote` is false for a commit reachable from no remote-tracking ref. `files` carry
    additions, deletions and a status from `git log --numstat --name-status`.

S5. Worktrees come from `git worktree list --porcelain`: `path`, `branchName` (null when detached), `head`, a
    `createdAt` taken from the directory's creation time (falling back to its modification time), and
    `containsCwd` for the one the request's directory is inside. The adapter allows the `worktree` subcommand
    **only** with `list`.

S6. A file of a commit is `git diff <sha>^ <sha> -- <path>` (against the empty tree for a root commit), parsed by the
    M11 parser. A path that is absolute or contains `..`, and a sha that is empty, starts with a dash or holds
    whitespace, are refused before git runs. A file absent from the commit is `file: null`.

S7. `validate_branch_request`: a name that is not a safe ref is an `error`; an existing local branch is
    `{exists: true, resolvedRef: <name>, isRemote: false}`; a branch that exists only as `origin/<name>` is
    `{exists: true, resolvedRef: "origin/<name>", isRemote: true}`; anything else is `{exists: false}`.

S8. `branch_suggestions_request` lists local branches and remote-only branches (`origin/<name>` collapsed into the
    local name when both exist), newest committer date first, filtered by a case-insensitive substring of `query`
    and cut to `limit` (default 20). `branchDetails` carries `name`, `committerDate` (unix seconds), `hasLocal` and
    `hasRemote`. `localAhead` and `localBehind` are optional and not produced.

S9. `git` gains `log` and `for-each-ref` (read-only) and `worktree` restricted to `list`; nothing else.

S10. No feature flag is claimed.

S11. RED first, observed failing; every test builds its own repositories.

S12. Conventional commits; no push or PR. The user's own rule forbids `Co-Authored-By` lines.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T21.1 | Wire types for the five request pairs | S2 | inline | done |
| T21.2 | Adapter: `log`, `for-each-ref`, `worktree list` | S5, S9 | inline | done |
| T21.3 | The five answers | S3-S8 | inline | done |

Route declaration: one module, one wiring point, tested over the socket; about 600 lines with tests, so inline.

## Log

L1 (2026-11-28, user): "Termina con P5 y al final dame el prompt para continuar en una nueva sesión con todo el
    contexto"
L2 (2026-11-28): baseline fmt clean, clippy 0 warnings, 406 tests passing.
L3 (2026-11-28): upstream's commit list resolves the base through saved worktree metadata, a default-branch probe
    and a fallback when the saved base was renamed (`checkout-git.ts:2939`). This unit takes the workspace record's
    base and `main`/`master`; richer resolution is an advisory.
L4 (2026-11-28): RED observed: all 10 integration tests answered `unsupported_request`. One was wrong in the test, not
    the daemon: upstream lists the branch's own history as base history when nothing is compared (no base, or the
    branch is the base), and the spec and the test said "no commits". S4 and the test now say what upstream does;
    only a detached head lists nothing.
L5 (2026-11-28): GREEN: 10 integration tests plus 3 adapter unit tests (rename paths in `--numstat`, the join of the
    two log passes, the worktree porcelain) and the allow-list test extended (`worktree` only with `list`).
    The wiring made `dispatch_streams` too long for the lint, so the read families moved into `dispatch_reads`.
L6 (2026-11-28): `parity-probe-history.mjs` against the real client, on this very repository (a branch with 100+
    commits and a second worktree): the base is `main`, commits carry identity, files and counts, one file of
    one commit comes back parsed, an untouched file is null, the checkout and the sibling worktree are listed,
    the current branch validates as local, an unknown one does not exist, `--output=x` is refused, and the
    suggestions name the current branch within the limit.

Risk: item 3 (ten new messages are contract) and item 5 (`git` gains three read-only subcommands, one of them
restricted to a single verb). No mutating git exists in the daemon.
