# Rune files, diff and git panes over the local daemon

Objective: Give the native Rune UI (`crates/paseo-ui`) the three surfaces the daemon already serves but no client code consumes: a file explorer with lazy directory expansion, a file viewer with syntax highlighting, a unified and split diff with hunk navigation, and a git surface showing status, branch and checks.
Branch: rust-rewrite. Delivery: one conventional commit per work unit, local only; slices are ledger task groups; no push, PR or merge without explicit word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast`; in `crates\paseo-ui` the same binary with `test --no-fail-fast`, `fmt --check`, `clippy --all-targets`, `build`; probe: `target\paseo-ui\debug\paseo-ui.exe --scene files|diff|git --snap <png> --tree <json>`.

## Specs

S1. Scope, quoted verbatim from the handoff and the scope question:

    "This is a whole phase: file tree with directory expansion, file viewer with syntax highlighting, unified and side-by-side diff with hunk navigation, and a git surface (status/branch/checks), each with its own subscriptions, pagination and performance budget."

    Recommended phase statement (handoff, verbatim): "**Recommended next phase: files / diff / git panes**"

    Scope question answer (verbatim): "Panes files/diff/git (Recomendado)"

S2. Daemon wire contract the panes must consume, with evidence:
    - Envelope: every payload travels as `{"type":"session","message":{...}}`; `hello` is bare
      (`crates/paseo-proto/src/envelope.rs:14-45`).
    - Explorer is `file_explorer_request` `{requestId,cwd,path?,mode:"list"|"file",acceptBinary?,maxBytes?}`
      (`crates/paseo-proto/src/explorer.rs:22-40`); the answer carries `{cwd,path,mode,directory,file,error,requestId}`
      with the unused one always written as `null` (`explorer.rs:126-141`).
      `ExplorerEntry{name,path,kind,size,modifiedAt}` (`explorer.rs:53-75`), sorted newest-first then by name
      (`crates/paseo-daemon/src/explorer.rs:185-191`). `ExplorerFile{path,kind,encoding,content?,mimeType?,size,modifiedAt,revision?}`
      with `encoding` one of `utf-8`|`base64`|`none` (`explorer.rs:78-114`).
    - File versions are a subscription: `FileSubscribeRequest{requestId,cwd,path,subscriptionId?}`
      (`crates/paseo-proto/src/files.rs:12-41`), `FileVersion` tagged `status` as
      `ready{...}|missing{...}|error{...}` (`files.rs:88-125`), `FileKind` = `text`|`image`|`binary`
      (`files.rs:128-137`), push `FileUpdate{subscriptionId,version}` (`files.rs:70-85`), `revision` = `"<len>:<nanos>"`
      (`files.rs:141-148`), polled once per second (`crates/paseo-daemon/src/ws.rs:77,851-862`).
    - Diff is `diff.subscribe.request` `{requestId,cwd,base,head,mergeBase?,ignoreWhitespace?,highlight?}`;
      `DiffEndpoint` is tagged `kind` as `rev{rev}`|`index`|`worktree`|`empty`
      (`crates/paseo-proto/src/diff.rs:13-50`). The answer is `{requestId,subscriptionId,slot,error}` with
      `subscriptionId:""` and `slot:0` on refusal (`diff.rs:77-118`). On success the daemon names the stream
      itself with a generated id, not the client's request id (observed by the T2 loopback test). `highlight` is accepted and ignored
      (`diff.rs:47-49`); unsubscribe carries no request id and is never answered (`diff.rs:52-58`).
    - The patch arrives only as binary frames with opcodes `0x40` Begin, `0x41` Bodies, `0x42` End
      (`crates/paseo-proto/src/binary.rs:5-13`), layout `[opcode][slot][version=1][varint revision][body]`
      with a LEB128 revision (`crates/paseo-proto/src/diff_frame.rs:1-10,243-262`). Begin carries the
      per-file summary `Entry{path,old_path,change,content,additions,deletions,body}`; Bodies carry the
      hunks; End carries `diff_too_large`, `omitted` and `error` (`crates/paseo-daemon/src/modern_diff.rs:250-345`).
      Every revision is resent whole; `base_revision` is always `0` (`modern_diff.rs:265`).
    - Diff error codes: `NOT_GIT_REPO`, `REF_NOT_FOUND`, `INVALID_COMPARE`, `TOO_MANY_SUBSCRIPTIONS`, `UNKNOWN`
      (`crates/paseo-proto/src/diff_frame.rs:55-68`).
    - Git is served through the `checkout_*` families: `checkout_status_request` and
      `checkout.forge.get_check_details.request` among status/pr/commits/worktrees
      (`crates/paseo-proto/src/checkout_history.rs:58-161`), and the legacy diff compare
      `CheckoutDiffCompare{mode:"uncommitted"|"base"|"all", baseRef?, ignoreWhitespace?}`
      (`crates/paseo-proto/src/checkout.rs:400-421`).
    - No capability gates files, explorer, diff or git: the five advertised names
      (`crates/paseo-daemon/src/ws.rs:79-200`) only change who names a subscription id.
    - The UI currently advertises exactly those five capabilities and handles none of these families
      (`crates/paseo-ui/src/data/client.rs:1454-1466`).

S3. Explorer state and pagination:
    - One `file_explorer_request` in `mode:"list"` per directory the user expands, cached by absolute path;
      directories are never listed eagerly and an expansion is one request.
    - The daemon has no pagination: it collects and returns the whole directory
      (`crates/paseo-daemon/src/explorer.rs:150-196`). The client therefore pages at `PAGE = 200` entries,
      renders only the first page plus a "Show more" row, and never sends a cursor the daemon does not have.
    - Sort is the daemon's (newest-first then name); the client never re-sorts. Hidden entries (leading
      dot) are filtered client-side behind a toggle, and the toggle is state, not a new request.
    - Every listing carries a generation; a refresh bumps it and drops stale answers instead of merging.
    - Failure states: `error` from the daemon is shown verbatim; `Workspace is unavailable` when there is no
      selected cwd.

S4. File viewer rules:
    - Opening a file sends `file_explorer_request` in `mode:"file"` with `maxBytes` equal to the file's known
      size when known, clamped to `MAX_INLINE_BYTES = 8 MiB` (`crates/paseo-daemon/src/explorer.rs:31,210-213`).
      The daemon refuses above the cap with the literal string `File is too large to display`
      (`crates/paseo-proto/src/explorer.rs:7`), which the pane shows unchanged.
    - Highlighting is client-side (the daemon sends no tokens, S2) through `rune_kit::syntax`
      (`rune-kit/src/syntax.rs:546,59`); it applies only while the content is at most `1 MiB` and at most
      `100_000` characters (upstream budgets: 1 MiB native and 100 000 chars). Above that the text renders
      plain monospace, and the pane says so.
    - `image` renders as an image when decodable and otherwise reports `Binary preview unavailable`
      (upstream string, `packages/app/src/panels/file-pane/pane.tsx:115`); `binary` always reports it.
      `missing` reports `File not found` (`pane.tsx:105`).
    - The viewer subscribes with `fs.file.subscribe.request` so an external write re-renders on a revision
      change; the subscription is released when the viewer closes. Editing is out of scope (S7).

S5. Diff rules:
    - One `diff.subscribe.request` per (cwd, base, head, ignoreWhitespace) the user opens; it is released with
      `diff.unsubscribe.request` when the compare changes or the pane closes.
    - Frames are reassembled per slot and per revision: Begin resets the assembly, Bodies append, End closes
      it. A revision lower than the last completed one is ignored; equal is a resend and replaces.
    - The daemon sends structured hunks, and `rune_kit::diff::FileDiff` is `#[non_exhaustive]` with private
      text fields (`rune-kit/src/diff/model.rs:137-152`), so the client rebuilds a unified patch from Begin's
      entries plus Bodies' hunks and calls `rune_kit::diff::parse` (`rune-kit/src/diff/mod.rs:19`).
    - Presentation is `rune_kit::DiffView` over a `DiffState` (`rune-kit/src/diff/view.rs:197`,
      `state.rs:167`), which already implements Unified and Split modes (`state.rs:23-30`), fold/expand,
      per-file collapse, word-change emphasis and line selection. Split is the "side-by-side" requirement and
      needs no second renderer.
    - Hunk navigation is keyboard: next and previous hunk move the selection to the next `Hunk` across files and
      scroll it into view; a hunk counter shows `<n>/<total>`.
    - `diff_too_large` renders `This diff is too large to preview` (upstream string,
      `i18n/resources/en.ts:1019-1020`), `omitted` paths render as stubs with no body, and an empty patch
      renders `No changes to display` (`git/diff-pane.tsx:1826`).
    - `NOT_GIT_REPO` renders `Not a git repository` (`git/diff-pane.tsx:1851`); any other code renders its
      message verbatim.

S6. Git surface rules:
    - Status comes from `checkout_status_request` for the selected workspace: branch name, ahead/behind and
      `is_dirty`. The payload carries no changed-file list (`crates/paseo-proto/src/checkout.rs:166-200`), so
      the pane reports `Dirty`/`Clean` and never invents a count; the pane never guesses a branch from the diff.
    - Checks come from `checkout_pr_status_request`, whose payload carries `checks: Vec<CheckoutPrCheck>`;
      `checks_status` and the forge gate (`crates/paseo-proto/src/checkout.rs:232-235,294-300`). Each check
      renders its name and state, and the whole section is absent (not an error) when the response carries
      none or when no forge answers.
    - Refusals and missing remotes render the daemon's message verbatim; while the first status is in flight
      the pane shows `Checking repository...` (`git/diff-pane.tsx:1850`).
    - The pane is read-only: no commit, push, pull, merge, branch switch or discard is issued (S7).

S7. Out of scope:
    - Writing: `fs.entry.create/rename/duplicate/delete`, `fs.file.write`, conflict resolution.
    - File search and fuzzy find: no such request exists in the daemon (`crates/paseo-proto/src/session.rs:116-600`).
    - Git mutations (commit, push, pull, merge, switch, discard), worktrees, PR creation, review comments.
    - Plugin, host and transfer binary families (`0x10-0x22`, `0x30-0x31`), and the legacy
      `subscribe_checkout_diff` path: the modern diff is the only diff source.
    - Terminal gaps and the previous phases' advisories; command palette; settings; schedules; usage.
    - `mermaid` and `math` rune-kit features; TLS; any real `claude`/`codex` process.

S8. Architecture and build rules:
    - Production dependencies of `crates/paseo-ui` stay `paseo-proto`, `paseo-store`, `rune`,
      `rune-kit` and `rune-theme-opencode`; this phase adds no crate. `rune-kit` already enables its
      `syntax` feature by default (`rune-kit/Cargo.toml:32`) and `paseo-ui` enables `markdown`
      (`crates/paseo-ui/Cargo.toml:15`), so highlighting needs no feature change.
    - `paseo-daemon` stays a `[dev-dependencies]` entry. No TLS crate. `#![forbid(unsafe_code)]` and
      `clippy::pedantic` stay clean, with `too_many_lines = 100`.
    - Each domain gets its own module pair (`data::*` for wire, `<domain>::state` for state) and one
      `ui::*` module; `ui::shell` only composes. `AppState` owns the four new state structs.
    - Commits are conventional, staged by explicit path via `git -c core.safecrlf=false commit`; `.gitignore`
      is never staged and `git add .`/`git add -u` are never used.

S9. Tests (RED-first) and verification:
    - Every unit writes a failing test first, observes RED for the right reason, then implements.
    - Pure units (frame decode, patch reassembly, listing pagination/filter, revision ordering, viewer budget
      decision) are unit-tested with no socket and no window.
    - Wire units use the loopback daemon already exercised by `crates/paseo-ui/tests/daemon_client.rs`.
    - The end-to-end proof starts an in-process `paseo-daemon` on a scratch home and a scratch git repository,
      drives the real client, the real `AppState` and the real Rune runtime headless, opens a directory, reads a
      file, subscribes a working-tree diff against `HEAD`, and asserts rows through
      `Runtime::accessibility_tree()` plus a valid offscreen PNG.
    - The binary probe renders deterministic `--scene files`, `--scene diff` and `--scene git` fixtures.
    - Never `claude`, never `codex`; local `git` and OS commands only.

S10. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. Highlighting is client-side through `rune-kit`'s syntax highlighter because the daemon sends no
        highlight runs (`crates/paseo-proto/src/diff.rs:47-49`).
     2. Explorer pagination is client-side because the daemon returns whole directories
        (`crates/paseo-daemon/src/explorer.rs:150-196`).
     3. The diff is rebuilt into a unified patch and parsed by `rune_kit` instead of a bespoke renderer,
        because `FileDiff` cannot be constructed outside its crate (`rune-kit/src/diff/model.rs:137-152`).
     4. Read-only surfaces: no write, no git mutation, no PR action in this phase.
     5. Interaction is single click plus a context menu; upstream's long-press select and double-click
        affordances are not ported (upstream has no double-click in the explorer either).
     6. Diff and explorer scroll positions persist in app state, not per tab as upstream does.
     7. The explorer draws flattened rows instead of `rune_kit::Tree`, because the tree needs a model owned
        by the shell state; the 200-entry page bounds the rows.
     8. Images draw through `El::pixels_fit` over `rune::ImageCache` (Rune has no image element). The
        decodable set is what this build links (AVIF off), and the reuse key is path plus byte length plus
        the first and last 512 bytes, so a same-length edit preserving both ends does not repaint.
     9. The git surface cannot list changed files: `CheckoutStatusGit` carries only `is_dirty`
        (`crates/paseo-proto/src/checkout.rs:166-200`).
    10. The comparison is fixed to `HEAD`..worktree with `mergeBase: false` and `ignoreWhitespace: false`;
        no control changes it in this phase.
    11. The explorer has no refresh affordance and the diff pane has no close, so their refresh/generation
        and unsubscribe paths run only in tests (`ExplorerState::refresh`, `DiffState::close`).
    12. The toolbar's seven controls can overlap the project title at 1120-1180 px; deferred as cosmetic.
    13. After a reconnect the pane subscriptions are not re-established and the panes keep their data, the
        same class as the terminal phase's deferred gap 10.

S11. Closure:
    - Full verification across the root workspace (`fmt`, `clippy --workspace --all-targets`,
      `test --workspace --no-fail-fast`) and `crates/paseo-ui` (`fmt --check`, `clippy --all-targets`,
      `test`, `build`), plus the three binary probes.
    - Independent read-only review of the complete diff, one bounded correction batch, one scoped recheck.
    - Docs update in `guidelines/31-rune-ui-plan.md` and this ledger's Log.
    - High-risk items expected to fire: (3) contracts others consume (diff binary frame decoding and
      subscription ids), (4) concurrency (background WS task, slot demux, revision assembly),
      (5) delivery/environment (none expected; no new dependency).

## Tasks

T1. Explorer and file-version wire: typed requests, answers and pushes, subscription ids, revision, caps. S2, S8, S9. Route: inline. Status: done (`7787d4c77`).
    Files: `crates/paseo-ui/src/data/explorer.rs`, `crates/paseo-ui/src/data/files.rs`, `crates/paseo-ui/src/data/client.rs`, `crates/paseo-ui/src/data/mod.rs`, `crates/paseo-ui/tests/daemon_client.rs`.

T2. Diff wire and binary frame decode: subscribe/unsubscribe, slot map, LEB128 revision, Begin/Bodies/End assembly, too-large and omitted. S2, S5, S8, S9. Route: inline. Status: done (`6c4c00596`).
    Files: `crates/paseo-ui/src/data/diff.rs`, `crates/paseo-ui/src/data/client.rs`, `crates/paseo-ui/src/data/mod.rs`, `crates/paseo-ui/tests/daemon_client.rs`.

T3. Git wire: checkout status and check details, error surfacing. S2, S6, S8, S9. Route: inline. Status: done (`4ff3c0519`).
    Files: `crates/paseo-ui/src/data/git.rs`, `crates/paseo-ui/src/data/client.rs`, `crates/paseo-ui/src/data/mod.rs`, `crates/paseo-ui/tests/daemon_client.rs`.

T4. Explorer domain state: listing cache, lazy expansion, client pagination, hidden toggle, generation refresh, selection. S3, S9. Route: inline. Status: done (`161a9b4a1`).
    Files: `crates/paseo-ui/src/explorer/state.rs`, `crates/paseo-ui/src/explorer/state/tests.rs`, `crates/paseo-ui/src/explorer/mod.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/lib.rs`.

T5. File viewer domain state: subscription lifecycle, size budget, text/image/binary/missing/error, revision. S4, S9. Route: inline. Status: done (`7c4561c82`).
    Files: `crates/paseo-ui/src/files/state.rs`, `crates/paseo-ui/src/files/state/tests.rs`, `crates/paseo-ui/src/files/mod.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/lib.rs`.

T6. Diff domain state: subscription per compare, revision assembly, unified-patch reconstruction and `rune_kit` parse. S5, S10, S9. Route: inline. Status: done (`74264f3f6`).
    Files: `crates/paseo-ui/src/diff/state.rs`, `crates/paseo-ui/src/diff/patch.rs`, `crates/paseo-ui/src/diff/state/tests.rs`, `crates/paseo-ui/src/diff/mod.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/lib.rs`.

T7. Git surface domain state: status, branch, ahead/behind, dirt, checks. S6, S9. Route: inline. Status: done (`e4dee739b`).
    Files: `crates/paseo-ui/src/git/state.rs`, `crates/paseo-ui/src/git/state/tests.rs`, `crates/paseo-ui/src/git/mod.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/lib.rs`.

T8. Explorer pane view: flattened rows over the listing model, expansion, pagination row, empty/loading/error states. S3, S7, S9. Route: delegated. Status: done (`addee1d0e`).
    Files: `crates/paseo-ui/src/ui/explorer.rs`, `crates/paseo-ui/src/ui/explorer/tests.rs`.

T9. File viewer pane view: highlighted and plain text, image, binary, missing and too-large states. S4, S7, S9. Route: delegated. Status: done (`addee1d0e`).
    Files: `crates/paseo-ui/src/ui/file_view.rs`, `crates/paseo-ui/src/ui/file_view/tests.rs`.

T10. Diff pane view: `DiffView` in unified and split, hunk navigation, too-large and not-a-repo states. S5, S7, S9. Route: delegated. Status: done (`addee1d0e`).
    Files: `crates/paseo-ui/src/ui/diff.rs`, `crates/paseo-ui/src/ui/diff/tests.rs`.

T11. Git surface view: branch row, ahead/behind, dirt and checks section, loading and error states. S6, S7, S9. Route: delegated. Status: done (`addee1d0e`).
    Files: `crates/paseo-ui/src/ui/git.rs`, `crates/paseo-ui/src/ui/git/tests.rs`.

T12. Shell integration: panel switching between timeline, terminal, files, diff and git, panel state, deterministic scenes. S3, S4, S5, S6, S8, S9. Route: inline. Status: done (`6432264f3`).
    Files: `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/app.rs`, `crates/paseo-ui/src/ui/mod.rs`, `crates/paseo-ui/src/state.rs`.

T13. End-to-end proof: in-process daemon, scratch git repository, explorer read, file read, working-tree diff. S9, S11. Route: delegated. Status: done (`8ceaf2e45`).
    Files: `crates/paseo-ui/tests/e2e_panes.rs`.

T14. Closure: full verification, probes, independent review, bounded correction, docs and ledger record. S1, S7, S8, S10, S11. Route: inline. Status: done (`2201739c3`).
    Files: `odd/tasks/rune-files-diff-git.md`, `guidelines/31-rune-ui-plan.md`.

## Log

L1 (user request, verbatim; indented so the linter does not read its lines as log entries):

    # Handoff — Paseo native UI (Rune), phase after the terminal widget

    You are the orchestrator of the next phase. Answer the user in Spanish rioplatense (voseo), short, one
    question at a time, and wait. Every artifact you write (code, comments, commits, docs, feature
    documents, subagent prompts) goes in English.

    ## 0. Mandatory before touching anything: load the feature-ledger skill

    Load the skill `aperture:feature-ledger`. If it does not resolve: `aperture_get_skill({ name:
    "feature-ledger" })`, then `read_mcp_resource` on `skill://personal/feature-ledger/SKILL.md` and its
    `references/{protocol,ledger-format,commits,closure}.md` plus `assets/ledger-template.md`. Download
    `scripts/ledger-check.mjs` to `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs`
    and run `node ledger-check.mjs <file> --strict` after EVERY ledger edit; it must print `OK`.

    Hard rules: read-only until the scope is authorized; L1 of the ledger is the user request verbatim;
    every claim about the upstream carries `path:line`; observed RED before GREEN; one unit = one
    conventional commit with code, tests and docs; a divergence is recorded the moment it happens; never
    announce a capability that does not work; no push, PR or merge without an explicit word.

    ## 1. Repository state (verify, do not trust)

    - Repo `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`0f3c06319`**.
    - `git status --short` -> only ` M .gitignore` (pre-existing, `.atl/`): **never stage it**.
      Nothing pushed, no PR.
    - Baseline observed today: root `cargo fmt --all --check` exit 0; `cargo clippy --workspace
      --all-targets` 0 warnings; `cargo test --workspace --no-fail-fast` exit 0, no failing suite.
    - `paseo-ui` is **excluded** from the root workspace (`Cargo.toml:11-12`): `cargo test --workspace`
      does NOT cover it. Run its commands inside `crates\paseo-ui`.
    - `cargo`/`rustfmt` are not on PATH: use `C:\Users\Baltasar\.cargo\bin\cargo.exe` and
      `...\rustfmt.exe`.
    - Crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`, plus the
      standalone `paseo-ui` (Rune pinned at rev `4f64f825d`).
    - Engram: `mem_current_project`, `mem_context(project: "paseo-rustico")`; read **#4840** (rune-ui
      closure), **#4844** (terminal phase) and **#4834** (Rune + OpenMono decision).
    - Upstream reference (read-only): `H:\GitHub Projects\paseo-upstream-client`;
      `packages/protocol/src/messages.ts` owns the wire; the client lives in `packages/app`.
    - PowerShell 5.1: `;` instead of `&&`, never `>` to write files (UTF-16), quote paths with spaces.
      Commits with `git -c core.safecrlf=false commit`, explicit paths, never `git add -u` or `git add .`.

    ## 2. What the terminal phase delivered (do not rediscover it)

    Closed ledger: `odd/tasks/rune-terminal-widget.md`. Read `## Specs` S1-S12, `## Tasks` T1-T8, the
    whole `## Log` L1-L14 and especially **S11 (divergences #1-#13)**. Docs updated:
    `guidelines/31-rune-ui-plan.md` section 3.2 (shipped terminal slice), section 5 (what shipped vs the
    original plan) and section 10 step 3.

    Known deferred gaps, already recorded with evidence (do not "fix" them silently):
    terminal S11 #9-#13 (no kill/rename/capture control, no automatic reattach after a reconnect,
    Ctrl/Shift dropped on navigation keys, the 8 MiB pending cap can cut a sequence, S7 evidence is
    Rune's probe report rather than a benchmark), plus the previous phase's advisories
    `odd/tasks/rune-ui-vertical-slice.md` S11 #10-#15.

    ## 3. Recommended next phase: files / diff / git panes

    The daemon already serves all three; the UI has zero code for them. This is a whole phase: file tree
    with directory expansion, file viewer with syntax highlighting, unified and side-by-side diff with
    hunk navigation, and a git surface (status/branch/checks), each with its own subscriptions,
    pagination and performance budget.

    Alternatives, both legitimate: (a) close the terminal gaps (#9-#13) plus the older advisories, a
    short, low-risk cleanup phase; (b) terminal parity work: selection/copy, kill/rename affordances,
    reattach on reconnect, modifier keys, and a captured-session parity corpus.

    ## 4. Delegation

    Wave 0 read-only with explorers in parallel, one per question, before deciding anything.
    Then ONE scope question and wait. Writers get exact `## Allowed edit surfaces`, never `git add .`,
    every artifact in English, RED observed before GREEN. An independent read-only review of the complete
    diff at closure, ONE bounded correction batch and one scoped recheck. Never run real `claude` or
    `codex` in tests or probes: use an in-process daemon plus the fake provider; never add TLS.

    ## 5. Rune traps learned the hard way (hand these to writers)

    - `--tree` JSON and `accessibility_json()` drop `TextRun` nodes, so text rendered through
      `rune::grid` (and some text nodes) is only visible in `format!("{:?}", rt.accessibility_tree())`.
    - `App::headless_runtime` still runs `AppSpec::setup`, and `rune::is_headless()` reads process
      arguments, so a headless test that owns its client must clear `spec.setup` or drop `rt.state.client`.
    - `rune::grid` row caches are keyed by the row rect: moving a grid invalidates every row.
    - Rune commits a view only for changed state: a test that mutates runtime state directly must go
      through `Runtime::update`.
    - `--script` now treats its argument as a path (`--script []` fails with os error 2).

    ## 6. First step

    1. Engram: `mem_current_project`, `mem_context(project: "paseo-rustico")`, read #4840, #4844, #4834.
    2. Load the skill and download the linter (section 0).
    3. Read `odd/tasks/rune-terminal-widget.md` and `guidelines/31-rune-ui-plan.md` sections 3.1, 3.2, 5, 10.
    4. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`, root `fmt`, `clippy`, `test`, and
       inside `crates\paseo-ui` `fmt --check`, `clippy --all-targets`, `test --no-fail-fast`, `build`.
    5. Run Wave 0 read-only.
    6. Then ask ONE scope question: files/diff/git panes (recommended), terminal gaps and advisories, or
       terminal parity work. Stop and wait.

L2 (baseline, verified not trusted): HEAD `0f3c06319`, `git status --short` shows only ` M .gitignore` (pre-existing, never staged). Root workspace: `cargo fmt --all --check` exit 0, `cargo clippy --workspace --all-targets` exit 0 with 0 warnings, `cargo test --workspace --no-fail-fast` exit 0 with no failing suite. In `crates/paseo-ui`: `fmt --check` exit 0, `clippy --all-targets` exit 0 with no warning other than the known duplicate-target manifest warning, `test --no-fail-fast` 144 passed / 0 failed (138 unit, 4 loopback, 1 e2e headless, 1 e2e terminal), `build` exit 0.

L3 (exploration, read-only; four parallel explorers):
    - Wire: explorer/fs/diff/git are always served and gated by no capability (`crates/paseo-daemon/src/ws.rs:79-200`); the explorer has no pagination and reads a whole directory (`crates/paseo-daemon/src/explorer.rs:150-196`); inline reads clamp at 8 MiB and refuse above it with `File is too large to display` (`explorer.rs:31,210-213`, `crates/paseo-proto/src/explorer.rs:7`); file versions are polled once per second (`ws.rs:77,851-862`); the modern diff is three binary opcodes `0x40-0x42` with a LEB128 revision and whole-revision resends (`crates/paseo-proto/src/diff_frame.rs:1-10`, `crates/paseo-daemon/src/modern_diff.rs:250-345`); caps are 256 KiB per file and 2 MiB per patch (`crates/paseo-daemon/src/patch.rs:16,19`).
    - Current client: advertises five capabilities and handles no files, explorer or diff family (`crates/paseo-ui/src/data/client.rs:1454-1466`).
    - Upstream: explorer state is split between the session store (directories, loading, error) and the panel store (expanded paths, sort, hidden); the diff is a custom canvas document with no virtualization and no hunk shortcuts; highlighting comes from server tokens upstream and would be client-side here.
    - Rune at the pinned rev already ships the hard parts: `rune_kit::Tree`/`TreeModel` with expansion, filter, reveal and `context_menu`; `DiffView`/`DiffState` with Unified and Split modes, fold/expand, word changes, annotations and line selection; `syntax::highlight` with `lang_for_path`; `El::virtual_rows` with heights keyed by row key. `rune-kit`'s `syntax` feature is on by default (`rune-kit/Cargo.toml:32`).
    - Contradiction to reconcile: `guidelines/31-rune-ui-plan.md` section 6 assumes `mermaid` and `math` features are available; they are not enabled in `crates/paseo-ui/Cargo.toml`, and this phase does not need them.
    - Frames carry structured hunks, not patch text, and `FileDiff` is `#[non_exhaustive]` with private text fields (`rune-kit/src/diff/model.rs:137-152`), so the client must rebuild a patch and call `rune_kit::diff::parse` (`rune-kit/src/diff/mod.rs:19`).

L4 (exploration correction, recorded the moment it was found): this daemon has no
    `checkout.forge.get_check_details` family, unlike upstream. Checks are part of
    `checkout_pr_status_response` (`crates/paseo-proto/src/checkout.rs:294-300`), gated on the forge CLI
    having answered (`checkout.rs:232-235`). S6 rewritten to match; nothing else changes.

L5 (T1 done `7787d4c77`): added `data::explorer` (list and read requests with the read clamped to
    `MAX_INLINE_BYTES`, and the answer mapped to an outcome carrying cwd, path and mode) and
    `data::files` (subscribe/unsubscribe requests, plus the subscription, change and release events),
    four `ClientCommand` variants with a `handle_files` dispatcher, and four `DaemonEvent` variants
    routed from `map_known_message`. RED observed: 138 passed / 7 failed, each new unit test panicking
    in its stub. GREEN observed: 145 unit + 5 loopback passed, where the new loopback test lists a real
    directory and reads a real file through an in-process daemon; `fmt` clean, `clippy --all-targets`
    0 warnings.

L6 (T2 done `6c4c00596`): added `data::diff` with `Revision` (entries, bodies, too-large, omitted, error),
    an `Assembler` that opens on Begin, accumulates Bodies only for the open revision, ignores an End
    whose revision does not match, and commits on End, plus the subscribe/unsubscribe requests and the
    `DiffSubscribed`, `DiffRefused` and `DiffRevision` events. The socket loop now tries the terminal
    decoder first and the proto's `diff_frame::decode` second, and the assembler is cleared on every new
    session. RED observed: 145 passed / 7 failed against the stubs. GREEN observed: 152 unit and 6 loopback
    passed; the new loopback creates a real git repository, commits a file, modifies it and asserts the
    worktree revision with its hunks. Discovery recorded in S2: the daemon generates the diff subscription
    id itself, so the answer is not correlated by the client's request id.

L7 (T3 done `4ff3c0519`): added `data::git` with the checkout status and pull-request read requests and the
    two events that carry their payloads verbatim, plus `handle_git` as the dispatcher. RED observed: 152
    passed / 4 failed against the stubs. GREEN observed: 156 unit + 7 loopback; the new loopback initialises
    a real repository, commits a file, dirties the tree and asserts the reported branch and dirt.

L8 (T4 done `161a9b4a1`): added `explorer::state::ExplorerState`: one workspace's listings cached by path,
    lazy expansion that requests a directory the first time it opens, a `PAGE = 200` client-side page
    with a "Show more" row, dot entries hidden behind a UI-only toggle, refresh that bumps a generation
    and re-requests the root plus every expanded directory, and a flattened row list. The explorer answer
    now carries its request id and `ClientCommand::ReadDirectory`/`ReadFile` carry the caller's id,
    because a generation alone cannot tell the answer of a replaced request from the current one; this is
    the only change to T1's committed surface. RED observed: 8 failed against the stubs. GREEN observed:
    164 unit + 7 loopback passed, `fmt` clean, `clippy --all-targets` 0 warnings.

L9 (T5 done `7c4561c82`): added `files::state::FileState`: `open` releases the previous stream, reads with
    `maxBytes` clamped to the daemon cap and subscribes the version; the read maps to `Loading`, `Text`
    (highlighted only under 1 MiB and 100 000 characters), `Image` (base64 decoded in-crate, no new
    dependency) or `Unavailable` with the daemon's own message (`Binary preview unavailable` and
    `File not found` for the client-side cases); a revision change re-reads, and `close` releases the
    stream. `AppState` now routes explorer answers to both the tree and the viewer, and file version
    events to the viewer. RED observed: 9 failed against the stubs. GREEN observed: 173 unit + 7
    loopback, `fmt` clean, `clippy --all-targets` 0 warnings after extracting `view_of` and
    `apply_connection_loss` to keep the pedantic line limit.

L10 (T6 done `74264f3f6`): added `diff::patch::unified_patch`, which writes the patch `git diff` would
    have written from the daemon's entries and structured hunks (statuses, rename lines, binary lines, the
    header line the daemon already carries), and `diff::state::DiffState`, which opens a comparison,
    records the daemon-named stream and its slot, refuses with the daemon's code and message, folds each
    revision (older ones ignored, equal ones replacing), closes by releasing the stream, and turns the
    patch into `rune_kit::diff::FileDiff` values. The three diff events were folded into one
    `DaemonEvent::Diff(DiffEvent)`, matching the terminal stream, so the router stayed inside the pedantic
    line limit. RED observed: 9 failed against the stubs. GREEN observed: 182 unit + 7 loopback, `fmt`
    clean, `clippy --all-targets` 0 warnings; the patch tests assert the round trip through
    `rune_kit::diff::parse` for modified, added, deleted and binary files.

L11 (T8-T11 done `addee1d0e`, one commit): the four panes landed as one parallel writer wave, which is why
    they share a commit: they cannot be committed separately without leaving `ui/mod.rs` declaring modules
    whose files are untracked, so each intermediate commit would not build. `ui::explorer` draws the
    flattened rows with a chevron, indentation, the hidden toggle and the empty/error labels;
    `ui::file_view` draws the open file with `rune_kit`'s syntax highlighter for highlighted text and
    `El::pixels_fit` over `rune::ImageCache` for images; `ui::diff` draws `rune_kit::DiffView` with
    unified/split, wrap and its own hunk navigation, because `DiffState::next_hunk` only scrolls;
    `ui::git` draws branch, ahead/behind, dirt and the checks with no invented file count. RED observed
    per writer (11, 9, 12 and 11 failing tests against stubs); GREEN observed: 47 new UI tests, 234
    unit in total. Divergences recorded: the tree is not `rune_kit::Tree` (it needs a model owned by the
    shell), and an image's reuse key is path plus byte length plus both ends, so a same-length edit that
    preserves both ends would not refresh the drawn picture.

L12 (T12 done `6432264f3`): the shell gained `Panel` (chat, files, diff, git), the toolbar buttons and the
    content switch; `sync_panes` points the explorer, the viewer, the comparison and the git surface at
    the selected workspace, opens the clicked file, subscribes the comparison when the diff panel opens,
    and mirrors each completed revision into `ShellState::diff_view`. Three offline scenes (`files`,
    `diff`, `git`) fill those surfaces deterministically. Probe observed on the real binary:
    `--scene files` exit 0, 159 layout nodes, 362 glyphs, PNG 114,173 B; `--scene diff` exit 0, 134
    nodes, 326 glyphs, PNG 105,642 B; `--scene git` exit 0, 139 nodes, 342 glyphs, PNG 111,042 B.

L13 (T13 done `8ceaf2e45`): `tests/e2e_panes.rs` starts an in-process daemon on a scratch home, seeds a
    workspace over a scratch git repository with a committed and then modified file, and pumps the real
    `ClientHandle` into the real `AppState` and `ShellState` through `sync_panes`. It asserts the root
    listing carries the file, selecting it reads the modified content, opening the diff panel delivers a
    `Ready` revision with hunks and mirrors it into `diff_view`, and the git surface reports the branch
    and the dirty tree. RED observed: it did not compile until the harness matched `RunOptions` and
    `PidRecord::read`. GREEN observed: 1 passed, crate total 244 (234 unit, 7 loopback, 1 e2e headless,
    1 e2e terminal, 1 e2e panes), `clippy --all-targets` 0 warnings, `fmt` clean.

L14 (review and bounded correction, `2201739c3`; this docs commit closes the ledger): the independent
    read-only review of `0f3c06319..8ceaf2e45` returned FAIL with three blockers. B1: `sync_panes` ran from
    `poll` against the demo fixture's Online connection, so each scene was re-requested and cleared on the
    first frame; the probes exited 0 while rendering `No files`, `No file selected`, `Loading files...` and
    `Checking repository...`, and L12 recorded those numbers as evidence without checking the content. Fixed
    with `ShellState::offline_scene`, set by every scene, with `sync_panes` only mirroring the diff there.
    Scoped recheck of the probes, now asserting content from `--tree`: `files` carries `src/main.rs`,
    `fn main` and `README.md` (PNG 125,007 B); `diff` carries `paseo native`, `README.md` and `Unified`
    (151,535 B); `git` carries `rust-rewrite`, `Dirty` and `build` (128,299 B); all exit 0. B2: closing the
    viewer left `open_file` set, so the same selection never reopened; fixed with `shell::should_open` and a
    unit test. B3: `FileVersion::Error` was collapsed into `File not found` and a non-ready initial version
    left the viewer on `Loading files...`; fixed in `FileState::apply_changed` and `apply_subscribed` with
    two tests. Recheck: `cargo test --no-fail-fast` 247 passed / 0 failed (237 unit, 7 loopback, 1 e2e
    headless, 1 e2e terminal, 1 e2e panes), `clippy --all-targets` 0 warnings, `fmt -- --check` clean,
    `build` clean, and the root workspace `fmt --all --check`, `clippy --workspace --all-targets` and
    `test --workspace --no-fail-fast` (60 suites) still green. Ten advisories were recorded rather than
    fixed; the ones that change behaviour are S10 9-13. The spec correction for the git surface's file list
    and the T7/T13 ledger drift the review found are fixed above. Risk line: item 3 (contracts: diff binary
    frames and the file-version wire), item 4 (background socket task, slot demux, revision assembly), item 5
    (no new dependency, but PTY-free git subprocesses in tests).
