# 33 — Client parity findings (parity harness step 4)

First contact between a real upstream Paseo client and the Rust daemon. The authority for every
shape question below is upstream code, not these guidelines: where `guidelines/03` and
`packages/protocol/src/messages.ts` disagree, the code wins and the disagreement is recorded.

## 1. What was run

| Piece | Version / revision |
| --- | --- |
| Rust daemon | `rust-rewrite` at `9e60bb617`, `target/debug/paseo.exe` |
| Daemon home | temporary directory `%TEMP%\paseo-parity-home` with one registered project |
| Upstream client | worktree of `upstream/main` at `6d8938e26` (detached), `H:/GitHub Projects/paseo-upstream-client` |
| Client build | `@getpaseo/protocol`, `@getpaseo/relay`, `@getpaseo/client`, `@getpaseo/highlight`, `@getpaseo/plugin`, `@getpaseo/server` (`build:lib`) and `@getpaseo/cli`, all built from that worktree |
| Wire capture | logging WebSocket proxy between client and daemon, one JSONL line per text frame |

Two client drivers were used:

1. the real CLI, `node packages/cli/bin/paseo <command> --host 127.0.0.1:<proxy> --json`;
2. the real client library, `createHostClient` from `@getpaseo/client/node`, driven through the
   public `DaemonClient` methods the app's directory sync uses.

The Expo app itself was not launched: that needs the full app dependency tree, and the app and CLI
share the same `@getpaseo/client` transport and the same `@getpaseo/protocol` schemas. App-only
requirements below are labelled as source-derived, not observed.

## 2. What worked

- WebSocket upgrade on `/ws`, `hello` accepted, `status.server_info` parsed by the client.
- Envelope liveness: the client stayed connected for 30 s, sending `{"type":"ping"}` every 10 s
  and receiving `{"type":"pong"}`.
- `project.list.request` correlated and answered. With no projects the CLI exits 0 and prints `[]`.
- `/api/health` and `/api/status` answered over HTTP.
- The daemon never dropped the socket during the probe; no close code was exercised.

## 3. Observed sequence

### 3.1 Handshake and first requests (CLI)

| # | Direction | Type | Notes |
| --- | --- | --- | --- |
| 1 | client → daemon | `hello` | no `auth` on an open loopback daemon; `clientType:"cli"`, `protocolVersion:1`, `appVersion:"0.18.1"`, 23 entries in `capabilities` |
| 2 | daemon → client | `status.server_info` | `features` only `projectList`, `daemonStatusRpc`, `daemonDiagnostics` |
| 3 | client → daemon | `project.list.request` | `requestId` at the top level |
| 4 | daemon → client | `project.list.response` | `payload.requestId`; rejected by the client when a project was present (see 4.1) |
| 5 | client → daemon | `daemon.get_status.request` | from `paseo daemon status`; `unsupported_request` despite `daemonStatusRpc:true` |

`paseo workspace ls` sent `fetch_agents_request` with `scope:"active"`, not
`fetch_workspaces_request`; `paseo agent ls` sent `fetch_agents_request` sorted by
`created_at`. Both received `unsupported_request`.

### 3.2 Directory-sync-shaped probe

Driving the same client methods the app's `DirectorySync.refreshAll` uses produced this order:

| # | Type | Payload highlights | Result |
| --- | --- | --- | --- |
| 1 | `hello` | capabilities list below | accepted |
| 2 | `project.list.request` | `requestId` | response ok when empty |
| 3 | `fetch_agents_request` | `sort:[{key:"updated_at",direction:"desc"}]`, `page:{limit:200}`, `subscribe:{subscriptionId:"legacy:<uuid>"}` | `unsupported_request` |
| 4 | `fetch_agents_request` | `scope:"active"`, same sort, no page | `unsupported_request` |
| 5 | `get_providers_snapshot_request` | `requestId` | `unsupported_request` |
| 6 | `get_daemon_config_request` | `requestId` | `unsupported_request` |
| 7 | `list_terminals_request` | `cwd` | `unsupported_request` |

Two things did **not** appear, because the daemon does not advertise the flags that gate them:

- no `session.events.set_subscription.request`: the client resolved `observeEvents` locally with a
  `legacy:<uuid>` id (`client/src/connection/legacy.ts:124` gates it on
  `features.explicitEventSubscriptions`);
- no `fetch_workspaces_request`: the client rewrote it to `fetch_agents_request` with
  `scope:"active"` (`client/src/connection/legacy.ts:28,46-79` gates it on
  `features.workspaceMultiplicity`).

### 3.3 Liveness

```text
client  {"type":"ping"}     every 10 s
server  {"type":"pong"}
```

This is the WebSocket **envelope** pair, `WSPingMessageSchema` / `WSPongMessageSchema`
(`messages.ts:8575,8579`), not a session message and not a WebSocket control frame. The Rust
daemon answers it correctly. The daemon additionally sends WebSocket control pings; the client's
`ws` transport answers those automatically, so they were harmless. `ws.rs`'s module comment
("Liveness uses transport-level WebSocket pings. The envelope has no outbound `ping`") describes
the daemon's own mechanism, not the client's; the envelope ping is real and is what the client uses.

## 4. Divergences from `guidelines/03`

### 4.1 `project.list.response` entry shape — blocking

The daemon emits:

```json
{"id":"proj-parity","path":"H:/GitHub Projects/paseo-rustico","name":"paseo-rustico","createdAt":"...","updatedAt":"..."}
```

Upstream requires `WorkspaceProjectDescriptorPayloadSchema` (`messages.ts:4768`):

```text
projectId, projectDisplayName, projectRootPath,
projectKind: "git" | "non_git" | "directory",
projectKey?, projectCustomName?, projectIconRevision?, ...
```

The CLI rejects the frame before it reaches its own rendering:

```text
Response validation failed for project.list.response
projects[0].projectId: expected string, received undefined
projects[0].projectDisplayName: expected string, received undefined
projects[0].projectRootPath: expected string, received undefined
projects[0].projectKind: expected "git"|"non_git"|"directory"
```

The app normalizes the same fields in `stores/session-store.ts:210-222`, so this is not a CLI-only
problem. An empty `projects` array validates, which is why the earlier tests passed.

### 4.2 Duplicate `status` key in `server_info`

The daemon frame is:

```json
{"type":"session","message":{"type":"status","payload":{"status":"server_info","status":"server_info", ...}}}
```

`StatusPayload` is an internally tagged enum (`tag = "status"`) and `ServerInfo` also owns a
`status` field, so serde writes the key twice. Upstream has a single `status: z.literal("server_info")`
inside the payload (`messages.ts:4006-4008`). Clients tolerate it today (last key wins), but it is
not the documented shape and any strict parser can reject it.

### 4.3 Feature flags are promises

`DaemonState::server_info` claims `daemonStatusRpc` and `daemonDiagnostics`. The first one made
`paseo daemon status` send `daemon.get_status.request`, which answered `unsupported_request`
(`client/src/daemon-client.ts:6164-6166` is the gate). `daemonDiagnostics` is used by the app's
diagnostic sheet (`components/app-diagnostic-sheet.tsx:255`). Neither RPC exists.

The only honest flag today is `projectList`, and even that one needs the shape fix in 4.1.

### 4.4 `pong` shapes

- Envelope: `{"type":"pong"}` — correct.
- Session-level latency: the client can send `{"type":"session","message":{"type":"ping","requestId":"...","clientSentAt":...}}`
  and expects `payload.{requestId, clientSentAt?, serverReceivedAt, serverSentAt}`
  (`PingMessageSchema` `messages.ts:3283`, `PongMessageSchema` `messages.ts:4293`). The daemon's
  `dispatch` answers a session `ping` with a bare `{"type":"pong"}`, so a latency probe would
  time out. The 10 s liveness heartbeat does not use this path.

### 4.5 `requestId` placement — confirmed

- Requests: top level. `FetchAgentsRequestMessageSchema` `messages.ts:1421`,
  `ProjectListRequestMessageSchema` `messages.ts:1496`.
- Responses: `payload.requestId`. `FetchAgentsResponseMessageSchema` `messages.ts:4725`,
  `ProjectListResponseMessageSchema` `messages.ts:4921`.

The daemon already follows this for `project.list` and `rpc_error`.

### 4.6 Other observations

- `hello.capabilities` carried 23 keys: `agent_active_turn_behaviors, terminal_chunked_replay,
  binary_chunking_v1, hello_rejection, owned_subscriptions, all_providers,
  selective_agent_timeline, reasoning_merge_enum, custom_mode_icons, terminal_reflowable_snapshot,
  provider_subagents, projected_subagent_timeline, project_updates, compact_provider_snapshots,
  provider_snapshot_references, timeline_replacement_invalidation, timeline_notifications,
  plugin_timeline_items, workspace_setup_blocked, workspace_setup_observation,
  plugin_binary_payloads, background_agents, explicit_event_subscriptions`.
- `machineKind:null`, `hostname:null`, `version:null`, `listen`, and `desktopManaged` are safe:
  the scalar schemas are `z.unknown()` transforms and the payload is `.passthrough()`.
- `fetch_agents_request.subscribe.subscriptionId` is a client-assigned `legacy:<uuid>` because the
  daemon does not advertise `ownedSubscriptions`. A daemon that implements the response must echo
  the id it was given, or use its own once `ownedSubscriptions` is claimed.
- The Rust daemon's current 15 s hello timeout, close codes and 100 MiB limit were not stressed by
  this run; the known >100 MiB TCP-reset issue remains out of scope.

## 5. Feature flags the client actually consults

| Flag (server `features`) | Effect when absent |
| --- | --- |
| `explicitEventSubscriptions` | `session.events.set_subscription.request` is never sent; the client resolves observations locally (`connection/legacy.ts:124`) |
| `workspaceMultiplicity` | `fetch_workspaces_request` is rewritten to `fetch_agents_request` with `scope:"active"`; sidebar falls back to legacy grouping (`connection/legacy.ts:28`; `sidebar/sidebar-nav-rows.tsx:97`, `sidebar-workspace-list.tsx:2004`) |
| `ownedSubscriptions` | client keeps its legacy subscription bookkeeping and client-assigned `subscriptionId` |
| `directorySync` | no `sync` cursors on project/agent/workspace fetches |
| `providersSnapshot` | composer does not request a snapshot; it shows the configured model and skips the catalog (`composer/agent-composer/index.ts:128,158`) |
| `workspaceLabels` | workspace label list is not connected |
| `daemonStatusRpc` | `daemon.get_status` is not called (pairing/device screens) |
| `daemonDiagnostics` | diagnostic sheet skips daemon diagnostics |
| `terminalCollection` | terminal collection RPCs are skipped |
| `backgroundWorkspaces` / `backgroundAgents` | `includeBackground` is not sent |

Source-derived main-screen path: `DirectorySync.refreshAll` runs `refreshAgents({subscribe:{}})`
and `refreshWorkspaces({subscribe:true})` in parallel (`runtime/directory-sync/index.ts:678`).
The latter calls `listProjects` (`:871`) and `fetchWorkspaces`; `fetchAgents` issues
`fetch_agents_request` (`:728-761`). A failed agent refresh sets the directory status to error.

## 6. Proposed order for the next message types (not implemented)

The goal is the app's main screen with no RPC errors. The first two phases are the minimum; the
rest are the next shell surfaces.

**Phase 0 — make the existing contract truthful (no new types).**

1. Fix `project.list.response` entries to `projectId/projectDisplayName/projectRootPath/projectKind`
   (plus optional `projectKey`, `projectCustomName`, icon revisions). This is currently the only
   implemented RPC and it fails with a non-empty registry.
2. Emit `status.server_info` with a single `status` key.
3. Stop claiming `daemonStatusRpc` and `daemonDiagnostics` until the RPCs exist; keep only
   `projectList` (after step 1).
   Also in this phase: answer the session-level `ping` with the latency payload (`requestId`,
   `serverReceivedAt`, `serverSentAt`). The app's host runtime calls `measureLatency` right after
   connecting (`runtime/host-runtime.ts:978,1289`), and today's bare envelope `pong` never matches
   its waiter.

**Phase 1 — directory, what the main screen waits on.**

4. `fetch_agents_request` → `fetch_agents_response`:
   `payload { requestId, subscriptionId?, entries: [], pageInfo { nextCursor: null, prevCursor: null, hasMore: false } }`.
   Empty is a valid snapshot. This unblocks both the agent directory and the legacy workspace path.
5. `fetch_workspaces_request` → `fetch_workspaces_response` with `entries`, `emptyProjects`,
   `pageInfo`, and then claim `workspaceMultiplicity`; otherwise keep the flag off and let the
   legacy `fetch_agents scope:"active"` path stand in. Claiming the flag without the RPC is exactly
   the false-promise failure above.
6. Live directory events: `project.update` and `agent_update`. In legacy mode the client expects
   them without a subscription; the modern path is `session.events.set_subscription.request` plus
   `explicitEventSubscriptions`. Do the subscription only when both sides of it exist.

**Phase 2 — shell surfaces (the app degrades gracefully without these, so they are not blocking).**

7. `get_providers_snapshot_request` → response, then claim `providersSnapshot`. This replaces the
   legacy provider model/mode/feature calls for the composer.
8. `daemon.get_status.request` → response, or keep `daemonStatusRpc` unclaimed.
9. `get_daemon_config_request` → response (settings and onboarding read it).
10. `list_terminals_request` → `{ terminals: [] }`; `subscribe_terminals_request` when a terminal
    panel opens.

**Phase 3 — workspace detail, after the main screen is clean.**

11. `fetch_agent_timeline_request` / `agent_stream` / `agent_update` for an open agent.
12. `checkout_status_request`, `checkout.diff.get.request`, `fs.file.subscribe.request`,
    `workspace.label.list.request` for the changes and file panes.
13. Creation and messaging: `create_agent_request`, `send_agent_message_request`,
    `fetch_agent_timeline_request` catch-up.

Each new type should start with a RED test that replays the exact client frame captured here and
asserts the response validates against the upstream schema shape. For `project.list` the test must
include one project, not only the empty array that hid the bug.

## 7. Appendix — raw client frames

Handshake, as captured (capabilities abbreviated only in this doc; the raw line is in the JSONL):

```json
{"type":"hello","clientId":"cid_437cd064d04a45ca95f1aa9f4006f9cd","clientType":"cli","protocolVersion":1,"capabilities":{"agent_active_turn_behaviors":true,"terminal_chunked_replay":true,"binary_chunking_v1":true,"hello_rejection":true,"owned_subscriptions":true,"all_providers":true,"selective_agent_timeline":true,"reasoning_merge_enum":true,"custom_mode_icons":true,"terminal_reflowable_snapshot":true,"provider_subagents":true,"projected_subagent_timeline":true,"project_updates":true,"compact_provider_snapshots":true,"provider_snapshot_references":true,"timeline_replacement_invalidation":true,"timeline_notifications":true,"plugin_timeline_items":true,"workspace_setup_blocked":true,"workspace_setup_observation":true,"plugin_binary_payloads":true,"background_agents":true,"explicit_event_subscriptions":true},"appVersion":"0.18.1"}
```

```json
{"type":"session","message":{"type":"project.list.request","requestId":"9ef480a9-1bff-48cb-b3e7-1aaa5dde579a"}}
{"type":"session","message":{"type":"fetch_agents_request","requestId":"2498406f-2a49-4af7-84a6-ddc267c87b3e","scope":"active","sort":[{"key":"updated_at","direction":"desc"}],"page":{"limit":200}}}
{"type":"session","message":{"type":"get_providers_snapshot_request","requestId":"b2fb493e-bf25-4512-9683-6cca84b9e878"}}
{"type":"session","message":{"type":"get_daemon_config_request","requestId":"d3204003-aa7d-4c64-b915-29755199b234"}}
{"type":"session","message":{"type":"list_terminals_request","cwd":"H:/GitHub Projects/paseo-rustico","requestId":"1fdafd27-0996-46d0-9ab6-e6d0ace2187f"}}
{"type":"session","message":{"type":"daemon.get_status.request","requestId":"8723bb76-4309-4877-a204-7b08f37f4e72"}}
{"type":"ping"}
```

Every one of those requests except `project.list.request` (and the envelope `ping`) received
`rpc_error` with `code:"unsupported_request"` and the matching `requestId`.

## 8. Implementation status after M0 and M1

M0 and M1 of `guidelines/34` are implemented on `rust-rewrite` at `b62a1e799`. This section
records the message types the daemon serves now, the claims that follow from them, and the
statements in earlier sections that the implementation corrected. Sections 1-7 stay as the record
of the first client run; where they conflict with this section, this section is the current state.

### 8.1 Message types served

| Message | Rust | Upstream shape it mirrors |
| --- | --- | --- |
| `project.list.request` / `project.list.response` | `paseo_proto::project::{ProjectListRequest, ProjectListResponse, ProjectDescriptor, WireProjectKind}` over `paseo_model::project::Project`; read by `paseo-daemon/src/server.rs::load_projects`, answered in `paseo-daemon/src/ws.rs::dispatch` | `PersistedProjectRecord` in a bare array at `<home>/projects/projects.json`, emitted as `WorkspaceProjectDescriptorPayload` (`messages.ts:4768-4784`) |
| `status.server_info` | `paseo_proto::status::{StatusPayload, ServerInfo, Features}`; built by `DaemonState::server_info` | Exactly one `status` key, owned by the `StatusPayload` tag (`messages.ts:4006-4008`). Claims `projectList`, `workspaceMultiplicity` and `daemonStatusRpc`, plus `relayProtectedSecurity` when `relay.require_protected_security` is set |
| session-level `ping` / `pong` | `paseo_proto::session::{PingMessage, PongMessage, PongPayload}`; answered in `ws::dispatch` | `requestId`, optional `clientSentAt`, `serverReceivedAt`, `serverSentAt` in epoch milliseconds (`messages.ts:3283-3287`, `:4293-4302`). The envelope pair `{"type":"ping"}` / `{"type":"pong"}` is unchanged and still carries no payload |
| `fetch_agents_request` / `fetch_agents_response` | `paseo_proto::agents::{FetchAgentsRequest, FetchAgentsResponse, Subscribe}`, `paseo_proto::page::PageInfo` | Empty snapshot: `entries: []`, `pageInfo {nextCursor:null, prevCursor:null, hasMore:false}` (`messages.ts:1421-1436`, `:4725-4735`) |
| `fetch_workspaces_request` / `fetch_workspaces_response` | `paseo_proto::workspaces::{FetchWorkspacesRequest, FetchWorkspacesResponse}`, `paseo_proto::page::PageInfo` | `entries: []`; every loaded project in `emptyProjects` as the same wire descriptor, sorted by display name (`messages.ts:1458-1491`, `:4786-4804`) |
| `list_terminals_request` / `list_terminals_response` | `paseo_proto::terminal::{ListTerminalsRequest, ListTerminalsResponse}` | `terminals: []`, `cwd` echoed when the request carried one and omitted otherwise (`messages.ts:3342-3348`, `:7311-7318`). `terminalCollection` stays unclaimed |
| `daemon.get_status.request` / `daemon.get_status.response` | `paseo_proto::daemon::{DaemonGetStatusRequest, DaemonGetStatusResponse}` | `serverId`, `pid`, `nodePath` (the executable running the daemon), `listen` (nullable key always written), `startedAt`, `version` and `providers: []` (`messages.ts:1584-1589`, `:5654-5690`) |
| `get_daemon_config_request` / `get_daemon_config_response` | `paseo_proto::daemon::{GetDaemonConfigRequest, GetDaemonConfigResponse, DaemonConfigPayload}` | The effective config: the real `relay` block, `providers: {}`, and disabled values for the blocks this daemon does not implement (`messages.ts:5618-5625`, `:234-311`) |

The envelope pair is `WSPingMessageSchema` / `WSPongMessageSchema` (`messages.ts:8575-8581`); the
latency pair above travels inside a `session` frame.

Two `project.list` request fields are tolerated and ignored: no filtering on `includeArchived`
and no decoration from `includeCounts`. Archived records stay loaded, as upstream keeps them in
the registry.

### 8.2 What a client now sees

`workspaceMultiplicity` is claimed, so `LegacySubscriptions` keeps `workspaces = null`
(`client/src/connection/legacy.ts:28`) and its rewrite branch never runs (`:46-70`). A client that
asks for the workspace directory therefore puts `fetch_workspaces_request` on the wire instead of
the `fetch_agents_request` with `scope:"active"` seen in 3.2, so the proxy log must show the real
frame. The local conversion of a `fetch_agents_response` into a `fetch_workspaces_response`
(`:57-68`) is gone with it: the client consumes the daemon's `entries` and `emptyProjects` as sent.

This paragraph is derived from the client code. The app was not launched for this section.

### 8.3 Still unimplemented, and therefore unclaimed

| Flag | Why it stays unclaimed |
| --- | --- |
| `explicitEventSubscriptions` | neither `session.events.set_subscription.request` nor a pushed event exists |
| `ownedSubscriptions` | subscription ids are echoed or socket-scoped; the daemon does not own or track subscriptions |
| `directorySync` | no `sync` cursors on any fetch |
| `providersSnapshot` | `get_providers_snapshot_request` still answers `unsupported_request` |
| `daemonDiagnostics` | no diagnostics payload exists |
| `terminalCollection` | it gates the cross-workspace `observeTerminals` path (`client/src/daemon-client.ts:7127-7133`); `subscribe_terminals_request` has no handler, so listing terminals answers without claiming it |
| `backgroundWorkspaces` | `includeBackground` is accepted and ignored |
| `backgroundAgents` | `includeBackground` is accepted and ignored |

Directory events (`project.update`, `agent_update`) and T1.3 are deferred because the daemon has no
store to watch, so it cannot push the events a subscription would promise. Section 6 stays as written:
Phases 0 and 1, and Phase 2 items 8-10 (daemon status, daemon config, an empty terminal list) are
delivered. Phase 2 item 7 (`get_providers_snapshot`) waits for real providers, and Phase 3 is untouched.

### 8.4 Divergences the implementation confirmed

1. `guidelines/03:350` lists `pong` among the server-push events. Upstream and the daemon treat it
   as the correlated reply to a session `ping` (`messages.ts:3283-3287`, `:4293-4302`):
   `PongMessageSchema` carries `requestId` and timings in `payload`, and the daemon sends it only
   in answer to a `ping`. The only unsolicited `pong` is the envelope one (`messages.ts:8579`).
2. `guidelines/09-storage-and-data-model.md` describes `projects.json` entries as
   `{id,path,name,icon,createdAt}`. Upstream persists `PersistedProjectRecord` —
   `projectId`, `rootPath`, `kind`, `displayName`, `projectKey`, `customName`,
   `customIconRevision`, `createdAt`, `updatedAt`, `archivedAt` — as a bare array.
   `paseo_model::project::Project` follows upstream; the object-wrapper registry is not read.
3. `subscriptionId` is returned only when the request carries `subscribe`. That resolves open
   decision 3 of the plan in favor of the echo: the client-assigned `legacy:<uuid>` is echoed,
   and a request without `subscribe` receives no `subscriptionId` at all rather than a generated
   one.

### 8.5 Commits

| Unit | Commit | Subject |
| --- | --- | --- |
| Harness prep | `8b466586c` | `test(daemon): share the socket harness between integration tests` |
| T0.1 | `8b5f50ebf` | `fix(store): read the upstream project registry shape` |
| T0.2 | `f0d37370b` | `fix(proto): emit project list entries in the wire descriptor shape` |
| T0.4 | `422fd0873` | `fix(daemon): stop advertising RPCs that do not exist` |
| T0.3 | `8a6a2147b` | `fix(proto): stop duplicating the status key in server_info` |
| T0.5 | `91b45b095` | `fix(daemon): answer session-level pings with latency timings` |
| T1.1 | `1fa831695` | `feat(daemon): answer fetch_agents_request with an empty snapshot` |
| T1.2 | `b62a1e799` | `feat(daemon): serve the workspace directory and claim workspaceMultiplicity` |
| M1 findings | `37a90231f` | `docs(parity): update the findings with the implemented types` |
| T2.1 | `94d3c1e4b` | `feat(daemon): answer list_terminals_request with an empty list` |
| T2.2 | `1ce3d5f93` | `feat(daemon): implement daemon.get_status and claim daemonStatusRpc` |
| T2.3 | `9ffc43b64` | `feat(daemon): answer get_daemon_config with the effective configuration` |

`8b466586c` carries `Harness::scratch_home` and `Harness::start_in`, which the registry
fixtures need; the plan was written against an earlier revision of the same change.

### 8.6 How this was proven

| Unit | RED test |
| --- | --- |
| T0.1 | `tests/projects.rs::project_list_reads_the_upstream_registry_shape` |
| T0.2 | the same integration test, extended with the descriptor assertions; plus `project::tests::maps_a_persisted_record_to_the_wire_descriptor` and `project::tests::a_project_without_a_custom_name_uses_its_display_name_and_writes_null` |
| T0.3 | `tests/status.rs::server_info_status_tag_appears_once` |
| T0.4 | `tests/features.rs::server_info_claims_only_implemented_rpcs` |
| T0.5 | `tests/ping.rs::session_ping_is_answered_with_latency_timings`, `::session_ping_without_client_sent_at_omits_it`, `::envelope_ping_still_answers_a_bare_pong` |
| T1.1 | `tests/directory.rs::fetch_agents_request_answers_an_empty_snapshot`, `::subscribe_requests_without_an_id_reuse_one_socket_scoped_id`, `::a_request_without_subscribe_gets_no_subscription_id` |
| T1.2 | `tests/directory.rs::fetch_workspaces_request_answers_every_loaded_project_as_empty`, `::a_workspaces_request_without_subscribe_gets_no_subscription_id`, `::server_info_claims_workspace_multiplicity_only` |

`cargo test --workspace --locked` passes 78 tests: 1 daemon lib, 1 `daemon_config`, 2
`daemon_status`, 6 `directory`, 1 `features`, 13 `handshake`, 3 `ping`, 1 `projects`, 1 `status`,
3 `terminals`, 6 `paseo-model`, 32 `paseo-proto` and 8 `paseo-store`; `paseo-cli` and `xtask`
carry none. M1 closed at 61; M2 added the three shell suites and their proto tests.

No real-client acceptance is reported here. The observed CLI and probe output follows.

### 8.7 Real-client acceptance (observed)

Run against `b62a1e799` on 2026-11-27, with `target/debug/paseo.exe` built by
`cargo build -p paseo-cli --locked`, on a fresh temporary home holding the 271-byte bare-array
registry from section 4, through the logging proxy of doc 34 Appendix A. Client: the
`upstream/main` worktree at `6d8938e26`, `node v24.22.1`.

`paseo project ls --host 127.0.0.1:16871 --json` exited 0:

```json
[{"projectId":"prj_parity0001","name":"paseo-rustico","kind":"git","path":"H:/GitHub Projects/paseo-rustico"}]
```

The directory probe exited 0. The six public calls it drives:

```text
OK session.events.set_subscription.request {"requestId":"legacy:...","subscriptionId":"legacy:..."}
OK project.list.request {"requestId":"9674c040-...","projects":[{"projectId":"prj_parity0001","projectDisplayName":"paseo-rustico","projectCustomName":null,"projectCustomIconRevision":null,"projectRootPath":"H:/GitHub Projects/paseo-rustico","projectKind":"git"}]}
OK fetch_agents_request {"requestId":"460a9038-...","subscriptionId":"legacy:97285e38-...","entries":[],"pageInfo":{"nextCursor":null,"prevCursor":null,"hasMore":false}}
OK fetch_workspaces_request {"requestId":"ee7793f7-...","subscriptionId":"legacy:45ecd12c-...","entries":[],"emptyProjects":[{"projectId":"prj_parity0001",...
FAIL get_providers_snapshot_request unsupported_request
FAIL get_daemon_config_request unsupported_request
FAIL list_terminals_request unsupported_request
```

The first `OK` is resolved locally by the client while `ownedSubscriptions` is unclaimed (the
harness caveat in section 3.2 still applies); the three `FAIL` lines are the M2 surfaces that
doc 34 section 8 item 3 allows to stay unimplemented.

`paseo daemon status` exited 1 with "Update the host to read daemon status". The client gates
that call on `features.daemonStatusRpc` (`client/src/daemon-client.ts:6164-6166`), which is now
correctly absent, so it sends no frame at all instead of receiving `unsupported_request`.

Proxy log over 20 frames and three connections:

- `fetch_workspaces_request` is a real client frame and received a real
  `fetch_workspaces_response`. It was not rewritten to `fetch_agents_request` with
  `scope:"active"`, which is the observable effect of claiming `workspaceMultiplicity`.
- `unsupported_request` appears 3 times, answering exactly `get_providers_snapshot_request`,
  `get_daemon_config_request` and `list_terminals_request`.
- `daemon.get_status.request` appears 0 times.
- Each `server_info` frame contains exactly one `"status":"server_info"`, and `features` is
  `{"projectList":true,"workspaceMultiplicity":true}`.
- No `Message validation failed`, `ZodError` or other client-side validation error appeared in
  the probe, the CLI or the proxy log.
- The full response frames are:

```json
{"type":"session","message":{"type":"project.list.response","payload":{"requestId":"d767eead-...","projects":[{"projectId":"prj_parity0001","projectDisplayName":"paseo-rustico","projectCustomName":null,"projectCustomIconRevision":null,"projectRootPath":"H:/GitHub Projects/paseo-rustico","projectKind":"git"}]}}}
{"type":"session","message":{"type":"fetch_agents_response","payload":{"requestId":"460a9038-...","subscriptionId":"legacy:97285e38-...","entries":[],"pageInfo":{"nextCursor":null,"prevCursor":null,"hasMore":false}}}}
{"type":"session","message":{"type":"fetch_workspaces_response","payload":{"requestId":"ee7793f7-...","subscriptionId":"legacy:45ecd12c-...","entries":[],"emptyProjects":[{"projectId":"prj_parity0001","projectDisplayName":"paseo-rustico","projectCustomName":null,"projectCustomIconRevision":null,"projectRootPath":"H:/GitHub Projects/paseo-rustico","projectKind":"git"}],"pageInfo":{"nextCursor":null,"prevCursor":null,"hasMore":false}}}}
```

A second daemon instance was used to close the latency requirement with the real client:
`client.ping()` returned `{"requestId":"ping-...","clientSentAt":1795834285087,"serverReceivedAt":1795834285090,"serverSentAt":1795834285090,"rttMs":3}`
and passed the client's own schema; a raw envelope `{"type":"ping"}` still answered
`{"type":"pong"}` with no `message` and no `payload`.

Definition of done, doc 34 section 8: all eight items pass. `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets --locked -- -D warnings` (also with a fresh target
directory) and `cargo test --workspace --locked` (61 tests, 0 failed) are green; the real CLI and
the probe report no validation error for any implemented type.




### 8.8 M2 shell surfaces (observed)

Run against `9ffc43b64` with the same harness. `paseo daemon status --host ... --json` now
exits 0 and prints the live process:

```json
{"host":"127.0.0.1:16871","serverId":"7ebc3f23-...","daemonVersion":"0.1.0","workerPid":40612,"daemonNode":"H:\\GitHub Projects\\paseo-rustico\\target\\debug\\paseo.exe","providers":[],"connectedDaemon":"reachable"}
```

`workerPid` is the started daemon's pid and `daemonNode` is its executable; the CLI renames
`pid`/`nodePath` and does not surface `listen` for endpoint targets, though the frame carries it.
`paseo project ls` still exits 0 with the same project.

The probe exits 0 with five `OK` lines. The only remaining failure is the M2-excluded
`get_providers_snapshot_request`:

```text
OK project.list.request
OK fetch_agents_request
OK fetch_workspaces_request
FAIL get_providers_snapshot_request unsupported_request
OK get_daemon_config_request
OK list_terminals_request {"requestId":"70e9098a-...","cwd":"H:/GitHub Projects/paseo-rustico","terminals":[]}
```

The proxy log has 22 frames and exactly one `unsupported_request`; `daemon.get_status.request`
appears once and is answered 1:1; there is no `subscribe_terminals_request`, no
`terminals_changed`, no `set_daemon_config_request` and no config reload; no client-side
validation error appeared. `features` is `{"daemonStatusRpc":true,"workspaceMultiplicity":true,"projectList":true}`
and `terminalCollection` stays absent, so `observeTerminals()` still rejects client-side while
`listTerminals()` works.

```json
{"type":"session","message":{"type":"daemon.get_status.response","payload":{"requestId":"dc65a2a8-...","serverId":"7ebc3f23-...","version":"0.1.0","pid":40612,"nodePath":"H:\\GitHub Projects\\paseo-rustico\\target\\debug\\paseo.exe","startedAt":"2026-11-28T03:12:28.4566746Z","listen":"127.0.0.1:16870","providers":[]}}}
{"type":"session","message":{"type":"get_daemon_config_response","payload":{"requestId":"057614a9-...","config":{"relay":{"enabled":false,"requireProtectedSecurity":false,"endpoint":null,"publicEndpoint":null,"useTls":false,"publicUseTls":false},"mcp":{"enabled":false,"injectIntoAgents":false},"providers":{},"browserTools":{"enabled":false},"metadataGeneration":{"providers":[]},"autoArchiveAfterMerge":false,"enableTerminalAgentHooks":false,"appendSystemPrompt":""}}}}
```

M2 verdict: the three responses validate client-side (`getDaemonStatus()`, `getDaemonConfig()`
and `listTerminals()` all parsed), `daemonStatusRpc` is backed by a working RPC, and the M0/M1
acceptance results are unchanged.

Advisories this milestone leaves behind: `get_daemon_config` reports the config file's desired
state, but hostnames, CORS and relay policy are not enforced by this daemon and `trustedProxies`
is not reported; `mcp`, `browserTools` and `metadataGeneration` are reported as disabled because
the Rust config does not model them; `daemon restart`/`daemon update` now pass the status gate
and fail later on `restart_server_request`/`daemon.update.request`, which remain unimplemented.

### 8.9 M3.1 real workspace directory

M3.1 of `guidelines/34` is implemented on `rust-rewrite` at `7b92cbbb3`, 84 tests green. It
replaces the empty entry list recorded in 8.1 with the persisted registry, so `emptyProjects` is
a real filter instead of "every loaded project". Nothing else in the directory moved: no agent
snapshots, no timelines, no `agent_update`, no checkout or diff, no create/archive, no events and
no `directorySync` cursors.

#### What is served now

`fetch_workspaces_response.payload.entries` carries one
`paseo_proto::workspaces::WorkspaceDescriptor` per visible workspace.
`WorkspaceDescriptor::from_record` builds it from a `paseo_model::workspace::Workspace` — upstream
`PersistedWorkspaceRecord` — plus the `paseo_proto::project::ProjectDescriptor` that
`project.list.response` already emits. The file is `<home>/projects/workspaces.json`, resolved by
`PaseoHome::workspaces_path` (`crates/paseo-store/src/home.rs:111-113`), read once at boot by
`paseo-daemon/src/server.rs::load_workspaces` (`:120-136`) and filtered and serialized per request
by `paseo-daemon/src/ws.rs::workspaces_response` (`:411-468`). `emptyProjects` keeps the T0.2
project descriptor documented in 8.1.

Upstream authority for the bytes: `PersistedWorkspaceRecordSchema`
(`packages/server/src/server/workspace-registry.ts:52-117`), the registry as a bare array parsed
with `z.array(this.schema)` (`:310-325`), the path
(`packages/server/src/server/bootstrap.ts:948`), and `WorkspaceDescriptorPayloadSchema`
(`packages/protocol/src/messages.ts:4561-4700`). Both load rules follow upstream's `load()`: a
missing file is an empty list, not an error, and a file that does not parse logs a warning and
loads nothing (`:310-325` logs every non-`ENOENT` failure and leaves the cache empty).

#### The visible set

| Rule | Upstream |
| --- | --- |
| A record with `archivedAt` set is not an entry | `activeWorkspaceRecords` drops it (`workspace-directory.ts:170-172`) |
| A workspace whose project is archived is not an entry | archived project ids are collected first and filtered out (`workspace-directory.ts:168-171`) |
| A `background` record is hidden unless the request asks for it | `filter?.includeBackground !== true` (`workspace-directory.ts:642`), with the same condition in `listEmptyProjects` (`:586`) |
| An archived project never appears in `emptyProjects` | `!project.archivedAt` (`workspace-directory.ts:584-592`) |
| `emptyProjects` is the projects with no visible active workspace | it is derived from the same filtered set, so a project whose only workspace is archived or background reads as empty (`:579-592`) |

A workspace whose `projectId` matches no loaded project is skipped as well, because the entry
needs the project descriptor. Upstream cannot reach that state, since it loads both registries
together; this daemon loads them together too, so the branch only matters for a half-written home.

#### Mapping decisions

| Wire field | Value |
| --- | --- |
| `id`, `projectId` | `workspaceId` and `projectId`, copied as opaque ids |
| `name` | `title ?? displayName` |
| `title` | the raw override, `null` when the name is derived |
| `projectDisplayName`, `projectCustomName`, `projectCustomIconRevision`, `projectRootPath`, `projectKind` | from the resolved project descriptor |
| `workspaceKind` | the persisted `kind` (`directory`, `local_checkout`, `worktree`); `checkout` is never emitted |
| `workspaceDirectory` | the record's `cwd`; the client defaults a missing value to the project root (`messages.ts:4640`), so a worktree must carry its own directory |
| `status` | `done`: with no agent store there is no other bucket to produce |
| `activityAt` | the record's `updatedAt`; the last change is the only activity time the registry holds |
| `statusEnteredAt` | `null`: no bucket transition has been observed |
| `scripts` | `[]` |
| `createdAt`, `pinnedAt`, `labels` | copied from the record; an empty `labels` is omitted from the frame |

`gitRuntime` and `githubRuntime` are omitted. Both block schemas end in `.optional().nullable()`
(`messages.ts:4496-4514` and `:4515-4559`), `FetchWorkspacesResponseMessageSchema.safeParse` on a
descriptor carrying neither returns `success: true` against the built
`@getpaseo/protocol/messages`, and the real client parsed a served entry with no validation error.

#### Commits

| Unit | Commit | Subject |
| --- | --- | --- |
| T3.1 | `1d666ac03` | `fix(store): read the upstream workspace registry shape` |
| T3.2 | `6d2b5cd2c` | `feat(daemon): serve workspace entries from the registry` |
| T3.5 | `7c5d2d348` | `fix(daemon): apply the workspace directory's archive and background filters` |
| T3.6 | `7b92cbbb3` | `fix(daemon): keep archived projects out of project.list` |

Their tests are
`tests/directory.rs::fetch_workspaces_request_serves_active_workspaces_and_filters_empty_projects`
and `::include_background_lists_background_workspaces_only_on_request`, plus the
`paseo-proto` unit tests that pin the descriptor mapping.

#### Flags

`features` is still `projectList`, `workspaceMultiplicity` and `daemonStatusRpc`, plus the
conditional `relayProtectedSecurity` when `relay.require_protected_security` is set
(`crates/paseo-daemon/src/state.rs:84-90`). M3.1 claims nothing new: `directorySync`,
`workspaceLabels`, `workspacePinning` and `backgroundWorkspaces` stay unclaimed. The background
filter is applied *because* `backgroundWorkspaces` is off and the client sends no
`includeBackground` without it: asking for one throws "Update the host to use background
workspaces." unless the flag is true (`packages/client/src/daemon-client.ts:3499-3503`), so a
normal client frame never carries the field. The request field is still parsed
(`FetchWorkspacesRequest::include_background`) and honoured for a hand-written frame.

#### Open advisories

1. `emptyProjects` is recomputed on every page. There is no pagination: `pageInfo` is always the
   empty page (`nextCursor` and `prevCursor` null, `hasMore` false), so every request carries the
   whole directory and the whole empty set.
2. One unparseable record empties the whole registry. The loader parses the file into
   `Vec<Workspace>` in a single call, so one bad element logs a warning and leaves every
   workspace out; upstream fails the same way, which makes this a shared limitation rather than a
   new divergence.
3. The sort can differ from upstream's pager. Entries sort by `name.to_lowercase()` and empty
   projects by `project_display_name.to_lowercase()`, while upstream orders with its own
   comparator and pages through it, so a non-ASCII name can land in a different position.
4. `activityAt` is only `updatedAt`. A real activity time and a real status bucket both need the
   agent store, so a workspace with a running agent still reads `done` with the last change as its
   activity.

#### Acceptance (observed)

Full probe against a home with one project and one active workspace: `paseo project ls` exited 0,
`paseo daemon status` exited 0, and the probe exited 0 with `OK` for `project.list`,
`fetch_agents`, `fetch_workspaces`, `get_daemon_config` and `list_terminals`, and a single
`unsupported_request` for `get_providers_snapshot`. The real client returned the entry from
`fetchWorkspaces()` with `id`, `projectId`, `projectDisplayName`, `projectRootPath`,
`projectKind`, `workspaceKind`, `name`, `title:null`, `status:"done"`, `statusEnteredAt:null`,
`activityAt` and `scripts:[]`; `emptyProjects` was `[]`. A second home whose only workspace was
archived put that project in `emptyProjects` and left `entries` empty. No client-side validation
error appeared in any log.

Focused recheck for the T3.5 filters, on a home with three projects and five workspaces
(`prj_a` with an active checkout, a background worktree and a worktree; `prj_b` with only an
archived workspace; `prj_c` archived with an active workspace):

```text
DEFAULT_IDS   ["ws_a_worktree","ws_a_checkout"]
DEFAULT_EMPTY ["prj_b"]
DEFAULT_ENTRY {"id":"ws_a_worktree","workspaceKind":"worktree","workspaceDirectory":"H:/GitHub Projects/paseo-rustico/.worktrees/feature","name":"feature","status":"done"}
WITH_BACKGROUND_IDS ["ws_a_background","ws_a_worktree","ws_a_checkout"]   # raw frame with includeBackground:true
```

`prj_c` and its active workspace never appeared, `prj_b` was the only project parent, and the
worktree reported its own directory instead of the project root. A normal client cannot send
`includeBackground` because `backgroundWorkspaces` is unclaimed; the raw frame and the protocol
package validated both responses.

The same recheck caught that `project.list.response` was still listing archived projects. T3.6
fixed it with a RED test (two entries where one was expected) and the `archived_at.is_none()`
filter; `project ls` now returns only `prj_parity0001`.

`cargo test --workspace --locked` passes 84 tests (78 at `9ffc43b64`); `cargo clippy --workspace
--all-targets --locked -- -D warnings` is clean on a fresh target directory and `cargo fmt --all
-- --check` is clean.

### 8.10 M3.2 real agent directory

M3.2 of `guidelines/34` is implemented on `rust-rewrite` at `4180952bf`, 91 tests green. It
replaces the empty `fetch_agents_response.entries` recorded in 8.1 with the persisted agents
store, and derives a workspace's status bucket from the agents it holds, so a workspace can leave
the `done` that 8.9 reported. Timelines, `agent_stream`, `agent_update`,
`create_agent_request`, `send_agent_message_request`, provider registration and
`agent_permissions` remain unimplemented.

#### Storage

One JSON file per agent, at `<home>/agents/<cwd-derived-dir>/<id>.json`, plus the legacy flat
`<home>/agents/<id>.json` older builds wrote. Upstream authority: `RAW_STORED_AGENT_SCHEMA`
(`packages/server/src/server/agent/agent-storage.ts:54-94`); `scanDisk()` reads the root
`*.json` files and one level of project directories (`:480-518`); the record path is the
cwd-derived directory plus `<id>.json` (`:541-544`, directory name from
`projectDirNameFromCwd`, `:591-602`); the store root is `path.join(paseoHome, "agents")`
(`config.ts:636`). A missing directory is an empty store (`:483-489`), and an unreadable or
invalid file is logged and skipped (`:530-539`).

`paseo_model::agent::StoredAgent` mirrors that schema field for field, including the
`lastStatus` default of `closed` (`crates/paseo-model/src/agent.rs:96-182`).
`PaseoHome::agents_path` resolves the root (`crates/paseo-store/src/home.rs:117-119`);
`paseo-daemon/src/server.rs::load_agents` reads it once at boot (`:140-170`) with the same
two-level walk over the root files and one level of directories, and `load_agent_file`
(`:172-186`) is where an unreadable or invalid record becomes a warning. Nothing writes: the
store is read-only in this phase, and the cwd-derived directory name is upstream's rule that this
daemon never recomputes.

#### The entry shape

Each `entries` element is `{agent, project}`: `AgentSnapshotPayloadSchema`
(`messages.ts:946-989`) and `ProjectPlacementPayloadSchema` (`:4456-4461`), assembled the way
`buildStoredAgentPayload` does it (`agent-projections.ts:273-337`). Every required key of the
snapshot is written, plus the optional ones the stored record can answer; the live-only blocks
(`features`, `options`, `controls`, `runtimeInfo`, `backgroundWork`, `activeTurn`,
`sessionMetrics`, `lastUsage`, `providerUnavailable`) are omitted.

| Wire field | Value |
| --- | --- |
| `id`, `provider`, `cwd` | copied from the record |
| `workspaceId` | copied, omitted when the record has none |
| `model`, `thinkingOptionId` | `config.model` and `config.thinkingOptionId` |
| `createdAt` | the record's `createdAt` |
| `updatedAt` | `max(updatedAt, lastActivityAt)` |
| `lastUserMessageAt`, `title` | copied; `null` when absent |
| `status` | the persisted `lastStatus` — last known, not live |
| `capabilities` | the hardcoded nine-flag block: streaming false, session persistence true, dynamic modes false, MCP servers false, reasoning stream false, tool invocations true, and the three rewind flags false (`agent-projections.ts:279-289`) |
| `currentModeId` | `lastModeId`, `null` when absent |
| `availableModes`, `pendingPermissions` | `[]` |
| `persistence` | `{provider, sessionId}` from the record's handle; `null` when the record has none |
| `requiresAttention`, `attentionReason`, `attentionTimestamp`, `archivedAt`, `internal`, `background` | copied |
| `labels`, `metadata` | copied; `labels` serializes as `{}` when the record has none |
| `projectKey` | `projectId` |
| `projectName` | `customName ?? displayName` |
| `workspaceName` | `title ?? displayName` |
| `checkout` | `cwd` from the workspace; `isGit` from the project kind; `currentBranch` from the workspace branch only for a git project; `isPaseoOwnedWorktree` true only when git and the workspace is Paseo-owned; `mainRepoRoot` `workspace.mainRepoRoot ?? project.rootPath` only for an owned worktree; `remoteUrl` null because it is not persisted |

`paseo_proto::agents::{AgentSnapshot, AgentCapabilities, ProjectPlacement, CheckoutLite,
AgentDirectoryEntry}` are these shapes, and `AgentCapabilities::stored()` is the constant block
(`crates/paseo-proto/src/agents.rs:80-228`); `ws.rs::agent_snapshot` (`:486-519`) and
`ws.rs::project_placement` (`:522-559`) build them. One `CheckoutLite` struct satisfies
upstream's three-variant checkout union (`messages.ts:4405-4454`) by writing the inapplicable
fields as `null`; `worktreeRoot` is omitted and the client defaults it to `cwd`
(`:4430-4447`).

#### Visibility and order

| Rule | Upstream |
| --- | --- |
| An `internal` agent is never listed | `if (agent.internal) return false` (`agent/directory.ts:163`) |
| An archived agent is never listed | `filter?.includeArchived || !agent.archivedAt` (`:135`), and the directory read passes no `includeArchived` |
| Background is effective: the agent's flag or its workspace's flag | background workspace ids are collected first (`:126-131`), then `admits` decides (`:158-165`) |
| Background is hidden unless the request asks for it | `const visibility = filter?.includeBackground ?? false` (`:110`), from `includeBackground` or `filter.includeBackground` (`session.ts:7046-7048`) |
| An agent without a resolvable workspace and project is dropped | an entry is built only when the placement resolves (`session.ts:6180-6189`) |
| Newest first | the default sort is `updated_at` descending (`session.ts:6316`); the daemon sorts by `updatedAt` descending and breaks ties by `id` ascending (`ws.rs:466-472`) |
| `page.limit` | the daemon defaults to 200 and caps at 200 (`ws.rs:430-435`); upstream only defaults to 200 (`session.ts:6284`). `hasMore` reports whether more entries existed than the limit, as upstream computes it (`:6294-6299`) |
| Cursors | always `null`; `pageInfo` is `{nextCursor:null, prevCursor:null, hasMore}` |

#### Workspace bucket

`workspaces_response` hands each workspace's stored agents to `derive_workspace_status`
(`crates/paseo-daemon/src/ws.rs:565-614`). Agents flagged `background`, agents flagged
`internal` and archived agents are dropped first (`:566-570`), so they never move a status;
the remaining agents pick the first non-empty bucket in upstream priority
`needs_input > failed > running > attention > done` (`agent-state-bucket.ts:23-51`,
`deriveAgentStateBucket` at `:37-51`):

| Bucket | Condition |
| --- | --- |
| `needs_input` | `attentionReason == permission` |
| `failed` | `requiresAttention` and `attentionReason == error` |
| `running` | `lastStatus == running` |
| `attention` | `requiresAttention` |
| `done` | no other bucket applies |

`statusEnteredAt` is the newest projected time among the winning bucket's agents — the
`attentionTimestamp` when one is set, otherwise the projected `updatedAt` (`ws.rs:627-637`),
the same pair upstream reads in `findNewestTimestampInBucket`
(`workspace-directory.ts:534-567`). A `done` bucket carries `null`.

`activityAt` is `null`, matching the current upstream descriptor (`session.ts:6392`). The 8.9
row that read `activityAt` as the record's `updatedAt` was wrong and T4.3 corrected it
(`crates/paseo-proto/src/workspaces.rs:137-141`, pinned by the `activity_at == None` assertion at
`:333`).

#### Commits

| Unit | Commit | Subject |
| --- | --- | --- |
| T4.1 | `24f2c6afd` | `fix(store): read the persisted agents store` |
| T4.2 | `a73526bcc` | `feat(daemon): serve agent directory entries` |
| T4.3 | `10511585d` | `feat(daemon): derive the workspace bucket from its agents` |
| T4.6 | `4180952bf` | `fix(daemon): honour effective background and keep internal agents out of buckets` |

The tests are `tests/agents.rs::fetch_agents_request_serves_the_stored_directory`,
`::include_background_lists_background_agents`, `::page_limit_reports_more_entries` and
`tests/workspace_status.rs::workspace_status_is_derived_from_agent_buckets`.
`cargo test --workspace --locked` passes 91 tests.

#### Flags

`features` is unchanged: `projectList`, `workspaceMultiplicity` and `daemonStatusRpc`, plus
the conditional `relayProtectedSecurity` (`crates/paseo-daemon/src/state.rs:86-95`).
`backgroundAgents`, `backgroundWorkspaces`, `directorySync`, `ownedSubscriptions` and
`explicitEventSubscriptions` stay unclaimed. A normal client therefore never sends
`includeBackground` for agents; the field is still parsed
(`FetchAgentsRequest::include_background`) and honoured for a hand-written frame. Serving
`includeBackground` is not the same as claiming the flag, exactly as in 8.9.

#### Open advisories

1. There is no provider-availability filter. Upstream drops a stored record whose provider is not
   valid or not visible (`agent/directory.ts:142-154`), and marks an unavailable one with
   `providerUnavailable` (`agent-projections.ts:297` and `:335`). This daemon has no provider registry,
   so every persisted record is listed. Recorded decision, not a shape error.
2. There is no cursor pagination. `page.limit` defaults to and is capped at 200, `hasMore` comes
   from the filtered length, and `nextCursor`/`prevCursor` stay `null`.
3. A workspace seen for the first time in `done` sends `statusEnteredAt: null`. Upstream sends the
   workspace `createdAt` and then tracks bucket history (`workspace-directory.ts:487-499`); a
   stateless daemon cannot reproduce the transition history.
4. Timestamps are compared as RFC-3339 strings, which is only correct while every record shares the
   `Z` offset. Upstream parses them before taking the maximum.
5. Workspace buckets ignore terminal activity and provider subagents, which upstream contributes
   (`workspace-directory.ts:420-450`).
6. `page.limit: 0` is accepted and yields an empty page with `hasMore: true`; upstream's schema
   requires a positive integer, so a client never sends it.
7. `agent_update` is pushed, fed by a poll. A 1 s poller re-reads the agent store and announces
   each changed record; a socket that sent a subscribing `fetch_agents_request` receives
   `upsert` (listed) or `remove` (it stopped being listed; never for an agent it was not shown).
   The payload omits the optional `generation`/`seq` because there is no change log to resume
   from (`messages.ts:4643-4662`). A record that fails to parse never counts as a deletion. A
   socket that falls 256 events behind misses events until it reconnects. Workspace and project
   changes are not polled, and T1.3 (`session.events.set_subscription`) stays deferred.

#### Acceptance (observed)

Full probe on a home with one project, one active workspace and three agent records: `paseo project
ls` and `paseo daemon status` exited 0; the probe exited 0 with `OK` for project, agents,
workspaces, terminals and config, and the single `unsupported_request` stayed on
`get_providers_snapshot`. The real client returned one parsed agent:

```text
AGENT {"id":"agt_running","provider":"claude","status":"running","updatedAt":"2026-11-27T12:00:00Z",
       "model":"claude-sonnet-4-5","title":"Fix login","labels":{"team":"core"},
       "availableModes":[],"pendingPermissions":[],"persistence":{"provider":"claude","sessionId":"sess-parity"},
       "lastUserMessageAt":null,"currentModeId":"default"}
PLACEMENT {"projectKey":"prj_parity0001","projectName":"paseo-rustico","workspaceName":"paseo-rustico",
           "checkout":{"cwd":"H:/GitHub Projects/paseo-rustico","isGit":true,"currentBranch":"rust-rewrite",
           "remoteUrl":null,"isPaseoOwnedWorktree":false,"mainRepoRoot":null}}
WS {"id":"ws_parity0001","status":"running","statusEnteredAt":"2026-11-27T09:00:00Z","activityAt":null}
```

`worktreeRoot` and `archivingAt` appear only because the client's own transform fills them. The
internal and archived agents were absent, no `unsupported_request` answered `fetch_agents_request`,
and no frame produced a client-side validation error.

Focused recheck after `4180952bf`, on a home with a plain workspace, a background workspace and an
unread-error workspace:

```text
DEFAULT_AGENT_IDS ["agt_error","agt_visible"]
WITH_BACKGROUND_IDS ["agt_error","agt_bg_workspace","agt_visible"]
WS ws_main  {"status":"done","statusEnteredAt":null}
WS ws_error {"status":"failed","statusEnteredAt":"2026-11-27T12:00:00Z","activityAt":null}
```

An agent whose own flag is false but whose workspace is background is hidden by default and listed
with `includeBackground: true` (response schema-valid); a running internal agent leaves its
workspace `done`; and `statusEnteredAt` follows the projected `updatedAt` (12:00, not the record's
09:00). M0-M3.1 results were unchanged and `features` still carries only the three claimed flags.

`cargo test --workspace --locked` passes 91 tests; `cargo clippy --workspace --all-targets --locked
-- -D warnings` is clean on a fresh target and `cargo fmt --all -- --check` is clean.

### M3.3 Agent screen plumbing (observed in code, not yet against the real app)

| Message | Behaviour |
| --- | --- |
| `fetch_agent_request` | Full id, else unique id prefix, else unique exact title; ambiguous or missing answers `agent: null, error: null`. Archived and background agents are returned. |
| `agent.timeline.set_subscription.request` | Echoes `agentIds` and `requestId` only. No `timelines`/`agents`, so `timelineFreshnessCheck` stays unclaimed. |
| `fetch_agent_timeline_request` | Empty valid page with a per-process `epoch`; a cursor from another epoch gives `staleCursor` and `reset`. An unknown agent gets the upstream failure shape (`epoch: ""`, window `0/0/0`, `error` set). |

Upstream keeps no timeline file: it rebuilds the timeline from the provider's own session history,
located through the agent's `persistence` handle (`agent-manager.ts:5308-5351`; for Claude
`providers/claude/agent.ts:2932-2955`).

### M3.4 Claude history in the timeline (`odd/tasks/client-parity-m3-claude-history.md`)

For an agent whose provider is `claude`, `fetch_agent_timeline_request` now serves the real
conversation from `<configDir>/projects/<cwd with every non-alphanumeric as "-">/<sessionId>.jsonl`
(`CLAUDE_CONFIG_DIR`, else `~/.claude`). Only `user`, `assistant` and `compact_boundary` records
convert; tool calls pair with their results and collapse into one entry; paging follows upstream's
`selectPage`. The daemon never runs `claude` and uses no SDK or credentials.

Advisories:

1. Other providers, an agent without a session id and a missing transcript open empty.
2. Not converted: images, sub-agent and workflow replay, `TaskCreate`/`TaskUpdate` todos, `error`
   and `plugin` items, `permission` prompts. `ExitPlanMode` stays an `unknown` tool call.
3. There is no `turnId`, so a turn runs from one user message to the next.
4. `agent_stream` is still not pushed, so a running agent's conversation does not move until the
   next fetch. `wholeTurnTimeline` is unclaimed, so the app does not ask for whole turns.
5. An empty timeline answers `hasOlder`/`hasNewer` false for every direction.
6. Verified with tests and a robustness run over local transcripts, not against the real app.

#### Acceptance M3.4 (observed with the real client library)

Probes `parity-probe-timeline.mjs` and `parity-probe-paging.mjs` (kept in the upstream checkout next
to the earlier probes) drove `@getpaseo/client`, which validates every response with the app's own
Zod schemas, against the Rust daemon on a scratch home. The Claude config directory held two real
transcripts copied from this machine (770 KB and 3.4 MB). Every step passed:

- `fetchAgent` by id and by unique prefix; an unknown id resolved to `null`.
- `observeTimeline` resolved `ready`; `fetchAgentTimeline` answered tail, `before`, `after` and a
  stale-epoch reset; an unknown agent rejected with `Agent not found`.
- The small session gave 8 entries (user, reasoning, five tool calls, assistant) in 14 ms. The
  3.4 MB session gave a 40-entry tail in 35 ms and 2 ms once cached.
- Walking the large session backwards in pages of 40 took 4 pages and 156 entries with no
  duplicates, equal to a single `limit: 0` fetch; walking it forwards from sequence 0 gave the same
  156. Kinds: 32 user, 55 assistant, 62 shell and 6 unknown tool calls, 1 reasoning.

Not exercised: the Expo app's own screens (only the client library the app uses), `agent_stream`,
and a transcript that grows while an agent runs.

### M3.5 agent_stream from transcript growth (`odd/tasks/client-parity-m3-agent-stream.md`)

A socket that subscribed with `agent.timeline.set_subscription.request` receives, about once a
second, one `agent_stream` timeline event per row Claude Code appended to a watched agent's
transcript since the socket subscribed (history is fetched, never replayed). `seq` is the row's
source sequence, the same numbering `fetch_agent_timeline` uses, and `epoch` is the agent's
timeline epoch. When a transcript stops being an extension of what was read (shorter, or the row at
the old end changed) the agent gets a new epoch and the socket one `agent.timeline.replacement`.

Finding: the client library sends the subscription request only to a daemon that claims
`selectiveAgentTimeline` (`packages/client/src/connection/legacy.ts:119-121`); otherwise it sends
nothing and expects every agent's stream to be pushed. The flag is claimed now and pinned by
`tests/features.rs` together with the two timeline flags that stay off.

Observed with the real client: four appended rows arrived as `agent_stream` with seq 31-34, in the
fetch's epoch, and the earlier probes still passed (paging 156 entries, forward catch-up equal).

Advisories:

1. No `turn_started`, `turn_completed`, `permission_*`, `attention_required` or `agent_status`:
   nothing here runs an agent, so a watched agent's status in the sidebar does not change.
2. The stream is polled once a second; a deleted transcript keeps the socket's position and does
   not announce anything.
3. The client's own live-row rules decide what it shows: a row whose `seq` is not `endSeq + 1`
   triggers its catch-up fetch, which this daemon answers from the same rows.

### M4 Launching Claude Code (`odd/tasks/client-parity-m4-claude-runner.md`)

The daemon now creates Claude agents, runs their turns and cancels them by launching the user's own
`claude` executable (`PATH`, or `PASEO_CLAUDE_BINARY`). No SDK, no API client and no credentials
are involved on this side: Claude Code authenticates itself. One process runs per turn:
`claude --output-format=stream-json --verbose --input-format=stream-json
--permission-mode=<mode> [--model=<id>] [--resume=<sessionId>]` in the agent's `cwd`, the prompt as
one `user` JSON line on stdin, stdin closed after the `result` line. `system/init` gives the
session id, stored in the record's `persistence` for the next `--resume`. The conversation reaches
the app through the transcript Claude Code writes (M3.4, M3.5); this layer adds the record, the
status (`running` with `activeTurn`, then `idle` or `error`), the turn events and the answers.

Messages served: `get_providers_snapshot_request` (claims `providersSnapshot`; Claude is `ready`
only when the executable is found, with the four permission modes and the model catalog),
`create_agent_request` (legacy path: `agent_created` / `agent_create_failed`), 
`send_agent_message_request` (one id runs once; `activeTurnBehavior: interrupt` cancels first) and
`cancel_agent_request`.

Safety choices. Upstream always passes `--allow-dangerously-skip-permissions` so a mode can be
switched later; this daemon passes it, and the bypass mode itself, only for an agent created in
`bypassPermissions`. It does not pass `--permission-prompt-tool=stdio`, so in the other modes a
tool that needs permission is denied by Claude Code and the model sees the denial.

Observed with the real client library against the fake `claude`: `getProvidersSnapshot` listed
`claude:ready`; `createAgent` with a prompt answered `running` with an `activeTurn`, then `idle`
with a stored session; the timeline showed the user and assistant rows; `sendAgentMessage` resumed
the session and the stream carried `turn_started`, `turn_completed` and the four new timeline rows;
`cancelAgent` ended a slow turn as `turn_canceled`; a missing workspace was rejected with the
daemon's message. The tests (14 in `tests/claude_runner.rs`, 4 in `tests/providers.rs`) use the
fake; the real `claude` has not been run by this daemon.

Advisories:

1. No permission prompts: `agent_permission_request`/`response`/`resolved` and
   `--permission-prompt-tool=stdio` are the next unit. Until then only `bypassPermissions` and
   `acceptEdits` can do much, and `default` denies every tool that asks.
2. Not served: `set_agent_mode`/`set_agent_model`, archive, delete, images, attachments,
   worktrees, `agent.create.request` (`creationLifecycle` stays unclaimed), other providers.
3. The thinking option is stored but not passed; `--model` is passed as given.
4. A daemon restart leaves a stored `running` status as it is: nothing resumes or settles a turn
   that was in flight.
5. The timeline `user_message` comes from the transcript and carries no `clientMessageId`, so the
   app may show its optimistic message and the real one until it learns to reconcile them. Not
   checked against the app's screens.
6. No `agent_status`, no `agent_attention_required` broadcast and no `turn_*` usage or metrics.
7. A turn that crashes before `system/init` leaves no session; the next turn starts a new one.

#### Acceptance M4 with the real `claude` (2026-11-28)

The daemon ran against Claude Code 2.1.332 (the user's own install and sign-in) through the real
client library, in a scratch home and a scratch working directory, in the `default` mode:

- `getProvidersSnapshot` reported `claude:ready`; `createAgent` with `Reply with exactly one word:
  pong` answered `running`, and 8.7 s later the agent was `idle` with a stored session and the
  timeline held the user row and `pong`.
- A second message resumed the session: asked which word it had been told to reply with, the
  model answered `pong`. A third turn (a long count) was cancelled while running: the agent went
  `idle` with `activeTurn: null`, the daemon logged nothing, and no `claude` process was left
  behind (14 before, 14 after, compared by process id).
- The flags in the argument vector were accepted as written (`--output-format=stream-json
  --verbose --input-format=stream-json --permission-mode=default [--resume=<id>]`, no `--print`).
- The model catalog was run once per id. `claude-sonnet-5-5` and `claude-opus-5-5` answered. The
  account had no credits left for `claude-fable-5-2`: the turn failed and the daemon stored
  Claude Code's own message in `lastError`. The catalog's `claude-haiku-5-5` is rejected by the
  CLI ("may not exist or you may not have access"), as is the `haiku` alias, which resolves to the
  same id; `claude-haiku-4-5` answers. The catalog now lists `claude-haiku-4-5`.

Advisories:

1. The model catalog is static. An id the signed-in account cannot use fails at the first turn,
   with Claude Code's message, rather than being hidden from the composer.
2. The daemon must not be started from inside a Claude Code session: its `CLAUDE_CODE_*`
   variables (a messaging socket and token among them) would pass to every turn. The probe
   started it with every `CLAUDE*` variable removed. The daemon itself clears only
   `CLAUDE_CODE_ENTRYPOINT`; scrubbing the rest is a decision for the supervisor that starts it.
3. The sessions of the run are left in the user's Claude directory
   (`~/.claude/projects/C--Users-Baltasar-AppData-Local-Temp-paseo-real-test-cwd`), because the
   sign-in lives there and a scratch `CLAUDE_CONFIG_DIR` would not be signed in.
4. Claude Code prints its own warnings and hook failures on stderr; the daemon keeps only the tail
   of stderr and shows it only when the process dies without a result.

### M5 Tool permission prompts (`odd/tasks/client-parity-m5-permissions.md`)

Claude Code is launched with `--permission-prompt-tool=stdio` in every mode except
`bypassPermissions`. A tool that needs permission makes it send a `can_use_tool` control request
on stdout; the daemon keeps it as a pending question on the agent, tells every connected socket
with `agent_permission_request` (upstream's legacy feed has no subscription) and the sockets
watching the agent's timeline with an `agent_stream` `permission_requested`, and writes the app's
`agent_permission_response` back as a `control_response`. The agent stays `running` with
`pendingPermissions` and `requiresAttention` (`permission`) on every snapshot until it is answered.

Wire, captured against the real CLI (2.1.332): request
`{"type":"control_request","request_id","request":{"subtype":"can_use_tool","tool_name",
"display_name","input","description","permission_suggestions":[{"type":"setMode","mode":
"acceptEdits","destination":"session"}],"tool_use_id"}}`; answer `{"type":"control_response",
"response":{"subtype":"success","request_id","response":{"behavior":"allow","updatedInput":{...}}}}`
or `{"behavior":"deny","message","interrupt"}`. An allow carries the app's `updatedInput` or, when
it has none, the original input, and `updatedPermissions` when sent. A simple `echo` in `default`
asks nothing: only the tools that need permission do.

The app's `agent_permission_response` carries the permission id as its `requestId`, not a
correlation id: the daemon answers it with `agent_permission_resolved`, which the client waits for
(`respondToPermissionAndWait`, 15 s). A second answer to the same question is ignored. Questions
still pending when a turn ends (or that Claude Code withdraws with `control_cancel_request`) are
resolved as a deny with `Permission request canceled`.

Observed with the real client library and the real `claude`, in `default`:

- The app's own event feed is `observeEvents([...,"agent_permission_request",
  "agent_permission_resolved"])` (`session-context.tsx:379`); `client.on` does not receive them.
  A probe that used `client.on` waited in vain while the daemon already held the question, which
  `fetchAgent` showed as `running`, `pendingPermissions: 1`, attention `permission`.
- A `Write` was held; `respondToPermissionAndWait` allow resolved and the file existed afterwards.
- A second agent was denied: no file, and the model answered that the write was refused.
- A third agent was cancelled while the question was open: the question was withdrawn
  (`deny`, `Permission request canceled`), the agent went `idle` with no pending list, no file,
  and no `claude` process was left (14 before, 14 after).

Advisories:

1. `ExitPlanMode` and `AskUserQuestion` are refused on the spot with a message that says their
   screen is not served, so plan mode cannot be left through the app yet and the model cannot ask
   the user questions.
2. The `actions` of a request (the `plan` kind's buttons) are never sent; the `tool` kind needs
   none. The suggestions Claude Code offers are shown and handed back as `updatedPermissions`
   when the app accepts one, which is how "always allow" reaches Claude Code.
3. A daemon killed while a question is pending leaves the agent recorded as `running`: the same
   restart gap as before (M4 advisory 4), now also with a stuck question in the record's
   attention fields.
4. `agent_attention_required` is still not broadcast, so there is no desktop notification for a
   question; the agent row shows it through `requiresAttention`.
5. `set_agent_mode` is not served, so a mode cannot be changed from the app after creation, and
   with it the `acceptEdits` suggestion's `setMode` has no other effect than being handed back.

### M6 Agent config: mode and model (`odd/tasks/client-parity-m6-agent-config.md`)

`set_agent_mode_request` and `set_agent_model_request` are served. Each answers the shared
`AgentActionResponsePayloadSchema` envelope — `{requestId, agentId, accepted, error}` with `error`
written as `null` on success — and the optional `notice` is omitted, which the client reads as
`null`. The change is validated against the four modes this daemon offers, written to the
agent record under the same lock as every other write, and announced as an `agent_update` upsert
to every directory subscriber, the way upstream's `emitState` publishes it.

Finding that shaped the unit: the app reads the mode catalog from the **agent**, not from the
providers snapshot. `composer/agent-controls/mode-control.tsx` takes `availableModes` from the
agent in the store and returns no control at all while the list is empty, while
`composer/agent-controls/index.tsx` takes the models from the snapshot. So the model control
already worked and the mode control could not, even with the request served. Every Claude agent's
snapshot now carries the same four modes (`paseo-daemon/src/providers.rs::claude_modes`), one
source of truth for both catalogs; a provider this daemon cannot drive keeps an empty list.

A change applies from the next turn, not the running one. This daemon runs one `claude`
process per turn with `--permission-mode` and `--model` fixed at launch; upstream applies it to
its live session over the SDK control channel (`set_permission_mode`, `set_model`), which
would not be honoured here for `bypassPermissions` without `--allow-dangerously-skip-permissions`,
a flag this daemon passes only for an agent created in that mode (M4 S7). A running turn keeps
what it started with, which is the conservative direction: a switch away from
`bypassPermissions` cannot leave a turn with more permission than the record now says.

Model ids are not validated against the catalog, exactly as upstream does not validate them: an
id the signed-in account cannot use fails at the first turn, with Claude Code's own message. An
empty, whitespace-only or `null` model id clears it, and the next turn runs without `--model`.

| Unit | Commit | Subject |
| --- | --- | --- |
| T10.1 | `4bf22d928` | `feat(proto): model the agent mode and model config messages` |
| T10.2-T10.4 | `e6c3363fa` | `feat(daemon): serve set_agent_mode and set_agent_model` |

Tests: `tests/agent_config.rs` (7, with the fake `claude`), four in
`paseo-proto/src/agent_config.rs` for the wire shapes, and two unit tests for the model
normalisation. `cargo test --workspace` passes 193 tests; `cargo clippy --workspace
--all-targets` and `cargo fmt --check` are clean. One existing expectation changed:
`tests/agents.rs` asserted an empty `availableModes` for a stored agent.

Acceptance with the real client library (`parity-probe-config.mjs`, against the fake `claude`),
ten steps, all passing:

```text
AGENT  currentModeId "default"  modes ["plan","default","acceptEdits","bypassPermissions"]
OK setAgentMode resolves with no notice {"notice":null}
OK the snapshot carries the new mode "acceptEdits"
OK an unknown mode is rejected "Invalid mode 'definitely-not-a-mode' for Claude provider.
   Valid modes: plan, default, acceptEdits, bypassPermissions"
OK a rejected mode changes nothing
OK setAgentModel sets the model / a null model clears it
OK an unknown agent is rejected "Agent not found: agt_missing"
ARGS "args: --output-format=stream-json --verbose --input-format=stream-json
      --permission-mode=acceptEdits --permission-prompt-tool=stdio --model=claude-opus-5-5"
```

Advisories:

1. A turn already running keeps its mode and model. The app's control is live, so a change made
   mid-turn shows in the composer before it is in effect.
2. `set_agent_thinking_request`, `set_agent_feature_request` and `agent.config.apply.request` are not
   served, so the thinking level cannot be changed after creation and a profile cannot be applied
   in one bundle.
3. A rejected change sends no `activity_log` error frame (upstream sends one before the rejected
   answer). The app's toast still shows the error from the answer itself; the in-app activity log
   gets no entry.
4. The mode catalog has four ids; upstream's Claude catalog also lists `auto`, which this daemon
   does not offer because its runner has never launched the CLI in that mode.
5. `supportsDynamicModes` stays `false` on every snapshot, as the stored-record capability block
   has it. Nothing the app consults gates the mode control on it.
6. A change touches `updatedAt`, so the agent moves to the top of a directory sorted by last
   update, as upstream's `touchUpdatedAt` does.

### M7 Attention notifications and agent config (`odd/tasks/client-parity-m7-attention-and-config.md`)

`agent_attention_required` is broadcast, and `set_agent_thinking_request`,
`set_agent_feature_request` and `agent.config.apply.request` answer. 212 tests green (193 before,
19 new): `d0d267f07`, `f681db0c5`, `e72f545da`, `bd1ddeea7`, `124e19196`.

#### Attention

- Emitted at three transitions only: a turn that completes (`finished`), a turn that fails (`error`)
  and a tool-permission question (`permission`). A cancelled turn announces nothing, and a turn that
  a newer one replaced does not settle at all, so it announces nothing either (`runner.rs` compares
  `active_turn` before writing).
- It travels on the push feed, the same one `agent_permission_request` uses, so every socket sees it
  with no subscription of any kind. That is the point: the app has to learn about an agent it is not
  watching.
- `timestamp` is exactly the value written to `attentionTimestamp`, so the message and the snapshot
  agree on when it happened.
- `shouldNotify` is always `true`. Upstream elects a single client by presence and focus
  (`websocket-server.ts:3160-3163`, with `PRESENCE_THRESHOLD_MS = 180_000`); this daemon tracks
  neither, so naming a winner would be a guess. Each client applies its own gate instead
  (`packages/app/src/contexts/session-notifications.ts:122-140`: focused-and-visible, preferences,
  dedupe).
- `notification` is included only when the record has a `workspaceId`, because a client handed a
  payload without `data.workspaceId` discards it and builds its own
  (`session-notifications.ts:85-110`). Title and body are upstream's, per reason: `Agent needs
  permission` / `Agent needs attention` / `Agent finished`, with `Permission requested.` /
  `Encountered an error.` / `Finished working.` as the bodies.
- The push is unconditional, so any consumer that assumes "the next frame is the answer" has to skip
  it. Two test helpers in this repository did exactly that and now skip it; the real client
  correlates by `requestId` and is unaffected.

#### Thinking

- `set_agent_thinking_request` accepts the five advertised ids or `null`, persists
  `config.thinkingOptionId` in one write and answers through the shared payload. An unknown id
  answers `Invalid thinking option '<id>' for Claude provider. Valid options: low, medium, high,
  xhigh, max`.
- The level reaches the child process as `--effort=<id>`, and only when the record has one: without
  it Claude Code keeps its own default, which is what upstream does for a null id. Upstream never
  passes a flag for this at all — it drives the Claude Agent SDK with `options.thinking` and
  `options.effort` (`providers/claude/agent.ts:3970-3995`) — but a direct CLI process does have the
  flag, verified on the installed binary rather than assumed: `claude --version` reports `2.1.332`
  and `claude --help` documents `--effort <level>` with "(low, medium, high, xhigh, max)", the same
  five ids this daemon advertises.
- `AgentActionPayload` gained `notice`, skipped when absent, so the M6 answers keep their exact
  shape. A thinking change attaches upstream's `{"type":"warning","message":"Thinking level applies
  next turn"}` only while a turn is running, which is the only time there is something to warn
  about.

#### `set_agent_feature` answers a refusal

- Upstream reads a feature as a one-key options patch (`agent-config-session.ts:118`), and the only
  Claude ids are `fast_mode` and `ultracode` (`providers/claude/feature-definitions.ts:7-22`). Both
  reach the provider as SDK flag settings, `claude --help` on 2.1.332 has no flag for either, and
  this daemon projects no feature list for the app to toggle. A fresh process per turn cannot enact
  one, so the answer is `accepted: false` with `Feature '<id>' is not supported by this daemon`.
- Answering at all is worth it: the client matches the answer by `requestId`
  (`daemon-client.ts:4489-4514`), and a missing answer is a 60-second wait, which is exactly what an
  `unsupported_request` becomes.

#### `agent.config.apply`

- Served, and no flag is claimed: `agentConfigApply` stays off because the options patch is refused.
  The client library does not check that flag before sending — `applyAgentConfig` builds and sends the
  request, and it is the app's profile path that consults the flag — so the arm is reachable today
  and the probe exercised it. Not claiming it is still the honest choice: a claimed flag is a
  promise, and the options patch is not served.
- Model, then mode, then thinking, in upstream's order, inside one record write, returning the first
  notice — the thinking one, when the bundle carried a thinking option and a turn is running.
- The whole bundle is validated before anything is written, which is stricter than upstream on
  purpose: upstream is not a transaction and leaves its earlier steps applied
  (`agent-config-session.ts:163-168`). A refused bundle here leaves the record untouched.
- `options` and a non-empty `featureValues` are refused with `Provider options are not supported by
  this daemon`.

#### Probe evidence

The real client library drove `parity-probe-attention.mjs` (in the upstream checkout, alongside the
other probes) against a daemon started with the fake `claude`: seventeen steps passed. They cover the
three attention reasons end to end with their titles, bodies and `data` keys; the message arriving on
a socket that never subscribed to anything; the thinking level persisted, applied on the next turn's
argv as `--effort=high`, rejected when unknown, cleared to `null` and gone from the argv afterwards;
the feature refusal surfacing as a client error; and a whole bundle applying mode and thinking in one
request. The client parses every frame with its own Zod schemas, so a passed step is schema evidence,
not just a shape that happened to deserialize here.

Two probe assumptions had to be corrected while running it, and neither was a daemon defect: a
reading taken while the denied question was still settling the turn observed the next-turn notice
(it was right to send it), and the timeline keeps earlier turns, so waiting for "the last args line"
returned the previous one until the probe waited for a new entry.

#### Advisories

1. `clear_agent_attention` is not served: only a new turn clears the attention fields, so the app
   cannot dismiss the badge on demand. Upstream clears it per request (`messages.ts:3266`).
2. The attention body is upstream's fallback text, not its 220-character preview of the last
   assistant message (`agent-attention-notification.ts`, `NOTIFICATION_PREVIEW_LIMIT`).
3. `agent_status` has no producer here, and upstream has none either: `agent_state` is the live push
   there, and no client flag in this daemon gates an alternative.
4. `shouldNotify` is not elected per client, so with two clients open both can raise a notification
   where upstream raises one.
5. `set_agent_feature` refuses every feature. If `fast_mode` or `ultracode` ever becomes a CLI flag,
   the refusal has to become a real patch.

#### Corrections to earlier sections

- 8.3 lists `providersSnapshot` as unimplemented and unclaimed; `get_providers_snapshot_request` has
  been served since M4 and the flag is claimed (`crates/paseo-daemon/src/state.rs`).
- The `#### Flags` paragraphs of 8.9 (`:573`) and 8.10 (`:760`) each say the claimed set is
  `projectList`, `workspaceMultiplicity` and `daemonStatusRpc`. It is five today: those three plus
  `selectiveAgentTimeline` and `providersSnapshot`, with `relayProtectedSecurity` conditional.
  `tests/features.rs` pins them.
- The 8.10 introduction (`:640`) says `agent_update` remains unimplemented; the poller and its tests
  arrived in M3.3.
- M4 advisories 1 and 2 ("no permission prompts", "not served: `set_agent_mode`/`set_agent_model`")
  were delivered by M5 and M6; M4 advisory 6 ("no `agent_attention_required` broadcast") by this
  unit; M5 advisory 5 ("`set_agent_mode` is not served") by M6; and M4 advisory 3 ("the thinking
  option is stored but not passed") is closed here.

### M8 Archive and delete an agent (`odd/tasks/client-parity-m8-archive-and-delete.md`)

`archive_agent_request` and `delete_agent_request` are served, each answered with its notice.
232 tests green (212 before, 20 new): `e0322ab95`, `83e6d5fd2`, `87e031509`.

- Both requests carry a `requestId` and are answered directly with `agent_archived` /
  `agent_deleted`, which is a correlated reply and not a broadcast
  (`packages/server/src/server/session/owned-subscriptions/replies.ts:30-31`).
- Archive cancels a turn in flight, then writes the record once: `archivedAt` set to now unless the
  record already had one, `updatedAt` moved forward, `lastStatus` normalised to `idle` when it was
  `running` or `initializing`, and the three attention fields cleared. Upstream does the same
  (`agent-manager.ts:2588-2621`, `agent/agent-archive.ts:11-39`).
- `updatedAt` never moves backwards, because the app drops an update whose `updatedAt` is older than
  the one it holds (`packages/app/src/utils/agent-directory-update-policy.ts:1-27`). The comparison
  is the `YYYY-MM-DDTHH:MM:SS` prefix both writers emit, and a tie keeps the new value.
- The directory needed no new code: an archived agent was already invisible to
  `ws::directory_entry` (`ws.rs:766`), so writing and announcing the record produces the
  `agent_update` with `kind: "remove"` the app's active-scope subscription waits for. No tombstone
  and no sequence number were invented.
- Delete cancels the turn, then removes the agent through the existing `records::discard_agent`
  (which now reports whether it found one) and answers `agent_deleted`.
- Delete removes the record and nothing else. Upstream unlinks only the record paths for the id; the
  provider transcript lives under the provider's own state directory and neither implementation
  touches it, and this daemon does not own worktrees.
- Failures are `rpc_error` with `code: "handler_error"`, the request type and upstream's composition
  `Request failed: Agent not found: <id>`, because neither notice has a field for an error.
- One deliberate divergence: an unknown id is rejected, where upstream answers a delete with
  success (`session.ts:3884-3919` emits `agent_deleted` even when nothing was found). Every other
  per-agent request here answers `Agent not found: <id>`, and a silent success hides a mistyped id.
- Re-archiving also diverges from upstream's stored-only path, which returns the already-archived
  record untouched (`lifecycle-command.ts:229-231`): here `archivedAt` is preserved but `updatedAt`
  still moves forward, matching upstream's live path.

Advisories:

1. `close_items_request` is still unsupported, so the app's bulk close archives nothing and closes
   nothing while warning once (`screens/workspace/workspace-bulk-close.ts:150-157` calls it
   fire-and-forget behind a `.catch`). Serving it needs terminals, which this daemon does not have.
2. Archiving a parent agent does not cascade to the children the MCP `create_agent` tool registers
   under the `paseo.parent-agent-id` label (`agent-manager.ts:2526-2586`). This daemon creates no
   child agents, so there is nothing to cascade to; the rule is recorded rather than written blind.
3. Internal agents (`internal: true`) are archived upstream without ever being written to disk. This
   daemon never creates one and would write a record if it did.
4. There is no restore path: an archived agent can only be brought back by editing its record.
   Upstream restores through the manager, and the app exposes restore.
5. Archive emits no workspace directory update, because this daemon serves no workspace stream. The
   workspace bucket an archived agent leaves behind is only visible on the next fetch.
6. Nothing deletes an agent's provider transcript, in either implementation: the `~/.claude` files
   stay after a delete, and a later agent reusing the session id would find them.

#### Probe evidence

The real client library drove `parity-probe-lifecycle.mjs` (in the upstream checkout, alongside the
other probes) against a daemon started with the fake `claude`: sixteen steps passed, covering the
archive reply and the instant it writes, the agent leaving the directory, the archived snapshot
being idle and attention-free, re-archiving keeping the first instant, both refusals surfacing as
client errors with upstream's message, delete removing the agent from the directory and from
`fetchAgent`, a turn in flight stopping under an archive, and `close_items_request` failing fast as
`unsupported_request` instead of hanging.

### M9 Plan and question permissions (`odd/tasks/client-parity-m9-plan-and-question.md`)

`ExitPlanMode` and `AskUserQuestion` stop being refused: the app gets a `plan` or `question` request
it already knows how to render. 242 tests green (232 before): `6a04321e3`, `39bd7afb7`, `4ae679c24`,
`80196aade`.

#### Wire

- `kind` is now a closed enum with upstream's five members (`tool`, `plan`, `question`, `mode`,
  `other`), serialized lowercase. It used to be a free string hard-coded to `"tool"`.
- `PermissionRequest` gained `title` and `actions`, both omitted when absent, with
  `PermissionAction {id, label, behavior, variant?, intent?}` — the shape
  `messages.ts:576-582` declares, ids and all.

#### Plan

- Kind `plan`, no `title` (upstream sets none and the app synthesizes "Plan"), the CLI's
  `description`, `metadata.planText` from `input.plan`, and exactly two actions: `reject`
  (`deny`/`danger`/`dismiss`) and `implement` (`allow`/`primary`/`implement`).
- `implement_resume` is never offered. It targets `bypassPermissions` or `auto`, and a live change to
  either cannot be honoured by a process launched without `--dangerously-skip-permissions`.
- Approving moves the agent to `acceptEdits` twice over: the record takes the mode for the next turn,
  and the live process receives `control_request {subtype: "set_permission_mode", mode:
  "acceptEdits"}` so the turn that just got its plan approved can write. A denied plan changes
  nothing, which matches upstream (`agent.ts:3265-3272` and the deny branch below it).

#### Question

- Kind `question`, `title` from the first question's text, `description` from its option labels joined
  `" / "`, `allowOther: true` on every question (the app shows its freeform field only then), and no
  actions.
- The answer is re-keyed. The app's form writes `answers` under each question's **header**
  (`question-form-card-core.ts:122,126,132`) while Claude's tool reads them under the **full question
  text**, so the daemon resolves each question by text first and header second and emits only
  full-text keys. `allowOther` is stripped on the way back: it is our affordance and the tool would
  reject it.
- An answer that resolves nothing is not consumed. Upstream throws before deleting the pending entry
  so the question stays answerable (`agent.ts:3255-3259`); this daemon leaves it pending and logs at
  debug, so the app can send a real answer afterwards.

#### The protocol fact that decided the design

The CLI's own strings say a live mode change is honoured only from the process that owns stdin — which
this daemon is — but one transport capability table lists `direct` with `setPermissionMode: false`, and
that was enough doubt to make a grep-based design irresponsible. `parity-probe-set-mode.mjs` settled it
against the real binary (Claude Code 2.1.332, one short turn on `claude-haiku-4-5`):

| Sent | Answer |
| --- | --- |
| `set_permission_mode: acceptEdits` | `{"subtype":"success","response":{"mode":"acceptEdits"}}`, then `status permissionMode: acceptEdits` |
| `set_permission_mode: bypassPermissions` | error: "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions" |
| `set_permission_mode: not-a-mode` | error: "must be one of acceptEdits, auto, bypassPermissions, default, dontAsk, plan" |
| approving `ExitPlanMode`, no mode request | `status permissionMode: default` — the CLI leaves plan mode by itself |

The probe also captured the real `ExitPlanMode` input: `{plan, planFilePath}`. It ran the mode request
both **after** and **before** the approval answer and the CLI accepted it in both orders, which is why
the daemon sends it first and then releases the model.

Consequences recorded in the specs: the live change is fire-and-forget (a refusal only means the turn
keeps asking for permissions, which it was doing anyway), it never targets `bypassPermissions` or
`auto`, and the CLI enforces the bypass rule on its own — defence in depth, not our guard alone.

#### Advisories

1. The `mode` and `other` permission kinds are modelled but never produced. Nothing in the Claude
   provider asks for them; upstream's `mode` kind comes from other providers.
2. The mode catalog still offers four ids. The CLI accepts `auto` and `dontAsk` as well, which the app
   cannot select here.
3. No synthetic timeline entry is written for the plan tool call, where upstream pushes a completed
   `ExitPlanMode` call with `{approved, actionId}`. The transcript already carries the call, so the row
   exists; it renders as an unknown tool (the M3.4 advisory) and carries no approval metadata.
4. `detail` is sent only for `kind: "tool"` now. A plan or a question used to carry an `unknown`
   detail block that duplicated the plan text and the `allowOther` affordance.
5. In `bypassPermissions` the daemon passes no `--permission-prompt-tool`, so neither tool ever reaches
   it. Upstream keeps surfacing both even in bypass (`bypass-approval.ts:27,30`), so an agent created
   in bypass cannot be asked to approve a plan here.
6. A question whose first entry has empty text is sent with neither `title` nor `description`, which is
   what upstream does; a question with labels but no text therefore loses the summary line.

#### Probe evidence

The real client library drove `parity-probe-plan-question.mjs` against a daemon with the fake
`claude`: fifteen steps passed, covering the plan request with its actions and plan text, the approval
producing `control_request=set_permission_mode:acceptEdits` and moving the agent to `acceptEdits`, the
next turn launching with `--permission-mode=acceptEdits`, the question request with its title, joined
labels and `allowOther`, the answer arriving as `answers {"Which provider should I use?": "Codex"}`
with no `allowOther` anywhere, and a rejected plan leaving the mode at `plan`.

### M10 The remaining advisories (`odd/tasks/client-parity-m10-advisories.md`)

Six advisories closed and one found in review. 258 tests green (242 before): `cc2d80cf4`, `40aee2e7f`,
`b790d8ad6`, `60b108761`, `255696576`, `e79094a28`, `2fb2d7065`.

#### A restart settles what it cannot keep

- A stored `running` or `initializing` status becomes `idle` on load, and the record is rewritten so
  the next reader agrees. No turn survives a restart, and a record that says otherwise makes the app
  wait for work that will never happen.
- A `permission` attention whose `pendingPermissions` is empty is cleared for the same reason: that list
  is `#[serde(skip)]`, so the question died with the previous process and left a card nobody could
  answer. `finished` and `error` attention is kept, because it still describes what happened.
- The settle runs once, in the load path before the store poller starts, so it cannot fight the poller.

#### The timeline echoes the caller's message id

- `create_agent_request.clientMessageId` and `send_agent_message_request.messageId` are the two field
  names upstream uses (`messages.ts:1943`, `:1562`); both were dropped. The daemon now keeps the
  `(text, id)` pairs per agent and the projection puts each id on the user row that says its text, in
  order, using each id once.
- The mapping is built from the whole projection on every page and never consumed, so paging cannot
  shift an id between rows and fetching twice answers the same ids.
- Claude Code writes the user row itself and knows nothing of these ids, which is why text and order are
  the only correlation available. It is memory only: a restart forgets the association.

#### Orders that were decided by text

- One helper parses RFC-3339 and compares `OffsetDateTime`s, with a raw-string fallback for a value that
  does not parse. The directory sort, `projected_updated_at`, `newest_status_time` and
  `removal::updated_at_forward` all use it, and the doc comment that claimed `Z` strings compare
  lexically is gone — that claim only held when both writers agreed on the fraction, and they do not.
- `time` gained the `parsing` feature (0.3.55, MSRV 1.88, under this workspace's 1.89).

#### Smaller truths

- A `done` workspace reports `statusEnteredAt` like the other four buckets instead of `null`.
- A directory `page.limit` below one counts as absent. It is defence rather than contract: the client's
  own Zod refuses `0` before the request is built, and upstream's schema for the directory is
  `positive()`. The timeline's `limit: 0` keeps meaning "every matching row", which is what upstream
  documents.
- The mode catalog gained `auto`, fourth, between `acceptEdits` and `bypassPermissions`, with upstream's
  label and description (`providers/claude/agent.ts:427-431`). It was verified against the installed CLI
  before being advertised: `--permission-mode=auto` ran a one-word prompt to completion on this account
  with no permission denials. `ProviderMode` gained an optional `description` for it, and the four
  existing modes keep their exact payload.
- Found in review and fixed in `2fb2d7065`: the per-agent `(text, id)` list and the idempotency receipts
  grew for the life of the process and were never dropped. Both are forgotten with the record, which
  also covers a record another process deleted.

Advisories:

1. The mode catalog lists five ids (`plan`, `default`, `acceptEdits`, `auto`, `bypassPermissions`);
   the CLI also accepts `dontAsk`, which the app cannot select here.
2. A `clientMessageId` association lives in memory only, so a row served after a restart has no id and
   the app falls back to what it did before this unit.
3. `clear_agent_attention` is still not served, so attention can only be cleared by a new turn.
4. Settling on load rewrites every busy record once. A record whose file became read-only is logged and
   served settled in memory, so the disk and the daemon can disagree until the next write.

#### Probe evidence

The real client library drove `parity-probe-advisories.mjs` against a daemon with the fake `claude`: ten
steps passed, covering the five-mode catalog with `auto` fourth and its label and description, the
agent's `availableModes` matching, `auto` reaching the next turn's argv, the user row carrying
`probe-message-1` across two consecutive fetches, a legal page limit serving one row while the default
served ten, and a workspace reporting a parseable `statusEnteredAt`.

### M11 The changes panel, slice 1 (`odd/tasks/client-parity-m11-changes-panel.md`)

The first family that runs `git`. Slice 1 is the read-only adapter plus `checkout_status_request` and
`checkout.diff.get.request`. 306 tests green (258 before, 48 new): `8a7e224fd`, `f36a731cb`,
`d5b882b05`, `7f8a33b8d`.

#### The git adapter

- Runs `git` directly, never through a shell, with `-C <root>` and a fixed argument list, and only five
  subcommands: `rev-parse`, `status`, `diff`, `rev-list`, `remote`. Anything else is refused by the
  adapter itself.
- `GIT_OPTIONAL_LOCKS=0`, so a status read never takes the index lock a running agent needs;
  `GIT_TERMINAL_PROMPT`, `GIT_ASKPASS` and `SSH_ASKPASS` are cleared, so nothing can stop to ask for a
  password; every invocation has a timeout and a capped stdout read, and a cap is reported, not hidden.
- The diff forces `--no-color --no-ext-diff --no-textconv --no-relative --src-prefix=a/ --dst-prefix=b/
  -M`. The prefixes are forced because a repository configured with `diff.noprefix` or
  `diff.mnemonicPrefix` would otherwise change the shape of the patch the parser reads, and
  `--no-ext-diff`/`--no-textconv` stop a repository-configured program from running as part of a read.
- The workspace anchor refuses any `cwd` that is not a registered workspace directory, before git runs.
  Upstream takes the path as given; an unanchored `git -C <anything>` would make this daemon a reader of
  every repository on the machine, so this is a deliberate tightening.

#### What the two requests answer

- `checkout_status_request` fills the `isGit: true, isPaseoOwnedWorktree: false` variant: `repoRoot`,
  `currentBranch` (a detached head as `null`), `isDirty`, `baseRef` from the workspace record,
  `hasRemote`/`remoteUrl` from `origin`, and the three ahead/behind values from
  `rev-list --count --left-right @{upstream}...HEAD`, all `null` when the branch tracks nothing. The
  nine optional fields this daemon cannot fill are omitted rather than invented, and a workspace that is
  not a repository answers the not-git variant with an object of nulls.
- `checkout.diff.get.request` parses the unified patch into `ParsedDiffFile`s with hunks and typed lines
  (`add`/`remove`/`context`/`header`), `oldPath` for a rename, `binary` for a file git calls binary, and
  `too_large` past a per-file cap, with a total cap reported as `diffTooLarge`. `tokens` are never sent:
  they are the app's highlighter, not this daemon's.
- `uncommitted` is `git diff HEAD` and `base` is `git diff <baseRef>` with the workspace's `base_branch`
  as fallback. A ref starting with `-` is refused before git sees it, and a ref is resolved first, so a
  missing one answers `REF_NOT_FOUND` instead of a confusing git failure.
- `all` answers `INVALID_COMPARE` and says so. Its meaning is not established by the schemas, and this
  daemon does not guess a comparison.

#### The measurement that changes the next slice

`parity-probe-changes.mjs` verified the status end to end against the real client (`isGit`, `repoRoot`
equal to the workspace, the branch, `isPaseoOwnedWorktree: false`, a null `error`) and then crashed the
probe on the diff — which is the useful part:

- **The app's diff view does not use `checkout.diff.get.request`.** `daemon-client.ts:1495-1505` builds a
  `DiffStreamRouter` whose `modern` stream is `diff.subscribe.request` and whose `legacy` stream is
  `subscribe_checkout_diff_request`. Neither is served here, and when both fail the client throws an
  unhandled rejection rather than degrading, so the panel's diff takes the whole process with it.
- The two families are not the same shape. The legacy one takes a `compare {mode, baseRef,
  ignoreWhitespace}` and answers files inline. The modern one (`messages.ts:2531-2552`) takes two
  endpoints (`{kind:"rev", rev}`, `{kind:"index"}`, `{kind:"worktree"}`, `{kind:"empty"}`), a
  `mergeBase` flag and `highlight`, and its response carries only `{requestId, subscriptionId, slot,
  error}` — no files at all, so the patch must arrive on a separate pushed update keyed by slot.

So `checkout.diff.get.request` is served and correct, but it is not what makes the panel visible. The
next slice has to be a subscription family, and which one is a decision rather than a detail.

Advisories:

1. Untracked files do not appear in the `uncommitted` diff, because `git diff HEAD` cannot see them.
   Upstream adds them as placeholder files, so a brand-new file the panel shows upstream is missing here.
2. The `all` comparison is not implemented and says so.
3. The error codes are one enum (`NOT_GIT_REPO`, `REF_NOT_FOUND`, `INVALID_COMPARE`, `UNKNOWN`), where
   upstream splits them between `CheckoutErrorSchema` and `DiffErrorSchema`. A client validating strictly
   against the status schema would not accept the two diff-only codes.
4. The not-git tests assume the system temp directory is not itself inside a repository, which is true on
   this machine and not guaranteed everywhere.
5. Nothing here is pushed or subscribed: no `checkout_status_update`, no diff update, no
   `fs.file.subscribe`, no `workspace.label.list`.

### M11 slice 2A — the diff stream (`odd/tasks/client-parity-m11-changes-panel.md`)

The legacy subscription family is served, so the app's changes panel has something to render. 318 tests
green (306 before): `7c0ffc815`, `135b50b43`.

- `subscribe_checkout_diff_request` answers with the current payload and registers the stream on that
  socket; `checkout_diff_update` is pushed when the payload changes; `unsubscribe_checkout_diff_request`
  releases it and is answered with nothing at all.
- The subscription id is the client's when it sends one, otherwise `diff-<uuid>`. The payload the answer
  carries is the baseline, so the next tick cannot repeat what the answer already said.
- The stream is **polled**, one `git diff` per subscription per second, and it stops when the socket
  releases its last one. Upstream watches the filesystem; this daemon has no watcher and one poll per
  open panel is cheaper than adding one. The interval is `STREAM_POLL_INTERVAL`, shared with the timeline
  poller.
- Two facts about the client's routing, measured rather than assumed (`daemon-client.ts:1495-1505`): its
  `DiffStreamRouter` prefers `diff.subscribe.request` and falls back to this legacy family, and the legacy
  family is what `observeCheckoutDiff` sends. Slice 1's `checkout.diff.get.request` is therefore not on
  the app's diff path at all.

#### The wire bug the probe found

The first probe run against the real client did not pass: it failed with
`Response validation failed for subscribe_checkout_diff_response`, and the Zod detail named the culprit —
`Invalid option: expected one of "NOT_GIT_REPO"|"NOT_ALLOWED"|"MERGE_CONFLICT"|"UNKNOWN"`.

Slice 1 had invented a single error-code enum carrying `REF_NOT_FOUND` and `INVALID_COMPARE`. Those are
`DiffErrorSchema` codes (`messages.ts:2515-2525`), used by the **modern** slot protocol. The payloads of
this family carry `CheckoutErrorSchema` (`messages.ts:2497-2507`), which has exactly four codes. A client
validating the response rejected it and threw, which is worse than a wrong message: the whole stream died.

Fixed in `135b50b43`: the enum is now the four the payload accepts, a base ref that does not resolve
travels as `UNKNOWN` with a message naming it, the refused `all` comparison as `NOT_ALLOWED`, and a
directory outside every workspace as `NOT_ALLOWED` in the status payload. The lesson is narrow and worth
keeping: two error enums exist for two families, and reading the one next to the schema is not the same
as reading the one the payload references.

Advisories:

1. Untracked files still do not appear in the `uncommitted` diff, as recorded for slice 1.
2. The stream recomputes a full `git diff` per subscription per second. A repository with a very large
   patch pays that every second while a panel is open; the caps bound the memory, not the CPU.
3. `NOT_ALLOWED` now carries two meanings on this wire — "the daemon will not read this directory" and
   "this comparison is not answered" — because the four accepted codes have no better word.
4. The modern `diff.subscribe.request` slot protocol is still unimplemented. The client prefers it and
   falls back here, so a future implementation must keep this legacy path working.

#### Probe evidence

`parity-probe-changes.mjs` now passes end to end against a daemon with the fake `claude`: the status, the
uncommitted diff with typed hunks, the base comparison against `HEAD`, the refusal of `all`, the missing
ref, the refusal of a directory outside every workspace, and — through the client's own
`observeCheckoutDiff` — the stream's first payload and its release.

### M12 File subscriptions and the label list (`odd/tasks/client-parity-m12-file-and-labels.md`)

The two last pieces of the changes-panel family. 338 tests green (318 before, 20 new).

#### `fs.file.subscribe`

- A subscription carries a file's **version**, never its bytes: `ready {size, modifiedAt, revision, kind,
  mimeType}`, `missing`, or `error`. Reading content is `file_explorer_request`, which is still not
  served, so what the confinement protects is a file's existence, size and timestamp.
- The path is client input that reaches the filesystem, so it is confined three times: the `cwd` must
  anchor to a registered workspace (`git::anchor`), the path may not be absolute, prefixed or contain
  `..` (refused before the filesystem is touched), and an existing target must canonicalize to somewhere
  under the anchored directory, which refuses a symlink that leads out. Every refusal is a version
  `error` with upstream's `Access outside of workspace is not allowed`, never an `rpc_error`.
- The id is the client's or `file-<uuid>`; the answer's `initial` is the baseline. The stream is polled
  once a second per socket and pushes `fs.file.update` when the version changes, a file appearing or
  disappearing included. Unlike the diff stream, `fs.file.unsubscribe.request` carries a `requestId`, so
  it is answered, an unknown id included.
- `revision` is `<size>:<mtime nanoseconds>`. Upstream prefixes `dev:ino`, which `std` cannot read
  portably without `unsafe`.

#### `workspace.label.list`

- The handoff said labels come from the workspace records. Half true: a record holds label **names**
  only; the colors live in a separate catalog, `PASEO_HOME/projects/workspace-labels.json`, an array of
  `{name, color}`. That file is what is served. An entry whose color is not one of the ten is dropped,
  and a missing or corrupt file is an empty catalog. A name a record carries but the catalog lacks is not
  invented: a color would be a guess.
- `sync` is `{mode: "snapshot", generation, headSeq: 0, removals: []}`. No label mutation is served, so
  nothing changes and the sequence cannot advance. A `subscribe` request is answered with its
  `subscriptionId` echoed (the real client sends `legacy:<uuid>`) and **no stream is registered**, because
  there is nothing to push.

Advisories:

1. Nothing creates, renames, recolors or deletes a label (`workspace.label.assignment.set`, `.update`,
   `.delete`, `.delete.inspect`), so the catalog is whatever file an operator wrote.
2. `fs.file.write`, `file_explorer_request` and the `fs.entry.*` family are not served: a file can be
   watched but not read or edited through the protocol.
3. The symlink-out refusal is implemented and reasoned but not exercised by a test, because creating a
   symlink on Windows needs a privilege the test machine may not grant.
4. The file stream costs one `stat` (plus an 8 KiB sniff for non-images) per subscription per second.

#### Probe evidence

`parity-probe-files.mjs` passed against a daemon with the fake `claude`: a ready file, a change pushed to
the subscriber, a deleted file reported `missing`, a climbing path, an absolute path and a foreign
directory each refused, the label list answering a snapshot, and `observeWorkspaceLabels` becoming ready.

### M13 Owned subscriptions (`odd/tasks/client-parity-m13-owned-subscriptions.md`)

`features.ownedSubscriptions` is claimed, so the real client now subscribes, is pushed and releases the owned
way. 362 tests green (338 before, 24 new). Five slices, one commit each; the first four are not safe to run a
real client against until the fifth claims the flag (see the finding below).

- **Why.** In legacy mode the client's `release()` of a `diff.subscribe.request` sends nothing, so the modern
  diff stream could never be released. Owned mode releases every family through
  `subscription.release.request`.
- **Owned or legacy is decided per socket**, by the hello's `owned_subscriptions` capability, and the daemon
  claims the flag unconditionally. A legacy socket is unchanged and pinned by control tests.
- **Naming.** On an owned socket the host names every subscription (`sub-<uuid>`, `file-<uuid>`, `diff-<uuid>`,
  `labels-<uuid>`) and ignores an id the client proposes. Several coexist: every subscribing
  `fetch_agents_request` keeps its own scope, every `agent.timeline.set_subscription.request` is its own
  subscription (an agent held by two is streamed to both, one tagged message each), where a legacy socket keeps
  only the latest.
- **Tagging.** `agent_update`, `agent_stream`, `agent.timeline.replacement`, `fs.file.update`,
  `checkout_diff_update` and the three broadcasts carry the id of the subscription they serve. The client
  drops a push whose id it does not hold, silently.
- **Events.** `session.events.set_subscription.request` names the broadcasts a subscription wants. On an owned
  socket `agent_attention_required`, `agent_permission_request` and `agent_permission_resolved` reach only a
  subscription that named them; a legacy socket is answered without an id and keeps hearing everything.
- **Release.** `subscription.release.request` removes the id from whatever family holds it and is answered
  **including for an unknown id**: an error there makes the client drop its transport and reconnect.

#### The finding that cost a regression

The real client sends `owned_subscriptions: true` in every hello, but enters owned mode only when the server
also claims the flag. Slices 1–4 decided "owned" from the capability alone, so a real client was owned for the
daemon and legacy for itself: the daemon named `sub-…`, the client waited for its own `legacy:…`, and the
pushes were dropped without an error. No integration test could see it, because those tests send the
capability to a daemon they know is owned. A baseline run of an old probe did (`fs.file.update` never
arrived), which is the second time a probe against the real client has paid for itself. Claiming the flag
makes both sides agree. The lesson: a capability handshake has two halves, and a test that sets only one
half proves nothing about the other.

Advisories:

1. directorySync (`generation`, `seq`, `sync`) is not served: every field is optional for the app, and
   omitting them costs a full snapshot on every connect.
2. `workspace_update` is never pushed, so an owned workspace subscription is named and released but has
   nothing to deliver. (Superseded by M18, which pushes it for the worktree lifecycle.)
3. `notifications: true` on an events subscription is accepted and ignored; `shouldNotify` stays `true`.
4. An owned socket drops any broadcast no events subscription named, including ones this daemon may add later.
5. The timeline response does not sort or dedupe `agentIds`, as upstream does.
6. `parity-probe-permissions`, `-models`, `-paging`, `-stream` and `-timeline` were not re-run in owned mode:
   they need fixtures this environment does not build.
7. The modern `diff.subscribe.request` is the next unit, and releases now work for it.

#### Probe evidence

`parity-probe-owned.mjs` passed against a daemon with the fake `claude`: the directory and timeline
subscriptions named by the host and distinct, the upsert and the stream tagged with their own ids, both
released, then a file stream and a label list released, with the connection never dropped. `changes`,
`advisories`, `lifecycle`, `run`, `plan-question`, `files` and `attention` pass in owned mode too.

### M14 The modern diff protocol (`odd/tasks/client-parity-m14-modern-diff.md`)

`diff.subscribe.request` is served and `features.diffSubscription` is claimed, so the app's changes panel uses
the protocol it prefers. 387 tests green (362 before): `cf7b4ea61`, `e51a30b03` and the unit's last commit.

- **The answer carries no files.** `diff.subscribe.response` is `{requestId, subscriptionId, slot, error}`. The
  patch follows as **binary frames** addressed by slot: Begin `0x40`, Bodies `0x41`, End `0x42`
  (`paseo-proto/src/diff_frame.rs`). The codec reproduces the bytes upstream pins for an empty Begin and a
  one-line body; every truncated prefix, an unknown version or opcode, a trailing byte and an oversized count
  are refused.
- **One whole revision each time.** `baseRevision` is `0`, every text entry has a body, a binary entry has none, and
  a file whose patch exceeded the cap has none and is listed in `omitted`. A new revision is sent only when the
  comparison changed (the stream is polled once a second, like the others). Bodies are cut near 256 KiB per
  frame so none approaches the transport's message limit. Delta revisions and highlight runs are not produced;
  `highlight` is accepted and ignored.
- **Endpoints.** `(rev, worktree)`, `(rev, index)`, `(rev, rev)`, `(index, worktree)` and `(empty, any of those
  heads)` map to read-only `git diff`; every other pair is `INVALID_COMPARE`. Revisions resolve to commit ids
  first, so an unknown ref (or one that starts with a dash) is `REF_NOT_FOUND` before git is asked for a
  patch. `mergeBase` replaces the base with `git merge-base`, a head that is not a revision standing for `HEAD`;
  no common ancestor is `INVALID_COMPARE`. `baseSha`, `headSha` and `mergeBaseSha` carry the resolved ids.
- **Errors use the diff family's own enum.** `NOT_GIT_REPO`, `REF_NOT_FOUND`, `INVALID_COMPARE`,
  `TOO_MANY_SUBSCRIPTIONS`, `UNKNOWN`: the other half of the M11 trap, and this time the right one. A request
  that cannot start is answered with `subscriptionId: ""`, slot `0` and the code, and registers nothing. A
  failure after the stream started is the End frame of a new revision (preceded by an empty Begin, which the
  client needs before it accepts an End).
- **Slots** are per socket, the lowest free of 0 to 255, and are free again on release. The first revision is queued behind
  the answer, because the client learns the slot from the answer and drops a frame that arrives before it.
- **Release** works both ways: `diff.unsubscribe.request` (no answer) and the owned `subscription.release.request`.
- **Git** gained one read-only subcommand, `merge-base`, and the adapter gained `rev_sha`, `merge_base`,
  `empty_tree` (from `--show-object-format`, no extra subcommand) and `diff_args`, which the legacy `diff` now
  calls.

Advisories:

1. Untracked files are still not in a comparison against the working tree, as in the legacy stream.
2. Every revision is sent whole: a large comparison pays its full size again on each change.
3. A poll per subscription per second, each running `git diff` (and, for `mergeBase`, `merge-base` and `rev-parse`).
4. `TOO_MANY_SUBSCRIPTIONS` is covered by a unit test of the slot table, not by 257 live streams.
5. A directory outside every workspace is `UNKNOWN`: the diff enum has no code for "not allowed".
6. `highlight` is ignored, so the app shows the patch without syntax colours on this daemon.

#### Probe evidence

`parity-probe-diff.mjs` passed against a daemon with the fake `claude`: the working tree against `HEAD` and the
branch against its merge base with `main` reached `ready` through the real client's `observeDiff`, with resolved
commit ids and a host-named id; an unknown ref arrived as an error state with `REF_NOT_FOUND`; releasing every
subscription left the connection intact. The earlier probes still pass.

### M15 The file explorer and file edits (`odd/tasks/client-parity-m15-file-explorer.md`)

`file_explorer_request`, `fs.file.write.request` and the four `fs.entry.*` requests are served: the app can
browse a workspace, read a file, edit it and manage entries. 406 tests green (387 before, 15 new in
`tests/file_explorer.rs` and the rest in `paseo-proto`).

- **Confinement is M12's, shared.** `files::confine` anchors the `cwd` to a registered workspace, refuses an
  absolute, prefixed or climbing path before the filesystem is touched, and refuses an existing target whose
  canonical path leaves the workspace. Every refusal is upstream's `Access outside of workspace is not allowed`,
  in the answer's own `error`, never an `rpc_error`.
- **A deliberate tightening: `.git` is read-only here.** Write, create, rename, duplicate and delete refuse any
  path in `.git`. Every git command this daemon runs is read-only, and an explorer that could delete the
  repository would undo that from the side. Listing and reading `.git` stay allowed. Upstream has no such guard.
- **List** answers entries with workspace-relative `/`-separated paths (`.` for the root), newest first; a
  dangling link, an unreadable entry or a link that leaves the workspace is skipped, not an error.
- **Read** is always inline: text as UTF-8, a picture as base64, anything else as `encoding: none` with no
  content. A file over 8 MiB, or over the request's `maxBytes`, is `File is too large to display`.
  `acceptBinary` is accepted and not acted on, because the file-transfer frames (`0x10`-`0x12`) are not served.
- **Write** needs an existing file and never creates one. The expectation is the caller's `expectedRevision`
  when sent, else `expectedModifiedAt`; a mismatch is a `conflict` carrying the current version, a file that is
  gone is a `conflict` carrying a `missing` one. The content goes to a temporary file in the same directory
  and is renamed over the target after the expectation is checked a second time, keeping the permissions.
  1 MiB cap; a UTF-8 write into a binary file is refused.
- **Entries.** `create` trims and validates the name and refuses one that exists; `rename` stays in the same
  directory; `duplicate` copies beside the source as `<name> copy<ext>`, `copy 2` and so on, and refuses a folder
  that holds a symbolic link; `delete` removes a link, never its target. The workspace root can be neither
  renamed, duplicated nor deleted.
- **Divergence: no `git mv`.** Upstream renames a tracked file with `git mv`. This daemon runs no mutating git,
  so a rename happens on disk and git sees a deletion plus an untracked file until the user stages them.
- `base64` became a direct dependency of the daemon (already in the lockfile at 0.22.1).

Advisories:

1. `file_download_token_request` and `file.upload.request` are not served: they need an HTTP endpoint with tokens.
2. The file-transfer binary frames are not served, so a large file cannot be read and `acceptBinary` is ignored.
3. `project_icon_request` and `project.icon.get.request` are not served.
4. A rename can leave git showing a deletion and an untracked file (see the divergence above).
5. The `revision` is `<size>:<mtime>`, so two writes of the same size inside one timestamp tick look identical.
6. Deleting a directory is `remove_dir_all`: irreversible, bounded only by the confinement and the `.git` guard.

#### Probe evidence

`parity-probe-explorer.mjs` passed against a daemon with the fake `claude`, everything under `target/` so the
checkout stayed clean: create, the refusal of an existing name, list, read, write, a stale write as a conflict,
rename, duplicate, the refusal of a delete outside the workspace and of a delete of `.git`, and the cleanup.

### M16 The read-only git the changes panel still needs (`odd/tasks/client-parity-m16-checkout-history.md`)

Commits, worktrees, one file of one commit, branch validation and branch suggestions are served: the panel's
read side is complete. 422 tests green (406 before). Everything here is read-only git.

- **Commits.** The base is the workspace record's `baseBranch`, else the first of `main` and `master` that
  resolves. The branch's commits (`<base>..HEAD`, `isOnBase: false`) come first, then up to 20 commits at and
  before the merge base (`isOnBase: true`). A branch with no base, or that is the base, lists its own last 20
  commits as base history with `baseRef: null`, which is what upstream does when nothing is compared; only a
  detached head lists nothing. `isOnRemote` is false for a commit no remote-tracking ref holds
  (`rev-list HEAD --not --remotes`). Files come from two `git log` passes over the same range, `--numstat`
  for the counts and `--name-status` for the kind, joined by commit; a rename's new path is read out of
  numstat's `a => b` and `dir/{a => b}/f` forms.
- **Worktrees** come from `git worktree list --porcelain`, with the directory's creation time as `createdAt` and
  `containsCwd` for the one the request's directory is in. The adapter allows `worktree` **only** with `list`:
  `add`, `remove`, `move`, `prune` and `lock` are refused by the adapter itself, and a test pins it.
- **One file of a commit** is `git diff <sha>^ <sha> -- <path>`, against the empty tree for a root commit,
  through the M11 parser. An absolute path, a `..`, and a sha that is empty, starts with a dash, holds
  whitespace or contains `..` are refused before git runs. A file the commit does not touch is `file: null`.
- **Branches.** `validate_branch_request` answers local, remote-only (`origin/<name>`, `isRemote: true`) or not
  found, and an unsafe name is an `error` string. Suggestions merge a local branch and its `origin` twin into one
  entry, newest tip first, filtered by a case-insensitive substring and cut to the limit (default 20).
- **Two error families again.** The first three payloads carry the checkout enum (four codes); validate and
  suggestions carry a plain string, as the schemas say. A directory outside every workspace is `NOT_ALLOWED`.
- **Real-client finding.** On this repository the probe saw a second worktree, the upstream checkout, which is
  a worktree of the same repository: `containsCwd` marks only the one the request names.
- `git` gained `log`, `for-each-ref` and `worktree list`; the allow-list is now nine subcommands.

Advisories:

1. The base is the workspace record's or `main`/`master`. Upstream also probes saved worktree metadata and the
   remote's default branch and falls back when a saved base was renamed.
2. `localAhead` and `localBehind` of a branch detail are optional and not produced.
3. `refMode` of a suggestion request is accepted and ignored.
4. A worktree's `createdAt` is the directory's creation time, which can differ from when git added it.
5. The commit list runs two `git log` passes and one `rev-list` per request; a very large history is bounded by the
   adapter's output cap, not by the count of commits.

#### Probe evidence

`parity-probe-history.mjs` passed against a daemon with the fake `claude`, on this repository.

### M17 Downloads, uploads, binary file transfer and the project icon (`odd/tasks/client-parity-m17-file-transfer.md`)

The file surface is complete: a file can be downloaded over HTTP, uploaded through the socket, read as binary
frames instead of inline base64, and the workspace's own icon is served. 470 tests green (422 before). Five
commits, one per slice.

- **Download token.** `file_download_token_request` confines the path exactly as M12/M15 do (an anchored `cwd`,
  no absolute or climbing path, a canonical target inside the workspace), refuses anything that is not an
  existing regular file, and answers `{cwd, path, token, fileName, mimeType, size}`. A blank `cwd` is
  `cwd is required`; every refusal is the payload's own `error`, never an `rpc_error`.
- **The HTTP route.** `GET /api/files/download?token=...` on the daemon's own listener. Missing or blank token is
  `400 {"error":"Missing download token"}`; unknown, expired or already spent is `403 {"error":"Invalid or
  expired token"}` — the token is **removed before its expiry is checked**, so a replay never works even when
  the first spend was late. A target that is gone or is no longer a file is `404 {"error":"File not found"}`.
  Success streams the file with `Content-Type` from the token, an RFC 6266 `Content-Disposition: attachment`
  (`filename*=UTF-8''...` whenever the name is not plain ASCII or holds a percent escape, so a browser cannot be
  fed a header-splitting name or decode an escape), and `Content-Length` from a stat at request time. Lifetime
  60 s. The token is the only credential on this route, which is upstream's model too: it is exempt from bearer
  auth there, and this daemon's HTTP surface has no bearer middleware to exempt.
- **Binary reads.** `file_explorer_request` with `mode: "file"` and `acceptBinary: true` sends **no JSON message
  at all**: Begin `0x10` with `{mime, size, encoding, modifiedAt, revision}`, Chunks `0x11` of up to 256 KiB,
  End `0x12`, all keyed by the request's id. The client synthesizes its own answer when it assembles the End,
  which is why an answer here would break it. Every refusal (confinement, a non-file, `maxBytes` overshoot) is
  still a JSON `file_explorer_response` with the verbatim error, because a stream that never starts cannot
  report anything else. A read is capped at 64 MiB: the whole transfer is buffered before the socket writes it,
  and a bigger file is refused with the inline `File is too large to display`.
- **Uploads.** `file.upload.request` is answered **when the transfer ends**, not when it starts: the request
  registers a pending upload for that socket, Begin creates
  `PASEO_HOME/uploads/upload_<uuid>/<sanitized name>`, Chunks append, and End answers. Verbatim errors:
  `Upload chunks arrived before file begin.`, `Upload exceeded declared size: expected N, received M.`,
  `Upload size mismatch: expected N, received M.`. A failed or abandoned transfer removes its directory, and
  so does a disconnect, because the pending record deletes what it wrote on the way out. A name is reduced to
  its last path component first (so `../x` and `C:\y` are `x` and `y`), then control and reserved characters
  become `_`, then it is cut to 255 bytes keeping its extension. A successful answer carries the absolute path.
- **The project icon.** `project_icon_request` searches upstream's pattern list in its order — the priority
  directories (`public`, `static`, `priv/static`, `assets`, `images`, `img`), then `packages/*`/`apps/*`
  packages, then the root — skipping upstream's ignored directories, and answers base64 `{data, mimeType}` or
  `null`. Over 32 KiB is `null`; an image that is not square is `null` (PNG, JPEG, GIF and WEBP are measured,
  ICO and SVG are trusted as upstream does). The mime comes from the magic bytes first, the extension second,
  and an ICO's largest PNG frame is served as `image/png`. Two tightenings: the `cwd` must anchor to a
  registered workspace, and the scan never follows a symbolic link, so an icon outside the workspace is not read.
- **Codec.** `paseo-proto/src/transfer_frame.rs` holds the three opcodes and their exact layout; the JSON family
  is `paseo-proto/src/transfer.rs` (the naming mirrors `diff.rs`/`diff_frame.rs`). A frame that does not decode
  is dropped, never an error, as the client's demux does.

Advisories:

1. `project.icon.get.request` and `project.icon.set.request` are not served: there is no custom-icon store, and
   without `iconRevision` the app keeps using the legacy `project_icon_request`, which is what this unit serves.
2. An upload is bounded only by the size the client declares (the app caps itself at 50 MB); the daemon enforces
   no absolute ceiling.
3. A binary read is buffered whole, capped at 64 MiB, instead of being streamed frame by frame as upstream does.
4. Inbound frames carry no `workspace.write` permission check: this daemon has no per-workspace write permission,
   and a socket is already trusted after its hello. Files land only under `PASEO_HOME/uploads`.
5. A stale upload is swept on the liveness tick (every 10 s) and on disconnect; upstream's timer is exact.
6. The icon search sorts directory entries, so a tie between two files matching the same pattern is
   deterministic; upstream takes readdir order.
7. `downloadTokenTtlMs` is the constant 60 s; the configuration knob upstream reads is not exposed.
8. A mid-stream read failure truncates the response instead of ending it cleanly: the headers are already sent.

#### Probe evidence

`parity-probe-transfer.mjs` passed against a daemon with the fake `claude`: a token naming its file, the
bytes over HTTP with their media type and disposition, the token spent on a replay (`403`) and a missing one
refused (`400`), a 600 KiB read arriving through the real client's `readFile` as bytes, a read over
`maxBytes` refused, a 13-byte upload stored and its path readable, and the workspace's `public/favicon.svg`
served as `image/svg+xml`.

### M18 The worktree lifecycle (`odd/tasks/client-parity-m18-worktrees.md`)

The app can list the worktrees this daemon created, create one from the current branch and archive it, with the
workspace record and the sidebar kept in step. This is the daemon's first mutating git: two verbs, both confined
to `<repoRoot>/.worktrees/`. 488 tests green (470 before), three commits.

- **List.** `paseo_worktree_list_request` anchors `repoRoot` else `cwd`, runs `git worktree list --porcelain` and
  keeps the entries under `<repoRoot>/.worktrees/`, with the directory's creation time as `createdAt`. A request
  naming neither is `UNKNOWN` `cwd or repoRoot is required`; a directory outside every workspace is
  `NOT_ALLOWED`. A linked worktree's own root resolves back to its main repository, so asking from inside a
  worktree lists the repository's set.
- **Create.** Only `action: "branch-off"` is served; `action: "checkout"`, a `checkoutSource` or a
  `githubPrNumber` is refused with `errorCode: "unknown"` and a message, before git runs. The slug is upstream's
  kebab-case (cut to 50 at a hyphen boundary) and is validated with upstream's five messages verbatim. The path
  is `<repoRoot>/.worktrees/<slug>`, then `<slug>-1`, `-2`; the branch is the slug, then `<slug>-2` when a local
  branch already holds it, so a repeated name is never refused. The base is `refName` when it is a safe ref, else
  `HEAD`. One command: `git worktree add -b <branch> <path> <base>`.
- **The record.** Appended to `<home>/projects/workspaces.json` atomically under a new `workspace_write` lock, with
  `wks_<16 hex>` as the id, the request's project or the one whose root holds the repository, and `kind:
  worktree`, `cwd`/`worktreeRoot` the new path, `branch`, `baseBranch`, `mainRepoRoot` and
  `isPaseoOwnedWorktree: true`. A record that cannot be written removes the worktree it was written for.
- **The push.** `workspace_update` is served at last — M13 recorded that it never was. An upsert follows the
  create answer and a remove follows each archived workspace. The socket sends them from a `notices` queue right
  after the answer, so the descriptor always arrives first.
- **Archive.** The target resolves from `worktreePath`, else `workspaceId`, else `repoRoot` + `branchName` through
  the worktree list. Ownership is a path under a *known* repository's `.worktrees` (the record's root, or a
  request's that anchors) plus a workspace record marked Paseo-owned;
  `scope: "worktree"` refuses anything else with `NOT_ALLOWED` `Worktree is not a Paseo-owned worktree`.
  `scope: "workspace"` archives one record; `scope: "worktree"` archives every active record at the path. Each
  archived record gets `archivedAt`, its agents are archived too (a running turn is cancelled first) and reported
  in `removedAgents`. The directory goes when the scope says worktree, or when the archived record was its last
  active reference: `git worktree remove --force`, with a recursive delete only as a fallback and only when the
  path canonicalizes to a strict child of `<repoRoot>/.worktrees`.
- **Registry safety.** The registry is read before it is written, and a file that cannot be read or parsed is an
  **error**: a create or an archive refuses instead of writing over records it could not read. A create whose
  record cannot be written removes the worktree again, and an archive writes the registry before it touches the
  agents, so a failure changes nothing. Creates and archives serialize on one lock, and the branch search is
  bounded at 100 suffixes.
- **The adapter.** `worktree add` is allowed only as `add -b <branch> <path> <base>`, `worktree remove` only as
  `remove [--force] <path>`, and `worktree list` only bare or with `--porcelain`. Every other verb and every
  other flag stays refused by `argv`, and the unit test pins each shape. No other git command was added.

Advisories:

1. No setup commands run: `setupTerminalId` is null and `setupSkippedReason` is absent. `firstAgentContext`,
   `attachments` and `nameContext` are accepted and ignored, so no first agent starts and no branch is auto-named.
2. Checking out a change request (`action: "checkout"`, `checkoutSource`, `githubPrNumber`) is not served.
3. The worktrees root is fixed at `<repo>/.worktrees`; upstream's configurable root and plugin worktree managers
   are not served.
4. Archiving removes the directory but never the branch, as upstream does; the branch is there to be merged.
5. Ownership needs a marked record and, when the root is known, a path under that root's `.worktrees`; upstream
   also writes and checks a marker in the worktree's git admin dir for plugin-chosen paths.
6. `workspace_update` is sent only to the socket that asked, as upstream's `emit` does. It carries no
   `subscriptionId`, and a remove carries no `emptyProject`/`removedProjectId`, so a client may drop it on an
   owned socket; the answer still carries the descriptor.
7. The list comes from git, not from the records, so a record whose directory vanished is not listed.
8. A vanished directory cannot be pruned: `git worktree prune` is not run, so its admin entry stays until the
   user prunes.
9. `deleteWorktreeFromDisk` is accepted and ignored, as upstream has done since v0.1.97.
10. A create that fails after git ran removes the directory but leaves its branch behind; upstream's rollback
    deletes the branch too.
11. A `repoRoot` sent with an archive is used only when it anchors to a registered workspace; otherwise the
    record's `mainRepoRoot` or the path's own `.worktrees` parent decides.
12. A registry file deleted while the daemon runs counts as an empty one: the next create writes its own record
    and an archive writes `[]`. Nothing readable is lost (the file was gone), but records that only the daemon
    held in memory are not restored to disk.

#### Probe evidence

`parity-probe-worktrees.mjs` passed against a daemon with the fake `claude`: an empty list, a created worktree
answering as such with its directory on disk, a repeated slug taking `-1` with branch `-2`, both listed with a
branch and a head, one archived by workspace id with its directory gone, the other archived by path with
`scope: worktree`, the list empty again, and a plain checkout refused as `NOT_ALLOWED`.

### M19 The app's git writes (`odd/tasks/client-parity-m19-git-writes.md`)

The app can commit, merge, pull, push, switch branches and discard changes in a registered workspace. Seven
request families and fourteen messages; 535 tests green (490 before), six work units, one review-driven fix
and four documentation commits. This is the daemon's first general mutating git: every verb is confined to a registered workspace and
to an exact argument shape.

- **Wire shapes.** Requests carry their fields at the root, responses nest them under `payload`, and `error`
  is always written: `null` on success or `{code, message}` with `NOT_GIT_REPO | NOT_ALLOWED |
  MERGE_CONFLICT | UNKNOWN`. `checkout_merge_from_base_request` is served too because the app calls it; it is
  the seventh family.
- **Adapter.** `git.rs` keeps its read whitelist untouched and gains a separate write surface: `argv_write`
  accepts only literal shapes (`add -A`, `commit -m`, `checkout`, `checkout -b ... --track`, `merge`,
  `merge --squash`, `merge --abort`, `rebase --abort`, `reset --merge`, `pull`, the three push forms and the five
  `--literal-pathspecs ... -- <paths>` forms). Refs, branches, remotes and paths are checked structurally before
  a process exists; no shell is used. Writes run with `GIT_TERMINAL_PROMPT=0` and the 120 s timeout, and
  deliberately without `GIT_OPTIONAL_LOCKS=0` because a write needs its mandatory locks.
- **Confinement.** Every handler anchors `cwd` through `git::anchor` first; anything outside a registered
  workspace is `NOT_ALLOWED`. Mutations serialize on `DaemonState::git_write`, acquired after the anchor and
  dropped before the answer.
- **Commit.** `git add -A` when `addAll` is not false, then `git commit -m`. A missing or blank message
  commits `Update files`: this daemon has no LLM generator, and that constant is upstream's own generation
  fallback. A non-repository is `NOT_GIT_REPO`.
- **Switch.** `safe_ref` first; an unknown branch is `Branch not found: {branch}`, a dirty tree is
  `Working directory has uncommitted changes. Commit or stash before switching branches.` A local branch runs
  `checkout` (nothing when it is already current); a remote-only one runs `checkout -b <branch> --track
  <remote>/<branch>` and answers `source: "remote"`. Success queues a caller-only `workspace_update` after
  the answer.
- **Discard.** The upstream sequence: `reset -q HEAD -- <paths>` (or `rm --cached` on an unborn HEAD),
  classify `status --porcelain=v1 -z`, then `checkout -q -- <tracked>` and `clean -fd -q -- <untracked>`.
  Absolute paths, `..` and any `.git` component are `NOT_ALLOWED`; an empty list is a success no-op.
- **Pull.** The current branch is required, then exactly `git pull`. A failure aborts the state git left behind
  (`merge --abort` when `MERGE_HEAD` exists, `rebase --abort` for a rebase) and answers `UNKNOWN`: a
  conflicted pull is never `MERGE_CONFLICT`. The git dir comes from `rev-parse --git-dir`, so a linked
  worktree is aborted too.
- **Push.** The current branch is required, then the target is resolved from `for-each-ref` atoms (no
  `git config`): the branch's upstream first (`push -u <remote> HEAD:refs/heads/<head>`), then a first publish
  to origin (`push -u origin <branch>`), then `Remote 'origin' is not configured.` Without origin and with a
  differently named upstream: `Push did not send '{branch}' to '{remote}/{head}' because the branch names
  differ. Push it from a terminal instead.`
- **Merge.** The current branch merges into its base, in the checkout that holds the base when that path anchors
  to a registered workspace (otherwise `NOT_ALLOWED` and nothing runs). It runs `checkout <base>`, `merge
  <current>` (or `--squash` plus `Squash merge {current} into {base}`), and restores the original branch when
  the merge ran in the request's own checkout. A conflict is detected from `diff --diff-filter=U`, porcelain
  unmerged states or git's `CONFLICT|Automatic merge failed` text, aborted with `merge --abort`, and answered
  `MERGE_CONFLICT` `Merge conflict while merging {current} into {base}`. A conflicted squash leaves no
  `MERGE_HEAD`, so the abort falls back to `git reset --merge`, which clears the index and lets the branch be
  restored; upstream leaves that state behind.
- **Merge from base.** After the clean check (default true), it picks the local or `origin/<name>` ref that is
  further ahead and runs `merge <best>` in the request's checkout without checking out the base. A conflict
  answers `Merge conflict while merging {base} into {current}. Please merge manually.`

Advisories:

1. No LLM commit-message generation: a blank message always commits `Update files`, upstream's own fallback.
   The app's commit action sends no message, so every commit from the app gets that subject.
2. A custom `remote.<name>.push` refspec is not honoured. `%(push)` resolves to a remote-tracking ref, not a
   refspec, and `git config` is not in the read whitelist; Push follows the upstream (always with `-u`) or
   publishes to origin under the branch's own name.
3. `git pull` and `git push` reach the network in production. Tests use only temp bare repositories; a
   repository with no configured remote answers the named refusal.
4. The switch `workspace_update` is caller-only and its descriptor has no branch field (upstream's descriptor
   has none either); the client reads the branch from `checkout_status`.
5. Diff streams refresh on the next `push_diffs` tick, not immediately after the mutation.
6. `git_write` is one global mutex, not one per repository. Worktree create and archive keep
   `worktree_write`, so a merge and a worktree create can still interleave in one repository; git's own locks
   decide.
7. Merge-to-base reads the current branch, the base and the worktree list before it takes `git_write`; upstream
   takes no lock at all, but a concurrent switch can make those reads stale.
8. A squash merge with nothing to commit fails as upstream's does, because `git commit` exits non-zero.
9. `checkout_switch_branch` treats untracked files as dirty, as upstream's `--untracked-files=normal` does.
10. Merge-to-base answers `UNKNOWN` `Not a git repository: {cwd}`; merge-from-base reaches `NOT_GIT_REPO`
    through the shared git mapping, as upstream does.
11. `ls-files` is not in the read whitelist and was not added; conflict detection uses `diff` and porcelain.
12. `add -A` respects `.gitignore`, as upstream's does.
13. A merged base that is checked out in a worktree outside every registered workspace is refused rather than
    written through.
14. The registry is never written by these handlers; the branch lives in git, and the persisted record is not
    refreshed on a switch.
15. A conflicted squash merge is reset with `git reset --merge`; the review reproduced upstream leaving the
    index unmerged and the checkout on the base branch.

#### Probe evidence

`parity-probe-git-writes.mjs` passed all 30 checks against a daemon with the fake `claude`, on a temp
repository with a local bare remote: a commit with no message landing `Update files`, a trimmed message, a
local switch, a dirty refusal with the exact message, an unknown branch, a discard that restored a tracked file
and removed an untracked one while leaving an unnamed staged path alone, `.git` and `../` refusals, a merge to
base with a merge commit and the branch restored, a merge from base, a push that reached the bare remote, a pull
that fast-forwarded a clone's commit, a conflicted merge answered `MERGE_CONFLICT` with the tree aborted and the
branch restored, and a push without origin refused with `Remote 'origin' is not configured.`.


### P5.2 Forge and pull-request metadata (`odd/tasks/client-parity-p52-forge-pr.md`)

The app can read the pull request of a workspace and the forge web address behind it. Two messages and one new
checkout-status key; 601 tests green (535 before), four work units, two seam fixes and one probe. This phase is
read-only: it never creates, merges or edits a pull request and never runs a mutating `gh`.

- **Wire shapes.** `checkout_pr_status_request { cwd, requestId }` answers `checkout_pr_status_response
  { payload }`. The payload carries `cwd`, `status: CheckoutPrStatus | null`, `githubFeaturesEnabled`,
  `authState`, an optional `forge`, `error` (always written, `null` on success) and `requestId`. A status
  carries `forge`, `projectPath`, `number`, `url`, `title`, `state`, `baseRefName`, `headRefName`, `isMerged`,
  `isDraft` (default false), `mergeable` (MERGEABLE | CONFLICTING | UNKNOWN, default UNKNOWN), `checks[]`
  (`{name,status,url}`), `checksStatus`, `reviewDecision`, `repoOwner` and `repoName`. `checkout_status` gains
  `forgeWeb?: { host }`.
- **Adapter.** `gh.rs` accepts exactly three argv shapes: `gh pr view --json <FIELDS>`, `gh pr list --state all
  --head <head> --limit 10 --json <FIELDS>` and `gh auth status --hostname <host>`. There is no builder for
  `create`, `merge`, `edit`, `api` or `-X`, and tests assert it. The program is `gh` from `PATH`, 30 s timeout,
  `GIT_TERMINAL_PROMPT=0`, `GH_PROMPT_DISABLED=1`, askpass cleared, no shell. `PrView` and every parser are
  pure; the PR routes sit behind `GhApi`, so handler tests inject a fake and never spawn `gh`.
- **Confinement.** The handler anchors `cwd` before any process; an unregistered directory is `NOT_ALLOWED`
  with no remote read. A client branch reaches only the validated `--head` slot (no leading `-`, no `..`, no
  whitespace), and the host is the literal `github.com`.
- **Auth states.** No remote or no parseable origin: `no_remote`, `status: null`, no `forge` on the wire.
  A non-GitHub host: its brand (gitlab, gitea, codeberg) or the bare hostname, `unauthenticated`, no probe.
  A missing program: `cli_missing`; a non-zero probe: `unauthenticated`; a probe error: `error` with `UNKNOWN`;
  authenticated with no PR: `status: null` and `error: null`; a `gh` failure: `status: null` with `UNKNOWN`;
  a detached head asks nothing.
- **forgeWeb.** Parsed from `origin` (scp-like first, then https/http/ssh, `git://` rejected), the host
  lowercased, trailing dots stripped, default ports dropped, `ssh.github.com` mapped to `github.com`. The key is
  absent when `origin` does not parse. `referenceRepository` needs a network `gh repo view` and is omitted.
- **No cache.** One git read and, on github.com, one `gh` probe per request. The app's own query is
  `staleTime: Infinity`, so nothing polls.

Divergences from upstream, all deliberate and recorded in the feature document:

1. No GraphQL merge facts: `github` and `forgeSpecific` are absent. `mergeable` still carries the `gh pr view`
   value; both missing keys are optional on the wire.
2. No `referenceRepository` in `forgeWeb`.
3. No `glab`/`tea` support: a non-GitHub forge answers `unauthenticated` without a probe.
4. No 30 s snapshot cache.
5. No `statusCheckRollup` permission retry: a `gh` failure is `UNKNOWN` with `status: null`.
6. Checks carry `name`, `status` and `url`; `workflow`, `duration`, `checkRunId`, `workflowRunId` and `traits`
   are omitted (all optional).
7. An unregistered `cwd` is `NOT_ALLOWED` instead of upstream's auto-created target.

#### Probe evidence

`parity-probe-pr-status.mjs` passed all 22 checks against the real client with a fake `gh` and the fake
`claude`, on a temp repository and a dedicated `PASEO_HOME`: no origin and a non-git workspace are `no_remote`;
an unregistered directory is `NOT_ALLOWED`; gitlab and an unknown host never run `gh`; an unauthenticated CLI;
authenticated with no PR; a full open PR with two checks, owner/name and `projectPath`; a merged PR; a duplicate
check keeping the newest failure; the list fallback preferring the open PR; a failed `gh` as `UNKNOWN`; a
detached head asking nothing; `forgeWeb` for github.com and gitlab.com; and a fake-`gh` log containing only the
three read shapes.


Advisories:

1. A branch name the S5 charset rejects answers a silent no PR; the charset is narrower than git's own branch
   grammar. It is the mandated gate, not a bug.
2. `is_merged` also requires a non-empty `mergedAt`; gh never sends an empty one, so the stricter check is inert.
3. A non-default port stays in the `forge` of an unknown host.
4. `workflowRunId` is usually absent from `statusCheckRollup`, so duplicate checks fall back to timestamps.
5. Worst-case latency is the 30 s probe plus 30 s view plus 30 s list, and `gh` does not receive
   `GIT_OPTIONAL_LOCKS=0`.
6. The daemon tests name a GitHub URL as parse input only; no remote is reachable and no network call exists.

### P5.2b The smaller client gaps (`odd/tasks/client-parity-p52-small-gaps.md`)

Seven remaining P5 gaps are closed: untracked files in the working-tree diff, `clear_agent_attention`,
`close_items_request`, `directorySync`, `workspace_update` to every socket, `git worktree prune` and custom
project icons. Eight work units, two review blockers fixed, one probe; 684 tests green (601 before).

- **Untracked diff.** `git status --porcelain=v1 -z --untracked-files=all` names the `??` entries. Each becomes
  an added `ParsedDiffFile` with a synthesized `@@ -0,0 +1,N @@` hunk; 1 MiB per file, binary and over-cap files
  are marked, the shared total cap truncates the list. The legacy `uncommitted` path and the modern worktree
  stream both include them; a revision head and `base` do not. The legacy `all` comparison stays refused.
- **`clear_agent_attention`.** `agentId` is one id or an array; the three attention fields are cleared and
  persisted; an unknown id is skipped, an archived agent is untouched, and a request without `requestId` clears
  but emits no answer (upstream's own behaviour).
- **`close_items_request`.** Agents are archived through `removal::archive` and listed with `archivedAt`;
  failures are omitted, never a top-level error. There is no PTY, so every terminal answers `success: false`.
- **`workspace_update` audience.** Archive/remove is broadcast on `push_events` to every legacy socket, in
  addition to the asker's after-answer notice; create/update/switch stay asker-only, as upstream does.
- **Worktree prune.** After a successful removal (the `git worktree remove` path or the directory fallback),
  `git worktree prune` runs in the main repository, best effort, errors swallowed. Only that exact shape is
  admitted by the write whitelist.
- **Custom icons.** `project.icon.set/get` with upstream's shapes. Uploads are base64, at most 512 KiB, PNG,
  JPEG, GIF, WebP or ICO, square and at most 1024x1024, with upstream's exact refusal strings. The bytes live
  under `PASEO_HOME/projects/icons/` and the project's `customIconRevision` is rewritten atomically under
  `workspace_write`; an unreadable registry is never overwritten. `automatic` clears it, and `get` falls back to
  the project's automatic favicon. `projectCustomIcon` is claimed, so the app renders the icon field and takes
  the project-scoped endpoint.
- **`directorySync`.** Snapshot-only metadata on `fetch_agents`, `fetch_workspaces` and `project.list` when the
  request carries `sync`: a per-process `generation`, `headSeq: 0`, `mode: "snapshot"` and `no_cursor`,
  `generation_changed` or `cursor_expired`. The feature is claimed only with this metadata.

Divergences (S11): `all` stays refused; untracked overflow truncates instead of failing the snapshot;
`clear_agent_attention` answers unknown ids and sends an empty `agents` array; every terminal is
`success: false`; the archive broadcast can duplicate the asker's notice; `directorySync` has no delta log,
`syncSeq` or live `generation`/`seq`; the icon file is named by a hex of the project id, not a SHA-256.

#### Probe evidence

`parity-probe-p52b-gaps.mjs` passed all 22 checks against the real client with the fake `claude`, on a temp
repository and a dedicated `PASEO_HOME`: `directorySync` and `projectCustomIcon` claimed; an untracked file in
the legacy and the modern diff (and never in `base`); the ignored file absent; a stored icon served back; the
three upload refusals exact; automatic clearing; the three sync reasons on all three RPCs; a real permission
attention cleared by `clear_agent_attention`; and `close_items` archiving the agent while both terminals answer
`success: false`. No real `gh`, no network, and the daemon stopped by the pid that owned its port.

Review: the first pass found two blockers, both real: the icon feature was not claimed and `get` had no
automatic fallback, so the app never rendered or called it; and untracked files were added only to
`checkout.diff.get`, which the app never calls, while its panel reads the modern stream. Both were fixed and a
recheck limited to them answered BLOCKER FIXED for each, with no new severe issue.

### P6.1 The MCP server and the core tool catalog (`odd/tasks/client-parity-p61-mcp-tools.md`)

The daemon exposes its own capabilities to an agent as MCP tools on `/mcp/agents`, behind a capability token
generated once per run, and injects that server into a Claude turn. Sixteen tools, eight work units including
one review-driven fix, and one probe; 767 tests green (684 before).

- **Transport.** JSON-RPC 2.0 over HTTP on one route that accepts `POST` and, only to answer like upstream,
  `GET`. `initialize` (echoing a supported `protocolVersion` and `2025-03-26` otherwise, `agent-mcp`/`2.0.0`),
  `notifications/initialized`, `ping`, `tools/list` and `tools/call`. Stateless: **no `Mcp-Session-Id` is ever
  issued**, because upstream serves it through `createMcpHandler(factory, { legacy: "stateless" })`
  (`bootstrap.ts:1678-1701`). A notification is `202` with no body and no `Content-Type`. A frame that is not
  JSON is `-32700`, valid JSON with no `method` is `-32600`, an unsupported method is `-32601`, an unknown tool
  or an unknown caller is `-32602`. Those protocol errors travel in HTTP 200; only the gates and the `405` use a
  status. A successful `tools/call` is never bare: like upstream's `addModelVisibleStructuredContent`, it
  carries one `text` block holding an `<key>_count`/`<key>_ids` summary and the pretty-printed JSON alongside
  `structuredContent`, because an agent reading only `content` would otherwise see an empty result.
- **Gates, in order.** Disabled (`404`, `{"error":"Agent MCP endpoint disabled"}`) → token (`401`,
  `{"error":"Unauthorized"}`) → method (`405`, `{"jsonrpc":"2.0","error":{"code":-32000,"message":"Method not
  allowed"},"id":null}`). The order is upstream's and it matters: a `GET` with a bad token answers 401, never 405.
- **The token.** One `uuid` v4 per daemon run, private in `DaemonState` with an accessor that documents it must
  never be logged, projected or echoed, compared with the existing constant-time helper. It authorizes nothing
  else, and the daemon password never authorizes this route — upstream accepts either
  (`auth.ts:136-155`); this daemon is deliberately stricter. It reaches exactly one place: the per-turn config
  file.
- **The catalog.** `list_workspaces`, `create_workspace`, `archive_workspace`, `list_agents`, `create_agent`,
  `send_agent_prompt`, `get_agent_status`, `get_agent_activity`, `cancel_agent`, `archive_agent`,
  `set_agent_mode`, `list_pending_permissions`, `respond_to_permission`, `list_providers`, `inspect_provider`,
  `list_models`. Names, titles, descriptions and `inputSchema` are upstream's, checked by dumping upstream's own
  catalog through its own schema conversion and diffing: 16 of 16 identical, including the `serverId` property
  upstream injects into host-routed tools. `tools/list` never carries `outputSchema`, because upstream's server
  never passes it to the SDK (`agent/mcp-server.ts:32-54`). Every family that has no backend here — terminals,
  schedules, heartbeats, browser, speech, hosts, plugins — is **absent**, not stubbed, and `tools/call` for one
  of those names is `-32602`, never `isError`.
- **The seam.** `mcp.rs` owns the transport and the `ToolCatalog` trait; `tools.rs` is the seam that validates the
  caller and dispatches by name; `tools/{workspace,agents,permissions,providers}.rs` own one family each, which
  let two writers fill eight tools each without sharing a file. A tool that mutates calls the same free function
  its ws counterpart calls (`lifecycle::create_agent`, `removal::archive`, `agent_config::set_mode`,
  `permissions::resolve`, `worktrees::serve`), so validation, messages and locks cannot drift.
- **Injection.** Only when `mcp.enabled` and `mcp.injectIntoAgents` are both true. The turn gets
  `--mcp-config <file>` naming `<claude_config_dir>/paseo/<agent id>/<uuid>.json`, whose body is upstream's
  `{"mcpServers":{"paseo":{"type":"http","url":"…/mcp/agents?callerAgentId=<id>","headers":{"Authorization":
  "Bearer <token>"}}}}` (`runtime-mcp-config.ts:45-57`). A wildcard bind becomes `127.0.0.1`. The file is deleted
  by a `Drop` guard held across the whole turn, so a clean, failed or cancelled turn all clean up.
  `--strict-mcp-config` is not added (upstream uses it only for model discovery) and no preapproval is added: with
  no per-agent tool policy upstream's `applyClaudeToolPolicy` changes nothing (`options.ts:96-106`), so a Paseo
  tool call reaches the user through the existing permission broker.
- **Config.** `mcp.enabled` and `mcp.injectIntoAgents` persisted in `config.json`, both defaulting to false, and
  `get_daemon_config` reports the real pair instead of the hardcoded false/false.

Divergences, all deliberate:

1. No `Mcp-Session-Id` and no standalone SSE stream; responses are `application/json`, and a notification is
   `202` with no body, which is what the SDK's stateless path does.
2. The capability token is always required; upstream leaves the route open when the daemon has no password and
   accepts a password bearer when it does.
3. The MCP config reaches Claude as a file, not as upstream's inline JSON on argv, so the token never lands in the
   process table.
4. No default preapproval, so every Paseo tool call is answered through the permission broker.
5. `callerAgentId` is validated against the agent registry; an unknown one refuses every call with `-32602`.
6. A family receives only the daemon state, not the caller agent, so the caller-relative defaults do not apply:
   `create_workspace` requires `path` or `projectId`, `create_agent` requires `workspaceId`, and `list_agents`
   without `cwd` lists across every working directory. Every one of those refusals names what is missing.
7. `create_workspace` serves only the branch-off worktree it can build: `isolation: "local"`,
   `checkout-branch`, `checkout-pr`, `title`, `branchName` and `background: true` are refused by name.
8. `create_agent` refuses `settings.systemPrompt` and `settings.features`; `send_agent_prompt` honours only
   omission and `interrupt` for `activeTurnBehavior`, and answers the dispatch shape
   `{success, disposition, status, guidance}` because this daemon has no message queue.
9. `notifyOnFinish` is accepted and ignored on both prompt tools: the answer points at `get_agent_status` and
   `get_agent_activity` instead of promising a notification that does not exist.
10. `serverId` is refused on every host-routed tool: this daemon has no remote hosts.
11. `cancel_agent` answers `success: true` only when a turn was actually in flight.
12. `get_agent_activity` projects the rows this daemon records, with upstream's prefixes where they map one to
    one; external tool input JSON is not echoed and there is no `error` row kind.
13. `inspect_provider` returns `features: []`: there is no draft-control catalog.
14. On Windows the per-turn file takes the config tree's default ACL; the `0600`/`0700` code is `#[cfg(unix)]`
    and is not compiled on this machine.
15. An unwritable per-turn config fails the turn instead of launching without the server.

#### Probe evidence

`parity-probe-p61-mcp.mjs` with `run-p61-probe.ps1` passed 29 of 29 checks against the real client on a temp
repository, a dedicated `PASEO_HOME` and a dedicated `CLAUDE_CONFIG_DIR`, with the fake `claude` and every other
`CLAUDE*` variable removed: the turn was handed an `http` `paseo` server whose url names the caller agent, its
bearer is a 36-character token, `initialize` answers `agent-mcp`/`2.0.0` and echoes `2025-06-18` while an
unsupported version falls back to `2025-03-26`, no session header is issued, a non-JSON frame is `-32700` and a
methodless frame is `-32600`, a notification is `202` with no body, `ping` answers `{}`, `tools/list` carries all
sixteen core tools with a title, a description and an object schema and no `outputSchema`, no deferred family
leaks in, `list_workspaces` sees the seeded workspace, `get_agent_status` names the agent, `speak` is `-32602`
rather than `isError`, an unknown agent is `isError` with a text content, `resources/list` is `-32601`, a missing
and a wrong bearer are both `401`, `GET` is `405` with `-32000`, and an unknown `callerAgentId` is refused. The
runner also proved the per-turn config file did not survive the turn.

Advisories:

1. The unit tests that build a `DaemonState` on a scratch home leave that directory behind; `tests/common/mod.rs`
   removes its own in `Drop`, and the new `tests/mcp.rs` follows it, but the `src` test modules do not.
2. A family cannot see the caller agent, so the caller-relative defaults in divergence 6 wait for a seam change.
3. `create_workspace` re-publishes the backend's notices on `push_events` while the ws path answers the asking
   socket only, so a socket may see the same upsert twice.
4. The provider family knows only `claude`; another id answers upstream's snapshot-manager text rather than
   pretending the provider exists.
5. `mcp` is persisted flat in `config.json`; upstream nests the same pair under `daemon.mcp`.

### P6.2 Tool policy, persistence, preapproval and caller defaults (`odd/tasks/client-parity-p62-tool-policy.md`)

Provider `paseoTools` policy and per-agent `toolPolicy.preapproved` are persisted, `/mcp/agents` resolves its
catalog per request from provider policy (with disabled tools absent and `-32602` on call), Claude receives exact
`--allowedTools` preapproval and injection gating, and caller identity flows through the tool seam for
caller-relative defaults. Six commits (T1–T5 plus one review-driven hardening fix) and one real-client probe;
815 tests green (767 before).

- **Two distinct upstream mechanisms, preserved.** Upstream keeps `providers.<providerId>.paseoTools`
  (`{ enabled?, disabledTools? }`) and per-agent `agent.config.toolPolicy` (`{ preapproved: McpToolRef[] }`)
  strictly separate:
  - `providers.<providerId>.paseoTools` (`paseo-tool-policy.ts:1-29`, `tools/policy.rs`) controls which tools
    are registered in `/mcp/agents` (`tools/list` and `tools/call`) for agents of that provider and gates
    whether `"paseo"` MCP config injection runs (`enabled: false` suppresses injection). Exact provider key
    lookup (no inheritance), `enabled: false` wins over everything except `"speak"` (still absent from this
    daemon's core catalog), and `disabledTools` hides named tools.
  - `agent.config.toolPolicy.preapproved` (`agent-types.ts:548-556`, `messages.ts:546-558`,
    `agent-storage.ts:29-37`) never filters `/mcp/agents`; it solely drives exact Claude `--allowedTools`
    preapproval and is persisted on `StoredAgent.config.toolPolicy` (omitted from `AgentSnapshot`, matching
    upstream `messages.ts:946-991`).
- **Config persistence & projection.** `DaemonConfig` gains top-level `providers: BTreeMap<String, ProviderConfig>`
  (`ProviderConfig { paseo_tools: Option<ProviderPaseoToolsPolicy> }`), persisted atomically in `config.json`
  and projected into `get_daemon_config_response` (`ws.rs::daemon_config_response`).
- **Per-request catalog resolution & fail-closed unknown callers.** `tools::catalog` resolves the caller agent
  and its provider policy once per request (`TopLevel | Known(Box<StoredAgent>) | Unknown(String)`). For a
  known caller, `tools/list` omits disabled tools and `tools/call` answers `-32602` (`Unknown tool`), never
  `isError`. Top-level (caller-less) requests see all 16 core tools (`bootstrap.ts:1687`). An unknown
  `callerAgentId` fails closed on both `tools/list` (`[]`) and `tools/call` (`-32602`).
- **Claude preapproval & injection gate.** `runner.rs::mcp_injection_file` skips writing the per-turn config
  file when `providers.<provider>.paseoTools.enabled == false`. `runner.rs::claude_args` maps
  `agent.config.tool_policy.preapproved` to `mcp__<server>__<tool>`, deduplicates preserving insertion order,
  and emits `--allowedTools=<comma-joined>` (`providers/claude/options.ts:96-106`,
  `@anthropic-ai/claude-agent-sdk/sdk.mjs:169`) only when non-empty. Both `lifecycle::normalize_tool_policy`
  and `runner::preapproved_mcp_tools` enforce an ASCII `[A-Za-z0-9_.-]` allowlist so neither live requests nor
  tampered disk records can smuggle commas, wildcards (`*`), parentheses, or whitespace into `--allowedTools`.
  Without policy, no `--allowedTools` flag is added; the capability token never enters argv, logs, registry, or
  projections.
- **Caller-relative defaults.** `CoreCatalog::call` threads `Option<&StoredAgent>` into all four tool families:
  - `create_workspace` defaults omitted `path`/`projectId` to `caller.cwd`, expands `~/` before checking
    `Path::is_relative()`, and resolves relative `path` against `caller.cwd`.
  - `create_agent` defaults omitted `workspaceId` to `caller.workspace_id` (refusing with
    `"Caller agent <id> has no current workspace"` when absent), inherits `background: true` from a background
    caller unless explicitly overridden, and stamps `"paseo.parent-agent-id": caller.id` (overriding any
    caller-supplied value).
  - `list_agents` defaults omitted/blank `cwd` to `caller.cwd` for agent-scoped calls while top-level calls
    keep listing across all working directories.

Divergences, all deliberate:

1. `providers` is persisted flat at the top level of `config.json` rather than under `agents.providers`
   (`persisted-config.ts:372`), matching `mcp`, `relay`, and `listen`. The wire `get_daemon_config_response`
   emits top-level `providers`, identical to upstream.
2. `lifecycle::validate` does not require each `toolPolicy.preapproved` `grant.server` to appear in
   `config.mcpServers` (`agent-manager.ts:6562-6572`), because this daemon has no external `mcpServers` client
   support yet and injects `"paseo"` directly.
3. Provider policy is resolved live per MCP request from `state.config.providers` rather than snapshotted in a
   separate `AgentManager.paseoToolPolicies` map; `DaemonState.config` is immutable per run, so both are
   equivalent today.
4. `toolPolicy.preapproved` server/tool identifiers are restricted to ASCII `[A-Za-z0-9_.-]` at ingress and
   before argv formatting to prevent `--allowedTools` comma/wildcard/rule-syntax smuggling.
5. Agent-scoped vs top-level schema differences on `create_agent`/`send_agent_prompt` remain as recorded in
   P6.1 S11 item 13.

#### Probe evidence

`parity-probe-p62-tool-policy.mjs` with `run-p62-probe.ps1` passed 18 of 18 checks (16 client/MCP checks plus
2 runner cleanup checks) against the real client on a temp repository, dedicated `PASEO_HOME` and
`CLAUDE_CONFIG_DIR`, with `fake-claude.exe` and all other `CLAUDE*` variables stripped: `get_daemon_config`
reported `providers.claude.paseoTools.disabledTools`, `AgentSnapshot` omitted `toolPolicy` while the persisted
agent JSON recorded `config.toolPolicy.preapproved`, agent A received exact deduplicated
`--allowedTools=mcp__paseo__list_workspaces,mcp__paseo__get_agent_status` with `--mcp-config`, zero wildcards
and zero token leakage in argv, agent B without `toolPolicy` received no `--allowedTools`, `tools/list` for a
`claude` caller omitted both disabled tools (14 tools) while calling `archive_agent` returned `-32602` (not
`isError`), top-level `tools/list` returned all 16 tools, `list_agents` without `cwd`, `create_workspace`
without `path`/`projectId`, and `create_agent` without `workspaceId` (stamping `paseo.parent-agent-id`) all
succeeded using caller defaults, no per-turn config file survived, and no `fake-claude` survived after port-PID
shutdown.

Review: independent read-only review over `9c7ebaeb5..41d578fb0` reported 2 blockers (comma/wildcard/rule-syntax
injection into `--allowedTools` including tampered disk records; unknown `callerAgentId` failing open on
`tools/list`) and 3 advisories (`~/` expansion before `is_relative` in `create_workspace`; hardcoded `cwd` in
`tests/agents.rs`; RAII cleanup in `paseo-store/src/config.rs` tests). All 5 were fixed in `b96ebccaf`, and a
scoped recheck answered FIXED for both blockers and all 3 advisories with 0 new blockers or advisories.

### P6.3 Live daemon config and P6 closure (`odd/tasks/client-parity-p63-live-config.md`)

`set_daemon_config_request` is served with atomic persistence, an in-memory swap and a live
`daemon_config_changed` broadcast, and `/mcp/agents` now serves upstream's top-level tool schemas to
caller-less requests, closing P6.1 S11 item 13. Six commits (`99594df83`, `4972ece41`, `901c7b179`,
`7eb45086e`, `6571ea96f`, `9a7e3c10c`), one real-client probe, 853 tests green (815 before).

- **Wire contract.** The request carries `{ requestId, config: <opaque patch> }` and the answer carries the
  **complete effective config** (`messages.ts:1847-1851, 5774-5782`), never a patch echo or a changed slice.
  There is no error field: a rejected patch answers `rpc_error` with `code: "handler_error"`,
  `requestType: "set_daemon_config_request"` and `Request failed: <reason>`
  (`messages.ts:4303-4311`, `session.ts:2546-2568`). `paseo-proto` does not depend on `paseo-store`, so the
  patch travels as `serde_json::Value` and the daemon deserializes it into `DaemonConfigPatch`.
- **Patchable subset.** `mcp.injectIntoAgents`, `providers.<id>.paseoTools { enabled?, disabledTools? }` and
  `removeProviders: string[]`. `mcp.enabled` is **not** mutable through the RPC, exactly like upstream's
  `MutableDaemonConfigPatchSchema` (`messages.ts:285-309`): it parses inside `mcp` and is dropped by the
  allow-list (`daemon-config-store.ts:404-437`). Every other upstream key parses and is ignored.
- **Merge semantics.** Objects merge per field, every array is replaced wholesale
  (`daemon-config-store.ts:100-119`), so patching only `paseoTools.enabled` preserves `disabledTools` and
  vice versa, while a second `disabledTools` patch replaces the list instead of appending. `removeProviders`
  deduplicates, rejects blank ids, is a no-op for unknown ids, and runs after the provider merge. A patch
  that changes nothing persists nothing and broadcasts nothing. Explicit `null` is rejected on the two
  fields that model "present but null" (`paseoTools.enabled`, `paseoTools.disabledTools`); absent means no
  change, matching Zod's `.optional()` which admits `undefined` and not `null`.
- **Atomicity.** Validation and the merge produce a candidate clone; `config.json` is written with the
  existing temp-file-plus-rename writer (`paseo-store/src/atomic.rs:30-56`) **before** the in-memory swap, so
  a failed write leaves memory untouched and a failed validation writes nothing. Concurrent patches serialize
  on the new `DaemonState.config_write` mutex held from the read through the swap, following the
  `checkout_write.rs:238-241` idiom. Upstream's promise-chain mutex and its post-apply rollback dance are not
  needed because nothing is applied before the write succeeds.
- **Mutable state.** `DaemonState.config` is a `tokio::sync::RwLock<DaemonConfig>`, consistent with
  `projects`/`workspaces`/`agents`. `server_info`, `daemon_config_response` and `mcp_injection_file` became
  async; every other reader clones inside a read guard and drops it before awaiting, so no guard crosses an
  `await` beyond its acquisition. `DaemonState::new` kept its signature, which is why all nine
  integration-test constructors compiled untouched.
- **Live effect, no restart.** The next agent turn re-reads the lock in `runner::mcp_injection_file` (a
  `paseoTools.enabled = false` patch stops `--mcp-config` injection on the very next turn) and the next
  `/mcp/agents` request re-resolves `tools::catalog` against the provider policy (a tool disabled live
  disappears from `tools/list` and answers `-32602` on `tools/call`).
- **Broadcast.** One `{ type: "status", payload: { status: "daemon_config_changed", config } }` per changed
  patch reaches every socket through `push_events`, before the correlated response resolves
  (`websocket-server.ts:2358-2366`, `messages.ts:4362-4367`). `StatusPayload::DaemonConfigChanged` already
  existed in `status.rs` but carried `sections` and was emitted nowhere; it now carries the full config and
  nothing else.
- **Caller-scoped schemas.** `CallerState` resolves a `ToolScope`, and `create_agent` / `send_agent_prompt`
  are served per scope exactly as `paseo-tools.ts:629, 1260-1345, 2016-2024` builds them: the agent variant
  defaults `notifyOnFinish` to `true` and admits `queue` in `activeTurnBehavior`
  (`["interrupt","steer","queue"]`, `messages.ts:1384`); the top-level variant defaults it to `false`,
  admits only `["interrupt","steer"]` (`messages.ts:1381`), and uses upstream's "Agent-scoped only: ..."
  wording. `queue` remains refused at call time (P6.1 S11 item 4), which is a recorded divergence, not an
  oversight.

Divergences, all deliberate:

1. `providers` stays flat at the top level of `config.json` (P6.2 divergence 1); the wire shape is unchanged.
2. Provider keys `enabled` and `additionalModels` are accepted and dropped because `ProviderConfig` models
   only `paseoTools`; upstream persists them (`messages.ts:188-194`).
3. `relay`, `usage`, `browserTools`, `metadataGeneration`, `agentProfiles`, `terminalProfiles`,
   `plugins` and `features` are accepted and ignored: this daemon reports them as static defaults in
   `get_daemon_config_response` and has no backing model. `relay` is dropped wholesale rather than partially
   applied, so upstream's "relay is controlled by a launch override" error has no analogue here.
4. No `daemon.manage` operation authorization: the ws is gated by the handshake password only, like every
   other request this daemon serves (`session.ts:2531-2542` is not ported).
5. `metadataGeneration` provider pruning and persisted `agents.providers` override pruning on
   `removeProviders` (`daemon-config-store.ts:141-155, 915-918`) are not implemented because neither structure
   exists in this daemon.
6. `mcp: null`, `providers: null` and `removeProviders: null` read as "no change" instead of failing the
   parse; only the two double-option fields enforce upstream's null rejection.
7. `Harness::restart` is test-only: it aborts the daemon task, clears the pid record and reloads
   `DaemonConfig::load` from disk exactly as the CLI does, which is what makes the restart assertion mean
   "the file survived" rather than "the process kept its memory".

#### Probe evidence

`parity-probe-p63-live-config.mjs` with `run-p63-probe.ps1` passed 29 of 29 checks (27 client checks plus 2
runner cleanup checks) against the real client on a temp repository, a dedicated `PASEO_HOME` and
`CLAUDE_CONFIG_DIR`, with `fake-claude.exe` and every other `CLAUDE*` variable stripped. The probe keeps two
raw WebSocket sessions on the wire contract (hello, session-enveloped request/response, broadcast) and uses
the real client only for the agent and the turn that hands it the MCP url and capability token:
`get_daemon_config` reported the file-backed defaults; `initialize` answered; an agent-scoped `tools/list`
returned all 16 tools with `queue` admitted and `notifyOnFinish` defaulting to `true`, while the caller-less
`tools/list` returned all 16 with `["interrupt","steer"]` and `false` (and `create_agent` `false`/agent
`true`); one patch set `disabledTools: ["list_workspaces"]` and `mcp.injectIntoAgents: false`, and the answer
carried the complete config with `mcp.enabled` still `true`, the array replaced wholesale and every untouched
section present; both sockets received exactly one `daemon_config_changed` carrying that same config and a
second window stayed silent; `config.json` persisted the patch atomically; the agent-scoped `tools/list`
then returned 15 tools without `list_workspaces`, calling it answered `-32602` with no `isError`, and the
top-level list still returned 16; the next turn ran with no `--mcp-config` inherited; a patch naming only
`mcp.enabled` answered unchanged and broadcast nothing; an invalid `removeProviders: [""]` answered
`rpc_error` with `handler_error` and left `config.json` untouched; a later `get_daemon_config` reported the
live values; no per-turn config file and no `fake-claude` survived the port-PID shutdown.

Review: independent read-only review over `1e39d8497..9a7e3c10c` reported 1 blocker and 5 advisories. The
blocker was delivery, not content: this daemon claims `ownedSubscriptions` unconditionally
(`state.rs:284`), and an owned socket hears a push only when the event name it sent to
`session.events.set_subscription` matches, while `pushed_to` compared against `message.message_type()`,
which is `"status"` for every status push. Upstream's subscribable name is
`status.daemon_config_changed` (`messages.ts:3568`), and `tagged()` stamped `subscriptionId` on only
three variants, so the client could neither receive nor attribute the event. Every integration-test socket
was legacy because `handshake()` sent no capabilities, so the "every socket" test asserted less than its
name claimed. Fixed in `f19383718`: `event_name()` resolves a status push to `status.<payload status>`,
`pushed_to` filters on that name, `tagged()` stamps `subscriptionId` into the `DaemonConfigChanged` payload
(optional, omitted on a legacy socket, and upstream's schema is `.passthrough()`, `messages.ts:4362-4367`),
plus an owned-handshake integration test and a unit test proving a differently-named subscription hears
nothing. The same batch fixed one change-caused advisory: the answer and the announcement were snapshotted
after `config_write` was released, so `commit_config_patch` now returns the payload built inside the lock
from the value it committed. Three advisories are recorded rather than fixed: the synchronous atomic writer
retries for up to 1 s inside the handler while holding `config_write`; a whole-struct rewrite would drop a
`config.json` key the model does not know; and a whitespace-only `removeProviders` id is rejected where
upstream's `min(1)` accepts it as an unknown-id no-op. A scoped recheck answered FIXED for the blocker and
for the advisory, with no new defect in the touched code, and noted one pre-existing edge outside this
change: any future broadcast status would face the same name mismatch unless it also maps its payload name.

### P4.1 - Codex as a second provider

Upstream paths in this section live under `packages/server/src/server/agent/providers/`;
`codex-app-server-agent.ts` is one directory deeper than the citations in
`odd/tasks/provider-p41-codex.md` suggest.

- **Transport.** `crates/paseo-daemon/src/codex/transport.rs` is a JSON-RPC client for `codex app-server`
  over newline-delimited JSON, generic over `AsyncRead`/`AsyncWrite` plus a spawn helper. It mirrors
  `app-server-transport.ts`: one object per line, LF-only split with a trailing CR stripped, a 128 MiB
  stdout line cap, ids starting at 1 and assigned under the pending lock, a pending map with a 14-day
  default and per-call timeouts, typed RPC errors carrying message/code/data, an 8 KiB stderr tail, and a
  close that rejects every pending request with "Codex app-server client is closed" before closing stdin
  and killing after a grace period. Child-initiated requests are dispatched to handlers that receive the
  inbound numeric id; an unknown method answers `{}` and a handler failure answers
  `{ "id": n, "error": { "message": ... } }`, exactly like upstream (`461-477`). The handshake is
  `initialize` with clientInfo `codex_app_server_daemon` and
  `{ experimentalApi: true, mcpServerOpenaiFormElicitation: true }`, then the `initialized` notification;
  nothing else is sent before it.
- **Provider registration.** The manifest is authoritative: `providers.rs` serves `auto` ("Default
  Permissions"), `auto-review` ("Auto-review") and `full-access` ("Full Access") with
  `defaultModeId: "auto-review"` (`provider-manifest.ts:82-106, 216-228`). Upstream's
  `DEFAULT_CODEX_MODE_ID = "auto"` is only the disabled-auto-review fallback, and `read-only` exists only in
  `MODE_PRESETS`, so neither is advertised. Models and thinking are dynamic: a cached, bounded probe spawns
  a dedicated app-server, handshakes, calls `model/list` and maps `displayName`, `description`, `isDefault`,
  `defaultReasoningEffort` and `supportedReasoningEfforts` into the existing provider model shape. The cache
  is in-memory with a 30 minute TTL, taken from `provider-refresh-schedule.ts:5`. A failed probe keeps the
  entry `Ready` with an empty catalog; a missing binary makes it `Unavailable`.
- **Turn.** One long-lived app-server child per agent, kept in `DaemonState.codex_sessions`. The first prompt
  sends `thread/start` with model, cwd and the mode preset (`auto` -> on-request/workspace-write/user,
  `auto-review` -> on-request/workspace-write/auto_review, `full-access` -> never/danger-full-access/user),
  persists `thread.id` as the agent's session id, and later prompts reuse it; `thread/resume` is sent only
  when `thread/loaded/list` does not already list it. `turn/start` is an acceptance ack: the native turn id
  arrives with `turn/started` and the settlement with `turn/completed`. Deltas, reasoning, tool items
  (`shell`, `apply_patch`, `<server>.<tool>`, `web_search`), plan updates and token usage map onto the
  existing timeline; `turn/diff/updated` is deliberately dropped. Cancel sends `turn/interrupt` with a 2 s
  timeout and waits for the native id when it is not known yet. A queued `turn/completed` is consumed before
  a child close is believed, so a turn that completes and exits is completed rather than failed. The Claude
  one-shot path is untouched.
- **MCP and preapproval.** Codex cannot take MCP servers on argv. The `paseo` server, with its
  caller-scoped URL and Bearer capability token, travels in `thread/start.config.mcp_servers.paseo` with
  `http_headers` (`codex-app-server-agent.ts:964-987, 6125-6130`), under the same gate Claude uses
  (`mcp.enabled`, `mcp.injectIntoAgents`, provider `paseoTools` enabled). Preapproved MCP grants overwrite
  only the servers they name with `enabled_tools`, `default_tools_approval_mode: "prompt"` and
  `tools.<tool>.approval_mode: "approve"` (`options.ts:67-90`). The token never reaches argv, logs, state or
  the timeline; the child argv is exactly `<binary> app-server`.
- **Approvals and elicitations.** Five child-initiated methods are served:
  `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `item/tool/requestUserInput`
  and its legacy alias, and `mcpServer/elicitation/request`. They surface as normal
  `agent_permission_request` events with upstream's names and kinds (`CodexBash`/tool,
  `CodexFileChange`/tool, `request_user_input`/question, `CodexMcpElicitation`/tool) and ids
  `permission-<approvalId|itemId>`. Decisions map literally: `{ "decision": "accept" | "cancel" |
  "decline" }`, `{ "answers": { <id>: { "answers": [<label>] } } }`, and
  `{ "action": ..., "content": ..., "_meta": null }`. A `url` elicitation or one with required schema
  fields is declined without asking. Pending state is isolated per provider and keyed by
  `(agentId, permissionId)`, so two agents with the same child item id cannot overwrite each other;
  `serverRequest/resolved` cancels the exact request by its numeric id. Deleting an agent closes its child
  and withdraws its pending requests.

Deliberate divergences (full list in the feature document's S10):

1. No Codex transcript history (`history` stays Claude-only); live rows are stream events only.
2. No `thread/fork`, `rollback`, archive handling for the child, goals, background terminals,
   collaboration modes, skills, `config/read` or legacy `codex/event/*` notifications.
3. Thinking ids are not validated against the dynamic catalog; `contextWindowMaxTokens` is a fixed 400k
   because `model/list` carries no window size; `isDefault` comes only from the payload.
4. The daemon has no notification timeline variant, so Codex `warning` rows are dropped, and usage rides the
   completed turn (`AgentStreamEvent::TurnCompleted.usage`, omitted when absent).
5. With the injection gate closed nothing named `mcp_servers` is sent, even when grants exist; `config` is
   `{}` rather than omitted when nothing is injected.
6. Question answers fall back to the first option per unanswered question, where upstream only falls back
   when no answer matched at all; non-pair grants are skipped with a warning instead of being written.
7. Thread setup requests use the transport's long default timeout and cannot be interrupted mid-request;
   `turn/started`/`turn/completed` are not filtered by `threadId` (latent while multi-agent threads are off);
   notifications queued after a settle are consumed by the next turn.
Follow-up closure (`57079e3cd`, `47d7e031a`): warning rows, live `usage_updated` events, thread-filtered
turn notifications, boundary queue draining, bounded and cancellable thread setup, archive releasing the
child, streamed output deltas, permission timeline rows (question cards and denied tool rows), matched-only
answers and thinking-id normalization are now served. The remaining entries are out of S7 scope (Codex
history, fork/rollback, goals, terminals, collaboration modes, skills) or accepted with a recorded reason in
the feature document's S10 closure table.

#### Probe evidence

`parity-probe-p41-codex.mjs` with `run-p41-probe.ps1` passed 17 of 17 checks on port 6881 against the
real daemon driving `fake-codex`: handshake; snapshot listing `claude` then `codex`; codex ready with
`auto-review` and three modes; models from `model/list` (`gpt-5.4`, thinking `low`/`high`, default
`high`); `create_agent` with provider codex and its three available modes; a turn that starts with
provider codex, streams "Hello world", completes and returns the agent to idle; the persisted
`{provider:"codex", sessionId:"thread-1"}`; a second prompt reusing the thread (1 `thread_start`, 2
`turn_start`); the captured `thread/start` carrying the caller-scoped paseo URL, a Bearer header,
`enabled_tools`, `default_tools_approval_mode` and `tools.<tool>.approval_mode`; argv without the token;
`approvalPolicy: "on-request"` and `sandbox: "workspace-write"` for auto-review; a `CodexBash` permission
round trip whose allow delivered `{"decision":"accept"}` to the child; a `!slow` cancel that delivered
`turn/interrupt` and settled canceled; and a cleanup with no daemon and no surviving `fake-codex`.

#### Review

Independent read-only review over `22ecb61f1..99f7fe4` reported 2 blockers and 9 advisories. Both blockers
were change-caused lifecycle defects in the new session layer, not protocol errors: a `biased` select polled
the child close before the notification queue, so a `turn/completed` written just before exit was settled
failed and the turn lost its usage; and deleting a Codex agent left its long-lived `app-server` child and
registry entry alive. The same batch fixed three cheap advisories: pending permissions are now keyed by
`(agentId, permissionId)` so two agents cannot overwrite each other, a late resolution keeps the codex
provider instead of falling back to Claude, and the Claude unavailable-provider test that the provider unit
had replaced was restored. Advisories recorded rather than fixed are the per-question answer fallback, the
14-day setup timeout that cannot be interrupted, thread-unfiltered turn notifications, the cross-turn event
queue, the missing permission timeline rows, and the empty-displayName/description fallbacks.





### P4.2 - Provider parity: Codex history, rewind and the recorded gates

Twelve commits close the remaining provider parity of the Rust daemon (`7f5ac24f9..446f2a842`);
nothing is pushed. Upstream citations are under
`packages/server/src/server/agent/providers/`, where `codex-app-server-agent.ts` lives.

- **Codex history.** `codex/history.rs` reads the agent's thread over its app-server child (starting one
  when there is none): `thread/read { includeTurns: false }` is only the mode probe, a legacy thread
  arrives whole with `includeTurns: true`, and a paginated one is walked with
  `thread/items/list { limit: 100, sortDirection: "asc" }` following `nextCursor` with a repeat guard
  (`thread-history.ts:89-236`). Items map onto the rows this daemon already serves - user and assistant
  messages with their provider ids, reasoning from summary or content, plan items as a completed `plan`
  tool call (`codex-app-server-agent.ts:1207-1226`), the four tool kinds through the live mappers, and
  `contextCompaction` as a completed compaction. Image and subagent items are dropped. Readings are
  cached per agent and invalidated when a turn settles, on archive/delete and on rewind; the live
  events still carry the rows, so the one-second poll only reports a new epoch and never replays them.
- **Compaction.** `thread/compacted` and the `contextCompaction` item completion are two channels for
  one row; per-turn counters make them pair so exactly one row is shown
  (`codex-app-server-agent.ts:6606-6615, 7249-7267`).
- **Claude usage.** The `result` line's usage now rides `turn_completed` on success and an
  `usage_updated` precedes `turn_failed` when the failed turn reported tokens
  (`providers/claude/agent.ts:5441-5443, 5465-5480`).
- **Notification gate.** The daemon reads `timeline_notifications` from the hello capabilities and drops
  `notification` rows for a socket that did not advertise it, on fetch and on live delivery
  (`client-capabilities.ts:42-45`, `session.ts:1584-1637`). A legacy socket never sees one.
- **Native thread archive.** `archive_agent_request` now also archives the Codex thread on a throwaway
  app-server after closing the child, best effort (`agent-manager.ts:2506-2521, 6815-6837`); a resume
  that answers "is archived" triggers `thread/unarchive` and one retry
  (`codex-app-server-agent.ts:162-168, 4595-4609`). There is no client unarchive request, so that
  recovery is the only unarchive path.
- **Rewind.** `agent.rewind.request` / `agent.rewind.response` are new proto messages, the only client
  path to `thread/fork` (the Rust proto had none). Codex advertises `supportsRewindConversation` only;
  the handler resolves the user message to its turn, forks with `beforeTurnId` while re-sending the
  parent's cwd, model and MCP config plus `excludeTurns: true` and `persistExtendedHistory: true`,
  adopts the fork as the persisted thread and lets the poll report the new epoch
  (`providers/codex/rewind.ts:51-113`, `agent-manager.ts:4377-4419`). A `files` or `both` request is
  refused, because Codex rewind is conversation-only (`codex-app-server-agent.ts:291-293`).
- **Thread routing.** Every provider notification is now dropped when it names another thread, not only
  the turn boundaries (`codex-app-server-agent.ts:6223-6231`).

Deliberate divergences, all recorded in the feature document's S10: a fork re-sends the mode preset
upstream does not send; the replacement is reported by the poll rather than pushed in the handler;
rewind disconnects the child instead of switching the live runtime's thread id; the fork always uses
`beforeTurnId` because the transport has no version handshake to know whether `thread/rollback` exists;
the Codex history reading is cached until a turn settles, a rewind or an archive; a duplicate compaction
on the same channel is not dropped by item id; Claude rewind is still out of scope. Four pre-existing
races stay open and are recorded: a cancel can beat an already-queued completion, `turn/start` is not
cancellable, the pinned `close` race, and an archived turn that outlives the cancel wait can settle
failed.

The independent review reported **one blocker and ten advisories**. The blocker was change-caused: a
successful but empty history read was treated like a failed one, so a rewind to the first user message (whose
fork holds no rows) kept serving the pre-rewind rows and epoch. `read_rows` now returns a `Result`, an empty
reading gets its own snapshot with a new epoch and is cached, and only a failed read keeps the previous
reading. Two advisories were fixed with it (the live compaction check normalizes the item type first, and the
resume-time unarchive tolerates "no archived rollout found"); the rest are recorded in S10 #21-#27. Verdicts:
protocol correctness sound after the blocker, lifecycle sound, security clean, Claude bytes change only by the
two recorded usage fields, wire compatibility clean.

#### Probe evidence

`parity-probe-p42-parity.mjs` with `run-p42-probe.ps1` passed **14 of 14** checks on port 6882 against
the real daemon driving `fake-codex`: handshake; a completed prompt; the thread rows in order with
provider `codex`; the mode probe followed by the legacy body; exactly one compaction row; a legacy
socket with no notification row and a capable socket with it; the fork with `threadId`, `beforeTurnId`,
`excludeTurns`, `persistExtendedHistory`, cwd, model and the MCP config; the persisted fork
`thread-2`; the replaced epoch with the shorter row set; the files refusal; the native archive of
`thread-2`; and a cleanup with no daemon and no surviving `fake-codex`.


### P4.3 — Turn-loop hardening and the advisories that fit

**Commits** `fada0b71e` .. `a0d45cfa7`, branch `rust-rewrite`, local only. Feature document:
`odd/tasks/provider-p43-hardening.md`.

- **9b, a cancel no longer hides a queued completion.** `event_loop` drains every notification already
  waiting for its thread into a pending queue and processes them in order before believing an
  `Interrupt::AlreadyIdle`; a `turn/completed` that raced the cancel settles the turn with its own status
  and usage. The cancel booleans became a `CancelPhase` enum, and the per-note dispatch moved to
  `handle_note` (`codex-app-server-agent.ts:6223-6231`).
- **9c, `turn/start` honours a cancel.** `start_native_turn` gives the acknowledgement
  `INTERRUPT_TIMEOUT` to land; if it does, the loop starts in `CancelPhase::Pending` and interrupts on
  `turn/started`, so a cancel that merely races the ack does not kill the child. If the ack never arrives
  the child is closed and the turn settles `Canceled`, the same cleanup a cancelled setup call uses.
- **9d, a spent close is never polled.** The loop builds `transport.closed()` inside the select instead of
  pinning it once; once the client is closed the future answers immediately, queued notifications are read
  first, and re-polling a completed future is impossible by construction.
- **9e, a turn the daemon closed settles canceled.** Archive and delete close the child when their 5 s
  cancel wait expires. `TransportError::Closed` now means exactly that (only `CodexTransport::close` sets
  it; a failed write in the write loop reports the child as exited), so the turn settles `Canceled` and
  does not resurrect the archived record with `Error`, `requires_attention`, `last_error` or
  `turn_failed`.
- **#22, a failed history read backs off.** `CachedCodexHistory` carries `retry_after` (5 s); inside the
  window the previous reading is served without acquiring the child again, and `history::invalidate`
  clears the window so a settled turn, archive, delete or rewind still reads.
- **#24, the compaction row carries its `turnId`.** Additive optional field on
  `TimelineItem::Compaction`, filled from `thread/compacted` and from `item/completed` through the single
  `compaction_row` builder and from the history row's turn. Claude's compaction stays without one.
- **#25, the pre-acknowledgement wording.** An id the daemon sent whose turn has not started is refused with
  "Cannot rewind before the provider acknowledges the submitted prompt"
  (`agent-manager.ts:4392-4394`); an id the thread holds, or one a fork dropped after its turn ran, keeps
  the not-found wording. `SentMessage` records the acknowledgement at `turn/started`.
- **#26, the missing tests.** The repeated-cursor guard, the `fileChange`/`mcpToolCall`/`webSearch` rows,
  the item-then-turn timestamp fallbacks and millisecond conversion, and the `agent.rewind.request` /
  `agent.rewind.response` round trip. The catalog test found a real P4.2 gap: both rewind types were
  missing from `KnownMessage::TYPES`, so `is_malformed_known` did not recognize them.

Still open and recorded in the feature document's S9: #21 (the Codex fetch is still awaited on the socket
loop), #23 (the unused `archived=false` branch), #27 (the page-only-notification filter order), Claude
rewind, P2 terminals and P7.

Deliberate divergences, all in the feature document's S12: the additive `turnId`; a daemon-closed child
settles canceled; the 2 s ack grace before interrupting; the 5 s failed-read window; the rebuilt close
future; the `TYPES` listing.

The independent review reported **no blocker and three advisories**. Two were change-caused and fixed in
the same batch: a broken write no longer reports the daemon's own `Closed` (so a real crash still fails),
and the pre-acknowledgement wording is limited to a prompt no turn acknowledged (a fork-discarded prompt
keeps the not-found wording). The third was coverage: the 9c grace branch and the archived record after a
canceled turn now have tests. Verdicts: protocol correctness sound, lifecycle sound, security clean,
Claude bytes unchanged apart from the additive field, wire compatibility clean.

#### Probe evidence

Both probes still pass against the real daemon driving `fake-codex`: `run-p42-probe.ps1` **14 of 14** on
port 6882 (unchanged from P4.2) and `run-p41-probe.ps1` **17 of 17** on port 6881. The full suite is
**1001 passed / 0 failed**, `cargo fmt --all --check` clean and `cargo clippy --workspace --all-targets`
0 warnings.


### P2 — Terminals

**Commits** `9ecf7d08a` .. `1370a1270`, branch `rust-rewrite`, local only. Feature document:
`odd/tasks/terminals-p2.md`.

- **The wire is modelled.** `paseo-proto` carries `TerminalInfo`, the directory pair
  (`subscribe_terminals_request`/`unsubscribe_terminals_request`/`terminals_changed`), create, attach
  with `restore.mode` (`live`/`visible-snapshot`/`full-snapshot`), `terminal_input`, kill, capture,
  `terminal.rename.request` and `terminal_stream_exit`, all listed in `KnownMessage::TYPES`
  (`messages.ts:3342-3476, 7260-7409`).
- **PTYs live in the daemon.** `portable-pty` and `vt100`; `crates/paseo-daemon/src/terminal`. ConPTY's
  startup queries (`ESC[6n` and friends) are answered or every shell blocks; `Child::try_wait` is
  polled because ConPTY never EOFs while the master lives.
- **The socket never waits on a provider read.** A per-socket deferred queue carries answers computed
  off the socket task, and the Codex history fetch and the one-second poll use it
  (`crates/paseo-daemon/src/ws.rs`). This is P4.3 advisory #21, closed here because the terminal
  stream needed the same primitive.
- **Streaming.** `subscribe_terminal_request` allocates slots `0..=255`, answers
  `{terminalId, slot, subscriptionId?, error: null}`, then queues the restore; output rides binary
  `Output` frames; `terminal_stream_exit` ends an observation on process death; a lagged socket gets
  a fresh directory and a fresh screen.
- **Capture and rename.** `capture_terminal_request` resolves negative indices and clamps them the way
  `terminal-capture.ts:15-59` does; `terminal.rename.request` keeps upstream's three refusals and the
  OSC 0/2 title reaches `TerminalInfo.title`.

Deliberate divergences, all recorded in the feature document's S14: PTYs in process (a restart closes
shells); the `vt100` screen instead of headless xterm (replay covers the visible screen, no
10 000-row history); no activity tracking, attention notifications, auto title from OSC 633 or
`isScript`; the directory subscription kept per socket; the `serial2 = "=0.2.30"` resolver pin, because
0.2.31+ needs `dlltool` which this GNU toolchain lacks; `Child::try_wait` polling for exit.

Still open and recorded: `terminal_attention_required` and the activity hooks, killing a workspace's
terminals on archive, P7 relay/hub, Claude rewind, Codex provider subagents and images, #27 and #23.

The independent review reported **4 blockers and 8 advisories**, all blockers change-caused and fixed in
one batch: a `.cmd`/`.bat` target was handed to portable-pty as a pre-escaped line and re-quoted into
corruption (now a generated script, with a double quote refused); `subscription.release.request` ignored
terminal streams and directories and leaked slots (now released by id); a missing cwd silently started the
shell in the user's home (now refused); and the reader thread held the `Terminal`, so every killed
terminal leaked a thread, a ConPTY pair and a screen (now a `Weak`). Verdicts after the fix: protocol
correctness sound, lifecycle sound, security sound, Codex/Claude regression sound, wire compatibility
sound. Remaining advisories, recorded in the feature document: capture and replay cover the visible screen
only, `stripAnsi` has no effect, workspace resolution needs an exact cwd match, Windows path comparison is
case-sensitive, the #21 poll serves a cached snapshot after a turn, deferred fetches are unbounded, and the
older `close_items` test prose still says terminals always fail.

#### Probe evidence

`parity-probe-p2-terminals.mjs` with `run-p2-probe.ps1` passed **13 of 13** checks on port 6883 against
the real daemon and a real shell: handshake with `terminalCollection`; an empty directory subscription;
create; the pushed directory; list; attach with a slot and an owned id; chunked replay; binary input and
output; capture; rename with the title in the directory; kill; `close_items`; and a cleanup with no
daemon left. `run-p42-probe.ps1` stayed **14 of 14** and `run-p41-probe.ps1` **17 of 17**. The full suite
is **1042 passed / 0 failed**, `cargo fmt --all --check` clean and `cargo clippy --workspace --all-targets`
0 warnings.

### P2 closure — activity, attention and the workspace archive

**Commits** `af3a9b12c` .. `08d7b650d`, branch `rust-rewrite`, local only. Feature document:
`odd/tasks/terminals-p2-closure.md`.

- **The wire grew.** `TerminalInfo.activity` carries `{state, attentionReason?, changedAt}` with an
  epoch-millisecond `changedAt`; `terminal_attention_required` carries upstream's payload;
  `archive_workspace_request` / `archive_workspace_response` are now modelled.
- **Activity has two producers.** A hook report (`POST /api/terminal-activity`, loopback and per-terminal
  token, `204`/`400`/`403`) and a user interrupt. Every create bakes `PASEO_TERMINAL_ID`,
  `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL` into the shell, and the tracker follows
  upstream's transitions: a hook `idle` after `running` finishes, `needs-input` becomes
  `needs_input`, and a second `idle` changes nothing.
- **Attention and the directory.** `terminal_attention_required` rides the push feed and is tagged with the
  subscription of a socket that named the event; each activity change re-emits `terminals_changed` so the
  client repaints its buckets.
- **Archiving a workspace.** The app archives with `archive_workspace_request`, which this daemon used to
  drop; it now answers `archivedAt` or the plain-string error, reusing the shared teardown. The teardown
  kills the workspace's PTYs before archiving the record, so attached streams get `terminal_stream_exit`
  and the directory empties, while a sibling workspace's terminals survive.
- **Advisories closed.** `stripAnsi` is documented and pinned as a no-op on a plain screen (as upstream's
  buffer is), path containment folds case on Windows, workspace resolution takes the longest active
  containing directory, a hidden timeline row is filtered before paging (#27), and the dead unarchive
  branch is gone (#23).

#### Probe evidence

`parity-probe-p2-terminals.mjs` with `run-p2-probe.ps1` passed **17 of 17** on port 6883 against the real
daemon and a real shell: the original thirteen (handshake, empty directory, create, pushed directory, list,
attach with a slot, chunked replay, binary input and output, capture, rename, kill, `close_items`, cleanup)
plus the environment each create bakes, a hook that finishes and announces `Terminal finished`, the
directory carrying the activity snapshot, and an archive that answers and leaves no terminal.
`run-p42-probe.ps1` stayed **14 of 14** and `run-p41-probe.ps1` **17 of 17**. The full suite is
**1072 passed / 0 failed**, `cargo fmt --all --check` clean and `cargo clippy --workspace --all-targets`
0 warnings.

The independent read-only review reported **0 blockers and 7 advisories**. Four were defects of this
change and were fixed in one batch: the interrupt test could not fail because the frame reader swallowed
the announcement (it now scans before its list request and carries a positive control), path resolution
never normalized dots and dropped the archived exact match, a wildcard IPv6 bind baked an IPv4 URL, and
the loopback gate of the unauthenticated activity route had no test. The rest are recorded: the filtered
page copies the projection when a socket hides notifications, the token compare is not constant time
(upstream's is not either), the capture test cannot distinguish a future ANSI-stripping implementation,
and the pre-existing remove-update ordering.

### Terminal agent hooks — the loop that makes attention real

**Commits** `c12dde49d` .. `1b852c481`, branch `rust-rewrite`, local only. Feature document:
`odd/tasks/terminal-agent-hooks.md`.

- **The CLI reports.** `paseo hooks <agent> <event>` is two required positionals, driven only by
  `PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL`. It maps Claude's
  `UserPromptSubmit` to `running`, `Stop`/`StopFailure`/`SessionEnd` to `idle`, and `Notification` to
  `needs-input` only when stdin's `notification_type` is `idle_prompt`; Codex's prompt and tool events
  are `running`, `PermissionRequest` is `needs-input`, `Stop` is `idle`. The POST is a hand-written
  HTTP/1.1 exchange with a 500 ms budget, and every failure path exits 0, so a hook never breaks the
  agent. It never resolves a Paseo home.
- **The setting is real.** `enableTerminalAgentHooks` is persisted in `config.json`, patchable through
  `set_daemon_config_request`, and projected in `get_daemon_config_response` and
  `daemon_config_changed` instead of the previous hardcoded false.
- **The installer.** Enabled, at boot or on a live change, it appends the env-gated wrapper
  `if [ -n "$PASEO_TERMINAL_ID" ]; then "${PASEO_HOOK_CLI:-paseo}" hooks <agent> <event>; fi` under
  `matcher: ""` with `timeout: 10` to `~/.claude/settings.json` (override `CLAUDE_CONFIG_DIR`) and to
  `~/.codex/hooks.json` (override `CODEX_HOME`), the latter with the `commandWindows` twin. Installation
  is marker-based, preserves user entries and is a no-op the second time; disabling removes only the
  marker entries; shutdown never uninstalls.
- **The shell finds the CLI.** Each create now bakes `PASEO_HOOK_CLI` with the daemon's own executable,
  so the wrapper does not depend on `paseo` being on `PATH`.

Divergences, all deliberate:

1. No OpenCode plugin is installed: this daemon cannot launch OpenCode, so the plugin would have no
   consumer. The CLI still answers an `opencode` pair as the silent no-op upstream gives an unknown
   provider.
2. The hook URL must be `http://`; anything else is a silent no-op, because the route is plain HTTP on
   loopback and no TLS client is added.
3. The POST is a hand-written HTTP/1.1 exchange instead of `fetch`, with the same body, the same 500 ms
   budget and the same silence about the answer.
4. Exit 0 is pinned on every failure path, including a provider or stdin error that upstream leaves
   unspecified.
5. Claude receives upstream's POSIX wrapper and no `commandWindows` twin, because Claude's hook schema has
   none; on Windows that wrapper needs a POSIX shell, which is inherited behavior.
6. `enableTerminalAgentHooks` is persisted flat at the top level of `config.json`, like `mcp` and
   `relay`; upstream nests it under `daemon.`. The wire field is unchanged.
7. Shutdown leaves the hooks on disk until the setting is disabled, matching upstream.

#### Probe evidence

`parity-probe-hooks.mjs` with `run-hooks-probe.ps1` passed **10 of 10** on port 6884 against the real
daemon and a real `paseo.exe`: the default installs nothing, enabling answers and writes both files, the
Claude wrapper carries the exact command and the Codex wrapper its Windows twin, a created terminal
exposes `PASEO_HOOK_CLI` and the activity environment, the installed hook marks it `working`, the next
hook finishes it and announces `Terminal finished`, and disabling leaves the user's own entry alone.
`run-p2-probe.ps1` stayed **17 of 17**, `run-p41-probe.ps1` **17 of 17** and `run-p42-probe.ps1`
**14 of 14**. The full suite is **1099 passed / 0 failed** (1072 before), `cargo fmt --all --check`
clean and `cargo clippy --workspace --all-targets` 0 warnings.

The independent read-only review reported **1 blocker and 11 advisories**. The blocker — the exact wrapper
strings were asserted nowhere, so a regression dropping the env gate would install a hook firing in every
session — is fixed with byte-for-byte assertions plus a probe that runs the installed Windows wrapper.
Eight change-caused advisories were fixed in the same batch: the user's file is written atomically, the
Codex marker also accepts the snake_case `command_windows` twin, a stale wrapper is replaced instead of
skipped, stdin is read only after the environment gate and never from a terminal, name resolution shares
the 500 ms budget, and four test gaps (budget, empty variable, no home, positive control) are covered.
Two are recorded: re-serialization sorts the user's JSON keys, and the end-to-end proof is the probe
rather than an in-repo test.

### Codex provider subagents and images — what the daemon already knew

**Commits** `3874a4ce3` .. `394f01209`, branch `rust-rewrite`, local only. Feature document:
`odd/tasks/codex-provider-subagents.md`.

The daemon used to drop three Codex thread items on the floor: `imageView`, `collabAgentToolCall` and
`subAgentActivity`. All three are now rows, and Codex's own children finally reach the client's
subagent track.

- **Images are markdown, not a row kind.** `imageView` and `imageGeneration` become an
  `assistant_message` whose text is `\n\n![Image](<source>)\n\n`, with the source turned into a
  `file:` URI and percent-encoded exactly as `encodeURIComponent` does (`provider-image-output.ts:238-276`).
  Windows drive paths, UNC shares and the extended-length prefix are all handled, and every backslash and
  closing parenthesis is escaped. A base64 payload with no file becomes the provider's own sentence:
  `Image output was omitted because it was not available as a file path or URL.`. Adjacent image rows
  merge into one assistant entry, which is exactly why upstream wraps each in blank lines.
- **Sub-agent cards are tool calls.** `collabAgentToolCall` and `subAgentActivity` become a
  `tool_call` named `Sub-agent` with `detail.type: "sub_agent"`, carrying `subAgentType`,
  `description`, `log` and `actions` (`tool-call-mapper.ts:1064-1134`). The status follows
  upstream's vocabulary: `error`/`errored` fails a card only for `wait` and `closeAgent`,
  `shutdown` is canceled, `notFound` is failed, and a spawn's child statuses decide the card.
- **Children get a family of their own.** `agent.provider_subagents.list.request`,
  `.timeline.get.request` and the `.update` stream carry descriptors
  (`id`, `parentAgentId`, `parentSubagentId`, `provider`, `title`, `description`, `status`,
  `createdAt`, `updatedAt`, `toolCallId`, `cwd`, `subtitle`), the child's projected timeline page,
  and `upsert`/`timeline`/`remove` updates. The store lives in memory with sticky upserts: an omitted
  field keeps its value, an explicit null clears it, a finished child never reverts to running, and
  `createdAt` is the first upsert.
- **The gate is a capability, the promise is a claim.** The update stream reaches only a socket whose
  hello advertised `provider_subagents`; `features.providerSubagents`,
  `providerSubagentNesting` and `projectedSubagentTimeline` are claimed because the RPCs behind them
  are answered, which is the rule `tests/features.rs` enforces.

Divergences, all deliberate:

1. A base64 provider image is never materialized to a file: this daemon has no attachments store, so the
   omitted sentence is what it emits.
2. Child text is not streamed. A child's row is appended whole when its item completes, so the pane never
   shows duplicated text.
3. A child `turn/completed` settles the descriptor, and a settled card is never reopened by a later child
   turn.
4. Provider-subagent removal has no Codex signal, so nothing removes a descriptor; it goes away with the
   session that owned it.
5. The legacy mirrored `codex/event/item_completed` channel only establishes a child route and never
   renders a row, matching `codex-app-server-agent.ts:2086-2088`.
6. Nothing removes a parent's descriptors when the agent is deleted. Upstream has `store.deleteParent`
   and an "Agent is archived" guard; this daemon has neither, so descriptors live until the process
   exits. Accepted advisory: the archive and removal paths carry no signal the store can hook without
   widening this phase.
7. A child that emits between turns is not observed. Notifications are routed only inside the event
   loop and `drain_queued` still filters by the root thread. Accepted advisory: the parent path
   already had that shape, and children make it visible.

#### Probe evidence

`parity-probe-codex-subagents.mjs` with `run-codex-subagents-probe.ps1` passed **9 of 9** on port
6886 against the real daemon and a real `paseo.exe`: a capable socket sees one `Sub-agent` card per
child, folded from the spawn and its activity under the spawn's call id, `child-1` upserts with its
title, task, card id and completed status, `child-2` nests under it,
the child's own spawn and message arrive as `timeline` updates, `list` answers both children oldest
first, `timeline.get` answers a projected page with a non-empty epoch, a socket **without** the
capability hears no provider update while still hearing the turn (positive control first), an
`!image` turn becomes a `file://` markdown row, and cleanup leaves no daemon and no fake provider.
`"run-p41-probe.ps1"` stayed **17 of 17**, `run-p42-probe.ps1` **14 of 14**, `run-p2-probe.ps1` **17 of
17** and `run-hooks-probe.ps1` **10 of 10**. The full suite is **1171 passed / 0 failed** (1104 before),
`cargo fmt --all --check` clean and `cargo clippy --workspace --all-targets` 0 warnings.


The independent read-only review of `3874a4ce3..007252270` reported **3 blockers and 7 advisories**, and
every blocker reproduced on the repo's own fixture. The first: a `subAgentActivity` whose child was
already routed was folded into the launch card *and* rendered as a second card (and, replayed from
history, stayed `running` forever) — the card is now consumed and re-sent under the spawn's call id,
and a replayed activity folds and settles. The second: the legacy mirrored channel read `params.item`
where the app-server sends `params.msg.item`, so S8.4 was dead code guarded by a test that fed a shape
the provider never emits; both the reader and the test are now real. The third: children were never
rebuilt from history, so a restarted daemon claimed `providerSubagents` with an empty `list` — the
history read now walks the spawn routes recursively, bounded like upstream, and seeds descriptors and
child rows without broadcasting. Five advisories were real defects of this change and are fixed in the
same batch: the `projected_subagent_timeline` capability now gates the child page and answers the
upgrade row, the two request families report their real `requestId` on a malformed body, same-second
same-second
`createdAt` ties keep spawn order, `imageGeneration` writes `{ "prompt": null }` and measures base64
length before stripping padding, and two misleading test names are gone. Two advisories are recorded
rather than changed (divergences 6 and 7), plus one residual: two simultaneous *cold* history reads of the
same agent can both replay a child's rows.


### Daemon hardening, Claude transport audit, provider-subagent residuals and old advisories (`55c75b51b..1d8acb43d`)

Feature ledger: `odd/tasks/daemon-hardening-and-residuals.md`. Closed on `rust-rewrite` with
`cargo fmt --all --check` clean, `cargo clippy --workspace --all-targets` 0 warnings,
`cargo test --workspace --no-fail-fast` **1196 passed / 0 failed / 0 ignored** (+25 over the 1171
baseline), and all five parity probes passing (`codex-subagents` 9/9, `hooks` 10/10, `p2` 17/17,
`p41` 17/17, `p42` 14/14).

1. **Official-tools-only audit of the Claude transport (S2)**: read-only audit confirmed
   `paseo-daemon` only spawns the user's installed `claude` binary directly without a shell
   (`crates/paseo-daemon/src/runner.rs:523-544`), never reads or injects `ANTHROPIC_*`, OAuth
   tokens, keychains, or provider credentials, has no outbound HTTP dependency
   (`crates/paseo-daemon/Cargo.toml:11-37`), and treats `~/.claude/projects/**/*.jsonl` transcripts
   strictly read-only (`history/claude.rs:81-98`, `removal.rs:136-138`). Two opt-in, non-transcript
   writes under `$CLAUDE_CONFIG_DIR` / `~/.claude` are accepted and documented (both default
   `false`): per-turn ephemeral MCP config JSON (`runner.rs:431-520`) and marker-scoped `hooks`
   entries in `settings.json` (`agent_hooks.rs:227-318`).
2. **Provider-subagent residuals closed (S3–S5)**:
   - `ProviderSubagents::delete_parent` (`crates/paseo-daemon/src/provider_subagents.rs:200-224`)
     atomically clears a deleted/archived parent's descriptors, timelines, and order entries under
     `inner -> timelines -> order` and emits `remove` updates in list order via
     `DaemonState::forget_provider_subagents` from `removal::delete`, `removal::archive`, and
     `worktrees::archived_agents` (`7e274cf2f`, hardened in `1d8acb43d`).
   - `codex/session.rs` routes non-root `threadId` notifications in both `drain_queued` (removing
     `for_this_thread`) and `drain` while keeping root and unthreaded late notices dropped
     (`3570241a4`). Idle-time emissions without an active turn remain flushed on the next `drain`
     (accepted tradeoff, no background task added).
   - `DaemonState::codex_history_locks` serializes concurrent cold `codex::history::snapshot_for`
     reads per agent without holding a `StdMutex` across `.await`, preventing duplicate
     `thread/read` RPCs and duplicate child rows; cleaned up in `codex::history::forget` (wired
     from `removal::archive`, `removal::delete`, and `worktrees::archived_agents`) and
     `DaemonState::forget_bookkeeping` (`e56975126`, hardened in `1d8acb43d`).
3. **Five open advisories closed (S6–S10)**:
   - Terminal activity token comparison at `crates/paseo-daemon/src/server.rs:447` now uses
     `crate::ws::constant_time_eq` (`cb33756f4`).
   - `stripAnsi` contract pinned with real SGR bytes (`\x1b[31mstrip-marker\x1b[0m`) crossing a real
     PTY, verified on the live binary `TerminalOpcode::Output` stream, and asserted through
     `ws::capture_terminal` for both `stripAnsi: true` and `false` (`c8baeaf75`, `1d8acb43d`).
   - `Projection::page_where` in `crates/paseo-daemon/src/history/projection.rs` replaces
     `projection.clone()` in `ws::visible_page`, also fixing leading-notification `Before`
     underflow/inverted cursors, trailing-notification `has_newer`, and interleaved-notification
     `After` contiguity (`945eee933`).
   - `crates/paseo-daemon/src/agent_hooks.rs` uses a local `OrderedObject`/`OrderedValue` so
     installing/uninstalling hooks preserves user JSON key order with zero new crates (`1edd18f42`).
   - `worktrees::run_archive` now runs `archived_agents` and `remove_directory` (with
     `spawn_blocking` fallback) before emitting `remove`, and `ws::spawn_archive` offloads both
     `paseo_worktree_archive_request` and `archive_workspace_request` via `DeferredReply` +
     `BroadcastOnDrop`, keeping the socket loop responsive to `ping` while preserving `!path.exists()`
     on response and disconnect-safe broadcasts (`799c81cdd`).

The independent read-only review of `bd178f507..799c81cdd` reported **2 blockers and 5 advisories**.
Both blockers (the integration `stripAnsi` test bypassing `ws::capture_terminal` with plain text,
and `worktrees::archived_agents` not calling `codex::session::forget` to drop `codex_history_locks`)
plus Advisories 1 and 2 (`delete_parent` atomicity and `archived_at.is_some()` test synchronization)
were fixed in one bounded correction batch (`1d8acb43d`), and the scoped recheck closed with
**0 blockers remaining**.
