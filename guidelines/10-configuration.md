# 10 — Configuration

Two layers, deliberately separate: **daemon configuration** (what the server does) and
**project configuration** (what a workspace does).

## 1. Daemon configuration

Stored in `$(PASEO_HOME)/config.json», validated by a Zod schema, edited through
`editPersistedConfig» / `savePersistedConfig» so a write is atomic and validation-failure-safe.

Top-level sections, from the schema:

| Section | Contents |
| --- | --- |
| `daemon» | `listen», `hostnames», `corsOrigins», `trustedProxies», `log», `desktopManaged», `webUi», `serviceProxy» |
| `auth» | password hash (bcrypt cost 12), local credential |
| `daemon.relay» | `enabled», `endpoint», `publicEndpoint», `useTls», `publicUseTls», `requireProtectedSecurity» |
| `agents» | `providers», `catalogRefreshTimeoutMs», `defaults» |
| `speech» | provider selection, local model settings, dictation, voice mode |
| `plugins» | registry, enabled set, settings per plugin |
| `hub» | relationship, permissions |
| `terminal» | shell preference, profiles |
| `git» | concurrency limits |
| `app» | client-facing defaults |

### Precedence (listen address)

```text
CLI --listen  >  PASEO_LISTEN  >  persisted.daemon.listen  >  127.0.0.1:<PASEO_PORT or 6767>
```

Configuration expresses **desired state**. The live endpoint comes only from the supervisor's
published `paseo.pid» record; there is no endpoint fallback from config.

### Reloadable vs restart-only

`resolveReloadableConfig» separates settings that `daemon.config.reload» can apply live from
those that need a worker restart. Reloadable changes emit `status.daemon_config_changed» to
subscribers.

## 2. Project configuration

A project may carry its own config (setup commands, script definitions, service definitions)
read through `read_project_config_request» and written through `write_project_config_request».
In the repository this is `paseo.json»: setup commands plus named services such as `daemon»,
`app», `desktop», `ios-simulator», `typecheck».

## 3. Provider configuration

`agents.providers» is a map keyed by provider id. Each entry may carry:

| Key | Effect |
| --- | --- |
| `enabled» | provider is offered or hidden |
| `extends» | inherit from a built-in id or from `"acp"» |
| `command» | `{ mode: "replace" \| "append", command, args }» |
| `env» | merged into the launch environment |
| `options» | provider-specific defaults, deep-merged under the agent's own options |
| `models» | static model list — **replaces** discovery |
| `additionalModels» | extra models — **merges by id** |
| `profiles» | named presets surfaced in the UI |
| `modes» | override the advertised mode list |

Options flow: provider defaults, then the agent's own `providerOptions» deep-merged over them at
every launch and resume. Plain objects recurse; arrays, scalars and `null» replace. Only the
agent's own options persist. Claude, Codex and OpenCode reject unknown keys, which is a
deliberate guard against silent typos.

## 4. Environment variables

Authoritative groups (see `05-daemon-core.md» for the full list):

- **Home and identity**: `PASEO_HOME», `PASEO_SERVER_ID», `PASEO_DESKTOP_MANAGED»,
  `PASEO_SUPERVISED».
- **Network**: `PASEO_LISTEN», `PASEO_PORT», `PASEO_HOSTNAMES», `PASEO_ALLOWED_HOSTS»,
  `PASEO_CORS_ORIGINS», `PASEO_TRUSTED_PROXIES», `PASEO_APP_BASE_URL».
- **Auth**: `PASEO_PASSWORD».
- **Relay**: `PASEO_RELAY_ENABLED», `PASEO_RELAY_ENDPOINT», `PASEO_RELAY_PUBLIC_ENDPOINT»,
  `PASEO_RELAY_USE_TLS», `PASEO_RELAY_PUBLIC_USE_TLS».
- **Web UI / service proxy**: `PASEO_WEB_UI_ENABLED», `PASEO_WEB_UI_DIST_DIR»,
  `PASEO_SERVICE_PROXY_ENABLED», `PASEO_SERVICE_PROXY_LISTEN»,
  `PASEO_SERVICE_PROXY_PUBLIC_BASE_URL».
- **Logging**: `PASEO_LOG_LEVEL», `PASEO_LOG_FORMAT», `PASEO_LOG_CONSOLE_LEVEL»,
  `PASEO_LOG_FILE_LEVEL», `PASEO_LOG_FILE_PATH», `PASEO_LOG_FILE_ROTATE_SIZE»,
  `PASEO_LOG_FILE_ROTATE_COUNT».
- **Limits**: `PASEO_GIT_MAX_PROCESSES_PER_SECOND», `PASEO_GIT_MAX_PROCESS_CONCURRENCY»,
  `PASEO_GIT_CONCURRENCY», `PASEO_PROVIDER_REFRESH_TIMEOUT_MS».
- **Providers**: `PI_COMMAND», `PI_ACP_PI_COMMAND», `PASEO_OPENCODE_SERVER_URL»,
  `PASEO_OPENCODE_SERVER_PASSWORD», `CLAUDE_CONFIG_DIR», `CODEX_HOME».
- **Speech**: `PASEO_LOCAL_MODELS_DIR», `PASEO_LOCAL_SPEECH_AUTO_DOWNLOAD»,
  `PASEO_DICTATION_ENABLED», `PASEO_VOICE_MODE_ENABLED».
- **Plugins**: `PASEO_PLUGIN_REGISTRY», `MCP_DEBUG».

### Proxy environment

`HTTPS_PROXY», `HTTP_PROXY» and `NO_PROXY» are honoured, lowercase forms taking precedence.
Loopback always goes direct. A proxy without a scheme is treated as HTTP. Invalid values and
unsupported schemes are treated as unset with one warning naming the variable. System proxy
settings and SOCKS-only `ALL_PROXY» are unsupported. Agent and terminal environments are
unaffected.

## 5. Dev vs production

| Context | Listen | Home |
| --- | --- | --- |
| `npm run dev» | `127.0.0.1:6768» | `.dev/paseo-home» in the checkout |
| Packaged desktop / production daemon | `127.0.0.1:6767» | `~/.paseo» |
| Tests | ephemeral port | a fresh temporary directory |

## 6. Invariants

1. Config is desired state; the live endpoint comes only from the PID record.
2. A write goes through the validated editor, never a raw JSON write.
3. Static `models» replace discovery; `additionalModels» merge. They are not interchangeable.
4. Provider option merging is recursive for objects and replacing for arrays, scalars and null.
5. Unknown provider option keys are rejected, not ignored.
6. Secrets never appear in logs; the logger redacts auth headers.
