# Client parity M12 — file subscriptions and the label list

Objective: close the changes-panel family. Branch `rust-rewrite`. One conventional commit per unit; no
push and no pull request. Test runner `cargo test --workspace --locked`.

## Specs

S1. The user's decision, verbatim: "Sí, punto 1" — the handoff's item 1: "`fs.file.subscribe.request` and
    `workspace.label.list.request` — the two remaining pieces of the changes panel family. The file read
    must be confined to the workspace root exactly like `crates/paseo-daemon/src/git.rs::anchor` confines
    the git path; copy that pattern and refuse anything that is not a descendant of a registered
    workspace. Labels come from the persisted workspace records."

S2. Wire, from `messages.ts`: `FileSubscribeRequestSchema` (:3176) `{type, cwd, path, subscriptionId?,
    requestId}`; `FileSubscribeResponseSchema` (:6720) `{payload: {subscriptionId, initial, requestId}}`;
    `FileUnsubscribeRequestSchema` (:3184) `{type, subscriptionId, requestId}` and its response (:6729)
    `{payload: {subscriptionId, requestId}}`; `FileUpdateSchema` (:6803) `fs.file.update`
    `{payload: {subscriptionId, version}}`; `FileVersionSchema` (:3150), a union on `status`: `ready`
    `{cwd, path, size, modifiedAt, revision?, kind?, mimeType?}`, `missing` `{cwd, path}`, `error`
    `{cwd, path, error}`.

S3. A file subscription carries **metadata, never content**. Reading the bytes is `file_explorer_request`,
    which this unit does not serve. So what the confinement protects is a file's existence, size and
    timestamp.

S4. Confinement. `cwd` is anchored with `git::anchor`, exactly as the checkout family does. `path` is
    relative to that anchored directory: an absolute path, a drive prefix or any `..` component is
    answered `error` with `Access outside of workspace is not allowed` (upstream's message,
    `file-explorer/service.ts:114`) before the filesystem is touched, and an existing target whose
    canonical path is not inside the anchored directory (a symlink out) is answered the same way. A
    `cwd` outside every workspace is that error too. None of these is an `rpc_error`.

S5. `ready` carries `size`, `modifiedAt` (RFC-3339 UTC), `revision` and `kind` (`text`, `image`,
    `binary`) with `mimeType`. `revision` is `<size>:<mtime nanoseconds>`: upstream prefixes `dev:ino`,
    which `std` cannot read portably without `unsafe`, and the workspace forbids it. A missing file is
    `missing`; a directory is `error` with `Requested path is not a file`.

S6. The subscription id is the client's when sent, otherwise `file-<uuid>`. The answer's `initial` is the
    baseline, so the first tick cannot repeat it. The stream is polled once a second like the diff
    stream, and `fs.file.update` is pushed when the version's fingerprint (`status` plus `revision`)
    changes, including a file appearing or disappearing.

S7. `fs.file.unsubscribe.request` releases the stream and is **answered** (it carries a `requestId`),
    including for an unknown id. The stream also dies with the socket.

S8. `workspace.label.list.request` is answered with `workspace.label.list.response` `{payload: {requestId,
    subscriptionId?, labels, sync}}` (`messages.ts:4841`). `labels` is the catalog
    `PASEO_HOME/projects/workspace-labels.json` (an array of `{name, color}`), read when asked; an entry
    whose color is not one of the ten `WORKSPACE_LABEL_COLORS` is dropped, a missing or unreadable file
    is an empty catalog. A label that a workspace record names but the catalog does not is not invented:
    a color would be a guess.

S9. `sync` is `{mode: "snapshot", generation, headSeq: 0, removals: []}`. This daemon serves no label
    mutation, so nothing ever changes and the sequence never advances. `generation` is a stable string
    for the process. When the request carries `subscribe`, the answer echoes its `subscriptionId` (or
    `labels-<uuid>`); no stream is registered because there is nothing to push, and that is recorded.

S10. No feature flag is claimed.

S11. RED first, observed failing; tests build their own workspace directory.

S12. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T17.1 | Wire types, four `session.rs` wirings each | S2, S8 | inline | done |
| T17.2 | File version, confinement, `fs.file.subscribe`/`unsubscribe` | S3-S7 | inline | done |
| T17.3 | `fs.file.update` poll | S6 | inline | done |
| T17.4 | Label catalog and `workspace.label.list` | S8, S9 | inline | done |
| T17.5 | Record in `guidelines/33`, probe | S1 | inline | done |

Route declaration: one small change that shares `ws.rs` and `session.rs`, well under 400 lines with its
tests, so it runs inline (the two earlier delegations of this family failed to start, and no writer
reason holds).

## Log

L1 (2026-11-28, user): "Sí, punto 1".
L2 (2026-11-28): baseline fmt clean, clippy 0 warnings, 318 tests passing.
L3 (2026-11-28): recon found two facts that shrink the unit. The file subscription never carries bytes
    (S3), so "reading a file" is metadata only. And the label catalog is its own file, separate from the
    workspace records that only hold names, so "labels come from the persisted workspace records" in the
    handoff is half true: names are there, colors are not (S8).

L4 (2026-11-28): RED observed: with the arms absent every file test answered
    `{"code":"unsupported_request","error":"fs.file.subscribe.request is not implemented yet"}`. GREEN: proto 71
    (62 + 9 new), `file_subscribe.rs` 11, `workspace_labels.rs` 4.
L5 (2026-11-28): clippy flagged `dispatch` at 110 lines; the unsubscribe arm moved into `unsubscribe_file`.
    Observed after: fmt clean, clippy 0 warnings, `cargo test --workspace` 338 passed, 0 failed (318 + 20).
L6 (2026-11-28): `parity-probe-files.mjs` passed end to end against the real client with the fake provider:
    ready version, a pushed change, a deleted file reported missing, a climbing path, an absolute path and a
    foreign directory all answered `error`, and the label list and its observed form answered a snapshot.
    The client sends `subscribe.subscriptionId = "legacy:<uuid>"` for labels, which is echoed. The daemon
    was stopped by the pid on the port and no `fake-claude` survived.

Risk: item 3 (four new message types are contract) and item 2 (a path supplied by the client reaches
the filesystem; bounded by the anchor, the lexical refusal and the canonical check, and it only stats).
