# Daemon hardening: Claude transport audit, provider subagent residuals and old advisories

Objective: Close the recorded provider-subagent residuals and the five open advisories, and record the Claude transport audit against the official-tools-only principle, without changing the wire for existing clients.
Branch: rust-rewrite. Delivery: one commit per work unit, local only; no push, PR or merge without explicit user word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast` (also `fmt --all --check`, `clippy --workspace --all-targets`).

## Specs

S1. Scope, quoted verbatim from the request:

    "ok arranca 1 2 y 3 respetando lo que dice esa descripcion con el uso de subagentes y la skill de feature-ledger"

    Items: 1 = audit the Claude transport; 2 = provider subagent residuals; 3 = old advisories. User answer to the build question: "si podes hacerlo" (build and run tests in this phase, exception to the global no-build rule).

S2. Claude transport audit (read-only, done). Verdict OK: only the installed `claude` binary is spawned, no shell (`crates/paseo-daemon/src/runner.rs:523-544`); no credentials, OAuth, keychain or `ANTHROPIC_*` (`paseo-daemon`, `paseo-store`); no outbound HTTP dependency (`crates/paseo-daemon/Cargo.toml:11-37`); `.jsonl` transcripts are read-only (`history/claude.rs:81-98`, `removal.rs:136-138`). Two opt-in, non-transcript writes under the Claude config dir are accepted and documented: the per-turn MCP config file (`runner.rs:431-520`) and marker-scoped hooks in `settings.json` (`agent_hooks.rs:227-318`).

S3. Provider subagents `deleteParent`: deleting or archiving an agent removes all its child descriptors and timelines and emits one `remove` update per child, in list order. Upstream: `packages/server/src/server/agent/provider-subagents/store.ts:156-165`, `packages/server/src/server/agent/agent-manager.ts:5032-5040`. Must be called from `removal::delete`, `removal::archive` and `worktrees::archived_agents`.

S4. Child emissions between turns: a queued child-thread notification must be routed, not dropped, in `drain_queued` and `drain` (`crates/paseo-daemon/src/codex/session.rs:934-944`, `:527-529`); root and unthreaded late notices stay dropped.

S5. Concurrent cold history reads: two simultaneous cold reads of one Codex agent must not replay a child's rows twice nor issue duplicate `thread/read` (`crates/paseo-daemon/src/codex/history.rs:68-139`, `:346-393`); per-agent async lock, no `StdMutex` held across `.await`.

S6. Activity token compare: use the existing `crate::ws::constant_time_eq` (`crates/paseo-daemon/src/ws.rs:2839`) at `crates/paseo-daemon/src/server.rs:447`; length mismatch must still be rejected.

S7. `stripAnsi` test must emit a real SGR sequence so a future implementation that honors `stripAnsi:false` is distinguishable (`crates/paseo-daemon/tests/terminals.rs:1084-1125`).

S8. Filtered timeline page must not clone the whole projection (`crates/paseo-daemon/src/ws.rs:2456-2481`); add `Projection::page_where` in `history/projection.rs`; cursors and pagination semantics unchanged; no underflow when the filter empties a page.

S9. Agent hook config rewrite must preserve the user's key order (`crates/paseo-daemon/src/agent_hooks.rs:212-318`) with a local ordered value, no new crate and no `preserve_order`.

S10. `run_archive`: agents are archived before the `remove` update is broadcast, and the archive runs off the socket loop via `deferred`, but the directory must be gone before the response is sent (`crates/paseo-daemon/src/worktrees.rs:514-554`, `crates/paseo-daemon/tests/worktrees.rs:477,511,632,668`).

S11. Out of scope: P7 hub/relay and any TLS dependency, Claude rewind, UI, any change to `.gitignore`, push/PR/merge.

S12. Architecture and build rules: no new crates; no TLS; explicit-path commits only with `git -c core.safecrlf=false commit`; conventional subjects; no AI attribution; clippy pedantic, `too_many_lines` 100 applies to test fns; artifacts in English.

S13. Tests (RED-first): every unit adds a test that fails for the stated reason before the fix; focused run, then `fmt`, `clippy`, full suite. Probes (`run-p2-probe.ps1`, `run-p42-probe.ps1`, `run-codex-subagents-probe.ps1`, `run-hooks-probe.ps1`) rerun after the wire-touching units (T3, T6, T8) following `cargo build -p paseo-cli`.

S14. Deliberate divergences, filled with evidence as each unit lands:
     1. `ProviderSubagents::delete_parent` (`crates/paseo-daemon/src/provider_subagents.rs:200-224`) removes all `inner`, `timelines`, and `order` entries matching the `"{parent}\0"` key prefix rather than only entries present in `list(parent)` (`store.ts:156-165`), preventing orphan timeline leaks when rows arrive before an upsert; no wire change.
     2. Between-turn child routing (`crates/paseo-daemon/src/codex/session.rs:524-534`, `:938-946`) introduces no background idle reader task: child notifications emitted while a session is completely idle stay buffered in `session.events` and flush into `state.provider_subagents` at the next `drain` call rather than immediately.
     3. Two opt-in, non-transcript writes under the Claude config dir (`runner.rs:431-520` temporary MCP config JSON; `agent_hooks.rs:227-318` marker-scoped `settings.json` hook entries) are documented exceptions to the official-tools-only rule: both default to `false`, neither reads/touches provider credentials or `.jsonl` transcripts.
     4. `crate::ws::constant_time_eq` (`crates/paseo-daemon/src/ws.rs:2839`) folds length difference into the diff rather than hiding length timing; acceptable because terminal activity tokens are fixed 32-char hex UUIDs (`terminal/manager.rs:202`).

S15. Closure: full verification, probes, independent read-only review of the complete diff, one bounded correction batch, scoped recheck, closing docs. High-risk items expected to fire: security (T1), concurrency (T3, T5, T8), contracts (T6, T8), data in user dotfiles (T7).

## Tasks

T1. Constant-time activity token compare. S6, S12, S13. Route: delegated. Status: done (`cb33756f4`).
    Files: `crates/paseo-daemon/src/server.rs`, `crates/paseo-daemon/tests/terminals.rs`.

T2. Real ANSI in the `stripAnsi` test. S7, S12, S13. Route: delegated. Status: done (`c8baeaf75`, hardened in `1d8acb43d`).
    Files: `crates/paseo-daemon/src/terminal/session.rs`, `crates/paseo-daemon/tests/terminals.rs`.

T3. Parent-scoped `deleteParent`. S3, S12, S13. Route: delegated. Status: done (`7e274cf2f`, hardened in `1d8acb43d`).
    Files: `crates/paseo-daemon/src/provider_subagents.rs`, `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/removal.rs`, `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/tests/provider_subagents.rs`.

T4. Route child notifications between turns. S4, S12, S13. Route: delegated. Status: done (`3570241a4`).
    Files: `crates/paseo-daemon/src/codex/session.rs`.

T5. Per-agent lock for cold history reads. S5, S12, S13. Route: delegated. Status: done (`e56975126`, hardened in `1d8acb43d`).
    Files: `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/codex/history.rs`, `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/tests/codex_runner.rs`, `crates/paseo-daemon/tests/worktrees.rs`.

T6. `Projection::page_where` without cloning. S8, S12, S13. Route: delegated. Status: done (`945eee933`).
    Files: `crates/paseo-daemon/src/history/projection.rs`, `crates/paseo-daemon/src/ws.rs`.

T7. Order-preserving hook config rewrite. S9, S12, S13. Route: delegated. Status: done (`1edd18f42`).
    Files: `crates/paseo-daemon/src/agent_hooks.rs`, `crates/paseo-daemon/tests/agent_hooks.rs`.

T8. Archive ordering and off-loop archive. S10, S12, S13. Route: delegated. Status: done (`799c81cdd`).
    Files: `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/tests/worktrees.rs`.

T9. Closure: guidelines note for S2, full verification, probes, review, ledger record. S1, S2, S11, S14, S15. Route: inline. Status: done (`1d8acb43d`).
    Files: `odd/tasks/daemon-hardening-and-residuals.md`, `guidelines/33-client-parity-findings.md`.

## Log

L1 (user request, verbatim): "ok arranca 1 2 y 3 respetando lo que dice esa descripcion con el uso de subagentes y la skill de feature-ledger"

L2 (baseline, verified not trusted): bd178f507; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets` no warnings; `cargo test --workspace --no-fail-fast` 1171 passed / 0 failed. `.gitignore` carries a pre-existing uncommitted change that is never staged.

L3 (exploration, read-only): Wave 0 ran three explorers. Claude transport: S2 facts. Residuals: `deleteParent` never called from `removal.rs:90-157` or `worktrees.rs:694-719`; `drain_queued` filters with `for_this_thread` (`session.rs:1028`) which has no other caller; `snapshot_for` drops the `codex_timelines` mutex before `.await` (`history.rs:80`). Advisories: `ws::constant_time_eq` already exists (`ws.rs:2839`); `Cargo.lock` has no `indexmap`; `tests/worktrees.rs` asserts `!path.exists()` right after the archive response. To reconcile: `constant_time_eq` does not mask length mismatch (`ws.rs:2837`), acceptable for fixed 32-char tokens.

L4 (T1 closed, commit `cb33756f4`): replaced `!=` at `crates/paseo-daemon/src/server.rs:447` with `crate::ws::constant_time_eq`. RED exception: pure behavior is identical, so equal-length and shorter wrong-token 403 cases were added first and pinned against `!=`, then re-verified after the swap (`the_activity_route` 1/1, fmt clean, clippy 0).

L5 (T2 closed, commit `c8baeaf75`, later hardened by `1d8acb43d`): added `capture_lines_drop_a_real_sgr_sequence_regardless_of_strip_ansi` in `terminal/session.rs` (RED proved by mutating `capture_lines` to `contents_formatted()` and seeing the assertion fail on raw `\x1b[31m`). Independent review flagged that `tests/terminals.rs` still bypassed `ws::capture_terminal` with plain text; fixed in `1d8acb43d` via `sgr.txt` + live binary `TerminalOpcode::Output` proof + `stripAnsi: true/false` integration assertions.

L6 (T3 closed, commit `7e274cf2f`, later hardened by `1d8acb43d`): added `ProviderSubagents::delete_parent`, moved `push_subagent` to `DaemonState::push_provider_subagent` + `forget_provider_subagents`, and wired `removal::delete`, `removal::archive`, and `worktrees::archived_agents`. RED observed before fix (unit `[] != ["child-b","child-a"]`, WS tests timed out with no remove frame). GREEN: `lib provider_subagents` 14/14, `test provider_subagents` 7/7, `worktrees` 22/22, fmt clean, clippy 0.

L7 (T4 closed, commit `3570241a4`): removed `for_this_thread` from `drain_queued` and routed non-root `threadId` notifications inside `drain` in `crates/paseo-daemon/src/codex/session.rs`, keeping root and unthreaded late notices dropped. RED observed before fix (both new tests stuck at `Running` instead of `Completed`). GREEN: `codex::session` 40/40, `codex_runner` 22/22, `provider_subagents` 7/7, fmt clean, clippy 0. Divergence 2 recorded.

L8 (T5 closed, commit `e56975126`, later hardened by `1d8acb43d`): added `DaemonState::codex_history_locks` and acquired per-agent async lock in `codex::history::snapshot_for` before cache lookup, with cleanup in `codex::history::forget` and `DaemonState::forget_bookkeeping`. RED observed before fix (`concurrent_cold_history_reads_do_not_duplicate_child_rows_or_thread_reads` observed 6 duplicate `thread/read` RPCs instead of 4). GREEN: `codex::history` 16/16, `codex_runner` 23/23, `provider_subagents` 7/7, fmt clean, clippy 0.

L9 (T6 closed, commit `945eee933`): factored paging into `PageView<'a, E: EntryRef>` and added `Projection::page_where`, removing the full `projection.clone()` in `ws::visible_page`. RED observed before fix: leading notification + `Before` produced inverted cursors `(Some(2), Some(1))` (and `low - 1` underflow with `whole_turns`), and trailing notification left `has_newer: true`. Also bridged excluded ranges in `After` paging up to `selected_max`. GREEN: `history::projection` 22/22, `ws::tests` 16/16, `codex_runner` 23/23, fmt clean, clippy 0.

L10 (T7 closed, commit `1edd18f42`): added local `OrderedObject`/`OrderedValue` in `crates/paseo-daemon/src/agent_hooks.rs` with manual `Serialize`/`Deserialize` preserving insertion order and deduplicating keys in place; zero new crates (`Cargo.toml`/`Cargo.lock` untouched). RED observed before fix (both unit and live-patch tests failed with keys sorted `["alpha","hooks","middle","zebra"]`). GREEN: `lib agent_hooks` 9/9, `test agent_hooks` 4/4, `daemon_config` 10/10, fmt clean, clippy 0.

L11 (T8 closed, commit `799c81cdd`): reordered `run_archive` (`kill_for_workspace` -> `archive_registry` -> `archived_agents` -> `remove_directory` with `spawn_blocking` fallback -> `notices`/`broadcasts`) and offloaded both `PaseoWorktreeArchiveRequest` and `ArchiveWorkspaceRequest` via `spawn_archive` + `DeferredReply`/`BroadcastOnDrop` in `ws.rs`. RED observed before fix (all 3 new tests failed: `other` saw `remove` while `archivedAt: null`, and both archive requests blocked `ping` past 500ms). GREEN: `lib worktrees` 1/1, `lib ws::tests` 16/16, `test worktrees` 26/26, `test terminals` 24/24, `test provider_subagents` 7/7, fmt clean, clippy 0.

L12 (independent review & correction batch, commit `1d8acb43d`): read-only review of `bd178f507..799c81cdd` reported **2 blockers and 5 advisories**. Blocker 1 (S7): `tests/terminals.rs` still echoed plain text while `session.rs` bypassed `ws::capture_terminal`; fixed by writing `sgr.txt` (`\x1b[31mstrip-marker\x1b[0m`), proving `\x1b[31m` on the live binary PTY stream via a second attached socket, and asserting `capture(..., stripAnsi: true/false)` strips it identically. Blocker 2 (S5): `worktrees::archived_agents` never called `codex::session::forget`, leaking `codex_history_locks`; RED observed (`an_archive_forgets_codex_history_locks_for_its_archived_agents` failed), fixed by calling `crate::codex::session::forget(state, &agent.id)` after `cancel_turn`. Advisories 1 & 2 also fixed in the same batch (`delete_parent` made atomic under `inner -> timelines -> order`; `tests/worktrees.rs` synchronized on `archived_at.is_some()` before its 200ms negative check). Remaining 3 low-severity test-only advisories accepted (50ms sleep/temp-dir cleanup in `tests/codex_runner.rs`, in-memory vs wire subagent check on worktree archive in `tests/worktrees.rs`, `idle_terminal` child shell cleanup on panic in `terminal/session.rs`). Scoped recheck on `1d8acb43d`: **0 blockers remaining**, all checked items PASS.

L13 (T9 closure): observed full verification on `1d8acb43d`: `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets` 0 warnings; `cargo test --workspace --no-fail-fast` **1196 passed / 0 failed / 0 ignored** (baseline 1171, +25); `cargo build -p paseo-cli` succeeded; all five parity probes passed with clean teardown (`run-codex-subagents-probe.ps1` 9/9, `run-hooks-probe.ps1` 10/10, `run-p2-probe.ps1` 17/17, `run-p41-probe.ps1` 17/17, `run-p42-probe.ps1` 14/14). Nothing pushed, no PR opened, `.gitignore` untouched.

    Risk: item 1 (user dotfiles rewritten in `agent_hooks.rs`), item 2 (activity-token comparison in `server.rs`), item 3 (filtered timeline paging cursors and archive notice/broadcast ordering on the wire), item 4 (per-agent async history locks, `ProviderSubagents` lock atomicity, off-loop archive `DeferredReply`/`BroadcastOnDrop`).
