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
     1. none yet

S15. Closure: full verification, probes, independent read-only review of the complete diff, one bounded correction batch, scoped recheck, closing docs. High-risk items expected to fire: security (T1), concurrency (T3, T5, T8), contracts (T6, T8), data in user dotfiles (T7).

## Tasks

T1. Constant-time activity token compare. S6, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/server.rs`, `crates/paseo-daemon/tests/terminals.rs`.

T2. Real ANSI in the `stripAnsi` test. S7, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/tests/terminals.rs`.

T3. Parent-scoped `deleteParent`. S3, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/provider_subagents.rs`, `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/removal.rs`, `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/tests/provider_subagents.rs`.

T4. Route child notifications between turns. S4, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/codex/session.rs`.

T5. Per-agent lock for cold history reads. S5, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/codex/history.rs`, `crates/paseo-daemon/tests/codex_runner.rs`.

T6. `Projection::page_where` without cloning. S8, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/history/projection.rs`, `crates/paseo-daemon/src/ws.rs`.

T7. Order-preserving hook config rewrite. S9, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/agent_hooks.rs`, `crates/paseo-daemon/tests/agent_hooks.rs`.

T8. Archive ordering and off-loop archive. S10, S12, S13. Route: delegated. Status: pending.
    Files: `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/tests/worktrees.rs`.

T9. Closure: guidelines note for S2, full verification, probes, review, ledger record. S1, S2, S11, S14, S15. Route: inline. Status: pending.
    Files: `odd/tasks/daemon-hardening-and-residuals.md`, `guidelines/33-client-parity-findings.md`.

## Log

L1 (user request, verbatim): "ok arranca 1 2 y 3 respetando lo que dice esa descripcion con el uso de subagentes y la skill de feature-ledger"

L2 (baseline, verified not trusted): bd178f507; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets` no warnings; `cargo test --workspace --no-fail-fast` 1171 passed / 0 failed. `.gitignore` carries a pre-existing uncommitted change that is never staged.

L3 (exploration, read-only): Wave 0 ran three explorers. Claude transport: S2 facts. Residuals: `deleteParent` never called from `removal.rs:90-157` or `worktrees.rs:694-719`; `drain_queued` filters with `for_this_thread` (`session.rs:1028`) which has no other caller; `snapshot_for` drops the `codex_timelines` mutex before `.await` (`history.rs:80`). Advisories: `ws::constant_time_eq` already exists (`ws.rs:2839`); `Cargo.lock` has no `indexmap`; `tests/worktrees.rs` asserts `!path.exists()` right after the archive response. To reconcile: `constant_time_eq` does not mask length mismatch (`ws.rs:2837`), acceptable for fixed 32-char tokens.
