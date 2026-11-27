# 13 — Plugins

The plugin system is how third parties add providers, usage sources, screens, sidebar items,
agent tools, themes and settings without touching the daemon.

## 1. Package surface

`@getpaseo/plugin» exports:

| Export | Contents |
| --- | --- |
| `.» | `defineSettings», `settingsRpc», `defineAttachmentSource», `defineRpc», `defineSubscription», types `PluginTheme», `PluginWorkspaceSnapshot», `PluginTimeline*», `WorkspaceIndicator» |
| `./server» | `spawnProcess», `execCommand», `terminateProcess», `defineAgentTool», hooks and lifecycle types, `UsageSourceRegistration», `PluginHooks», `PluginHookRequests», `PluginLaunchWrap» |
| `./server/provider» | `PROVIDER_PROTOCOL_VERSION = 1», provider contract |
| `./server/usage» | usage source contract |
| `./server/acp» | ACP helper surface |
| `./client/react-native» | client contribution context |
| `./client/*» | per-area client types |
| `./client/ui» | UI primitives available to plugin screens |

`WorkspaceIndicator» is `"needs_input" | "failed" | "running" | "attention" | "done"».

RPC contract names must match `/^[a-z][a-z0-9._-]*$/» and are Zod-validated.

## 2. Manifest

A plugin directory contains `paseo-plugin.json»:

```json
{
  "name": "...",
  "description": "...",
  "icon": "./icon.png",
  "media": "./preview.png",
  "requirements": { "...": "..." },
  "build": [["esbuild", "..."]]
}
```

- `icon» must be a relative `.png» inside the package.
- `media» may be relative or an `https» URL.
- `requirements» is **strict**: a misspelled key is a validation error, not ignored.
- Asset paths must stay inside the package: no backslashes, colons, question marks, hashes, no
  `..», no trailing slash.

## 3. Loading and trust

- A directory source needs `index.server.ts» and may add `index.client.tsx».
- Only `client/», `server/» and `shared/» subdirectories are compiled.
- Built-in plugins must both live in `plugins/<id>/» **and** be listed in `builtinPlugins».
  An unlisted directory never loads — a deliberate guard against accidental activation.
- Sources: local directory, npm package, or git repository. Remote installs are compiled and
  run out-of-process.

## 4. Runtime isolation

```text
PluginService
  ├─ compiler (esbuild in a worker)
  ├─ managed-source (npm / git installs)
  ├─ plugin-process (one child process per plugin)
  └─ daemon-transport (RPC bridge back into the daemon)
```

A plugin never runs inside the daemon process. It communicates over a message protocol and
receives only the daemon surface the SDK declares.

## 5. Contributions

### Server-side

- Agent tools (`defineAgentTool»), joined into the same catalog as native tools.
- Providers: a plugin registers an agent provider, including full ACP-based providers.
- Usage sources: `registerUsageSource({ id })» makes a provider's usage readable.
- Hooks: pre/post lifecycle hooks such as `agent.open.before», which may rewrite
  `request.tools» and `env». Hooks are typed per hook name.
- Process helpers: `spawnProcess», `execCommand», `terminateProcess».

### Client-side

`PluginClientContext» exposes:

```text
addScreen
addSettingsScreen
addSidebarView
addSidebarHeaderItem
addSidebarFooterItem
addAgentPanel
addWorkspacePanel
addWorkspaceRowBadgeItem
i18n
playAudio
```

Client contributions are limited to declared extension points; a plugin cannot patch arbitrary
components.

### RPC

`defineRpc» / `defineSubscription» produce typed contracts the client calls through
`plugin.rpc.invoke» and `plugin.rpc.subscribe», with events `plugin.rpc.event» and
`plugin.rpc.closed». Settings use `defineSettings» and `settingsRpc».

## 6. Lifecycle

```text
install → compile → load → started → (reload | disable | remove) → unload
```

- `plugin.reload.request», `plugin.enable.request», `plugin.disable.request»,
  `plugin.remove.request» each have a `.response». The flat `plugin.reload»,
  `plugin.enable», `plugin.disable», `plugin.remove» responses exist for legacy clients and
  have no `.request» schema in the union.
- Logs are per plugin and readable through `plugin.logs.get».
- Settings live in `$(PASEO_HOME)/plugin-settings/».

## 7. Catalog and distribution

`plugin.catalog.get», `plugin.list», `plugin.registry.list», `plugin.registry.get» back the
in-app plugin directory. `plugin.directory.inspect» and `plugin.directory.install» handle a
local folder; `plugin.source.install», `plugin.source.status», `plugin.source.update»,
`plugin.source.update.preview» and `plugin.source.update.apply» handle npm and git sources with
a preview-before-apply step.

## 8. Built-in plugins

Seventeen ship today: provider plugins (`antigravity-provider», `fx-provider»,
`goose-provider», `hermes-provider», `hoplite-provider», `muse-provider») and usage-source
plugins (`claude-usage-source», `codex-usage-source», `copilot-usage-source»,
`cursor-usage-source», `grok-usage-source», `kimi-usage-source», `minimax-usage-source»,
`opencode-go-usage-source», `openrouter-host-usage-source», `zai-usage-source»), plus
`worktree-include». `muse» registers both a provider and a usage source.

## 9. Invariants

1. A plugin directory that is not in `builtinPlugins» never loads.
2. Plugin code never runs in the daemon process.
3. Manifest `requirements» is strict; unknown keys fail validation.
4. Asset paths cannot escape the package.
5. Client contributions are limited to declared extension points.
6. Reload preserves nothing implicitly; a plugin restores its own state through its settings.
