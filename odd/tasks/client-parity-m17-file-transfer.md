# Client parity M17 — downloads, uploads, binary file transfer and the project icon

Objective: finish P5's file-transfer surface. The app can browse and edit a workspace (M15); this unit lets it
download a file over HTTP, upload one through the socket, read a large file as binary frames instead of inline
base64, and read the workspace's project icon. Branch `rust-rewrite`. One conventional commit per slice; no push
and no pull request. Test runner `cargo test --workspace --locked`.

## Specs

S1. The user's decision, verbatim from the handoff: "Downloads and uploads: `file_download_token_request`,
    `file.upload.request`, an HTTP endpoint with tokens." and "File-transfer binary frames `0x10-0x12` (large
    files; `acceptBinary` is ignored today), `project_icon_request`." The same handoff records the M15 advisory
    this unit closes: "`file_download_token_request` and `file.upload.request` are not served: they need an HTTP
    endpoint with tokens." and "The file-transfer binary frames are not served, so a large file cannot be read
    and `acceptBinary` is ignored."

S2. Wire, from `packages/protocol/src/messages.ts`: `file_download_token_request` (:3245)
    `{type, cwd, path, requestId}` and `file_download_token_response` (:6836) with `{cwd, path, token|null,
    fileName|null, mimeType|null, size|null, error|null, requestId}`; `file.upload.request` (:3257)
    `{type, fileName: min(1), mimeType: min(1), size: int>=0, modifiedAt, requestId}` and
    `file.upload.response` (:6859) with `{requestId, file: UploadedFile|null, error|null}` where
    `UploadedFile` (:1334) is `{type: "uploaded_file", id, fileName, mimeType, size, path}`;
    `project_icon_request` (:3233) `{type, cwd, requestId}` and `project_icon_response` (:6816) with
    `{cwd, icon: {data, mimeType}|null, error|null, requestId}`. Nothing gates these: no client capability and
    no server feature flag exists for downloads, uploads or icons.

S3. Frames (`packages/protocol/src/binary-frames/file-transfer.ts`): `FileBegin = 0x10`, `FileChunk = 0x11`,
    `FileEnd = 0x12`. Begin is `[opcode][requestIdLen u8][requestId utf8][metadataLen u16 BE][metadata json
    utf8]`; Chunk is `[opcode][requestIdLen u8][requestId][payload]`; End is `[opcode][requestIdLen u8]
    [requestId]`. Metadata is `{mime: min(1), size: int>=0, encoding: "utf-8"|"binary", modifiedAt, revision?,
    fileName?}`. The requestId is 1 to 255 bytes; a longer metadata is `FileBegin metadata is too long`, an
    empty id `File transfer requestId is required`, an overlong id `File transfer requestId is too long`. A
    frame that does not decode is dropped, never an `rpc_error` (the client's demux returns null).

S4. `file_download_token_request` confines `path` under an anchored `cwd` as M12/M15 do; a target that is not an
    existing regular file is refused in the payload's own `error`, never an `rpc_error`. A blank `cwd` is
    `cwd is required`. The answer carries `cwd` trimmed, the normalized relative `path`, a token, the file's
    `fileName`, its `mimeType` (the same classifier the explorer uses) and its `size`. On failure the four
    metadata fields are null.

S5. `GET /api/files/download?token=...` on the daemon's own listener: a missing or blank token is `400`
    `{"error":"Missing download token"}`; a token that is unknown, expired or already used is `403`
    `{"error":"Invalid or expired token"}` (consumed before the expiry check, so it is strictly single-use);
    a target that is no longer a regular file, or cannot be opened, is `404` `{"error":"File not found"}`; a
    read that fails after the headers is a truncated response, and a failure before them is `500`
    `{"error":"Failed to read file"}`. Success is a plain streamed body with `Content-Type` from the token,
    `Content-Disposition: attachment` (RFC 6266, with `filename*=UTF-8''...` when the name is not plain
    ASCII or holds a percent escape), and `Content-Length` from a stat at request time. The token is the only
    credential on this route, as upstream exempts it from bearer auth. Default lifetime 60 s.

S6. `file_explorer_request` with `mode: "file"` and `acceptBinary: true` answers **no JSON message at all**: it
    sends Begin, one or more Chunks, then End, all keyed by the request's `requestId`, queued behind nothing
    because the client already knows the id. Metadata repeats the inline answer's facts (`mime`, `size`,
    `encoding`, `modifiedAt`, `revision`). The same pre-checks apply: confinement, a non-file, and
    `maxBytes` overshoot are answered as an error payload (`File is too large to display`), because a failed
    stream cannot be reported any other way. Chunks are cut near 256 KiB, as the modern diff frames are.

S7. `file.upload.request` is answered **when the transfer ends**, not when it starts: the daemon registers a
    pending upload keyed by `requestId` for that socket and answers `file.upload.response` after End, or with
    the error, or not at all when the upload was cancelled. Begin creates
    `PASEO_HOME/uploads/upload_<uuid>/<sanitized name>`; Chunk appends; End requires the received count to equal
    the declared `size`. Verbatim errors: `Upload chunks arrived before file begin.`,
    `Upload exceeded declared size: expected N, received M.`, `Upload size mismatch: expected N, received M.`.
    A successful answer is `{file: {type:"uploaded_file", id, fileName, mimeType, size, path}, error: null}`
    with the absolute stored path. A failed upload's directory is removed. The client's name is reduced to a
    single path component, control and reserved characters become `_`, and the result is cut to 255 bytes
    keeping its extension. An upload is stale after 10 minutes of inactivity and is dropped with its directory.

S8. `project_icon_request` answers the icon found for the `cwd` as base64 `{data, mimeType}`, or `icon: null`
    with no error. It searches upstream's `ICON_PATTERNS` in priority order (`favicon.svg`, `favicon.png`,
    `icon.svg`, `icon.png`, `apple-touch-icon.png`, `logo.svg`, `favicon.ico`, ...): first the priority
    directories (`public`, `static`, `priv/static`, `assets`, `images`, `img`), then
    `packages/*`/`apps/*` packages, then the root, always skipping `IGNORED_DIRS`. An icon over 32 KiB, or one
    whose image is not square, is null. The mime comes from the magic bytes first, the extension second; an ICO
    whose largest frame is PNG is served as that PNG. The `cwd` is anchored to a registered workspace (a
    tightening: upstream scans whatever path it is given, read-only), and the search never follows a symbolic
    link out of the root.

S9. Not in this unit, and recorded: `project.icon.get.request` and `project.icon.set.request` (no custom-icon
    store exists, and without `iconRevision` the app keeps using the legacy `project_icon_request`), an upload
    HTTP route (upstream registers none), and upstream's `workspace.write` permission check on inbound binary
    frames (this daemon has no per-workspace write permission; a socket is trusted after its hello).

S10. No feature flag is claimed: no client capability and no `features` entry exists for these messages.

S11. RED first, observed failing; every test builds its own directories and its own `PASEO_HOME`.

S12. Conventional commits; no push or PR. The user's own rule forbids `Co-Authored-By` lines.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T22.1 | The file-transfer codec in `paseo-proto` | S3 | inline | done (`a4de7dca1`) |
| T22.2 | Download token, the store and the HTTP route | S2, S4, S5 | inline | done |
| T22.3 | Binary file reads through `acceptBinary` | S6 | inline | done |
| T22.4 | Uploads: the deferred answer and inbound frames | S7 | inline | done |
| T22.5 | The project icon | S8 | inline | done |

Route declaration: five slices, each one module plus its wiring and its tests, all inline. No writer trigger
holds: the slices are sequential (each builds on the codec and on the socket the previous one touched), so there
is no pair of independent units to run in parallel. Forecast: about 1200 authored lines with tests, delivered as
five commits.

## Log

L1 (2026-11-28, user): the handoff for this session, including "Downloads and uploads: `file_download_token_request`,
    `file.upload.request`, an HTTP endpoint with tokens." and "File-transfer binary frames `0x10-0x12` (large
    files; `acceptBinary` is ignored today), `project_icon_request`." Asked which pending item to take, the user
    chose "Descargas/subidas + frames binarios".
L2 (2026-11-28): baseline `cargo fmt --check` clean, clippy 0 warnings, 422 tests passing.
L3 (2026-11-28): upstream mapped. The binary read sends no `file_explorer_response`; the client synthesizes one
    when it assembles FileEnd (`daemon-client.ts:7875-7883`). The upload answer is deferred until End
    (`file-upload/index.ts:100-160`). Downloads are plain HTTP, stat at request time, token single-use before the
    expiry check (`bootstrap.ts:863-920`). Icons are inline base64 with a 32 KiB and square-image rule
    (`utils/project-icon.ts`).
L4 (2026-11-28): T22.1 GREEN. The codec lives in `paseo-proto/src/transfer_frame.rs` (the JSON family took
    `transfer.rs`); its layout is pinned byte for byte and every truncation is dropped. One test was wrong, not the
    code: corrupting a JSON document's closing brace with the same brace left it valid.
L5 (2026-11-28): T22.2 RED observed: all 8 integration tests answered `unsupported_request`. GREEN: the token
    store keeps 60 s, removes before the expiry check, and the route streams with `tokio-util`'s `ReaderStream`.
    `files::display` moved out of the explorer so the answer's path and a listing's share one implementation.
L6 (2026-11-28): T22.3 RED, then two defects in the test itself: it sent the request without the `session`
    envelope, so the daemon never saw it, and its binary reader did not skip transport pings. GREEN: `Served`
    distinguishes a JSON answer from a frame list, the frames ride the socket's `outbox`, and a size the frames
    cannot carry falls back to the inline answer and its verbatim error. A binary read is capped at 64 MiB
    because the whole transfer is buffered before it is written (advisory: upstream streams it frame by frame).
L7 (2026-11-28): T22.4 RED observed: the request answered `unsupported_request` and the frames were dropped. GREEN:
    the answer is deferred to the last frame, the store writes under `PASEO_HOME/uploads/upload_<uuid>/<name>`,
    and dropping a pending upload removes its directory, so a disconnect leaves nothing. Two probes found real
    defects in the tests, not the code: a name is split on \\ before sanitizing (a Windows path and a backslash
    are separators), so `a\tb.txt` becomes `tb.txt` by design.
L8 (2026-11-28): T22.5 RED observed: all 6 tests answered `unsupported_request`. GREEN: the search keeps
    upstream's order (priority directories, mono repo packages, root), reads magic bytes before the extension,
    serves an ICO's largest PNG frame as PNG, and refuses an icon over 32 KiB or one that is not square. The
    scan sorts directory entries so the answer does not depend on readdir order, and it never follows a link.
    Full suite at this point: 470 passed, 0 failed.
L9 (2026-11-29): `parity-probe-transfer.mjs` against the real client with the fake `claude`: all 12 checks
    passed — token metadata, the HTTP body with its disposition and media type, a spent token (403), a missing
    token (400), a 600 KiB binary read, a read over `maxBytes` refused, an upload stored and readable, and the
    workspace icon. No `fake-claude` survived. §M17 was added to guideline 33.
Risk: item 2 (a token-bearing HTTP route and an unauthenticated-by-bearer file read; an upload path that writes
client bytes to disk), item 3 (twelve new messages and the binary frame family are contract) and item 5 (one new
dependency, `tokio-util`, for a streamed response body).
