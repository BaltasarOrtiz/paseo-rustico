# 16 — CLI

Commander.js, published as `@getpaseo/cli` with the `paseo` binary. Docker-style UX: common
agent operations exist at the top level as well as under `agent`.

## 1. Command tree

```text
paseo                              # no args → onboard
paseo onboard                      # first-run setup, --relay/--no-relay
paseo open <path>                  # open a project
paseo clone <url>
paseo <existing-directory>         # positional dir is rewritten to open-project

paseo agent  ls | run | import | attach | logs | stop | delete | send | inspect
             wait | archive | reload | update | mode
paseo daemon start | run | stop | restart | status | reload | config | pair | set-password
paseo terminal ls | create | capture | send-keys | kill
paseo script ls | start | stop
paseo schedule create | ls | inspect | update | pause | resume | run-once | logs | delete
paseo heartbeat create | update | delete
paseo project create | ls | rename | delete
paseo workspace create | ls | rename | archive
paseo permit allow | deny | ls
paseo provider ls | models
paseo hub ...
paseo host ...
paseo plugin ...
paseo usage ...
paseo hooks ...
paseo worktree create | ls | archive     # hidden legacy alias
paseo speech ...                         # empty stub today
```

## 2. Global options

```text
-o, --format table|json|yaml
    --json
-q, --quiet
    --no-headers
    --no-color
    --host <host>
    --home <path>
-v, --verbose
```

- `enablePositionalOptions()` is set, so a positional directory can precede subcommands.
- Passing `--home` twice, or `--host` twice, fails with `TARGET_AMBIGUOUS`.

## 3. Target resolution

Precedence: `--home` > `--host` > `PASEO_HOME` > `PASEO_HOST`.

Credential precedence:

1. `PASEO_PASSWORD`
2. password embedded in the URL
3. `$PASEO_HOME/local-credential` — only when the pid-lock's published `listen` matches

Error codes: `AUTH_REQUIRED`, `AUTH_FAILED`, `DAEMON_UNREACHABLE`, `TARGET_AMBIGUOUS`,
`INVALID_FORMAT`.

## 4. Transport

The CLI is a WebSocket client only, like the app: `createHostClient` + `DaemonClient` with
`clientType: "cli"`, reconnect disabled, 15 s timeout. It never imports daemon internals; it
uses the `@getpaseo/server` subpaths (`daemon-control`, `configuration`, `process`) only when
it has to launch or supervise a daemon locally.

## 5. Output contract

- Humans get aligned tables unless `--no-headers`; machines get JSON or YAML.
- `CommandError { code, message, details }` is written to stderr and exits `1`.
- `EPIPE` is swallowed so `| head` does not print a stack trace.
- Errors carry a stable `code`, which scripts match on; message text is not stable.

## 6. Daemon lifecycle semantics

- `paseo daemon start` writes `paseo.pid` through the supervisor; the supervisor alone
  publishes its ready worker's endpoint and clears it before respawn.
- The CLI trusts only that live record; config expresses desired state, never an endpoint
  fallback.
- POSIX graceful stop signals the captured supervisor without TCP. Windows graceful stop and
  ordinary RPCs trust the published endpoint.
- Metadata is not cryptographic listener ownership: edited endpoints, copied identities, PID
  reuse and address-takeover races remain outside the guarantee. A stale heartbeat never
  permits reclaiming a live lock.
- Worker restart retains supervisor arguments/environment and rereads the config file. Updating
  a package does not refresh supervisor code; the launcher owns full-process replacement.
- `daemon stop --keep-terminals` keeps PTYs (desktop updates). SIGTERM always means "stop and
  close".

## 7. Dev vs production

| Context | Listen address | Home |
| --- | --- | --- |
| `npm run dev` | `127.0.0.1:6768` | `.dev/paseo-home` in the checkout |
| Packaged desktop / production daemon | `127.0.0.1:6767` | `~/.paseo` |
| Tests | ephemeral port | `mktemp -d` |

## 8. Compatibility shims

Tagged with `COMPAT(name): ... remove after <date>`:

- `COMPAT(worktreeCli)` — removal after 2027-01-17.
- `COMPAT(backgroundRunFlag)`, `COMPAT(detachRunFlag)`, `COMPAT(worktreeRunFlag)`.
- Hidden `--name` alias for `--title`.

`rg "COMPAT\("` is the cleanup backlog.

## 9. Invariants

1. The CLI never talks to the daemon by any transport other than the WebSocket protocol.
2. Ambiguous targets fail; they never guess.
3. A daemon that the CLI did not launch is attach-only and requires confirmation to stop.
4. Machine output shape is stable; human output shape is not.
