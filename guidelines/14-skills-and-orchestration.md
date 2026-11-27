# 14 — Skills and orchestration

## 1. What a skill is

A directory with a `SKILL.md» whose YAML front matter carries `name» and `description». The
agent harness reads the front matter to decide when to load it. There is no repo-side registry
file and no automatic discovery — discovery is the harness's job.

## 2. Roots in this repository

| Root | Skills |
| --- | --- |
| `skills/» | `paseo», `paseo-advisor», `paseo-committee», `paseo-handoff», `paseo-help», `paseo-plugin» |
| `.agents/skills/» | `release-beta», `release-stable» |
| `.claude/skills/» | `release-beta», `release-stable», `store-screenshots» |

The `paseo» skill is the MCP and CLI reference an agent uses to drive the daemon.
`paseo-plugin» is the plugin-authoring guide.

## 3. Orchestration skills (daemon-side)

`server/orchestration-skills/» teaches a running agent how to coordinate other agents: spawn a
subagent, wait for it, hand off context, form a committee. These are not files read from the
workspace; they are daemon-provided instructions injected into an agent's context when the
feature is enabled.

Related RPCs: `agent.skills.save_selection», `agent.skills.import_legacy_selection», and the
`agent.skills.{get_status,reconcile,uninstall}» family.

## 4. Host selection

Because tools are host-routed, a skill that says "create a workspace" works against whichever
host the caller selects. The skill text never names a host; the tool argument does.

## 5. Invariants

1. Front matter `name» and `description» are the whole contract.
2. No automatic discovery from a registry file.
3. A skill never hardcodes a host; host selection is an explicit argument.
4. Orchestration instructions come from the daemon, not from the workspace, so they cannot be
   modified by the repository being worked on.
