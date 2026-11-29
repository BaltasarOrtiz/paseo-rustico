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

S2. `/mcp/agents` is JSON-RPC 2.0 over streamable HTTP, not the ws protocol. There is no `SessionMessage`,
    `KnownMessage` or `SocketState` anywhere in this path; the handler receives `&Arc<DaemonState>` and the
    parsed caller id.
    - One route serves `GET` and `POST`; axum 0.8 merges them with `.route(path, get(h).post(h))`.
    - Served methods: `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`.
    - The client sends `Accept: application/json, text/event-stream`. `initialize` answers with an
      `Mcp-Session-Id` response header; the value is echoed for later requests, never regenerated per request.
      The protocol version and server name/version are whatever upstream pins and are echoed, not invented.
    - `initialize` reports the capabilities upstream reports, and `tools` at least.
    - A notification (no `id`) gets no JSON-RPC response: HTTP 202 with no body.
    - A malformed JSON frame is a JSON-RPC `-32700`/`-32600` error object, never a panic and never a 500.
    - An unsupported method is a JSON-RPC `-32601` error, and its HTTP framing is what upstream's SDK emits.
    - `tools/call` failures are `{ content, isError: true }` inside HTTP 200. Transport and auth failures are
      HTTP status codes. The two are never mixed.
    - `tools/call` for a name that is not registered is a JSON-RPC error (unknown tool), not `isError`.

S3. Authentication is a capability token generated once per daemon run.
    - It is accepted only from `Authorization: Bearer <token>`; no query parameter, no cookie, no
      `X-Api-Key`.
    - The daemon password never authorizes this route; the route is exempt from the password gate exactly like
      `/api/files/download`, and useless without the token.
    - Compared in constant time, reusing the existing comparison rather than writing a second one.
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
    - Passed as `--mcp-config <file>` (and `--strict-mcp-config` only if upstream does), plus upstream's exact
      preapproval. The token never appears in argv.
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
    repositories only; no network, no real `claude`, no real provider.
    Transport: `initialize`, the initialized notification, `ping`, `tools/list`, `tools/call`, a missing
    token, a wrong token, a malformed frame, an unsupported method, `GET` and `POST`, and the session header
    echo.
    Catalog: one test per tool for its success and its named refusal, plus an absent deferred tool.
    Injection: the config file's contents, the `--mcp-config` argument, no token in argv, and nothing injected
    when disabled.
    End to end: the real route over HTTP against a started daemon.

S10. Deliberate divergences are recorded here as they are found, each with the option or shape that differs and
     why. A divergence is recorded, never silently accepted.

## Tasks

T1. MCP transport: the `/mcp/agents` route, the capability token and the tool interface.
    S2, S3, S8. Route: delegated (writer). Status: pending.
    Files: crates/paseo-daemon/src/mcp.rs (new), crates/paseo-daemon/src/lib.rs,
    crates/paseo-daemon/src/server.rs, crates/paseo-daemon/src/state.rs.

T2. Config persistence and the daemon-config response. S6, S8. Route: delegated (writer), parallel with T1.
    Status: pending.
    Files: crates/paseo-store/src/config.rs, crates/paseo-daemon/src/ws.rs, crates/paseo-daemon/tests/daemon_config.rs.

T3. The core tool catalog. S4, S8. Route: delegated (writer), sequential after T1. Status: pending.
    Files: crates/paseo-daemon/src/tools.rs (new), crates/paseo-daemon/src/lib.rs.

T4. Claude injection. S5, S8. Route: delegated (writer), sequential after T1 (needs the token). Status: pending.
    Files: crates/paseo-daemon/src/runner.rs, crates/paseo-daemon/tests/fixtures/fake_claude.rs,
    crates/paseo-daemon/tests/claude_runner.rs.

T5. End-to-end endpoint tests over HTTP. S2, S3, S4, S9. Route: delegated (writer), sequential after T3.
    Status: pending.
    Files: crates/paseo-daemon/tests/mcp.rs (new).

T6. Docs, probe and independent review. Route: inline (parent). guidelines/33 section P6.1, a probe under
    H:/GitHub Projects/paseo-upstream-client, and an independent read-only review because the Risk line names
    items 1, 2 and 3. Status: pending.

## Log

L1 (user request, verbatim): the P6.1 handoff, "Handoff - Paseo daemon Rust rewrite, phase P6.1 (the MCP server
and the core tool catalog)", whose scope section is quoted in S1, plus the user's answer to the single scope
question: "P6.1: MCP y catálogo core".

L2 (baseline evidence, verified not trusted): `rust-rewrite` at `8fbf6d437`, `.gitignore` modified and
uncommitted. `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` exit 0 with no
warning lines; `cargo test --workspace --no-fail-fast` exit 0 with 684 passed and 0 failed.

Risk: item 1 (the config file is persisted and the injected per-turn file is written and deleted), item 2 (a new
unauthenticated HTTP route, a capability token, and a credential that must never reach argv, the registry or a
log) and item 3 (the MCP tool catalog is a contract agents cache: names, required fields and descriptions must
match upstream byte for byte).
