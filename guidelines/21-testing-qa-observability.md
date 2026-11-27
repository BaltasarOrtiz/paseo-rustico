# 21 — Testing, QA and observability

## 1. Test taxonomy

Six file suffixes, enforced by filename:

| Suffix | Meaning |
| --- | --- |
| `*.test.ts» / `*.test.tsx» | unit or integration |
| `*.posix.test.ts» | POSIX-only |
| `*.browser.test.ts» | requires a DOM |
| `*.e2e.test.ts» | real end-to-end, in-process daemon |
| `*.real.e2e.test.ts» | real provider credentials |
| `*.local.e2e.test.ts» | local-only, not in CI |

2 124 test files in the repository.

## 2. Two allowed shapes only

1. **Ports and adapters with hand-written fakes.** A module depends on an injected interface; the
   test supplies a fake implementation.
2. **Real end-to-end.** A real daemon, real sockets, a temporary home.

Explicitly banned: `vi.mock», `vi.spyOn» of your own exports, JSDOM, `@testing-library», and the
React Native test renderer. Component mounting is not a test strategy here.

This is why the codebase has so few tests that assert "was this function called" and so many
that assert a wire frame or a file on disk.

## 3. Running tests

- Run only the changed file: `npx vitest run <path> --bail=1».
- **Never** run a whole workspace suite locally; CI is the full venue.
- Never re-run a suite that just passed.
- Never run the full Playwright suite locally.

The repository states this as a rule because a full local run costs hours and hides the signal.

## 4. E2E harness

`packages/cli/tests/» is the reference implementation:

- Each phase runs as a subprocess with a bounded pool (`DEFAULT_CONCURRENCY = 4», overridable
  with `PASEO_CLI_TEST_CONCURRENCY»).
- Sharding through `PASEO_CLI_TEST_SHARD_TOTAL».
- A helper daemon uses an ephemeral port (never 6767), a temporary `PASEO_HOME», WebSocket only,
  and `PASEO_RELAY_ENABLED=false».
- Output capture is capped (256 KB, `PASEO_TEST_OUTPUT_CAPTURE_BYTES»).
- Speech is disabled in tests: `PASEO_LOCAL_SPEECH_AUTO_DOWNLOAD=0», `PASEO_DICTATION_ENABLED=0»,
  `PASEO_VOICE_MODE_ENABLED=0».
- Fifty numbered phase files from foundation through daemon-terminal-worker-upgrade.

Rules that make it reliable: never 6767, never the user's home, never a fixed port, never a
real provider unless the file says `real.e2e».

## 5. CI

`.github/workflows/ci.yml» (670 lines) cancels superseded runs and routes by changed paths from
`.github/ci-paths.yml».

| Job | Runner |
| --- | --- |
| `changes» path router | ubuntu |
| `quality» | ubuntu |
| `sdk-tests» | windows |
| `typecheck» | ubuntu 24.04 |
| `server-tests» | ubuntu, windows, macOS (file observation) |
| `server-integration» | windows |
| `desktop-tests» | ubuntu, windows |
| `app-tests» | ubuntu |
| `playwright» shards 1/8 … 8/8 | ubuntu |
| `cli-tests» shards 1/3 … 3/3 | ubuntu |

Roughly 200 runner-minutes per full run. `ONNXRUNTIME_NODE_INSTALL: skip» avoids a large
download that the server tests do not need.

Path routing keys: `routing», `workspace», `ci», `format», `quality», `hub», `server»,
`desktop», `app», `sdk». `server» includes `plugins/**». `sdk» includes `packages/plugin/**»,
`plugin-examples/**», `public-docs/plugins/**», `skills/paseo-plugin/**».

## 6. Performance budgets

These are recorded numbers, not aspirations. A change that regresses them is a regression.

| Area | Metric | Value |
| --- | --- | --- |
| Stream coalescing | window | 60 ms |
| Paced reveal | advancing frames | ≥ 87% |
| Paced reveal | CV of frame interval | 1.86 |
| Paced reveal | p95 frame interval | 17 ms |
| Comparison baseline | advancing frames / CV / p95 | 6% / 4.11 / 383 ms |
| Disclosure list | blank viewports at `drawDistance=2000» | 0 |
| Disclosure list | jank | 1.7% |
| Disclosure list | p50/p90/p99 frame | 24/32/48 ms |
| Terminal coalescer | flush delay | 5 ms |
| Terminal backpressure | per-viewer live buffer | 4 MiB |
| Terminal echo | p50 / p95 round trip | ~2.3 ms / ~3.3 ms |
| Terminal burst | 2 MB output, missed snapshots | 0 |
| Keyboard | keydown to commit p50 | ~18 ms |
| Runtime probes | tick / steady / max backoff | 2 000 / 10 000 / 30 000 ms |
| Runtime probes | adaptive switch threshold | 40 ms |
| RPC | default timeout | 60 s |
| RPC | slow-request log threshold | 500 ms |

Benchmarks live beside the code (`agent-stream/stream-tick.bench.ts»,
`scripts/benchmark-terminal-latency.ts»).

## 7. Observability

- pino logs to `daemon.log» with rotation, JSON or pretty, auth-header redaction.
- WS runtime metrics plus slow-request logging.
- A `diagnostics» RPC that reads the log back.
- Terminal session metrics per controller.
- Relay latency measurement scripts (`measure-relay-latency», `prove-relay-prod»).
- No metrics exporter; the daemon surfaces snapshots over RPC and clients render them.

## 8. Debugging practice

- `scripts/trace-daemon.mjs» traces daemon traffic; its dist variant has a test.
- `docs/ad-hoc-daemon-testing.md» describes booting a throwaway daemon on an ephemeral port.
- `paseo daemon status» prints the live endpoint, the worker protocol version and why a worker is
  incompatible, which is usually the first question for any terminal bug.

## 9. Invariants

1. A test either injects a port with a fake, or uses a real daemon. No half-mocks.
2. Tests never use port 6767 or the user's real home.
3. A provider test that needs credentials is `real.e2e» and never runs in default CI.
4. A recorded performance number is a budget.
5. Nothing writes to the user's home during a test run.
