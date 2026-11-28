# Client parity M3.4 — Claude history in the agent timeline

Objective: an agent whose provider is `claude` opens in the app with its real conversation, read
from the transcript Claude Code already wrote. Branch `rust-rewrite`. One conventional commit per
unit; no push and no pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: read-only replay of Claude Code transcripts for stored agents, projected and paged like
    upstream. No `agent_stream` push, no running of `claude`, no other provider (their agents keep
    the empty timeline), no sub-agent / workflow / background-task replay, no images, no
    `TaskCreate`/`TaskUpdate`/`TaskList` todos, no `plugin`/`notification` items.
S2. No SDK, no network, no authentication: the daemon only reads files. Upstream is the authority:
    `providers/claude/project-dir.ts:38-122`, `transcript-history.ts`, `providers/claude/agent.ts`
    (`convertClaudeHistoryEntryPreamble` 6952-7013, `convertClaudeHistoryEntry` 7025-7087,
    `mapBlockToTimeline` 6180-6212, tool output 6342-6469), `tool-call-mapper.ts:102-166`,
    `timeline-projection.ts` (merge 206-315, `selectPage` 438-559, after 740-776),
    `protocol/src/timeline-turn.ts:2-13`, `messages.ts:641-845` and `:5187-5235`.
S3. Path: `<configDir>/projects/<encode(cwd)>/<persistence.sessionId>.jsonl`. `configDir` is
    `CLAUDE_CONFIG_DIR`, else `~/.claude`. `encode` replaces every character outside `[a-zA-Z0-9]`
    with `-`; above 200 characters it keeps the first 200, adds `-` and a base-36 hash of the
    original path (`h = ((h << 5) - h + code) | 0` over UTF-16 units, `abs`). If that file is
    missing, every directory under `projects/` is searched for `<sessionId>.jsonl`. A missing
    file, a missing `persistence.sessionId` or any provider other than `claude` is an empty timeline,
    never an error.
S4. Lines: one JSON object per line; invalid lines are skipped. Only `user` and `assistant`
    records with `isSidechain != true` convert, plus `system` with `subtype == "compact_boundary"`
    (`compaction`, `completed`, `trigger` manual|auto, `preTokens`). Everything else
    (`attachment`, `queue-operation`, `file-history-snapshot`, `api-request*`, `summary`, other
    `system`, ...) is ignored. `isCompactSummary` is skipped.
S5. User records: skipped when `isSynthetic` or `isMeta` is true or `toolUseResult` is present,
    unless the content holds a `tool_result` block. Text is a string or the `text` of each block,
    trimmed, joined with a blank line; empty text and noise (`[Request interrupted by user...]`,
    exactly `No response requested.`, a whole `<local-command-stdout>...</local-command-stdout>`)
    are dropped. A `<command-message>` text becomes `/<command-name> <command-args>`. The item is
    `user_message {text, messageId: uuid}`.
S6. Assistant records: `text` -> `assistant_message`, `thinking` -> `reasoning`, `tool_use` ->
    running `tool_call`. `messageId` is the record `uuid` only when the record has no tool block.
    A `tool_result` block (in a user record) becomes a settled `tool_call` with the same `callId`
    (`failed` with `error` set when `is_error`, otherwise `completed`, `error: null`).
S7. Tool detail by name: Bash/bash/shell -> `shell {command, output?}`; Read -> `read {filePath,
    content?}` with the `cat -n` gutter stripped; Write -> `write {filePath, content?}`; Edit and
    MultiEdit -> `edit {filePath, oldString?, newString?}`; Grep/Glob/WebSearch -> `search {query,
    toolName, content?}`; WebFetch -> `fetch {url, prompt?, result?}`; Task/Agent -> `sub_agent
    {subAgentType?, description?, log: "", actions: []}`; anything else -> `unknown {input,
    output}`. Optional fields are omitted, never null.
S8. `TodoWrite`: before the record's other items, a `todo {items}` snapshot with `text` (from
    `content`, `subject` or `text`), `status` (default `pending`), `completed`, `activeForm?`,
    `id` (`id`, else `legacy:<index>`).
S9. Timestamps: the record's `timestamp` string; a row without one takes the agent's `updatedAt`.
    There is no `turnId`. `seq` is 1-based over the flat item list.
S10. Projection (no `turnId`): rows with the same `callId` collapse into the first row's position
     (`collapsed: ["tool_lifecycle"]`, later detail wins unless `unknown`, later timestamp, the
     union of source ranges); adjacent `assistant_message` rows with contiguous seq and a
     non-conflicting `messageId` merge (`assistant_merge`); adjacent `reasoning` rows merge
     (the text merges; `reasoning_merge` is left out of `collapsed` because the client only gets
     it when it declared the capability, which this daemon never learns). Entry `seqStart`/`seqEnd`/`sourceSeqRanges`
     follow upstream.
S11. Paging: `tail`, `before` and `after` exactly as `selectPage`, default limit 200, `limit: 0`
     means all, `wholeTurns` is honoured when sent (a turn starts at a `user_message`). Epoch is
     the per-process epoch; a stale epoch or a gap resets to a tail page.
S12. Every unit starts with a RED test; conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T6.1 | Wire types and transcript conversion | S2-S9 | inline | done |
| T6.2 | Projection and paging | S10, S11 | inline | done |
| T6.3 | Serve the timeline and claim nothing new | S1, S3, S11 | inline | done |

Route declaration: the units build on each other's types, so they are not independent in the
Writer-trigger sense; all run inline, one commit each.

## Log

L1 (2026-11-28, user): "sí, seguí con el historial de Claude" after the question about whether the
daemon uses the subscription or the SDK; answered that reading history only reads files and that
running `claude` is a later, separate step (D2 of guide 30).
L2 (2026-11-28): upstream map by an explorer; real transcript checked locally (record types and
the `H--GitHub-Projects-aryux` project dir name confirm S3-S4).
L3 (2026-11-28): T6.1 (61faf2ed5), T6.2 (8853edd97) and T6.3 landed. Observed: `cargo test
--workspace` 143 passed, 0 failed; clippy and `cargo fmt --check` clean. A throwaway run over 60
real transcripts from this machine converted 5675 rows into 3444 entries with no panic and no entry
that failed to serialize (the scratch test was deleted). Not checked against the real app.
Deviations: an empty timeline answers `hasOlder`/`hasNewer` false for every direction (upstream's
formula can say `hasOlder: true` for an `after` page at cursor 0); a tool result without a known
start becomes its own entry; the daemon rereads a transcript only when its size or mtime changes.
Risk: none; adds handlers and a read-only file reader, no stored data or contract changes.
