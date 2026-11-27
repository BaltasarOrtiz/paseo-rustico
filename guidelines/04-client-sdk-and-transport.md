# 04 — Client SDK and transport

`@getpaseo/client` is the only supported way to speak to the daemon from JavaScript. The app,
the CLI, plugins and the desktop all use it; none of them touch raw sockets.

## 1. Layout

| File | LOC | Responsibility |
| --- | ---: | --- |
| `src/index.ts` | 1 331 | `createPaseoClient`, `createPaseoApi`, public type surface |
| `src/daemon-client.ts` | 7 884 | `DaemonClient`: connect, correlation, reconnect, typed helpers |
| `src/connection/` | 816 | `ConnectionSubscriptions`, `OwnedSubscriptions`, `LegacySubscriptions` |
| `src/daemon-client-*transport*.ts` | ~1 000 | E2EE relay, metrics, WebSocket, utils, types |
| `src/diff/` | 336 | diff stream subscription (opcodes `0x40–0x42`) |
| `src/hosts/` | 239 | connected-hosts actions |
| `src/node/` | 300 | Node connector + SSH tunnel |
| `src/terminals/`, `terminal-stream-router.ts` | 261 | terminal ops, opcode routing |
| `src/creation/`, `provider-snapshots/`, `compat/` | 630 | creation lifecycle, snapshot cache, legacy shims |

## 2. Two exports, two audiences

```ts
createPaseoApi(...)     // capability-only boundary: workspaces, agents, terminals,
                        // providers, config. No connection lifecycle.
createPaseoClient(...)  // PaseoApi + connection lifecycle + subscriptions
```

The app may import the low-level driver from `@getpaseo/client/internal/daemon-client`
during migration; new SDK-shaped code imports from the facade. Plugins borrow an API over
their selected host's client; plugin subprocesses get the same facade over a host-owned IPC
transport.

## 3. Configuration

```ts
{
  url, clientId, clientType?, appVersion?,
  auth: password | token | (() => Promise<…>),
  transportFactory?, webSocketFactory?,
  e2ee?, connectTimeoutMs, reconnect?, liveness?, capabilities?,
  sessionPermissions?
}
```

## 4. Lifecycle

```text
connect() → attemptConnect() → transport → hello → server_info accepted
```

```ts
type ConnectionState =
  | { state: "connecting" }
  | { state: "connected" }
  | { state: "disconnected", reason, nextRetryAt, failureCode }
  | { state: "closed" }
  | { state: "disposed" };
```

| Behaviour | Value |
| --- | --- |
| Reconnect backoff | base 1 500 ms, max 30 000 ms, exponential |
| Connect timeout | 15 000 ms |
| Liveness ping | every 10 s; 15 s timeout; 2 failures before reconnect |
| Foreground probe | two 5 s windows back to back, then reconnect without backoff |
| Default RPC timeout | 60 000 ms |

Auth and security failures disable reconnect. A socket that died while the OS had JS
suspended stays `OPEN` and accepts sends, so only inbound frames prove liveness; a single
frame that takes longer than two windows is not survivable, and the fix is smaller
daemon-to-client frames, not a longer window.

## 5. Request helpers

- `sendRequest` — one predicate over the inbound stream; `rpc_error` becomes
  `DaemonRpcError`.
- `sendCorrelatedRequest` — matches `responseType` **and** `payload.requestId`.
- `sendNamespacedCorrelatedSessionRequest` — derives the response name by replacing
  `.request` → `.response`.

## 6. Subscriptions

```ts
type OwnedSubscription<T> = {
  subscriptionId: string;
  ready: Promise<void>;
  subscribe(observer): () => void;
  release(): void;
};
```

- `ConnectionSubscriptions` switches between owned and legacy modes at `server_info` time.
- `OwnedSubscriptions` routes by `payload.subscriptionId`, buffers at most 128 bootstrap
  updates, drops the snapshot and re-subscribes on overflow, re-issues on reconnect, and IDs
  change per connection.
- `subscribeTimeline(agentId, observer, handler, reportError)` also synthesizes
  `agent.timeline.subscription_restored` and `agent.timeline.error`.

## 7. Errors

| Type | Carries |
| --- | --- |
| `DaemonConnectionError` | `code: "DAEMON_CONNECTION_LOST" \| "DAEMON_REQUEST_TIMEOUT"`, `serverId`, `outcome: "unknown"` |
| `DaemonAuthenticationError` | `.reason` |
| `DaemonRpcError` | `requestId, requestType, code, serverId, userMessage` |
| `DaemonProtocolError` | `code: "invalid_response"` |
| `PingTimeoutError` | — |
| `TerminalKeepUnsupportedError` | — |
| `DiffSubscriptionError` | — |

## 8. Creation ownership

Creation is owned by the daemon across socket lifetimes. A workspace request may include its
initial agent and prompt.

- Workspace readiness is published **before** provider startup; the app navigates on
  disk-ready and observes the rest.
- Callbacks do not advance the workflow. Resource reservations in an acknowledgement are
  identities, not ready records.
- The creation journal (`server/creation/`) owns identity and execution for both legacy and
  modern creation RPCs. Requesting progress never selects a different journal.
- It keeps cumulative milestones and permanent IDs under an operation kind and idempotency
  key. Reconnect subscribes to that key; retries join active work or reuse committed stages.
- A persisted resource alone cannot prove a provider accepted its initial prompt. An
  interrupted side effect with no conclusive receipt returns **unknown outcome** rather than
  repeating.
- Agent registration commits creation. Rejecting the first prompt is a turn error on that
  agent; reporting creation failure leaves an orphaned agent and invites a second Create.
  Receipt replay must not resend the prompt.
- On an older host the client adapts keyed creation to the legacy create/send sequence, and
  cannot continue after the client process disappears. Requested IDs or receipts an old host
  cannot honour produce an unsupported error.

## 9. Invariants

1. No client constructs a socket by hand; the SDK owns framing, correlation and reconnect.
2. A request id is correlated on the response's `payload.requestId`, never on message order.
3. Subscription ids are per-connection and never persisted across connections.
4. Reconnect re-establishes demand from the owner, not from React render state.
5. A connection failure has a typed code; callers never string-match messages.
