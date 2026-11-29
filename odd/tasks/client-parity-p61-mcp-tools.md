# Client parity P6.1 - the MCP server and the core tool catalog

Objective: expose this daemon's own capabilities to an agent as MCP tools over `/mcp/agents`, behind a
per-run capability token, with the core catalog restricted to capabilities this daemon already delivers, and
inject that server natively into a Claude turn.
Branch: `rust-rewrite`. Delivery: one commit per work unit; no push, PR or merge without asking. Test runner:
`cargo test --workspace`, cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff:

    P6.1 is the first slice of P6: make the daemon expose its own capabilities to an agent as MCP tools, and
    inject that catalog into a Claude turn.

    In scope:
    1. **`/mcp/agents`**: a streamable-HTTP MCP endpoint (GET and POST) on the daemon, `initialize`,
       `notifications/initialized`, `ping`, `tools/list`, `tools/call`. Authenticated by a random capability
       token per daemon run, never by the daemon password; the token is accepted only from the
       `Authorization: Bearer` header and never persisted or logged.
    2. **The core tool catalog**, only for capabilities this daemon already delivers: `list_workspaces`,
       `create_workspace`, `archive_workspace`, `list_agents`, `create_agent`, `send_agent_prompt`,
       `get_agent_status`, `get_agent_activity`, `cancel_agent`, `archive_agent`, `set_agent_mode`,
       `list_pending_permissions`, `respond_to_permission`, `list_providers`, `inspect_provider`,
       `list_models`. Names, descriptions and JSON input schemas come verbatim from upstream
       `packages/server/src/server/agent/tools/paseo-tools.ts`; do not invent one.
    3. **Claude native injection**: when the config enables MCP and injection, a Claude turn receives the
       `paseo` HTTP MCP server (`?callerAgentId=<id>`, bearer token) through `--mcp-config`, plus the exact
       preapproval the upstream Claude provider uses. No token in argv, no token in the registry, no token in a
       log.
    4. **Config and policy**: persist `mcp.enabled` and `mcp.injectIntoAgents` (today
       `crates/paseo-daemon/src/ws.rs` hardcodes both false) and resolve the enabled tool set at registration
       time, so a disabled or undelivered tool is **absent** from `tools/list`, never rejected at call time.

    and the user's answer to the single scope question: "P6.1: MCP y catálogo core".

S2. `/mcp/agents` is JSON-RPC 2.0 over HTTP, stateless, not the ws protocol. There is no
    `SessionMessage`, `KnownMessage` or `SocketState` anywhere in this path; the handler receives
    `&Arc<DaemonState>` and the caller id.
    Upstream serves it statelessly (`bootstrap.ts:1678-1701`, `createMcpHandler(() => server, {
    legacy: "stateless" })`), so **no `Mcp-Session-Id` is ever issued** and no per-session state is kept
    between requests. The handoff's trap about echoing `Mcp-Session-Id` describes the generic SDK path, not
    this server; the divergence is recorded in S10.
    - One route serves `GET` and `POST` (`bootstrap.ts:1789-1791` mounts post, get and delete). Only `POST`
      carries JSON-RPC; any other method answers exactly upstream's
      `405` with `{"jsonrpc":"2.0","error":{"code":-32000,"message":"Method not allowed"},"id":null}`
      (`bootstrap.ts:1741-1751`).
    - With `mcp.enabled` false the route answers `404` `{"error":"Agent MCP endpoint disabled"}`
      (`bootstrap.ts:1703-1710`).
    - Served methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`.
    - `initialize` echoes the client's `protocolVersion` when it is one of the versions upstream's SDK
      supports (`2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`, `2024-10-07`) and answers
      `2025-03-26` otherwise; `serverInfo` is `{"name":"agent-mcp","version":"2.0.0"}` and capabilities
      report `tools` (`mcp-server.ts:32-35`, SDK `_oninitialize`). The echoed value is never regenerated per
      request.
    - A notification (no `id`) gets `202` with an empty body and no JSON-RPC response.
    - Errors use the JSON-RPC codes upstream's SDK emits: `-32700` parse, `-32600` invalid request,
      `-32601` method not found, `-32602` invalid params (this includes an unknown tool name and a schema
      violation, `server/dist/mcp-*.mjs:1603-1617`), `-32603` internal. A malformed frame is one of these
      errors, never a panic and never an HTML 500.
    - `tools/call` results: success is upstream's handler result — `content` plus `structuredContent`, with
      `isError` omitted when it is not set (`mcp-server.ts:16-28`). A handler failure is
      `{"content":[{"type":"text","text":<message>}],"isError":true}` inside HTTP 200
      (`server/dist/mcp-*.mjs:1626-1634`). Transport and auth failures are HTTP status codes. The two are
      never mixed.
    - Responses are `application/json`. No SSE stream is produced for a request; the client may advertise
      `Accept: application/json, text/event-stream` and a JSON body is a legal answer to it (S10).

S3. Authentication is a capability token generated once per daemon run.
    - It is accepted only from `Authorization: Bearer <token>`; no query parameter, no cookie, no
      `X-Api-Key`.
    - The daemon password never authorizes this route; the route is exempt from the password gate exactly like
      `/api/files/download`, and useless without the token.
    - Compared in constant time, reusing the existing comparison rather than writing a second one.
      Upstream compares with `timingSafeEqual` behind a length guard and, when the daemon has no password,
      leaves the endpoint open (`auth.ts:136-155`). This daemon follows the handoff instead: the token is
      always required and a daemon password never authorizes the route. Recorded as a deliberate, stricter
      divergence in S10.
    - It lives only in `DaemonState` for the run and, per turn, in the injected config file. Never written to
      `projects.json`, `workspaces.json`, `agents.json`, `daemon.json`, a transcript, or any log line.
    - A missing or wrong token is HTTP 401 with no token echo.

S4. The core catalog is exactly the sixteen names in S1 item 2, and nothing else.
    - Name, `title`, `description` and `inputSchema` are byte-identical to upstream's registration for that
      tool in `packages/server/src/server/agent/tools/paseo-tools.ts`. A writer reads the registration itself;
      it never derives a schema from memory.
    - The enabled set is resolved when the catalog is built, per run. A tool that is disabled by policy or has
      no backend in this daemon is **absent** from `tools/list`; it is never registered and then refused.
    - Every `tools/call` input is validated against the tool's schema before any in-process call runs.
    - A mutating tool behaves exactly like its ws counterpart: same validation, same error messages, same
      locks. Where a ws handler owns the logic, the shared function is extracted and both callers use it; no
      registry write is duplicated and no second validation is written.
    - Locks: registry writes take `workspace_write`, worktree writes `worktree_write`, git writes
      `git_write`. No lock is held across an `.await` that is not the operation itself, and no lock is held
      across an MCP response write.
    - Updates produced by a tool call reach clients through the existing broadcast feeds
      (`agent_changes`, `agent_events`, `push_events`), never through a ws `notices` queue.

S5. Claude injection.
    - Injected only when `mcp.enabled` **and** `mcp.injectIntoAgents` are true; otherwise the argv is exactly
      what it is today.
    - The file is written per turn under the agent's private config directory, with the `paseo` server entry
      carrying the `/mcp/agents?callerAgentId=<agent id>` URL and the bearer token as an HTTP header, in the
      exact JSON shape upstream's `runtime-mcp-config.ts` produces for a Claude provider.
    - Passed as `--mcp-config <file>`. The token never appears in argv: upstream's Claude SDK passes
      `--mcp-config` as inline JSON (`providers/claude/query.ts:100-126`), which would put the token on the
      command line, so this daemon uses the file form instead (S10). `--strict-mcp-config` appears only for
      model discovery upstream and never on an agent launch (`providers/claude/model-discovery.ts:72-73`), so
      it is not added here.
    - Preapproval: upstream derives it from the agent's tool policy — `mcp__<server>__<tool>` for every grant in
      `toolPolicy.preapproved`, with no wildcard and no built-in Paseo allowlist
      (`providers/claude/options.ts:96-106`), and when no policy is present it adds nothing. This daemon has no
      per-agent tool policy (S7 item 4), so the exact upstream result is an empty preapproval and no
      `--allowedTools` flag; a Paseo tool the agent does call reaches the user through the existing permission
      broker. The mechanism is implemented so a policy can feed it later; widening the default set is a
      separate decision and is not taken here (S10).
    - The file is removed after the turn, including on a failed or cancelled turn.
    - `--dangerously-skip-permissions` is never added for this; that flag stays bound to the existing bypass
      mode.

S6. Config. `DaemonConfig` gains an `mcp` block with `enabled` and `inject_into_agents`, both defaulting to
    false, serde-`camelCase`, persisted atomically like every other field. `get_daemon_config_response`
    reports the real values instead of the hardcoded `false`/`false` at
    `crates/paseo-daemon/src/ws.rs:1151-1158`.

S7. Out of scope, with the reason recorded:
    1. The stdio MCP bridge: only the Claude runner exists in this daemon today, so a provider that speaks
       only stdio cannot be reached; that is P6.2.
    2. Terminal, schedule, heartbeat, browser, speech (`speak`), host/hub and plugin tool families: this daemon
       has no backend for them, so they are absent from the catalog, not stubbed.
    3. The daemon acting as an MCP **client** of an external MCP server.
    4. Per-agent policy persistence beyond the two config toggles, unless upstream's shape is unambiguous; if it
       is not, the divergence is recorded in S10.
    5. Any new dependency.

S8. Architecture and build rules.
    - New modules: `crates/paseo-daemon/src/mcp.rs` (transport and token) and
      `crates/paseo-daemon/src/tools.rs` (the catalog), registered in `crates/paseo-daemon/src/lib.rs`.
    - `paseo-daemon` only; `paseo-proto` gains nothing, because MCP is not the ws wire contract.
    - No new dependency: the JSON-RPC subset and the response framing are small with `axum` + `serde_json`.
      If a crate (`rmcp`) turns out to be the right call, the user is asked once first and it is never added
      silently.
    - Rust MSRV 1.89, lints `all` + `pedantic` as warnings, max 100 lines per function, no `unsafe`, no shell.

S9. Tests. RED first, every named success and refusal covered. Tests use temp `PASEO_HOME` and temp
    repositories only; no network, no real `claude`, no real provider. A test that builds a `DaemonState`
    on a temp home removes that home when it finishes, the way `tests/common/mod.rs` already does in its
    `Drop`; an integration test uses the harness, which cleans itself.
    Transport: `initialize`, the initialized notification, `ping`, `tools/list`, `tools/call`, a missing
    token, a wrong token, a malformed frame, an unsupported method, `GET` and `POST`, and the session header
    echo.
    Catalog: one test per tool for its success and its named refusal, plus an absent deferred tool.
    Injection: the config file's contents, the `--mcp-config` argument, no token in argv, and nothing injected
    when disabled.
    End to end: the real route over HTTP against a started daemon.

S10. Deliberate divergences, each with the upstream evidence and the reason.
     1. The handoff's trap says `initialize` answers with `Mcp-Session-Id`; upstream's server is stateless
        (`bootstrap.ts:1678-1701`) and issues none. This daemon issues none either, and never reads the header.
     2. Upstream's route accepts a valid daemon-password bearer and is open when no password is configured
        (`auth.ts:136-155`); here the capability token is always required and the password never authorizes.
        Stricter than upstream, on the handoff's instruction.
     3. Upstream delivers the MCP config to Claude as inline JSON on argv (`providers/claude/query.ts:100-126`);
        here it is a file, so the token never reaches argv.
     4. No default preapproval: upstream's set comes from `toolPolicy.preapproved`, which this daemon does not
        persist, so nothing is preapproved and a Paseo tool call is answered through the permission broker.
     5. Responses are plain `application/json`; no SSE stream is served for a request, and notifications are
        `202` with no body, as the SDK does in its stateless path (`server/dist/index.mjs:561`).
     6. `GET` exists on the route only to answer `405` as upstream does (`bootstrap.ts:1741-1751`); no
        standalone SSE stream is offered because there are no sessions.
     7. `callerAgentId` is read from the query string like upstream (`bootstrap.ts:1752-1758`), but this daemon
        validates it against the agent registry and refuses an unknown one; upstream merely forwards it.
     8. The tool set is resolved per run from the two config toggles. Upstream resolves it per agent from
        `providerSettings[providerId].paseoTools` (`paseo-tool-policy.ts:14-25`); a per-agent policy is out of
        scope here, so the run-wide set is the whole catalog.
     9. A successful `tools/call` carries no `isError` key. Upstream's server adds it only when a
        handler sets it (`agent/mcp-server.ts:16-28`) and its wire codec never fills it in
        (`server/dist/src-*.mjs:2387-2398`), so an explicit `false` would be a field no upstream
        client ever sees. The unit test pins the absence rather than a value.
    10. The `202` for a notification carries no `Content-Type`, because upstream answers it with a
        bodyless `Response` (`server/dist/index.mjs:561`).
    11. `callerAgentId` is validated against the agent registry: a name that no agent holds refuses
        every call with `Invalid params`. Upstream forwards the value unchecked.
    9b. The persisted key is `mcp.enabled` / `mcp.injectIntoAgents` at the top level of this daemon's config
        file. Upstream persists the same pair under `daemon.mcp.injectIntoAgents`
        (`packages/server/src/server/persisted-config.ts:280`, `config.ts:555`); this daemon's config file has
        always been flat (`listen`, `hostnames`, `relay`, ...), so nesting only `mcp` would be worse. The wire
        payload is unchanged and still carries `mcp.{enabled,injectIntoAgents}`.

S11. Known gaps in the catalog, each one a place where this daemon has less than upstream serves. None is
     silent: the call answers `isError` with a message naming what is unsupported.
     1. `create_workspace` cannot default `path` to the caller's workspace, because a family receives only the
        daemon state. `path` or `projectId` is therefore required. The same seam gap makes `create_agent` require
        an explicit `workspaceId` and `list_agents` list across every `cwd` when none is given.
     2. `create_workspace` serves the branch-off worktree it can actually build: `isolation: "local"` and the
        `checkout-branch`/`checkout-pr` modes are refused by name, and `title`, `branchName` and
        `background: true` are refused because the ws create request cannot carry them.
     3. `create_agent` refuses `settings.systemPrompt` and `settings.features`: the stored request has no field
        for either.
     4. `send_agent_prompt` honours only omission and `interrupt` for `activeTurnBehavior`; `steer` and `queue`
        are refused. Its answer is the dispatch shape `{success, disposition, status, guidance}`, not upstream's
        `{deliveryStatus, messageId}`, because this daemon has no message queue.
     5. `notifyOnFinish` is accepted and ignored on both prompt tools: there is no finish subscription, so the
        answer always points at `get_agent_status` and `get_agent_activity` instead of promising a notification.
     6. `serverId` is refused on every host-routed tool: this daemon has no remote hosts, and it never claims one.
     7. `cancel_agent` answers `success: true` only when a turn was actually in flight; the shared ws function
        answers the agent, not that fact, so the turn is read first.
     8. `get_agent_activity` projects the rows this daemon records, with upstream's prefixes for the ones that map
        one to one. External tool input JSON is not echoed and there is no `error` row kind, because
        `TimelineItem` has none.
     9. `inspect_provider` always returns `features: []`: there is no draft-control catalog here.
     10. On Windows the per-turn config file takes the default ACL of the config tree. The `0600`/`0700` code is
         `#[cfg(unix)]` and is therefore not compiled on this machine.
     11. An unwritable per-turn config fails the turn rather than launching without the server: an agent that
         silently loses its tools is worse than a turn that does not start.
     12. The model-visible summary lines walk the payload in sorted key order; upstream walks insertion order,
         so an object holding several arrays can number them differently. The text is a convenience for the
         model, and `structuredContent` -- the machine-readable half -- is the same object either way.
     13. The catalog always serves upstream's **agent-scoped** variants of `create_agent` and
         `send_agent_prompt`. Upstream resolves those two registrations from whether a caller agent id exists;
         the agent-scoped pair defaults `notifyOnFinish` to true, admits `queue` in `activeTurnBehavior` (the
         top-level enum is only `interrupt`/`steer`), and words `send_agent_prompt` as "Paseo supplies caller
         identity". A caller-less request therefore caches a schema whose defaults, enum and description
         upstream would not have emitted for it. The injected agent turn is the consumer this phase targets.

## Tasks

T1. MCP transport: the `/mcp/agents` route, the capability token and the tool interface.
    S2, S3, S8. Route: delegated (writer). Status: done (this commit).
    Files: crates/paseo-daemon/src/mcp.rs (new), crates/paseo-daemon/src/lib.rs,
    crates/paseo-daemon/src/server.rs, crates/paseo-daemon/src/state.rs.

T2. Config persistence and the daemon-config response. S6, S8. Route: delegated (writer), parallel with T1.
    Status: done (this commit).
    Files: crates/paseo-store/src/config.rs, crates/paseo-daemon/src/ws.rs, crates/paseo-daemon/tests/daemon_config.rs.

T3. The core tool catalog. S4, S8. Route: delegated (two writers, disjoint family files), sequential after T1.
    Status: done (the scaffolding commit plus this one).
    Files: crates/paseo-daemon/src/tools.rs (the seam), crates/paseo-daemon/src/tools/workspace.rs,
    crates/paseo-daemon/src/tools/agents.rs, crates/paseo-daemon/src/tools/permissions.rs,
    crates/paseo-daemon/src/tools/providers.rs.

T4. Claude injection. S5, S8. Route: delegated (writer), sequential after T1 (needs the token). Status: done
    (this commit).
    Files: crates/paseo-daemon/src/runner.rs, crates/paseo-daemon/tests/fixtures/fake_claude.rs,
    crates/paseo-daemon/tests/claude_runner.rs.

T5. End-to-end endpoint tests over HTTP. S2, S3, S4, S9. Route: delegated (writer), sequential after T3.
    Status: done (this commit; the `serve` seam it needed landed just before it).
    Files: crates/paseo-daemon/tests/mcp.rs (new).

T6. Docs, probe and independent review. Route: inline (parent). guidelines/33 section P6.1, a probe under
    H:/GitHub Projects/paseo-upstream-client, and an independent read-only review because the Risk line names
    items 1, 2 and 3. Status: done. The review found one blocker (accepted, verified against upstream and
    fixed) and three advisories (all addressed), and its recheck of the blocker answered FIXED with nothing
    still broken.

## Log

L1 (user request, verbatim): the P6.1 handoff, "Handoff - Paseo daemon Rust rewrite, phase P6.1 (the MCP server
and the core tool catalog)", whose scope section is quoted in S1, plus the user's answer to the single scope
question: "P6.1: MCP y catálogo core".

L2 (baseline evidence, verified not trusted): `rust-rewrite` at `8fbf6d437`, `.gitignore` modified and
uncommitted. `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` exit 0 with no
warning lines; `cargo test --workspace --no-fail-fast` exit 0 with 684 passed and 0 failed.

L3 (upstream evidence, read not remembered): MCP SDK pin `@modelcontextprotocol/sdk 1.29.0` plus
`@modelcontextprotocol/server 2.4.0` (`packages/server/package.json:118-120`). Server info is
`{name: "agent-mcp", version: "2.0.0"}` and each tool registers `title`, `description` and `inputSchema`
only, never `outputSchema` (`agent/mcp-server.ts:32-54`). Route mounted at `bootstrap.ts:1789-1791`; the
capability token is a per-run `randomUUID()` at `bootstrap.ts:699`; auth at `auth.ts:136-155`. Injected
server name `paseo`, path `/mcp/agents`, shape
`{type: "http", url: "<base>?callerAgentId=<id>", headers: {Authorization: "Bearer <token>"}}`
(`agent/runtime-mcp-config.ts:45-57`). Claude preapproval is `mcp__<server>__<tool>` from
`toolPolicy.preapproved` (`providers/claude/options.ts:96-106`), and `toolPolicy` is optional on the session
config (`protocol/src/agent-types.ts:576`). Sixteen core registrations in `agent/tools/paseo-tools.ts`:
`create_workspace` 1437-1578, `list_workspaces` 1579-1601, `archive_workspace` 1603-1645, `create_agent`
1646-2005, `send_agent_prompt` 2010-2166, `get_agent_status` 2167-2209, `list_agents` 2210-2268,
`cancel_agent` 2269-2292, `archive_agent` 2293-2321, `list_providers` 3175-3194, `list_models` 3196-3223,
`inspect_provider` 3249-3309, `get_agent_activity` 3311-3349, `set_agent_mode` 3350-3373,
`list_pending_permissions` 3374-3407, `respond_to_permission` 3408-3436.

L4 (engram): no Engram memory tool is exposed in this session's catalog, so
`odd/tasks/client-parity-p61-mcp-tools.md` is the single source of truth and the mirror stays pending.

L5 (T2 delivered): `McpConfig` in `paseo-store::config` with `enabled` and `inject_into_agents` defaulting to
false, re-exported from the crate root; `daemon_config_response` now reads the real values instead of the
hardcoded pair. Tests: three store tests (defaults, save/load round-trip, a file without the block) and one
daemon test that starts the harness with both flags true; the existing defaults test still passes unchanged.
The RED evidence included a behavioural one: re-hardcoding the pair in `ws.rs` made the daemon test fail with
`left: false` / `right: true`, proving the test pins the projection and not just the struct.
`Harness::start_with_config` was added in `tests/common/mod.rs` and `start_full` now shares its body through a
private `start_configured`.

L6 (user decision, asked once because it is a trust choice, not a detail): the injection ships with no
preapproval. Question put verbatim: "Upstream no preaprueba nada cuando el agente no trae `toolPolicy` (y
este daemon todavía no la persiste). ¿Qué hago con el preapproval de las tools de Paseo en el turno de
Claude?"; answer: "Nada, como upstream". So a Paseo tool the agent calls reaches the user through the
existing permission broker, and `archive_workspace`, `archive_agent` and `cancel_agent` keep requiring an
approval. No preapproval helper is written at all: with no policy upstream's `applyClaudeToolPolicy`
returns the options unchanged, so a function that takes an always-empty list would be dead code. When a
policy source ever lands, the one-line `mcp__<server>__<tool>` rendering is the whole mechanism.

L7 (T5 delivered): `crates/paseo-daemon/tests/mcp.rs`, fourteen end-to-end checks over a real loopback
listener against a real `DaemonState`, with a deliberately minimal HTTP/1.1 client over `TcpStream` because
the workspace has no client crate and none was added. The suite could not be honestly RED: T1-T4 already
shipped the route and the catalog, so the writer proved the assertions bite with a negative control instead
(pointing the helper at a wrong path made 9 of 14 fail), and said so rather than fabricating a failure.
Two server facts it recorded: gate order is disabled -> token -> method, so a `GET` with a bad token
answers 401, never 405; and protocol errors travel in HTTP 200 while the gates and the 405 use a status.
Its claim that a success carries `content: []` was wrong, and the review caught it (L10).

L8 (probe): `parity-probe-p61-mcp.mjs` with `run-p61-probe.ps1`, against the real client on a temp repository,
a dedicated `PASEO_HOME` and a dedicated `CLAUDE_CONFIG_DIR`, with `PASEO_CLAUDE_BINARY` pointing at
`target/debug/fake-claude.exe` and every other `CLAUDE*` variable removed. 29 of 29 checks passed, plus the
runner's own check that no per-turn config survived the turn. The daemon was stopped by the pid owning its
port and no `fake-claude` survived. Real `claude` was never run.

L9 (the read-the-whole-file trap, hit and recovered): `guidelines/33-client-parity-findings.md` is 2162 lines,
so a whole-file `read` returned only its first 2000 and writing that back truncated the tail. It was restored
with `git checkout --`, and the new section was appended with a real append (2162 -> 2263 lines). The lesson
belongs in the phase report: never read a large file and write it back.

L10 (independent review, one blocker accepted after verifying it against upstream):
`mcp-server.ts:17` calls `addModelVisibleStructuredContent`, and `paseo-tool-serialization.ts:42-56` turns
a handler's empty `content` into one text block holding a `<key>_count`/`<key>_ids` summary and the
pretty-printed JSON. Sixteen handlers return `content: []`, so upstream's success result is never empty and
ours was: an agent would have seen nothing where upstream guarantees the payload. Fixed in `mcp.rs`
(`model_visible_content`), with a unit test for the summary lines and the success test flipped to assert the
text block. The summary lines follow sorted key order instead of insertion order, recorded in S12.
Three advisories from the same review were also fixed: eight `inputSchema`s carried a root
`additionalProperties: {}` that the SDK's own conversion strips (only `z.object().passthrough()` emits it,
which is why `create_agent` keeps it); `mcp_base_url` now maps a wildcard IPv6 bind to `::1` instead of
claiming a family-aware substitution it did not perform; and the catalog's fixed choice of upstream's
agent-scoped `create_agent`/`send_agent_prompt` variants is recorded in S13 instead of being assumed.
The review found nothing on the credential trail, the auth path, the deletion of the per-turn file,
absent-versus-refused, locks, input validation or the config contract.

Risk: item 1 (the config file is persisted and the injected per-turn file is written and deleted), item 2 (a new
unauthenticated HTTP route, a capability token, and a credential that must never reach argv, the registry or a
log) and item 3 (the MCP tool catalog is a contract agents cache: names, required fields and descriptions must
match upstream byte for byte).
