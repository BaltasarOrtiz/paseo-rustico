# Client parity M19 - the app's git writes

Objective: serve the six mutating git requests the Paseo app sends, plus the `checkout_merge_from_base_request`
variant the app also calls, with upstream's wire shapes and error vocabulary, confined to a registered workspace.
Branch: `rust-rewrite`. Delivery: one commit per work unit; no push, PR or merge without asking. Test runner:
`cargo test --workspace`.

## Specs

S1. Scope, quoted from the handoff's "What is next" item 1:
    "The git writes the app can request: `checkout_commit`, merge, push, pull, switch branch, discard changes."
    The app also calls `checkoutMergeFromBase` (`packages/app/src/git/actions-store.ts:364`), so
    `checkout_merge_from_base_request` is served in the same unit. Seven request types, fourteen messages.

S2. Authorization and limits, quoted from the user's answer:
    "Los seis, solo pruebas locales (Recomendado)" - "Implementar los seis: checkout_commit, merge, pull, push,
    switch branch y discard. Todo test corre contra repos temporales y remotos bare locales (file://), nunca un
    remoto real ni red. El daemon solo muta una ruta que el anchor ya probó, y nunca corre una mutación fuera de
    esas. Yo no toco tus repos reales."
    Therefore: every test uses `Repo`/`Repo::bare` under the system temp directory. No test may name a network
    URL, a real remote, or the repository itself. The daemon mutates only after `git::anchor` resolved the
    request to a registered workspace.

S3. Wire shapes, quoted verbatim from upstream `packages/protocol/src/messages.ts`:

    type: "checkout_commit_request"              { cwd, message?: string, addAll?: boolean, requestId }
    type: "checkout_merge_request"               { cwd, baseRef?, strategy?: "merge"|"squash", requireCleanTarget?: boolean, requestId }
    type: "checkout_merge_from_base_request"     { cwd, baseRef?, requireCleanTarget?: boolean, requestId }
    type: "checkout_pull_request"                { cwd, requestId }
    type: "checkout_push_request"                { cwd, requestId }
    type: "checkout_switch_branch_request"       { cwd, branch, requestId }
    type: "checkout.discard_changes.request"     { cwd, paths: string[] (min 1), requestId }

    checkout_commit_response           payload { cwd, success: boolean, error: CheckoutError|null, requestId }
    checkout_merge_response            payload { cwd, success, error, requestId }
    checkout_merge_from_base_response   payload { cwd, success, error, requestId }
    checkout_pull_response             payload { cwd, success, error, requestId }
    checkout_push_response             payload { cwd, success, error, requestId }
    checkout.discard_changes.response  payload { cwd, success, error, requestId }
    checkout_switch_branch_response    payload { cwd, success, branch, source?: "local"|"remote", error, requestId }

    Requests carry their fields at the root; responses nest them under `payload` (the existing
    `CheckoutStatusResponse` pattern). `error` is always serialized, `null` on success.

S4. Error vocabulary, quoted verbatim:
    `CheckoutErrorCode = NOT_GIT_REPO | NOT_ALLOWED | MERGE_CONFLICT | UNKNOWN`, carried as
    `{ code, message }`. Reuse `paseo_proto::checkout::{CheckoutError, CheckoutErrorCode}`; do not duplicate.
    Only merge and merge-from-base produce `MERGE_CONFLICT`. Pull's conflicted state is aborted
    (`merge --abort` when `MERGE_HEAD` exists, `rebase --abort` for a rebase) and the original error is
    rethrown, so it surfaces as `UNKNOWN`. Merge's "not a repository" case is `UNKNOWN` with
    `Not a git repository: {cwd}`, not `NOT_GIT_REPO`.

S5. Commit without a message. Upstream generates one with an LLM and falls back to the constant
    `"Update files"` when generation fails (`git-metadata-generator.ts`, `COMMIT_MESSAGE_FALLBACK`). This
    daemon never calls a model, so an absent or blank `message` commits exactly `"Update files"`. With a
    message, it commits the trimmed text. `addAll` defaults to true: `git add -A` before `git commit -m`.
    A commit failure is `UNKNOWN` with git's stderr.

S6. Switch branch. Validate `branch` before git runs: it must match `^[A-Za-z0-9._/-]+$`, not start with `-`,
    contain no `..` and no whitespace (the daemon's `safe_ref` is the stricter of the two). A branch that is
    neither local nor a remote-tracking branch is `UNKNOWN` `Branch not found: {branch}`. A dirty working
    tree is `UNKNOWN` `Working directory has uncommitted changes. Commit or stash before switching branches.`.
    Local: `git checkout <branch>`, and no command runs when it is already current. Remote-only:
    `git checkout -b <branch> --track <remote>/<branch>`; the answer's `source` is `"local"` or `"remote"`.
    On success the asking socket also receives a `workspace_update` upsert queued in `notices` so it follows
    the answer; the descriptor has no branch field (upstream's has none either), so the client learns the new
    branch from `checkout_status`.

S7. Pull and push. Pull: the current branch must be known and not `HEAD` (else `UNKNOWN`
    `Unable to determine current branch for pull`), then exactly `git pull`. Push: the current branch must be
    known and not `HEAD` (`Unable to determine current branch for push`); resolve the target without reading
    git config through `for-each-ref`: a configured push remote/refspec first (`push <remote>
    HEAD:refs/heads/<headRef>`), then the upstream (`push -u <remote> HEAD:refs/heads/<headRef>`), then
    publish to origin (`push -u origin <branch>`). With no origin and an upstream whose name differs, refuse
    with upstream's message `Push did not send '{branch}' to '{remote}/{head}' because the branch names differ.
    Push it from a terminal instead.`; with no origin and no upstream, `Remote 'origin' is not configured.`.
    Both are `UNKNOWN`.

S8. Merge and merge-from-base.
    merge-to-base: resolve the current branch and the base ref (`baseRef` from the request, else the anchored
    workspace's `baseBranch`); a bare name is used as is, `origin/<name>` is stripped, and any other
    `refs/remotes/...` is `UNKNOWN` `No local merge target is recorded for base ref {baseRef}`. Refuse a
    self-merge with `Cannot merge a branch into itself`. When `requireCleanTarget` is true and the anchored
    tree is dirty, `UNKNOWN` `Working directory has uncommitted changes.`. Find the worktree that has the base
    branch checked out (`for-each-ref --format=%(refname)%00%(worktreepath)`); operate there, else in the
    anchored root. `git checkout <base>`, then `git merge <current>` (or `git merge --squash <current>` plus
    `git commit -m "Squash merge <current> into <base>"`), and restore the original branch in a finally block
    when the operation ran in the same checkout. A conflict is detected from `diff --name-only
    --diff-filter=U`, `status --porcelain`, or git's `CONFLICT|Automatic merge failed` text (`ls-files` is
    not in the read whitelist and is not added);
    `git merge --abort` runs, then `MERGE_CONFLICT`; when the abort reports nothing to abort (a squash
    merge leaves no `MERGE_HEAD`), `git reset --merge` clears the unmerged index, a deliberate improvement over
    upstream. If the base's worktree path does not anchor to a
    registered workspace, refuse `NOT_ALLOWED` and run nothing.
    merge-from-base: same clean check (message `Working directory has uncommitted changes.`), resolve the base
    as above, pick the local or `origin/<name>` ref that is furthest ahead (`rev-list --left-right --count`),
    then `git merge <base>` in the anchored root; conflict detection and `--abort` are the same, then
    `MERGE_CONFLICT`. No checkout of the base.

S9. Discard changes. Resolve the anchored root, validate every path as a relative working-tree path (non-empty,
    not absolute, no `..`, no `.git` component) and run, in the anchored root, the upstream sequence:
    `git --literal-pathspecs reset -q HEAD -- <paths>`; if that fails (unborn HEAD), `git --literal-pathspecs
    rm --cached -r -q --ignore-unmatch -- <paths>`; then classify from `git --literal-pathspecs status
    --porcelain=v1 -z -- <paths>`: tracked entries get `git --literal-pathspecs checkout -q -- <tracked>` and
    `??` entries get `git --literal-pathspecs clean -fd -q -- <untracked>`. An empty list is a success no-op.
    Paths that do not confine are `NOT_ALLOWED`.

S10. Adapter and confinement (mandatory architecture).
     - `crates/paseo-daemon/src/git.rs` keeps its read whitelist untouched and gains an explicitly separate
       write surface: `argv_write` accepts only the exact argument shapes listed in the task, `run_write` runs
       them with a 120 s timeout, prompt disabled, and **without** `GIT_OPTIONAL_LOCKS=0` (a mutating command
       needs mandatory locks; the variable must not be inherited). No shell, ever; every argument is a vector
       element.
     - `git::anchor` stays the only entry: every handler anchors `cwd` first and answers `NOT_ALLOWED` for
       `AnchorError`.
     - Client paths are validated by `guarded_paths` (relative, no `..`, no `.git`) and re-validated
       structurally by the adapter's `path_name`.
     - Mutations serialize on a new `DaemonState::git_write` mutex, held for one request and never across a
       nested acquisition. Worktree create/archive keep `worktree_write`.
     - New daemon module `checkout_write.rs` holds the handlers; `ws.rs` routes it from `dispatch_reads` after
       `worktrees::serve`, returning `Outcome { answer, notices }` like `worktrees`.

S11. Build rules, quoted from the user: "Rust MSRV 1.89, lints `all` + `pedantic` as warnings, **max 100 lines
     per function**, no `unsafe`." Every function stays under 100 lines; clippy and rustc produce zero
     warnings; no `unsafe`; no new dependency.

S12. Tests. RED first: the test that pins each rule is written and observed failing before the implementation.
     Every rule names its cases: success, the named error message and code, and the path/ref refusal. Tests use
     `tests/common/git_repo.rs` (extended with remotes, branches and upstreams) and never touch the repository
     itself, a network remote, or `PASEO_HOME` outside the temp directory. After the unit: `cargo fmt`,
     `cargo clippy --workspace --all-targets`, `cargo test --workspace --no-fail-fast`.

## Tasks

T1. Wire types and session wiring. S3, S4, S11. Route: delegated (writer), parallel with T2 and T3.
    Status: done (`7f23acb9b`).
    Files: `crates/paseo-proto/src/checkout_write.rs` (new), `crates/paseo-proto/src/lib.rs`,
    `crates/paseo-proto/src/session.rs`. Four wiring points per message: the `KnownMessage` variant with an
    explicit `#[serde(rename)]`, the `TYPES` entry, `later_type` and `later_request_id`. Box the response
    variants that clippy flags. Unit tests: serde round-trip of all fourteen messages, root vs payload nesting,
    `error: null`, and `request_id` extraction for every request.

T2. Adapter write surface. S10, S2, S11. Route: delegated (writer), parallel with T1 and T3.
    Status: done (`56628941a`).
    Files: `crates/paseo-daemon/src/git.rs` only. Add `WRITE_TIMEOUT`, `argv_write`, `run_write`, the typed
    helpers (add_all, commit, checkout, checkout_new_tracking, merge, merge_squash, merge_abort, pull, push,
    reset_paths, rm_cached, checkout_paths, clean_paths, status_paths) and unit tests that pin every accepted
    shape and every refused one (unknown verb, extra flag, absolute path, `..`, `.git`, leading `-`).

T3. Test fixtures. S12. Route: delegated (writer), parallel with T1 and T2.
    Status: done (`dcd24d0ab`).
    Files: `crates/paseo-daemon/tests/common/git_repo.rs` only. Add `add_remote`, `create_branch`,
    `checkout`, `push_branch`, `set_upstream`, `clone_from`, and a conflicting-commit helper. No production
    code, no behaviour change to existing helpers.

T4. Handlers: discard, switch, commit. S5, S6, S9, S10. Route: delegated (writer), sequential after T1-T3.
    Status: done (`4c38fa99e`).
    Files: `crates/paseo-daemon/src/checkout_write.rs` (new), `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/state.rs`, daemon module registration, new integration tests under
    `crates/paseo-daemon/tests/`. Includes the `workspace_update` notice on switch.

T5. Handlers: pull and push. S7, S10. Route: delegated (writer), sequential after T4.
    Status: done (`6dc012a63`).
    Same `checkout_write.rs` and tests; the push target resolution lives in one function under 100 lines.

T6. Handlers: merge and merge-from-base. S8, S10. Route: delegated (writer), sequential after T5.
    Status: done (`efaa092ec`).
    Same `checkout_write.rs` and tests; conflict detection is one helper reused by both.

T7. Docs, probe and review. Route: inline (parent). `guidelines/33-client-parity-findings.md` section M19,
    `parity-probe-git-writes.mjs` in the upstream checkout, and an independent read-only review of the diff
    because the Risk line names items 1 and 2.

## Log

L1 (user request, verbatim):
"Delega la tarea a subagentes para agilizar el proceso:
el agente nuevo tiene que respetar que tu .gitignore está modificado y sin commitear, y si encara git writes
conviene que te pregunte explícitamente por merge/push antes de correr nada."
and, from the handoff kept in the session:
"1. The git writes the app can request: `checkout_commit`, merge, push, pull, switch branch, discard changes.
   Test against local bare remotes only; never push anywhere real; never run a mutating command the anchor has
   not proven."

L2 (user, verbatim): "Rust MSRV 1.89, lints `all` + `pedantic` as warnings, **max 100 lines per function**, no
`unsafe`." Plus the tooling traps: write scripts with the Write tool instead of shell heredocs; re-read after
rustfmt; PowerShell 5.1 reads UTF-8 as ANSI; keep guideline 33 valid UTF-8.

L3 (user answers, verbatim): "Git writes de la app (Recomendado)" and "Los seis, solo pruebas locales
(Recomendado)".

L4 (evidence): baseline confirmed at `e521b630c` - `cargo fmt --check` clean, clippy 0 warnings,
`cargo test --workspace` 490 passed / 0 failed; `.gitignore` still modified and uncommitted. Upstream shapes and
argv read from `packages/protocol/src/messages.ts`, `packages/server/src/utils/checkout-git.ts`,
`.../server/session/checkout/checkout-session.ts` and `.../git-metadata-generator.ts`.

L5 (deliberate divergences):
 1. No LLM commit-message generation: always `"Update files"`, upstream's own fallback.
 2. Push target is resolved from `for-each-ref` atoms, not `git config`; the no-origin, differently-named
    upstream case is refused with upstream's message.
 3. `workspace_update` after a switch is a caller-only notice delivered after the answer (upstream emits before),
    and its descriptor carries no branch: the client reads the branch from `checkout_status`.
 4. Diff refresh is the next `push_diffs` tick, not an immediate scheduled refresh.
 5. Merge-to-base refuses `NOT_ALLOWED` when the base's worktree is not a registered workspace.
 6. A conflicted squash merge is reset with `git reset --merge` after `merge --abort` reports nothing to
    abort; upstream leaves the index unmerged and the branch switched.

L6 (delivery): forecast is above 400 authored lines, so the work is committed per task and the chain strategy is
asked once before any pull request; no push, PR or merge runs without the user's word.

L7 (commits): `f6c46d09c` opened the document; `7f23acb9b` the proto types; `56628941a` the adapter write
surface; `dcd24d0ab` the fixtures; `4c38fa99e` discard, switch and commit; `6dc012a63` pull and push;
`efaa092ec` merge and merge-from-base; `3ccbde3b9` and `c0afc6741` corrected the document.

L8 (evidence): `cargo fmt --all -- --check` clean; `cargo clippy --workspace --all-targets` 0 warnings;
`cargo test --workspace --no-fail-fast` 535 passed / 0 failed (490 before). RED was observed per unit: 12
reversible tests against the missing module, 9 remote tests, 11 merge tests and 1 fixture smoke test.

L9 (corrections found before the unit's first commit of each affected task): the linked-worktree pull abort
(`.git` is a file there, so the abort was skipped) reproduced as a leftover `UU` entry and was fixed by
resolving `rev-parse --git-dir`; the dead `%(push)` arm was proven unreachable against real git and removed.

L10 (review and probe): an independent read-only review found one blocker - a conflicted `merge --squash`
leaves no `MERGE_HEAD`, so `merge --abort` failed and the index stayed unmerged with the base checked out -
and `git reset --merge` now clears it and lets the branch be restored, with a regression test. The probe
`parity-probe-git-writes.mjs` passed all 30 checks against the real client with the fake provider, on a temp
repository and a local bare remote. Final: `cargo fmt --check` clean, clippy 0 warnings, 535 passed / 0 failed.

T7. Status: done (the guideline section, `parity-probe-git-writes.mjs` and the final documentation commit).

Risk: item 1 (discard resets the index and working tree and deletes untracked files; merge/pull rewrite refs and
can abort a conflicted state), item 2 (client-supplied refs, remotes and paths reach git argv and the filesystem;
no shell and an explicit shape whitelist are the control), item 3 (fourteen messages and their behaviour are
contract) and item 5 (git gains its first mutating verbs beyond worktrees and gains network access through
pull/push).
