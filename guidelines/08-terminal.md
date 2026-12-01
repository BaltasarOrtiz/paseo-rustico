# 08 — Terminal

Every terminal's PTY lives in a process separate from the daemon. The worker outlives the
daemon, so restarts, crashes and upgrades keep shells running. This document describes the
process model, the wire protocol, the replay contract, and the limits.

## 1. Process model

```text
supervisor (paseo.pid) ──► daemon worker ──► launcher ──► terminal worker ──► PTY programs
                                               exits      (re-parented to init)
```

- The daemon starts the worker through a launcher that spawns it **detached**, waits for
  `ready` on fd 3, prints the pid, and exits, so the worker is re-parented out of the daemon's
  process tree. This matters because the supervisor's forced kill walks parent pids
  (`tree-kill`): a worker that stayed a child would die with a hung daemon.
- The worker talks to **one daemon at a time** over a local socket (named pipe on Windows).
  Losing the daemon means "no controller", not exit: PTYs keep running, events are dropped, and
  the headless terminal keeps the screen for the next daemon's `listTerminals`.
- A socket disconnect triggers reconnection to the same worker plus a screen replay. Only
  confirmed process death retires its sessions. The next terminal creation shares one
  replacement launch. Dead-worker cleanup is scoped to that worker, so a healthy draining peer
  keeps running. Shutdown and detach suppress recovery.
- The worker exits on its own when it has no controller and no terminals, on `shutdown`, on
  SIGTERM (killing its terminals), and when its record disappears (a deleted `$PASEO_HOME`).
- Its stderr goes to `$PASEO_HOME/terminal-worker.log`. No pipe to the daemon survives it.

## 2. Grid and replay

- The worker retains **10 000 history rows plus the screen** in a headless xterm.
- Replay is generated with `@xterm/addon-serialize` 0.14 against headless xterm 6. No second
  cell grid and no lifetime byte log is retained.
- The serializer boundary owns cursor position, visibility and explicit program-selected
  presentation; the addon alone does not preserve all three. An unset program style leaves each
  client's cursor defaults intact.
- It restores SGR mouse encoding. The addon preserves mouse tracking but omits its encoding, so
  switching away and back otherwise sends legacy wheel reports that Copilot CLI cannot use.
  These missing modes need xterm internal services because the public modes API omits them.
- Standard modes come from the serializer; the input-mode tracker retains protocol modes
  (Kitty, Win32 input). The tracker is committed with parsed output so replay bytes and metadata
  describe the same cut.
- Replay frames: begin metadata (dimensions, retained history, revision, input modes), at most
  **64 KiB per data chunk**, then end. Live output keeps flowing independently during replay.
  Capture is synchronous with PTY callbacks; the output coalescer is flushed before the cut so a
  later batch never includes bytes already in replay. Retained-history metadata counts the
  worker history before the request limit.
- ConPTY renders a console rather than forwarding every escape sequence unchanged. A program
  write callback does not prove its hidden cursor move or input modes reached the worker. Test
  ANSI fidelity at the serializer boundary; PTY integration compares the initial replay plus
  committed observed output at the capture cut, including startup modes.

## 3. Records, socket and secret

`$PASEO_HOME/terminal-worker/<pid>.json` (owner-only) carries: pid, protocol version, socket
path, random secret, runtime copy, terminal programs. One daemon holds the home's pid lock; its
records and sockets belong to that home.

- The first frame must be `hello` with the secret; anything else closes the connection. Anyone
  authenticated can type into every shell, so the record and Unix socket are `0600` inside a
  `0700` directory.
- New socket names include the record id. A stale record whose pid belongs to a newer worker
  cannot reach that newer worker. Legacy paths use only the home and pid, so force-killing
  through one also requires successful authentication.
- A missing pid or refused socket retires the record without signaling the worker. An accepting
  socket identifies the live worker. Cleanup asks it to shut down, then probes again before
  force-killing after the grace period (`taskkill /T` on Windows).
- Unix socket paths have a byte budget (103 macOS, 107 Linux). Long dev homes use an owner-only
  fallback under `$TMPDIR/paseo-<uid>/` or `/tmp/paseo-<uid>/`. A filesystem that refuses Unix
  sockets (`EPERM`, `EACCES`, `EOPNOTSUPP`, `ENOTSUP`) moves to the next candidate; any other
  listen error fails the start. The record carries the bound path.
- A kill cleanup that cannot confirm every process gone writes `closing-<recordId>.json` beside
  the record. A closing record is never adopted; the next stop or start retries it.
- An unreadable record makes `daemon status` and kill-restart fail with its path. A read that
  fails with `EPERM`, `EBUSY` or `EACCES` is retried for 250 ms first (Windows rename race).

## 4. Protocol versions

`TERMINAL_WORKER_PROTOCOL_VERSION` is bumped whenever a request, response or event changes
shape. At start the daemon classifies each live worker:

| Worker reports | Daemon does |
| --- | --- |
| its own version | adopts it |
| one version older | adopts to drain: keeps terminals, takes no new ones, released after its last terminal exits |
| two or more older | shuts it down; terminals close (logged) |
| newer, or unreadable | leaves it running, undriven; `list_terminals`/`create_terminal` return `rpc_error terminal_worker_incompatible`; `daemon status` prints why |

Never more than two workers run. A new worker launches only when none is current, none is
incompatible, and fewer than two run. When two run, the daemon starts with no current worker,
and the first terminal created after one exits launches it.

**The frozen envelope never changes across versions:** frame format (4-byte length +
`v8.serialize`), `hello`/`helloAck`, the `listTerminals` info fields, and `shutdown`. That is
what lets any daemon close any worker. Protocol 5 hard-cuts protocols 1–4. Tests stand up other
versions with `PASEO_TERMINAL_WORKER_PROTOCOL_OVERRIDE` (test-only).

## 5. Backpressure

- The worker paces replay writes on its local socket; the daemon synchronously queues each event
  into the application's bounded transport. App network delivery does not extend the worker's
  request deadline.
- There is no per-chunk acknowledgement and no second replay queue in the daemon. The physical
  application transport owns its 64 MiB high-water close, so a backed-up app cannot hold worker
  capture open.
- Each daemon viewer holds at most 4 MiB of live output during capture, then drops revisions
  already present in the worker replay. Capture failure and tail overflow affect only that
  viewer; PTYs and healthy viewers keep running.
- Live traffic that fills the shared worker socket beyond 4 MiB disconnects the stalled
  controller; reconnection adopts surviving sessions and requests fresh replay.
- Readiness does not require a revision: adoption announces readiness without one, while the
  replay capture supplies the revision used for deduplication.
- The SDK advertises `terminal_chunked_replay` because it decodes begin/data/end. Capable
  clients receive those events directly; the daemon collects one Restore frame only for older
  ANSI clients.

## 6. Running from its own copy

A worker outlives the installation that started it, so a built daemon never launches the worker
from its install:

- `npm run build` bundles the worker with esbuild into `dist/server/terminal-worker/` with
  `shell-integration/` beside it. Only `node-pty` stays external.
- Before launching, the daemon copies the bundle, the shell integration and the platform's
  node-pty build into `$PASEO_HOME/terminal-worker/<version>-<hash>/` and launches from there.
  The hash covers bundle and node-pty, so a rebuilt same-version install gets its own copy.
- A copy is deleted once no record names it. The daemon and the reaper delete copies, never the
  worker itself.
- Dev launches from source and copies nothing.

Each create carries the controlling daemon's environment and Paseo CLI path (`baseEnv`,
`paseoCliPath`), so a terminal opened after an upgrade gets the new `PASEO_CLI` while older
terminals keep theirs.

## 7. App-facing terminal stream

Binary frames over the client WebSocket:

| Byte | Meaning |
| --- | --- |
| 0 | opcode: `Output 0x01`, `Input 0x02`, `Resize 0x03`, `Snapshot 0x04` |
| 1 | terminal slot id |
| 2.. | payload: bytes for output/input, JSON `{rows, cols}` for resize, snapshot for snapshot |

PTY size is **last-interacting-client-wins**. A client claims the size only when its viewport
genuinely changes or the user focuses/taps the terminal. Passive rendering — attaching,
restoring visibility, font settling, renderer refits, merely looking — must not send a resize
frame. The server does not broadcast resize ownership; the resized PTY redraws through normal
output and every attached client renders that output in its own viewport.

## 8. Activity tracking

A source-agnostic activity tracker marks a terminal busy from two sources: an installed agent hook
and an explicit user interrupt. `paseo hooks <agent> <event>` is the reporter: it reads
`PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL` from the shell, maps the
provider's event to `running`/`idle`/`needs-input`, posts the report with a 500 ms budget, and exits 0
on every failure. Adding a hook provider means adding its event map in the CLI and its installer
entry; the tracker does not know which agent it is watching.

Hooks are installed only when `enableTerminalAgentHooks` is on, at boot and on a live change, into
`~/.claude/settings.json` and `~/.codex/hooks.json` (honouring `CLAUDE_CONFIG_DIR` and `CODEX_HOME`).
Installing preserves the user's entries and is marker-based, so a second install is a no-op;
disabling removes only those marker entries. The installed wrapper is env-gated, so it does nothing
outside a Paseo terminal, and it prefers `PASEO_HOOK_CLI` over a bare `paseo` on `PATH`.

The activity URL is baked into each shell when it starts. If the daemon's listen address
changes across a restart, older shells report to the old address.

## 9. Rendering contract

- xterm owns the grid; the native view never re-implements it.
- Cluster placement, emoji widths and mixed-direction limits are documented behaviours, not
  bugs. The render regression suite covers them.
- Performance pipeline: output coalescing, backpressure invariants, a benchmark and a perf spec
  guard the latency budget.

## 10. Desktop and shutdown semantics

- Desktop app updates and version-mismatch restarts stop the daemon with "keep terminals" on
  macOS and Linux via `daemon stop --keep-terminals`. SIGTERM always means "stop and close".
- On Windows every desktop stop closes terminals: the worker runs as `Paseo.exe` with
  `ELECTRON_RUN_AS_NODE`, and a surviving one would lock the install folder the NSIS update
  replaces. Restarts, crashes and npm self-updates still keep terminals.

## 11. Known limits

- macOS `ps` has no session id, so a HUP-ignoring child of a shell that already exited
  (re-parented to launchd) is not found. Linux reaches it through the session.
- On Linux, a member of a gone shell's session is signaled only if its environment carries that
  terminal's `PASEO_TERMINAL_ID`. A job that scrubbed its environment (`env -i`) is reported as
  unconfirmed and never signaled.
- Restoring terminals after a reboot is out of scope: records from an earlier boot are retired
  without signaling anything.

## 12. Invariants

1. PTYs never live in the daemon process.
2. The worker never dies because the daemon did.
3. Exactly one controller at a time; the first frame must authenticate.
4. More than two live workers is a bug.
5. Replay bytes and replay metadata always describe the same cut.
6. A resize claim is a user interaction, never a layout side effect.
7. A copy is deleted by the daemon or the reaper, never by the worker.

## 13. This daemon's implementation (P2)

The sections above describe the upstream client's detached worker. This daemon implements the same
app-facing contract with the PTY inside the daemon process, and the differences are deliberate:

- **No worker process.** `portable-pty` opens a ConPTY/PTY per terminal; a reader thread feeds the
  `vt100` screen and a waiter thread polls `Child::try_wait` every 20 ms, because ConPTY keeps the
  output pipe open while the master lives. A daemon restart therefore closes every shell
  (`crates/paseo-daemon/src/terminal/`).
- **Console queries are answered.** ConPTY asks `ESC[6n` before it lets the program run, plus
  `ESC[c`, `ESC[5n` and the OSC 10/11/12 colour queries; the daemon replies with upstream's exact
  strings (`terminal.ts:812-851`). A silent emulator leaves every shell blocked.
- **Replay is the visible screen.** `vt100` exposes no formatted scrollback, so `Restore` and the
  chunked `ReplayBegin/Data/End` carry the current screen and `retainedHistoryLines: 0`. Live output
  keeps flowing independently, and a socket that lags past the event backlog gets a fresh screen.
- **Activity is reported, not inferred.** A per-terminal tracker follows upstream's transitions
  (`idle`/`working`/`attention` plus `finished`/`needs_input`) and feeds `TerminalInfo.activity`; the only
  producers are the hook route and a user interrupt (Ctrl-C or Escape clears a working terminal without
  announcing a finish). OSC 633 is still out of scope, so no title and no `isScript` come from it.
- **The hook route is local and token-gated.** Each create bakes `PASEO_TERMINAL_ID`,
  `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL` into the shell; `POST /api/terminal-activity`
  accepts a loopback report for that token only, outside the daemon password, and answers `204`.
  `terminal_attention_required` then travels on the push feed (tagged with the subscription that named
  it) and the directory re-emits the activity snapshot.
- **A workspace's terminals die with it.** The archive teardown kills the workspace's PTYs before the
  record is archived, so their streams receive `terminal_stream_exit` and every directory subscription
  re-emits an empty list. It runs for the app's `archive_workspace_request` and for
  `paseo_worktree_archive_request`.
- **Ownership.** A resize with `claim` (or no intent) takes the viewport; `update` from another socket
  is ignored. Passive rendering must never claim, as above.
