# Client parity M14 — the modern diff protocol

Objective: serve `diff.subscribe.request`, so the app's changes panel uses the protocol it prefers instead of
the legacy fallback, and every diff subscription can be released (M13 made that possible). Branch
`rust-rewrite`. One conventional commit per slice; no push and no pull request. Test runner
`cargo test --workspace --locked`.

## Specs

S1. The user's decisions, verbatim: "Sí, punto 2", then "Primero sync", then "Dale seguí con lo que
    recomiendas" (the diff moderno, after M13 shipped the sync).

S2. Wire, from `messages.ts:2515-2558`: `DiffEndpointSchema` is `{kind:"rev", rev}`, `{kind:"index"}`,
    `{kind:"worktree"}` or `{kind:"empty"}`; `DiffSubscribeRequestSchema` is `{type, requestId, cwd, base,
    head, mergeBase?, ignoreWhitespace?, highlight?}`; `DiffUnsubscribeRequestSchema` is `{type,
    subscriptionId}` with **no** `requestId`; `DiffSubscribeResponseSchema` is `{payload: {requestId,
    subscriptionId, slot (0..255), error | null}}`. The response carries no files.

S3. The patch travels in **binary frames** (`protocol/src/binary-frames/diff.ts`), one revision at a time:
    Begin `0x40` (slot, version 1, revision, baseRevision, baseSha, headSha, mergeBaseSha, entries), Bodies
    `0x41` (the hunks of the entries that have a body) and End `0x42` (diffTooLarge, omitted paths, error).
    Integers are LEB128-style varints, strings are a varint length plus UTF-8, and a revision commits only
    when its End arrives. The client throws on an unknown base revision, a duplicate path, a body it did not
    expect, or a missing body for an entry that promised one (`client/src/diff/stream.ts`).

S4. The error enum is `DiffErrorSchema`: `NOT_GIT_REPO`, `REF_NOT_FOUND`, `INVALID_COMPARE`,
    `TOO_MANY_SUBSCRIPTIONS`, `UNKNOWN`. It is **not** the checkout enum the legacy family uses (the M11 trap);
    here it is the right one. A request that cannot start answers the response with `error` set,
    `subscriptionId: ""` and `slot: 0`, and registers nothing. A failure after the stream started travels in the
    End frame of a new revision.

S5. Each revision is sent whole: `baseRevision` is 0, every text entry has a body, a binary entry has none, and
    a file whose patch exceeded the cap has no body and is listed in `omitted`. Delta revisions and highlight
    runs are not produced (`highlight` is accepted and ignored).

S6. Revisions start at 1 for a subscription and increase by one each time the comparison changes. The stream is
    polled once a second, like the other diff streams, and pushes a new revision only when the entries or
    bodies differ from the last one sent.

S7. Endpoints map to git, read-only, through the existing adapter and the workspace anchor:
    (rev R, worktree) is `git diff R`; (rev R, index) is `git diff --cached R`; (rev A, rev B) is
    `git diff A B`; (index, worktree) is `git diff`; (empty, X) compares against the empty tree. Any other pair
    is `INVALID_COMPARE` with a message naming it. A ref that starts with `-` or does not resolve is
    `REF_NOT_FOUND`, before git is asked for a patch.

S8. `mergeBase: true` replaces the base revision with `git merge-base <base> <head>`, where a head that is not a
    revision stands for `HEAD`; no common ancestor is `INVALID_COMPARE`. `baseSha`, `headSha` and
    `mergeBaseSha` carry the resolved commit ids, and are empty strings for an endpoint that is not a
    revision, as upstream sends them.

S9. Slots are per socket, the lowest free of 0..255; a 257th subscription is `TOO_MANY_SUBSCRIPTIONS`. A slot is
    free again when its subscription is released.

S10. Release: `diff.unsubscribe.request` (no answer) and `subscription.release.request` (answered, as M13)
     both stop the stream and free the slot. The subscription id is host-named, `diff-<uuid>`.

S11. The `diffSubscription` feature flag is claimed in the last slice, which makes the real client prefer this
     protocol. The legacy `subscribe_checkout_diff_request` path stays served and unchanged.

S12. `git` gains one read-only subcommand, `merge-base`, and nothing else. The patch parser and the caps are the
     ones M11 built.

S13. RED first, observed failing; the wire codec is pinned against the fixed byte vectors upstream publishes.

S14. Conventional commits; no push or PR. The user's own rule forbids `Co-Authored-By` lines, which wins over
     the harness suggestion.

## Slices

| ID | Slice | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T19.1 | Wire types and the binary frame codec | S2, S3, S13 | inline | done |
| T19.2 | Git: endpoints, merge-base, resolved shas | S7, S8, S12 | inline | done |
| T19.3 | Daemon: slots, binary send, the stream, release, the flag | S4-S6, S9-S11 | inline | done |

Route declaration: three slices that share `ws.rs` and `git.rs`; each is under about 400 lines with its tests, so
they run inline, one commit each.

## Log

L1 (2026-11-28, user): "Dale seguí con lo que recomiendas"
L2 (2026-11-28): baseline fmt clean, clippy 0 warnings, 362 tests passing.
L3 (2026-11-28): the unit was ordered after M13 because in legacy mode the client's `release()` of a modern
    diff subscription sends nothing. With `ownedSubscriptions` claimed, release goes through
    `subscription.release.request`, so serving this protocol no longer leaks a polled stream.
L4 (2026-11-28): slice A RED observed: the six codec tests panicked on the stubs. GREEN: the encoder reproduces the
    bytes upstream pins for an empty Begin and a one-line body, every frame round-trips, every truncated prefix,
    an unknown version or opcode, a trailing byte and an oversized count are refused. paseo-proto 84 tests.
L5 (2026-11-28): slice B RED observed as a compile failure on the four missing adapter methods and the unlisted
    subcommand. GREEN: `rev_sha`, `merge_base` (status 1 is git's "no common ancestor"), `empty_tree` (from
    `--show-object-format`, no extra subcommand) and `diff_args`, which `diff` now calls, so M11 is unchanged.
    `merge-base` is the only subcommand added to the allow-list.
L6 (2026-11-28): slice C RED observed: all 8 integration tests answered `unsupported_request`. GREEN: 387 tests in the
    workspace (362 + 6 codec + 4 wire + 4 adapter + 3 slot/frame unit + 8 integration), fmt clean, clippy 0
    warnings. Two test-side mistakes found while going green, neither in the daemon: a transport ping can arrive
    where a test expected the pong, and `ready` on the client's diff observation resolves on the first state
    (the loading one), not on a committed revision.
L7 (2026-11-28): `parity-probe-diff.mjs` against the real client with the fake provider: the uncommitted view
    and the merge-base view reach `ready` through the modern protocol, with the resolved shas and a host-named
    `diff-<uuid>` id, an unknown ref arrives as an error state carrying `REF_NOT_FOUND`, and releasing costs no
    connection. `changes`, `owned`, `files`, `attention`, `plan-question`, `lifecycle` and `advisories` still
    pass with the flag claimed. The legacy stream is untouched and still pinned by its own tests.

Risk: item 3 (new messages, a new binary family and a feature flag that changes which diff protocol the real
client uses) and item 5 (a polled stream runs `git diff` once per subscription per second, and `git` gains
`merge-base`). Every git call stays read-only behind the workspace anchor.
