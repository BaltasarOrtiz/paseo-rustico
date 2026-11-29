# Client parity M15 — the file explorer and file edits

Objective: finish the file half of P5. The app can already watch a file's version (M12); this unit lets it
browse a workspace, read a file, edit it and manage entries. Branch `rust-rewrite`. One conventional commit per
slice; no push and no pull request. Test runner `cargo test --workspace --locked`.

## Specs

S1. The user's decision, verbatim: "Termina con P5 y al final dame el prompt para continuar en una nueva sesión
    con todo el contexto". P5 in `guidelines/30-rust-rewrite-plan.md` is "Checkout status/diff, worktrees, forge
    clients, file explorer, watchers, upload/download". This unit is the file explorer; M16 takes the git side.

S2. Wire, from `messages.ts`: `FileExplorerRequestSchema` (:3140) `{type: "file_explorer_request", cwd, path?, mode:
    "list"|"file", requestId, acceptBinary?, maxBytes?}` and its response (:6707) `{payload: {cwd, path, mode,
    directory | null, file | null, error | null, requestId}}`; `FileWriteRequestSchema` (:3190) and
    `FileWriteResponseSchema` (:6748) with `FileWriteResultSchema` a union on `status` (`written`, `conflict`
    carrying a `FileVersion`, `error`); the four `fs.entry.*` requests (:3202-3231) and responses (:6756-6801).

S3. Every path is confined as in M12: the `cwd` anchors to a registered workspace, the path is relative to it, an
    absolute or prefixed path or any `..` component is refused before the filesystem is touched, and an existing
    target must canonicalize to somewhere under the anchored directory. Refusals use upstream's message
    `Access outside of workspace is not allowed`, in the response's own error field, never an `rpc_error`.

S4. A deliberate tightening: nothing that changes the filesystem (write, create, rename, duplicate, delete) may
    touch the `.git` directory or anything under it. The answer is `The .git directory cannot be changed from the
    file explorer`. Reading and listing it stay allowed. Every git read this daemon runs is read-only, and a file
    explorer that could delete `.git` would undo that guarantee from the side.

S5. `mode: "list"` answers the directory's entries `{name, path, kind, size, modifiedAt}` with `path` relative to
    the workspace and `/`-separated (`.` for the root), sorted newest first and then by name. An entry that is
    dangling, unreadable or whose target leaves the workspace is skipped, not an error. A path that is not a
    directory is `Requested path is not a directory`.

S6. `mode: "file"` answers the file inline: `kind` text, image or binary; `encoding` `utf-8` for text, `base64` for an
    image, `none` for a binary file (no content); `mimeType`, `size`, `modifiedAt` and `revision` as M12. A file
    over the inline cap (8 MiB, or the request's `maxBytes` when smaller) is `File is too large to display`.
    `acceptBinary` is accepted and not acted on: the file-transfer frames (`0x10`-`0x12`) are not served, so the
    file always travels inline.

S7. `fs.file.write.request` writes UTF-8 or base64 content up to 1 MiB (`File is too large to edit`) into an
    **existing** regular file. The caller's `expectedModifiedAt` (or, when sent, `expectedRevision`) must still
    match: otherwise the answer is `conflict` with the current version, and a file that is gone is a `conflict`
    carrying a `missing` version. A UTF-8 write into a file that is binary or not valid UTF-8 is `Binary files
    cannot be edited`. The write goes to a temporary file in the same directory and is renamed over the target
    after the expectation is checked a second time, and the file's permissions are kept.

S8. `fs.entry.create.request` creates an empty file or a directory under `parentPath`. The name is trimmed and may
    not be empty, `.`, `..` or contain a separator (`Invalid name`, `Name cannot contain path separators`); a name
    that exists is `"<name>" already exists`; a parent that is not a directory is `Parent path is not a
    directory`.

S9. `fs.entry.rename.request` renames within the same directory with the same name rules and the same
    already-exists answer. The workspace root cannot be renamed. Upstream renames a tracked file with `git mv`;
    this daemon runs no mutating git, so it renames on disk, and git will see a deletion and an untracked file
    until the user stages them (recorded as a divergence).

S10. `fs.entry.duplicate.request` copies a file or directory next to itself as `<name> copy<ext>`, then `<name> copy 2<ext>`
     and so on, never overwriting. A folder that contains a symbolic link is refused with `Cannot duplicate a folder
     that contains symbolic links`, because recreating a link needs a privilege Windows does not always grant and
     upstream's verbatim copy cannot be reproduced portably. The workspace root cannot be duplicated.

S11. `fs.entry.delete.request` removes a file, a symbolic link (the link, never its target) or a directory tree. The
     workspace root cannot be deleted. A missing entry is `File or folder no longer exists`.

S12. The answers of the four entry requests carry `success`, the resulting path (`path`, `renamedPath`,
     `duplicatedPath`) or `null`, and `error` or `null`, each with `cwd`, `requestId` and the request's own path
     fields echoed as the schema lists them.

S13. Not in this unit, and recorded: `file_download_token_request`, `file.upload.request` and the HTTP
     endpoint they need; the file-transfer binary frames; `project_icon_request`.

S14. No feature flag is claimed: nothing gates these requests.

S15. RED first, observed failing; every test builds its own directory.

S16. Conventional commits; no push or PR. The user's own rule forbids `Co-Authored-By` lines.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T20.1 | Wire types, the confinement shared with M12 | S2, S3 | inline | done |
| T20.2 | List and read | S5, S6 | inline | done |
| T20.3 | Write | S7 | inline | done |
| T20.4 | Create, rename, duplicate, delete and the `.git` guard | S4, S8-S12 | inline | done |

Route declaration: one module and one wiring point, tested together over the socket; about 600 lines with tests,
so it runs inline, in two commits (wire plus read, then the mutations).

## Log

L1 (2026-11-28, user): "Termina con P5 y al final dame el prompt para continuar en una nueva sesión con todo el
    contexto"
L2 (2026-11-28): baseline fmt clean, clippy 0 warnings, 387 tests passing.
L3 (2026-11-28): P5 is wider than the file explorer. The git side (worktrees, commit, merge, push, pull request,
    forge clients) changes the repository or talks to a remote, which this daemon has never done, so it is
    scoped separately as M16 instead of being slipped into this unit.
L4 (2026-11-28): RED observed: all 15 integration tests answered `unsupported_request`. GREEN on the first
    implementation: 15 file-explorer tests, 406 in the workspace, fmt clean, clippy 0 warnings. Wiring made two
    functions in `paseo-proto/src/session.rs` (`message_type`, `request_id`) pass the 100-line lint, so the later
    families moved into `later_type` and `later_request_id`. M12's confinement became `files::confine`, shared by
    the explorer, and M12's 11 tests still pass.
L5 (2026-11-28): `parity-probe-explorer.mjs` against the real client with the fake provider, all under `target/` so
    the checkout stays clean: create a directory and a file, a name that exists is refused, list, read, write
    with the held version, a stale write as a conflict carrying the current version, rename, duplicate, a
    delete outside the workspace and a delete of `.git` both refused, and the scratch directory deleted. Two
    probe mistakes while writing it, neither in the daemon: `listDirectory` returns the directory itself,
    not the whole payload.
L6 (2026-11-28): scope of the rest of P5, so the next session does not rediscover it. Read-only git that the
    changes panel still needs (`checkout.commits.list`, `checkout.commits.file_diff`, `checkout.worktrees.list`,
    `validate_branch_request`, `branch_suggestions_request`) is M16. Everything that changes a repository or talks to a
    remote (`checkout_commit`, merge, push, pull, worktree creation and deletion, the pull-request and forge
    family) is a separate decision because this daemon has never run a mutating git command. Downloads and
    uploads need an HTTP endpoint with tokens and are a separate unit.

Risk: item 1 (the daemon now writes, renames and deletes files in a workspace: irreversible effects, bounded by
the anchor, the lexical refusal, the canonical check and the `.git` guard), item 2 (client-supplied paths reach
the filesystem) and item 3 (new request/answer pairs are contract).
