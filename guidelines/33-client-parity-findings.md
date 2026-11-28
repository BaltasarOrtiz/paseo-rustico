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
