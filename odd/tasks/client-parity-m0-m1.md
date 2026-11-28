# Client parity M0 + M1

Objective: implement milestones M0 and M1 of `guidelines/34-client-parity-implementation-plan.md`
on branch `rust-rewrite`. Delivery: one conventional commit per work unit; no push and no pull
request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: "Implementá solo los hitos M0 y M1 del doc 34." M0 is T0.1-T0.5; M1 is T1.1-T1.2.
    T1.3 is deferred because doc 34 marks it optional and requires the daemon to push the events
    it subscribes to, which does not exist yet. M2, M3 and the >100 MiB issue stay out of scope.
S2. Authority: "El código de upstream es la autoridad sobre guidelines/ cuando contradicen."
    Upstream is the `upstream/main` worktree at `H:/GitHub Projects/paseo-upstream-client`
    (detached at `6d8938e26`); the shapes were read from
    `packages/protocol/src/messages.ts` and
    `packages/server/src/server/workspace-registry.ts`.
S3. Flags: "Un feature flag en server_info es una promesa: no lo declares sin el RPC
    implementado." `daemonStatusRpc` and `daemonDiagnostics` are removed; `projectList` stays;
    `workspaceMultiplicity` is claimed only with T1.2; `explicitEventSubscriptions`,
    `ownedSubscriptions`, `directorySync` and `providersSnapshot` stay unclaimed.
S4. Test first: "Cada fix arranca con un test RED." The RED run is observed and reported before
    the implementation.
S5. Commits: "Commits convencionales, sin Co-Authored-By, uno por unidad de trabajo."
S6. Delivery: "No pushees ni abras PR sin preguntar."
S7. Client: "Usá un worktree aparte de upstream/main para el cliente, nunca esta rama." The client
    runs from `H:/GitHub Projects/paseo-upstream-client`.
S8. Reporting: "Reportá el resultado observado de cada check y el commit de cada tarea."
S9. Doc 34 section 8 definition of done: `cargo fmt --all -- --check`, clippy with
    `-D warnings` and `cargo test --workspace --locked` pass; the real CLI
    `project ls --host ... --json` exits 0 with a non-empty upstream-shaped registry; the probe
    gets valid responses for `project.list.request`, `fetch_agents_request` and
    `fetch_workspaces_request`; `status.server_info` has exactly one `status` key and only
    implemented flags; a session `ping` is answered with timings and the envelope `ping` still
    gets the envelope `pong`; the 36 existing tests still pass.
S10. Persisted compatibility: `${PASEO_HOME}/projects/projects.json` is a bare array of
     `PersistedProjectRecord` (`projectId/rootPath/kind/displayName/projectKey/customName/
     customIconRevision/createdAt/updatedAt/archivedAt`). Byte compatibility, no new shape.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T0.1 | Read the upstream project registry shape | S2, S10 | delegated writer | done (8b5f50ebf) |
| T0.2 | Emit the wire project descriptor | S2, S9 | delegated writer | done (f0d37370b) |
| T0.3 | Stop duplicating the status key | S2, S9 | delegated writer | done (8a6a2147b) |
| T0.4 | Stop advertising RPCs that do not exist | S3 | delegated writer | done (422fd0873) |
| T0.5 | Answer session-level pings with latency timings | S2, S9 | delegated writer | done (91b45b095) |
| T1.1 | `fetch_agents_request` empty snapshot | S2, S9 | delegated writer | done (1fa831695) |
| T1.2 | `fetch_workspaces_request` and `workspaceMultiplicity` | S2, S3, S9 | delegated writer | done (b62a1e799) |
| T1.3 | Explicit event subscriptions | - | deferred | skipped (needs event push; flag stays off) |
| T2 | Real-client acceptance run | S6, S7, S8 | delegated verifier | done (verified on b62a1e799) |
| T3 | Parity findings refresh | S8 | delegated writer | done (guidelines/33 section 8) |

Test harness prep (parent, commit `8b466586c`): `tests/common/mod.rs` so each unit carries its own
integration test file.

## Log

L1 (user request, verbatim):

Delegá multiples agentes para resolver esto>

Continuá la reescritura Rust del daemon de Paseo en la rama rust-rewrite.
Antes de escribir código, leé:
  guidelines/03-wire-protocol.md
  guidelines/30-rust-rewrite-plan.md
  guidelines/32-parity-harness.md
  guidelines/33-client-parity-findings.md
  guidelines/34-client-parity-implementation-plan.md

Implementá solo los hitos M0 y M1 del doc 34.

Reglas:
- El código de upstream es la autoridad sobre guidelines/ cuando contradicen.
- Un feature flag en server_info es una promesa: no lo declares sin el RPC implementado.
- Cada fix arranca con un test RED.
- Commits convencionales, sin Co-Authored-By, uno por unidad de trabajo.
- No pushees ni abras PR sin preguntar.
- Usá un worktree aparte de upstream/main para el cliente, nunca esta rama.
- Reportá el resultado observado de cada check y el commit de cada tarea.

L2 (baseline, observed): `cargo test --workspace --locked` on `8b466586c` = 36 tests pass
(1 unit + 13 handshake + 3 proto + 11 model/store + 8 store). the `cargo test` pipeline reports a
nonzero shell status on this host even when every suite is green; the per-suite `test result`
lines are the evidence.

L3 (authority, read): upstream `messages.ts:4768-4784` defines
`WorkspaceProjectDescriptorPayloadSchema`; `:4725-4735` `FetchAgentsResponseMessageSchema`;
`:4786-4804` `FetchWorkspacesResponseMessageSchema`; `:3283-3287` and `:4293-4302` the session
ping/pong pair; `:4962-4970` `project.list.request` (requestId + optional sync).
`workspace-registry.ts:23-46` defines `PersistedProjectRecordSchema` as a bare array record.

L4 (delegation, route evidence): the wire files `paseo-proto/src/session.rs` and
`paseo-daemon/src/ws.rs` are one serialized surface; parallel writers are used only where the
edit surfaces are disjoint (T0.1 vs T0.4, then T0.2 vs T0.3).


L5 (T0.1, observed): RED `project_list_reads_the_upstream_registry_shape` failed with "expected the
upstream project, got []" (0 vs 1) on `8b5f50ebf^`. GREEN after the model and loader change.
`cargo test --workspace --locked` = 40 tests green (36 baseline + 3 model unit tests + 1
integration), `cargo clippy --workspace --all-targets --locked -- -D warnings` clean, `cargo fmt
--all -- --check` clean. Commit `8b5f50ebf`.
Divergence recorded: `guidelines/09-storage-and-data-model.md` describes projects.json as
`{id, path, name, icon, createdAt}`; upstream `workspace-registry.ts:23-46` is the authority and
wins (S2).

L6 (harness prep, observed): upstream worktree at `6d8938e26` already had current builds
(`node v24.22.1`, `npm 11.19.0`; `paseo --version` = `0.18.1`). `parity-proxy.mjs`,
`parity-probe.mjs` and `make-parity-home.ps1` written at the worktree root; the registry fixture
is 271 bytes, starts with `5B 7B 22` (no BOM, no trailing newline). Upstream resolves the probe's
`fetch_workspaces_request` locally to `fetch_agents_request` while `workspaceMultiplicity` is
unclaimed, and resolves `observeEvents` locally, so those two OK lines are not proof of a daemon
RPC; after T1.2 the real frames must appear in the proxy JSONL.

L7 (T0.4, observed): RED `server_info_claims_only_implemented_rpcs` failed with
`features = {"daemonDiagnostics":true,"daemonStatusRpc":true,"projectList":true}`. GREEN after
dropping the two false claims and the never-sent `claim_if(..., false)` calls. Commit
`422fd0873`.

L8 (T0.2, observed): RED `project_list_reads_the_upstream_registry_shape` failed on
`projectDisplayName` (left `null`, right `"paseo-rustico"`). GREEN after adding
`ProjectDescriptor` + `WireProjectKind`. `cargo test --workspace --locked` = 43 tests green;
clippy clean; fmt clean. Commit `f0d37370b`.

L9 (T0.3, observed): RED `server_info_status_tag_appears_once` counted the raw substring twice
(`{"status":"server_info","status":"server_info",...}`). GREEN after removing `ServerInfo.status`;
the tag now comes only from `StatusPayload`, and `/api/status` serializes the tagged value.
`cargo test --workspace --locked` = 44 green, clippy and fmt clean. Commit `8a6a2147b`.

L10 (T0.5, observed): RED for the two timing tests (payload `Null`, expected `lat-1`/`lat-2`);
the envelope-pong test passed from the start as expected. GREEN after typed `Ping`/`Pong` and the
dispatch arm. `cargo test --workspace --locked` = 48 green, clippy and fmt clean. Commit
`91b45b095`. Divergence: `guidelines/03:350` lists `pong` as a server-push event; upstream
`messages.ts:4293-4302` makes it the correlated reply to a session ping, which is what the daemon
now does.

L11 (T1.1, observed): RED on both directory tests (`rpc_error` where `fetch_agents_response` was
expected). GREEN after `paseo-proto/src/agents.rs`, the two `KnownMessage` variants and the
per-socket `legacy:<uuid>` id. Parent correction before commit: `subscriptionId` is returned only
when the request carries `subscribe`, matching doc 34 ("If the request has `subscribe`, return a
`subscriptionId`"); the socket-scoped id is the fallback when `subscribe` has no id.
`cargo test --workspace --locked` = 54 green, clippy and fmt clean. Commit `1fa831695`.

L12 (T1.2, observed): RED on three tests — the two workspace responses returned `rpc_error` and
the flag was `Null` instead of `true`. GREEN after `workspaces.rs`, the shared `page.rs`, the two
message variants and the `workspaceMultiplicity` claim. `cargo test --workspace --locked` = 61
green, clippy and fmt clean. Commit `b62a1e799`.

L13 (RDD): `gentle-ai review mode status` reports off, decided by global; no native review was
started and the switch was not changed.

L14 (T2, independent verifier, observed): no blockers. `cargo fmt --all -- --check` exit 0;
`cargo clippy --workspace --all-targets --locked -- -D warnings` exit 0 with a fresh
`CARGO_TARGET_DIR` (0 warnings); `cargo test --workspace --locked` 61 passed / 0 failed.
Real client: `paseo project ls --host ... --json` exit 0 and printed the project;
`parity-probe.mjs` exit 0 with OK for `project.list.request`, `fetch_agents_request` and
`fetch_workspaces_request`; only the three M2 types answered `unsupported_request`.
`fetch_workspaces_request` appeared as a real client frame (no legacy rewrite), `daemon.get_status`
appeared 0 times, one `"status":"server_info"` per frame, no client validation error.
`paseo daemon status` exits 1 by design because `daemonStatusRpc` is unclaimed. All eight
definition-of-done items PASS.

L15 (T3, observed): `guidelines/33` gained section 8 with the implemented types, the unclaimed
flags, the confirmed divergences, the commit table, the RED tests and the acceptance evidence.
Sections 1-7 are untouched.

L16 (advisories, out of scope, recorded for M2/M3): `project.list.request` still models the
non-upstream `includeArchived`/`includeCounts` and drops `sync`; `emptyProjects` is filled on
every page because no pagination exists; `VoiceCapabilities.dictation` is a bare bool where
upstream wants `{enabled, reason}` (pre-existing; the client swallows a malformed capabilities
block); a legacy object-wrapper registry now loads as zero projects by design (S10); a session
`ping` without `requestId` is dropped because upstream always sends one; entry arrays are
`Vec<Value>` until real entries exist.
