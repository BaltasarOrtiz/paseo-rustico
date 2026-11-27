# 32 — Parity harness and migration sequence

How the Rust implementation is proven equivalent, and in what order the tree is replaced.

## 1. What "equivalent" can mean here

There is no numeric golden master for an event-driven daemon. Three mechanical checks replace
it, and all three run in CI.

### Check 1 — Catalog diff

Emit the RPC catalog from both implementations into the same normal form:

```text
(name, direction, field name, field type, optionality, enum literals)
```

Compare. Any removal or narrowing fails the build. Additions pass. This makes the
"protocol is append-only" rule enforceable by a test instead of by memory.

Collateral: one catalog diff for the binary frame opcode table, and one for the
`server_info.features» flag list.

### Check 2 — Golden transcripts

Record real sessions from the Node daemon as `(client frame, server frames)» sequences.

```text
record:  node daemon  + scripted client → transcript.jsonl
replay:  rust daemon  + same client frames → transcript.rust.jsonl
compare: normalize volatile fields, then byte-compare
```

Normalized away: uuids, timestamps, pids, absolute paths, ports, durations, log lines.

Covered scenarios are the ones that break silently: handshake and rejection, subscription
snapshot then update, agent create → stream → permission → resolve → complete, timeline catch-up
across a reconnect, terminal create → output → resize → snapshot, and file subscribe → update.

### Check 3 — Projection fixtures

Provider output is not reproducible; provider *events* are. Store raw provider events as
fixtures and require both implementations to produce byte-identical normalized timeline items.

Each provider gets fixtures for: a plain text turn, a tool call that completes, a tool call that
fails, a permission request with multiple options, an error turn, a resume after restart, and a
subagent spawn.

This is the closest honest analogue to a numeric golden master: the input is fixed, the output
is deterministic, and the transformation is exactly what a rewrite is likely to get wrong.

### Coverage targets

- Every RPC has at least one conformance test.
- Every provider has the seven fixtures above.
- Every binary opcode has a round-trip test.
- Terminal snapshot parity uses a corpus of real application sessions: `vim», `htop», `tmux»,
  `claude», `codex», rendered from the Node worker and compared cell by cell.

## 2. Replacement sequence

The working tree is replaced on a branch, never on `main». `main» stays an upstream mirror so
`git fetch upstream && git merge upstream/main» keeps working for the parts that remain
(`docs/», `public-docs/», `skills/», `plugins/», `plugin-examples/», `.github/», `nix/»,
`docker/», `patches/» are all useful to keep or re-evaluate one by one).

```text
step 0  guidelines/                 this folder, complete          (done)
step 1  branch rust-rewrite         branch off main
step 2  remove tracked TS/JS tree   server, client, protocol, app, desktop, cli,
                                    relay, plug            in one work unit
step 3  cargo workspace             proto, store, model       compiling
step 4  daemon handshake            hello, server_info, project.list
step 5  terminal worker             PTY, frames, snapshot
step 6  claude provider             create, stream, permission, resume
step 7  remaining providers         codex, opencode, pi, acp, omp
step 8  git, files, mcp             parity against the Node outputs
step 9  relay, hub, hosts           pairing and remote control
step 10 rune UI                     shell, timeline, composer, terminal, panes
step 11 speech, plugins, schedules
step 12 delete the Node tree        only after every check is green
```

Deleting the Node tree at step 2 rather than step 12 is deliberate: keeping it invites a hybrid
that compiles but proves nothing. The Node daemon remains recoverable from git history for
recording transcripts and comparing behaviour.

## 3. Keeping upstream mergeable

Two remotes: `origin» (the fork) and `upstream» (getpaseo/paseo).

- `main» is a fast-forward mirror of `upstream/main». Nothing is authored on it.
- All rewrite work happens on `rust-rewrite».
- Paths that survive unchanged stay byte-identical so merges are clean.
- A future decision to revive the TypeScript implementation is a merge of `main» into a
  dedicated branch, not a rewrite of history.

At fork point upstream moved 711 commits in 30 days, so local divergence is the default state
and should be expected rather than treated as a crisis.

## 4. What is explicitly out of scope

- Bit-for-bit identical UI pixels before the parity checks are green.
- Android support in the Rust client (Rune Android is stage 0).
- Replacing the production Elixir relay.
- Re-implementing provider SDKs in Rust instead of driving provider binaries.
- Migrating users' existing `$(PASEO_HOME)» data with a separate tool. Byte compatibility is the
  requirement; no migration program is written.

## 5. Definition of done

1. The existing mobile app completes every workflow in `18-app-feature-surfaces.md» against the
   Rust daemon.
2. Catalog diff, golden transcripts and projection fixtures are green.
3. `cargo clippy --workspace --all-targets» is warning-free.
4. The Rune client passes a headless smoke suite: each primary screen renders to PNG, dumps its
   element tree, and diffs against a committed baseline.
5. `$(PASEO_HOME)» is byte-compatible in both directions.
6. A user can switch between the Node daemon and the Rust daemon without editing a single file.
