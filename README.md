# Paseo (Rust)

A local-first control plane for AI coding agents running on your own machine.

This repository is a from-scratch Rust implementation of the Paseo daemon and its native
client. It speaks the same WebSocket protocol as the TypeScript implementation, so existing
clients keep working while the daemon is replaced underneath them.

Nothing about your code leaves the machine. Remote access is an opaque, end-to-end encrypted
relay in front of the daemon, never a hosted copy of your workspace.

## Status

Early. The workspace compiles and the daemon serves the handshake, the status surface, the
health endpoints and a first slice of the RPC catalog. Everything else is in
`guidelines/30-rust-rewrite-plan.md`.

## Layout

```text
guidelines/          the specification of what this must reproduce
docs/                pre-rewrite architecture archive (the Node implementation)
public-docs/         user-facing documentation
crates/
  paseo-proto/       wire types, RPC catalog, binary frames
  paseo-model/       domain types: agents, workspaces, projects, timeline
  paseo-store/       PASEO_HOME, atomic writes, config, identity
  paseo-daemon/      HTTP + WebSocket server, dispatch
  paseo-cli/         the `paseo` binary
  paseo-ui/          native client (Rune) — built separately
  paseo-ui-kit/      design tokens and components on rune-kit
xtask/               repo automation
```

Read `guidelines/README.md` first. It is the only surviving description of the original system,
and it is the contract this code is measured against.

## Build

The toolchain is a portable rustup install plus a MinGW-w64 GCC for the
`x86_64-pc-windows-gnu` target on Windows. Both live outside the repository:

```text
%USERPROFILE%\.cargo\bin
%USERPROFILE%\.local\mingw64\bin
```

Put both on `PATH` (see `scripts/dev-env.ps1`), then:

```sh
cargo build --workspace
cargo test --workspace
cargo run -p paseo-cli -- daemon run
```

The daemon listens on `127.0.0.1:6767` and keeps its state in `~/.paseo` unless
`PASEO_HOME` says otherwise.

### Toolchain and MSRV

`rust-toolchain.toml` pins the toolchain to 1.100.1. The minimum supported Rust version is
**1.89**, declared as `rust-version` in `Cargo.toml`; it is the floor imposed by the committed
`Cargo.lock` (`time 0.3.55` needs 1.88, `uuid 1.29.3` needs 1.89). CI checks the MSRV in its own
job and runs fmt, clippy and the test suite on Linux, macOS and Windows.

## Try it

```sh
cargo run -p paseo-cli -- config show
cargo run -p paseo-cli -- daemon run
curl http://127.0.0.1:6767/api/status
```

## Licence

AGPL-3.0-or-later. See `LICENSE`.
