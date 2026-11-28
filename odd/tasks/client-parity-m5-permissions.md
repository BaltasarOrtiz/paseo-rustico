# Client parity M5 — tool permission prompts

Objective: when Claude Code needs permission for a tool, the app shows the request, the user
answers it, and the turn goes on or the tool is refused. Until now a tool that asked was denied by
Claude Code and the model only saw the denial. Branch `rust-rewrite`. One conventional commit; no
push and no pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: `can_use_tool` requests of kind `tool`, the `agent_permission_request` /
    `agent_permission_response` / `agent_permission_resolved` messages, `permission_requested` and
    `permission_resolved` stream events, the pending list on the agent snapshot, and the cleanup
    when a turn ends. Out of scope: the `plan` and `question` kinds, `set_agent_mode`, saving
    "always allow" rules beyond handing back what the app sends, and rate limits on prompts.
S2. The wire is the one the real CLI speaks, captured against Claude Code 2.1.332 in
    `--permission-mode=default --permission-prompt-tool=stdio`:
    stdout `{"type":"control_request","request_id":R,"request":{"subtype":"can_use_tool",
    "tool_name":N,"display_name":N,"input":{...},"description":D,"permission_suggestions":
    [{"type":"setMode","mode":"acceptEdits","destination":"session"}],"tool_use_id":T}}`;
    stdin `{"type":"control_response","response":{"subtype":"success","request_id":R,"response":
    {"behavior":"allow","updatedInput":{...}}}}` or `{"behavior":"deny","message":M,
    "interrupt":false}`. Both replies were accepted: the file was written after an allow and
    `permission_denials` listed the call after a deny. Upstream: `messages.ts`
    `AgentPermissionRequestPayloadSchema` (:599), `AgentPermissionResponseSchema` (:584),
    `agent_permission_response` (:2490), `agent_permission_request` and `_resolved` (:5828-5846);
    `providers/claude/agent.ts:5655-5742` (the request it builds).
S3. `--permission-prompt-tool=stdio` is passed in every mode except `bypassPermissions`, where
    nothing is asked.
S4. A `can_use_tool` request becomes a permission request `{id: "permission-<uuid>", provider:
    "claude", name: tool_name, kind: "tool", description?, input, detail, suggestions?, metadata:
    {toolUseId}}`, where `detail` is the same tool detail the timeline uses. It is added to the
    agent's pending list (a runtime-only field, carried over by the store poller, shown as
    `pendingPermissions` on every snapshot) and the agent asks for attention with reason
    `permission`. Every connected socket receives `agent_permission_request` (upstream's legacy
    event feed has no subscription); sockets watching the agent's timeline also get an
    `agent_stream` `permission_requested`.
S5. `agent_permission_response {agentId, requestId, response}` resolves the pending request with
    that id for that agent. An allow answers the CLI with the response's `updatedInput` or, when
    it has none, the original input, plus `updatedPermissions` when given; a deny answers with its
    `message` (default `Denied by user`) and `interrupt` (default false). The request leaves the
    pending list, attention clears when nothing else is pending, and every socket receives
    `agent_permission_resolved {agentId, requestId, resolution}` carrying the response as sent.
    A response for an unknown or already resolved request is ignored.
S6. `ExitPlanMode` and `AskUserQuestion` need screens this daemon does not serve; they are denied
    at once with a message that says so, and never reach the app.
S7. When a turn ends for any reason, or Claude Code sends `control_cancel_request`, every request
    still pending for that agent is resolved as a deny with `Permission request canceled`, so no
    card is left waiting and the pending list is empty.
S8. The CLI is never answered twice for one request, and a request that arrives while another is
    pending is queued as its own entry: several can be pending at once.
S9. The RED tests come first, driven by the fake `claude` (`!ask` asks for permission to write a
    file and reports what it was answered; `!askhang` asks and never goes on).
S10. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T9.1 | Wire types and the pending list | S2, S4 | inline | done |
| T9.2 | Request, response, resolve and cleanup | S3, S4, S5, S6, S7, S8 | inline | done |

Route declaration: both tasks touch the runner, the state and the message module, so they run
inline and land in one commit.

## Log

L1 (2026-11-28, user): "Permisos" — the next step after the real-claude run.
L2 (2026-11-28): a first capture with `echo` showed no request: simple read-only commands need no
permission in `default`. A `Write` does, and gave the shapes in S2.
L3 (2026-11-28): T9.1 and T9.2 landed in one commit with `tests/permissions.rs` (9 tests with the
fake `claude`, which asks for permission like the real one). Observed: `cargo test --workspace` 180
passed, 0 failed; clippy and `cargo fmt --check` clean. Risk: item 2 (it decides what a tool may
do: an allow runs the tool, and the answer is only ever the app's, never a default).
