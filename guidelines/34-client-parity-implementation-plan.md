# 34 — Client parity implementation plan

Handoff document. It assumes the reader has the repository, the branch `rust-rewrite` and the
three contract documents. It is ordered so every task ends with a test that failed before the
change and passes after it.

## 0. Handoff prompt (copy this to the next agent)

> Continue the Rust rewrite of the Paseo daemon on branch `rust-rewrite`. Read
> `guidelines/03-wire-protocol.md`, `guidelines/30-rust-rewrite-plan.md`,
> `guidelines/32-parity-harness.md`, `guidelines/33-client-parity-findings.md` and this file before
> writing code. Implement milestone M0 and M1 only. Respect the hard rules in section 2:
> upstream code is the authority, a `server_info` feature flag is a promise, every fix starts
> with a RED test, conventional commits without attribution, and no push or PR without asking.
> Use a separate worktree of `upstream/main` for the client, never this branch. Report the
> observed result of every check and the commit that holds each task.

## 1. Context and current state

- Repository: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`.
- Last work: `c54ad1159` added CI and pinned the toolchain; `d30bacd94` recorded the first
  real-client findings.
- Workspace: `paseo-proto`, `paseo-model`, `paseo-store`, `paseo-daemon`, `paseo-cli`, `xtask`.
- `paseo-ui` is excluded from the workspace.
- 36 tests pass with `cargo test --workspace --locked`.
- CI exists at `.github/workflows/ci.yml`: fmt, clippy, test on Linux/macOS/Windows plus an MSRV
  job at 1.89. The pinned toolchain is 1.100.1 in `rust-toolchain.toml`.
- The daemon already does: hello, `status.server_info`, `project.list.request`, envelope
  `ping`/`pong` liveness, the 100 MiB limit with close 1009, and bearer auth on `/api/status`.
- The client has been run against it once. Findings and raw frames are in
  `guidelines/33-client-parity-findings.md`. Read that before this plan.

The goal of this plan is the smallest honest daemon that lets the existing Paseo app show its
main screen without RPC errors. It is not the whole rewrite.

## 2. Hard rules

1. **Upstream code is the authority.** When `guidelines/03` and
   `packages/protocol/src/messages.ts` disagree, follow the code and record the divergence.
2. **A feature flag is a promise.** Never add a `server_info.features` key before the RPC it
   gates exists and returns the documented shape. Remove any flag that is not implemented.
3. **Tests first.** For every behavior change, add a test that fails for the current code (RED),
   then implement it (GREEN). For documentation or pure configuration, state the exception and
   use the closest structural check.
4. **Conventional commits**, no `Co-Authored-By`, one commit per work unit.
5. **No push and no pull request** without asking the user.
6. **Build before manual testing.** `cargo test` does not rebuild the `paseo` binary; run
   `cargo build -p paseo-cli` before pointing a client at `target/debug/paseo.exe`.
7. **Do not touch the known >100 MiB issue** described in section 10.
8. **Byte compatibility of `PASEO_HOME` is a requirement.** Do not invent a new registry shape.
   Read the upstream shape from code before changing a persisted file.
9. **Registry and wire changes are high risk.** They touch persisted data and contracts other
   clients consume. Name the risk in the commit report and run the full checks.

Toolchain on Windows, Git Bash:

```sh
U=$(cygpath "$USERPROFILE")
export PATH="$U/.cargo/bin:$U/.local/mingw64/bin:$PATH"
```

PowerShell: `. .\scripts\dev-env.ps1`.

## 3. Facts already established — do not re-derive

These came from the real client run. Re-derive only if upstream `main` has moved.

- Requests carry `requestId` at the top level of the message.
- Responses carry `payload.requestId`.
- Liveness is the WebSocket envelope pair `{"type":"ping"}` / `{"type":"pong"}` every 10 s.
  A session-level `ping`/`pong` with timings also exists for latency measurement; it is not the
  heartbeat.
- The client advertises 23 capabilities in `hello`; the daemon may ignore them for now.
- With `workspaceMultiplicity` absent, the client rewrites `fetch_workspaces_request` to
  `fetch_agents_request` with `scope:"active"`.
- With `explicitEventSubscriptions` absent, the client never sends
  `session.events.set_subscription.request`; it resolves observations locally.
- The real CLI sends: `project.list.request`, `fetch_agents_request`,
  `get_providers_snapshot_request`, `get_daemon_config_request`, `list_terminals_request` and
  `daemon.get_status.request`.
- Today, only `project.list` is implemented, and it fails response validation when the list is
  non-empty.
- The daemon emits `status` twice in `server_info`.
- The daemon claims `daemonStatusRpc` and `daemonDiagnostics` but neither RPC exists.

## 4. Reproduce the real-client harness

Create a separate worktree. Never point the client at the `rust-rewrite` tree.

```sh
git fetch upstream
git worktree add --detach "H:/GitHub Projects/paseo-upstream-client" upstream/main
cd "H:/GitHub Projects/paseo-upstream-client"
npm install --ignore-scripts --no-audit --no-fund \
  --workspace=@getpaseo/protocol --workspace=@getpaseo/relay --workspace=@getpaseo/client \
  --workspace=@getpaseo/highlight --workspace=@getpaseo/plugin \
  --workspace=@getpaseo/server --workspace=@getpaseo/cli
npm run build --workspace=@getpaseo/protocol
npm run build --workspace=@getpaseo/relay
npm run build --workspace=@getpaseo/client
npm run build --workspace=@getpaseo/highlight
npm run build --workspace=@getpaseo/plugin
npm run build:lib --workspace=@getpaseo/server
npm run build --workspace=@getpaseo/cli
```

Create the temporary home and the registry fixture. The upstream registry is a bare array at
`<home>/projects/projects.json`, shaped like `PersistedProjectRecord`
(`packages/server/src/server/workspace-registry.ts:22-46`). Write it without a BOM:
PowerShell 5.1 `Set-Content -Encoding utf8` adds one and the daemon rejects the file.

```json
[
  {
    "projectId": "prj_parity0001",
    "rootPath": "H:/GitHub Projects/paseo-rustico",
    "kind": "git",
    "displayName": "paseo-rustico",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]
```

Run the daemon and a logging proxy. The proxy source is in Appendix A; it writes one JSONL line
per text frame.

```sh
cargo build -p paseo-cli
./target/debug/paseo.exe --home "$TEMP/paseo-parity-home" daemon run --listen 127.0.0.1:6870 &
node parity-proxy.mjs 6871 ws://127.0.0.1:6870/ws parity-frames.jsonl &
node packages/cli/bin/paseo project ls --host 127.0.0.1:6871 --json
```

The probe in Appendix B drives the public client methods the app's `DirectorySync` uses. Run it
with `node parity-probe.mjs 127.0.0.1:6871 "H:/GitHub Projects/paseo-rustico"`.

Acceptance for the harness itself: the CLI connects, `project ls` returns valid JSON, and the
proxy log shows the frames in section 3.

## 5. Milestones and tasks

### M0 — Make the existing contract truthful

This milestone adds no new message types. It fixes the one implemented RPC, removes a duplicate
key, removes false promises, and fixes the latency path the app uses after connecting.

#### T0.1 Read the upstream project registry shape

Depends on: none.

Why: `paseo_model::Project` is `{id,path,name,icon,createdAt,updatedAt}`. Upstream persists
`PersistedProjectRecord` with `projectId/rootPath/kind/displayName/...` at
`<home>/projects/projects.json`, and the file is an array. A real upstream home is currently
ignored by `load_projects`.

Files:
- `crates/paseo-model/src/project.rs`
- `crates/paseo-store/src/home.rs` (only if a helper is needed; `projects_path` is already right)
- `crates/paseo-daemon/src/server.rs` (`load_projects`)
- tests near those files or `crates/paseo-daemon/tests/parity.rs`

Shape to model (exact field names):

```text
projectId: string
rootPath: string
kind: "git" | "non_git"
displayName: string
projectKey?: string | null
customName?: string | null
customIconRevision?: string | null
createdAt: string
updatedAt: string
archivedAt: string | null
```

Notes:
- Keep the type in `paseo-model` as the persisted domain type. Do not put wire-only fields there.
- Parse a bare array. Drop the object-registry fallback; it is not an upstream shape.
- `kind` is persisted, not derived per request. When a project is added later, derive it with
  the same rule upstream uses: `isGit ? "git" : "non_git"`
  (`workspace-registry-model.ts:23-25`).
- Archived projects remain in the registry; filter them only where the wire says to.

RED test: write the fixture array above into a scratch home, start the daemon, connect, send
`project.list.request` and assert one project comes back. Today the array is not parsed and the
response has zero projects.

GREEN: replace the model and the loader. Log a warning for an unreadable or legacy file, as the
loader does today.

Verify:
- `cargo test --workspace --locked`
- the real CLI `project ls --host ... --json` exits 0 and prints the project (this also needs
  T0.2 for the wire shape).

Commit: `fix(store): read the upstream project registry shape`.
Risk: item 1 (persisted format) and item 3 (contract).

#### T0.2 Emit the wire project descriptor

Depends on: T0.1.

Why: `project.list.response.projects` is validated as `WorkspaceProjectDescriptorPayload`
(`messages.ts:4768-4784`), not as the persisted record.

Add a wire struct in `crates/paseo-proto/src/project.rs`:

```text
projectId: string
projectKey?: string
projectDisplayName: string
projectCustomName?: string | null
projectCustomIconRevision?: string | null
projectIconRevision?: string
projectRootPath: string
projectKind: "git" | "non_git" | "directory"
syncSeq?: number
```

Mapping from the persisted record:
- `projectId` = `projectId`
- `projectDisplayName` = `customName ?? displayName`
- `projectCustomName` = `customName`
- `projectCustomIconRevision` = `customIconRevision`
- `projectRootPath` = `rootPath`
- `projectKind` = `kind`
- omit `projectKey`, `projectIconRevision` and `syncSeq` when absent

`projectKind` also allows `"directory"` on the wire. That value belongs to directory-backed
workspace entries, not to a persisted project. Do not invent it for a project; use the persisted
`git`/`non_git`.

RED test: extend the T0.1 integration test to assert the exact keys and values of
`payload.projects[0]`, including `projectId`, `projectDisplayName`, `projectRootPath` and
`projectKind`. It fails on the current `id/path/name` output.

GREEN: change `ProjectListResponse` to carry the wire descriptor and map at the dispatch
boundary. Keep the response envelope `{ type, payload: { requestId, projects } }`.

Verify: real CLI `project ls --host ... --json` must exit 0 with a non-empty registry, and the
proxy log must show no client validation error.

Commit: `fix(proto): emit project list entries in the wire descriptor shape`.
Risk: item 3.

#### T0.3 Stop duplicating the status key

Depends on: none.

Why: the WS frame is
`{"type":"session","message":{"type":"status","payload":{"status":"server_info","status":"server_info",...}}}`.
`StatusPayload` is an internally tagged enum and `ServerInfo` also owns a `status` field.

Recommended fix:
- Remove `status` from `ServerInfo`; keep it as the enum tag for the WS payload.
- For `/api/status`, serialize a small wrapper that adds `status` once, or serialize the
  `StatusPayload::ServerInfo` value.
- Keep `ServerInfo::base` free of the field; update its tests.

Alternative if removing the field is too invasive: implement `Serialize` for `StatusPayload` so
the inner object is written once. Do not use `serde_json::to_value` and patch strings.

RED test: serialize a `status.server_info` session message and count occurrences of
`"status":"server_info"` in the raw string. It must be exactly one. Also assert `/api/status`
still contains `status:"server_info"`.

GREEN: apply the chosen model and update the tests that assert `ServerInfo.status`.

Commit: `fix(proto): stop duplicating the status key in server_info`.
Risk: item 3.

#### T0.4 Stop advertising RPCs that do not exist

Depends on: none; keep `projectList` after T0.2.

Why: the daemon claims `daemonStatusRpc` and `daemonDiagnostics`. The first made the CLI send
`daemon.get_status.request`, which returned `unsupported_request`. The second gates the app's
diagnostic sheet.

Change:
- Remove both claims from `DaemonState::server_info`.
- Leave `projectList`, and only claim it because T0.2 makes it true.
- Keep the `claim_if(..., false)` calls out of the map entirely; they are noise.

RED test: in the handshake integration test, assert
`payload.features.daemonStatusRpc` and `payload.features.daemonDiagnostics` are absent or false.
It fails today.

GREEN: remove the claims.

Verify: the real CLI `daemon status` no longer sends `daemon.get_status.request`.

Commit: `fix(daemon): stop advertising RPCs that do not exist`.
Risk: item 3.

#### T0.5 Answer session-level pings with latency timings

Depends on: none.

Why: the app's host runtime calls `measureLatency` after connecting
(`packages/app/src/runtime/host-runtime.ts:978,1289`). It sends a session message
`{type:"ping",requestId,clientSentAt}` and expects
`{type:"pong",payload:{requestId,clientSentAt?,serverReceivedAt,serverSentAt}}`
(`messages.ts:3283,4293`). The daemon currently answers a session `ping` with a bare
`{"type":"pong"}`, which never matches the waiter.

Change:
- Add typed `Ping` and `Pong` variants to the modelled session messages.
- In dispatch, answer with the same `requestId`, echo `clientSentAt` when present, and set
  `serverReceivedAt`/`serverSentAt` to epoch milliseconds.
- Do not confuse this with the envelope `{"type":"ping"}` handled by `InboundFrame`; both must
  keep working.

RED test: send a session frame with a ping and assert every payload field; send an envelope ping
and assert the envelope pong still has no payload.

GREEN: implement the variants and dispatch.

Commit: `fix(daemon): answer session-level pings with latency timings`.
Risk: none (no existing consumer loses a field).

### M1 — Directory, what the main screen waits on

The app's `DirectorySync.refreshAll` runs `refreshAgents({subscribe:{}})` and
`refreshWorkspaces({subscribe:true})` in parallel (`runtime/directory-sync/index.ts:678`). The
workspace refresh calls `listProjects` (:871) and `fetchWorkspaces`. A failure sets the directory
error state. These two responses are the minimum.

#### T1.1 `fetch_agents_request` → empty snapshot

Depends on: T0.1, T0.2.

Request fields to accept (`messages.ts:1421`):
`requestId`, optional `scope`, `includeBackground`, `filter`, `sort`, `page{limit,cursor}`,
`subscribe{subscriptionId}`, `sync`. Only `requestId` and `subscribe.subscriptionId` are needed
for the empty snapshot; keep unknown fields tolerated.

Response (`messages.ts:4725`):

```text
type: "fetch_agents_response"
payload: {
  requestId: string,
  subscriptionId?: string | null,
  entries: [],
  pageInfo: { nextCursor: null, prevCursor: null, hasMore: false }
}
```

Rules:
- If the request has `subscribe`, return a `subscriptionId`. Echo the client-assigned
  `legacy:<uuid>` when present; otherwise generate a stable id for the socket.
- Empty entries are a valid snapshot and are enough to render the main screen.
- Do not claim `directorySync` or `backgroundWorkspaces` for this.
- Live `agent_update` events are a later task; the first render does not need them.

RED test: replay the captured frame
`{"type":"fetch_agents_request","requestId":"...","sort":[{"key":"updated_at","direction":"desc"}],"page":{"limit":200},"subscribe":{"subscriptionId":"legacy:..."}}`
and assert the response type, echoed `requestId`, echoed `subscriptionId`, empty `entries` and all
three `pageInfo` fields. Today it returns `rpc_error`.

GREEN: model the request/response and dispatch it. Keep the generic `rpc_error` path for
unknown types.

Commit: `feat(daemon): answer fetch_agents_request with an empty snapshot`.
Risk: item 3.

#### T1.2 `fetch_workspaces_request` → empty directory and `emptyProjects`

Depends on: T0.1, T0.2, T1.1.

Request fields (`messages.ts:1458`): `requestId`, optional `filter`, `page`, `subscribe`, `sync`.

Response (`messages.ts:4786-4804`):

```text
type: "fetch_workspaces_response"
payload: {
  requestId: string,
  subscriptionId?: string | null,
  entries: [],
  emptyProjects: [ProjectDescriptor, ...],
  pageInfo: { nextCursor: null, prevCursor: null, hasMore: false }
}
```

Rules:
- `emptyProjects` are projects with zero active workspaces. With no workspace registry yet, every
  loaded project is empty, so map all of them with the T0.2 descriptor.
- Return an empty `entries` array. Do not model `WorkspaceDescriptorPayload` until a workspace
  store exists.
- Claim `workspaceMultiplicity` only after this response validates. The flag also changes the
  sidebar UI and makes the client send this RPC instead of the legacy `fetch_agents` rewrite.
- If you prefer the smallest possible change, leave the flag off and stop after T1.1; the client
  will keep the legacy path. Then the main screen has no project rows, which is less useful.
  Prefer implementing this task.

RED test: replay the captured request with and without `subscribe`; assert the response, the
`emptyProjects` descriptor shape and the flag after the change. Today the request returns
`unsupported_request`.

GREEN: model the request/response, map projects, add the flag.

Verify: the probe in Appendix B returns no `unsupported_request` for `fetch_agents_request` and
`fetch_workspaces_request`, and no client-side validation error.

Commit: `feat(daemon): serve the workspace directory and claim workspaceMultiplicity`.
Risk: item 3.

#### T1.3 Explicit event subscriptions (optional for the first screen)

Depends on: T1.1, T1.2.

Only do this when the daemon can also push the events it subscribes to. Otherwise the client
waits for a subscription that never updates.

- Request (`messages.ts:3582`): `{type:"session.events.set_subscription.request",requestId,events,notifications?}`.
- Response: `{type:"session.events.set_subscription.response",payload:{requestId,subscriptionId?}}`.
- Claim `explicitEventSubscriptions` only after the response and at least one event
  (`project.update` or `agent_update`) work.
- In legacy mode (flag off), push `project.update`/`agent_update` unconditionally; the client's
  legacy layer expects them without a subscription.

RED test: replay the captured subscription request and assert the response; then assert a
`project.update` reaches the socket that subscribed.

Commit: `feat(daemon): implement explicit event subscriptions`.
Risk: item 3.

### M2 — Shell surfaces (defer, not blocking the main screen)

The app degrades gracefully when these flags are absent. Do not claim a flag to "make the app
call it"; implement the RPC first.

- `get_providers_snapshot_request`: the composer only calls it when `providersSnapshot` is true;
  otherwise it shows the configured model. Implement a real snapshot before claiming it.
- `daemon.get_status.request`: keeps `daemonStatusRpc` off. Needed for the pairing/device
  screens, not the main screen.
- `get_daemon_config_request`: settings and onboarding. Return the effective config after
  reading the schema.
- `list_terminals_request` / `subscribe_terminals_request`: only when a terminal panel opens.
  An empty terminal list is valid.

### M3 — Workspace detail and real data (after the main screen)

- Load real agents from the same store the Node daemon uses, map `AgentSnapshotPayload`, and
  emit `agent_update`.
- Load `<home>/projects/workspaces.json` (`PersistedWorkspaceRecord`) and map
  `WorkspaceDescriptorPayload`; then `emptyProjects` becomes a real filter.
- `fetch_agent_timeline_request`, `agent_stream`, `agent_update` for an open agent.
- `checkout_status_request`, `checkout.diff.get.request`, `fs.file.subscribe.request`,
  `workspace.label.list.request`.
- `create_agent_request`, `send_agent_message_request`, permission responses.

## 6. Test strategy

- Put integration tests in `crates/paseo-daemon/tests/parity.rs` or extend
  `crates/paseo-daemon/tests/handshake.rs`. Reuse the existing `Harness` that starts a daemon on
  a scratch home and the `Ws` helper that reads text frames.
- Each new type gets a test that sends the exact captured client frame and asserts the exact
  response keys. Do not test only the empty case for `project.list`; the empty array hid the
  existing shape bug.
- For the duplicate status key, assert on the raw JSON string, not on `serde_json::Value` (which
  silently keeps the last duplicate).
- For flags, assert both the positive (implemented) and negative (absent) cases.
- Keep scratch state under `std::env::temp_dir()` and remove it when the test ends.
- The real-client acceptance is not a Rust test: run the CLI and the probe from section 4 and
  keep the JSONL as evidence. Do not commit the client's `node_modules` or `dist`.
- Existing suite: 36 tests must stay green, plus the new ones.
- Before closing: `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo test --workspace --locked`.

## 7. Commit plan

| # | Commit | Holds |
| --- | --- | --- |
| 1 | `fix(store): read the upstream project registry shape` | T0.1 + its tests |
| 2 | `fix(proto): emit project list entries in the wire descriptor shape` | T0.2 + tests |
| 3 | `fix(proto): stop duplicating the status key in server_info` | T0.3 + tests |
| 4 | `fix(daemon): stop advertising RPCs that do not exist` | T0.4 + tests |
| 5 | `fix(daemon): answer session-level pings with latency timings` | T0.5 + tests |
| 6 | `feat(daemon): answer fetch_agents_request with an empty snapshot` | T1.1 + tests |
| 7 | `feat(daemon): serve the workspace directory and claim workspaceMultiplicity` | T1.2 + tests |
| 8 | `feat(daemon): implement explicit event subscriptions` | T1.3, optional |
| 9 | `docs(parity): update the findings with the implemented types` | doc refresh |

Tests and docs travel with the behavior they describe. Do not split a behavior into separate
test, code and doc commits.

## 8. Definition of done for M0 + M1

1. `cargo fmt --check`, clippy `-D warnings` and `cargo test --workspace --locked` pass.
2. The real CLI `project ls --host ... --json` exits 0 with a non-empty upstream-shaped
   registry and prints the project fields.
3. The Appendix B probe gets a valid response for `project.list.request`,
   `fetch_agents_request` and `fetch_workspaces_request`, with no `unsupported_request` for
   those types and no client-side validation error.
4. `status.server_info` contains exactly one `status` key and only implemented feature flags.
5. A session-level `ping` gets a `pong` with `requestId`, `serverReceivedAt` and
   `serverSentAt`; the envelope `ping` still gets the envelope `pong`.
6. The 36 existing tests still pass.
7. The commit report names the observed command result for each check.

The app's main screen is considered reachable when the directory probe is clean. Launching the
full Expo app is an optional stretch check, not a condition: it needs the app dependency tree and
the CLI uses the same client and protocol packages.

## 9. Open decisions

1. **`emptyProjects` vs real workspaces.** M1 returns every loaded project as empty. Decide
   whether the first useful screen needs real workspace records from
   `<home>/projects/workspaces.json` before M1 closes, or whether an empty workspace list is
   acceptable for the first milestone.
2. **`projectKind:"directory"`.** The wire enum has it, the persisted project kind does not.
   Confirm from upstream where a directory project comes from before emitting it. Do not guess.
3. **Subscription ids.** Echo the client-assigned `legacy:<uuid>` while `ownedSubscriptions` is
   off; generate ids only after the flag is implemented. Pick one and test it.
4. **`daemon.get_status`.** Either implement it and restore `daemonStatusRpc`, or leave the flag
   off. Do not leave the flag on while the RPC is missing.
5. **`directorySync`.** Claiming it requires the `sync` cursors on project/agent/workspace
   fetches. That is a separate feature; keep it off until the cursors exist.

## 10. Out of scope and known issues

- The >100 MiB TCP reset: a client that sends the whole oversized frame can receive a reset
  before the 1009 close. Fixing it requires reading and discarding the rest before closing.
  Not part of this plan.
- Relay, hub, connected hosts, tunnels, push, plugins, speech, schedules.
- Real providers and agent execution.
- Terminal worker, PTY, snapshots.
- Rune UI and visual parity.
- Migrating existing `PASEO_HOME` data with a migration tool. Byte compatibility is the rule.

## 11. Reference index

| Topic | Where |
| --- | --- |
| Findings and raw frames | `guidelines/33-client-parity-findings.md` |
| Wire contract | `guidelines/03-wire-protocol.md` |
| Rewrite plan | `guidelines/30-rust-rewrite-plan.md` |
| Parity harness | `guidelines/32-parity-harness.md` |
| Project wire descriptor | `packages/protocol/src/messages.ts:4768-4784` |
| Project list request/response | `messages.ts:1496-1500`, `4921-4927` |
| Fetch agents request/response | `messages.ts:1421-1436`, `4725-4735` |
| Fetch workspaces request/response | `messages.ts:1458-1470`, `4786-4804` |
| Session events subscription | `messages.ts:3582-3588` |
| Ping/pong | `messages.ts:3283-3287`, `4293-4302`, `8575-8581` |
| Persisted project record | `packages/server/src/server/workspace-registry.ts:22-46` |
| Project kind derivation | `packages/server/src/server/workspace-registry-model.ts:23-25` |
| Workspace registry path | `packages/server/src/server/bootstrap.ts:943-948` |
| Legacy feature gates | `packages/client/src/connection/legacy.ts:28,46,124` |
| App directory refresh | `packages/app/src/runtime/directory-sync/index.ts:678,728,871` |
| App latency probes | `packages/app/src/runtime/host-runtime.ts:978,1289` |
| App composer snapshot gate | `packages/app/src/composer/agent-composer/index.ts:128,158` |
| App sidebar multiplicity gate | `packages/app/src/components/sidebar/sidebar-nav-rows.tsx:97` |
| Daemon socket | `crates/paseo-daemon/src/ws.rs` |
| Daemon state and flags | `crates/paseo-daemon/src/state.rs` |
| Protocol session model | `crates/paseo-proto/src/session.rs` |
| Protocol project model | `crates/paseo-proto/src/project.rs` |
| Protocol status model | `crates/paseo-proto/src/status.rs` |

## Appendix A — logging WebSocket proxy

```js
import { WebSocketServer, WebSocket } from "ws";
import fs from "node:fs";

const listenPort = Number(process.argv[2] ?? 6871);
const upstream = process.argv[3] ?? "ws://127.0.0.1:6870/ws";
const logPath = process.argv[4] ?? "parity-frames.jsonl";
const out = fs.createWriteStream(logPath, { flags: "a" });

function record(direction, data, isBinary) {
  const text = isBinary ? "<binary " + data.length + " bytes>" : data.toString();
  out.write(JSON.stringify({ at: new Date().toISOString(), direction, text }) + "\n");
}

const wss = new WebSocketServer({ port: listenPort, path: "/ws", maxPayload: 100 * 1024 * 1024 });
console.log("proxy listening on ws://127.0.0.1:" + listenPort + "/ws -> " + upstream);

wss.on("connection", (client) => {
  const server = new WebSocket(upstream, { maxPayload: 100 * 1024 * 1024 });
  const queued = [];
  client.on("message", (data, isBinary) => {
    record("client", data, isBinary);
    if (server.readyState === WebSocket.OPEN) server.send(data, { binary: isBinary });
    else queued.push([data, isBinary]);
  });
  server.on("open", () => {
    for (const [data, isBinary] of queued.splice(0)) server.send(data, { binary: isBinary });
  });
  server.on("message", (data, isBinary) => {
    record("server", data, isBinary);
    if (client.readyState === WebSocket.OPEN) client.send(data, { binary: isBinary });
  });
  const shutdown = () => {
    try { client.close(); } catch {}
    try { server.close(); } catch {}
  };
  client.on("close", shutdown);
  server.on("close", shutdown);
  client.on("error", shutdown);
  server.on("error", shutdown);
});
```

## Appendix B — directory probe

Run from the upstream worktree after building the client packages.

```js
import { createHostClient } from "@getpaseo/client/node";

const endpoint = process.argv[2] ?? "127.0.0.1:6871";
const cwd = process.argv[3] ?? process.cwd();
const client = createHostClient(endpoint, {
  clientId: "parity-probe",
  clientType: "cli",
  appVersion: "0.18.1",
  connectTimeoutMs: 10000,
  reconnect: { enabled: false },
});

function ok(name, value) {
  console.log("OK " + name + " " + JSON.stringify(value).slice(0, 300));
}
function fail(name, error) {
  console.log("FAIL " + name + " " + (error?.code ?? "") + " " + (error?.message ?? String(error)));
}

await client.connect();
console.log("SERVER_INFO " + JSON.stringify(client.getLastServerInfoMessage?.()));

let events;
try {
  events = client.observeEvents(["project.update"]);
  ok("session.events.set_subscription.request", await events.ready);
} catch (error) { fail("session.events.set_subscription.request", error); }

for (const [name, run] of [
  ["project.list.request", () => client.listProjects()],
  ["fetch_agents_request", () => client.fetchAgents({ sort: [{ key: "updated_at", direction: "desc" }], page: { limit: 200 }, subscribe: {} })],
  ["fetch_workspaces_request", () => client.fetchWorkspaces({ subscribe: {} })],
  ["get_providers_snapshot_request", () => client.getProvidersSnapshot()],
  ["get_daemon_config_request", () => client.getDaemonConfig()],
  ["list_terminals_request", () => client.listTerminals(cwd)],
]) {
  try { ok(name, await run()); } catch (error) { fail(name, error); }
}

try { await events?.release(); } catch {}
await new Promise((resolve) => setTimeout(resolve, 500));
await client.close().catch(() => {});
process.exit(0);
```

## Appendix C — acceptance script

After M0 and M1, the expected probe output is:

```text
OK project.list.request {"requestId":"...","projects":[{...}]}
OK fetch_agents_request {"requestId":"...","subscriptionId":"legacy:...","entries":[],"pageInfo":{...}}
OK fetch_workspaces_request {"requestId":"...","subscriptionId":"legacy:...","entries":[],"emptyProjects":[...],"pageInfo":{...}}
```

`get_providers_snapshot_request`, `get_daemon_config_request` and `list_terminals_request` may
still return `unsupported_request` after M1; they are M2. The main-screen acceptance is the first
three lines plus the CLI `project ls` exit code.
