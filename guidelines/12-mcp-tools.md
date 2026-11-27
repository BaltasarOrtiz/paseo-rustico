# 12 — MCP, tools and agent tools

Paseo exposes its own capabilities to agents as a tool catalog, and serves that catalog to
external MCP clients.

## 1. Two directions

| Direction | Who calls | Transport |
| --- | --- | --- |
| Agent → Paseo tools | the agent subprocess | MCP (stdio bridge or native injection) |
| External MCP client → Paseo | any MCP client | streamable HTTP on `/mcp/agents» |

## 2. The MCP server

`agent/mcp-server.ts» builds an `McpServer» named `agent-mcp», version `2.0.0», from
`createPaseoToolCatalog(...)». Each tool is registered with a `title», a `description», an
`inputSchema», and a handler returning `content», `structuredContent» and `isError».

Mounted on the daemon at `/mcp/agents» (GET and POST), authenticated by a capability token, not
by the daemon password.

## 3. Tool catalog

The catalog lives in `agent/tools/paseo-tools.ts» and is the product surface agents actually
use. Registered names:

```text
speak, list_hosts,
create_workspace, list_workspaces, archive_workspace, rename_workspace,
create_agent, send_agent_prompt, get_agent_status, get_agent_activity, list_agents,
cancel_agent, archive_agent, kill_agent, update_agent, set_agent_mode,
list_pending_permissions, respond_to_permission,
list_providers, inspect_provider, list_models, list_profiles,
list_workspace_scripts, start_workspace_script, stop_workspace_script,
list_terminals, create_terminal, kill_terminal, capture_terminal, send_terminal_keys,
create_schedule, update_schedule, list_schedules, inspect_schedule,
pause_schedule, resume_schedule, delete_schedule, run_schedule_once, schedule_logs,
create_heartbeat, delete_heartbeat,
subscribe_change_request, unsubscribe_change_request
```

Plus the browser tools when browser automation is enabled.

### Registration semantics

`registerTool(name, config, handler)» skips registration entirely when
`isPaseoToolEnabled(policy, name)» is false. So a tool that is disabled is *absent*, not
denied at call time — the agent never sees it.

For host-routed tools the registration injects a `serverId» selector into the input schema and
dispatches through `hostResolver.use(serverId, ...)». The same tool name therefore works
locally and across connected hosts, and the caller chooses the host explicitly.

Reserved-name collisions are avoided by `reservedAgentToolNames(agentId)».

## 4. Delivering the catalog to a provider

| Provider | Mechanism |
| --- | --- |
| Claude | native MCP config passed to the SDK, with exact preapproval |
| Codex | native MCP config, exact preapproval |
| OpenCode | native MCP config, exact preapproval |
| Copilot, Cursor, generic ACP | MCP fallback |
| Pi | MCP config, conditional on having one |
| OMP | MCP config plus host-tool RPC bridging |

`PROVIDER_CONTRACTS.supportsExactMcpPreapproval» is true only for Claude, Codex and OpenCode.
Providers with `supportsMcpServers: false» get no injection at all, because their ACP session
creation rejects a non-empty `mcpServers» list.

The stdio bridge lets a provider that only speaks stdio MCP reach the daemon socket. It is a
small CLI (`--socket <path>») that shuttles frames and never parses tool payloads.

## 5. Tool policy

`paseo-tool-policy.ts» decides the enabled set per agent. It is a policy over names, resolved
at registration time. `runtime-mcp-config.ts» assembles the config a provider receives, and
`mcp-client-connection.ts» owns the outbound MCP client used when Paseo is the client rather
than the server.

## 6. Plugin tools

Plugins contribute agent tools through `defineAgentTool» in the plugin SDK's server surface.
They join the same catalog and obey the same policy. `plugin-tools.ts» adapts plugin-provided
tools to the catalog shape.

## 7. Invariants

1. A disabled tool is absent from the catalog, not rejected at call time.
2. Tool names are shared across hosts; the host is an explicit argument, never implicit.
3. The daemon never hands an agent a tool that mutates another host without a host selector.
4. Tool schemas are stable: an agent's cached tool list must keep working.
5. `/mcp/agents» uses a capability token, never the daemon password.
