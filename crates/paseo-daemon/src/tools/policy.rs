//! Per-provider Paseo MCP tool policy evaluation.
//!
//! Exact port of upstream `packages/server/src/server/agent/paseo-tool-policy.ts:1-29`.

use std::collections::BTreeMap;

use paseo_store::{ProviderConfig, ProviderPaseoToolsPolicy};

/// Resolves the Paseo tool policy for `provider_id` by exact key lookup (no inheritance).
///
/// Mirrors `resolvePaseoToolPolicy` (`paseo-tool-policy.ts:7-12`).
#[must_use]
pub(crate) fn resolve_paseo_tool_policy<'a>(
    provider_id: &str,
    providers: &'a BTreeMap<String, ProviderConfig>,
) -> Option<&'a ProviderPaseoToolsPolicy> {
    providers.get(provider_id)?.paseo_tools.as_ref()
}

/// Whether Paseo MCP tools are enabled under `policy`.
///
/// An absent policy or omitted `enabled` field means enabled; only `Some(false)` disables the
/// policy. Mirrors `isPaseoToolPolicyEnabled` (`paseo-tool-policy.ts:27-29`).
#[must_use]
pub(crate) fn is_paseo_tool_policy_enabled(policy: Option<&ProviderPaseoToolsPolicy>) -> bool {
    policy.and_then(|policy| policy.enabled) != Some(false)
}

/// Whether `tool_name` is enabled under `policy`.
///
/// `"speak"` is always enabled regardless of policy; otherwise a disabled policy disables every
/// tool, and an enabled policy excludes names listed in `disabled_tools`. Mirrors
/// `isPaseoToolEnabled` (`paseo-tool-policy.ts:14-25`).
#[must_use]
pub(crate) fn is_paseo_tool_enabled(
    policy: Option<&ProviderPaseoToolsPolicy>,
    tool_name: &str,
) -> bool {
    if tool_name == "speak" {
        return true;
    }
    if !is_paseo_tool_policy_enabled(policy) {
        return false;
    }
    !policy
        .and_then(|policy| policy.disabled_tools.as_ref())
        .is_some_and(|list| list.iter().any(|item| item == tool_name))
}

/// Whether a `toolPolicy.preapproved` server or tool name is safe to emit inside
/// Claude's comma-separated `--allowedTools=mcp__<server>__<tool>` argument.
///
/// Rejects empty strings, commas (which would smuggle extra tool approvals), wildcards (`*`),
/// parentheses, whitespace, and control characters.
#[must_use]
pub(crate) fn is_valid_mcp_grant_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_policy_enables_all_tools() {
        assert!(is_paseo_tool_policy_enabled(None));
        assert!(is_paseo_tool_enabled(None, "list_workspaces"));
        assert!(is_paseo_tool_enabled(None, "create_agent"));
        assert!(is_paseo_tool_enabled(None, "speak"));
    }

    #[test]
    fn enabled_true_or_omitted_enables_unlisted_tools() {
        let explicit_true = ProviderPaseoToolsPolicy {
            enabled: Some(true),
            disabled_tools: None,
        };
        assert!(is_paseo_tool_policy_enabled(Some(&explicit_true)));
        assert!(is_paseo_tool_enabled(Some(&explicit_true), "list_agents"));

        let omitted = ProviderPaseoToolsPolicy::default();
        assert!(is_paseo_tool_policy_enabled(Some(&omitted)));
        assert!(is_paseo_tool_enabled(Some(&omitted), "list_agents"));
    }

    #[test]
    fn enabled_false_disables_all_tools_except_speak() {
        let policy = ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: None,
        };
        assert!(!is_paseo_tool_policy_enabled(Some(&policy)));
        assert!(!is_paseo_tool_enabled(Some(&policy), "list_workspaces"));
        assert!(!is_paseo_tool_enabled(Some(&policy), "create_agent"));
        assert!(is_paseo_tool_enabled(Some(&policy), "speak"));
    }

    #[test]
    fn disabled_tools_excludes_listed_names_only() {
        let policy = ProviderPaseoToolsPolicy {
            enabled: Some(true),
            disabled_tools: Some(vec![
                "archive_workspace".to_string(),
                "cancel_agent".to_string(),
                "speak".to_string(),
            ]),
        };
        assert!(is_paseo_tool_policy_enabled(Some(&policy)));
        assert!(!is_paseo_tool_enabled(Some(&policy), "archive_workspace"));
        assert!(!is_paseo_tool_enabled(Some(&policy), "cancel_agent"));
        assert!(is_paseo_tool_enabled(Some(&policy), "list_workspaces"));
        // `"speak"` bypasses both `enabled: false` and `disabledTools`.
        assert!(is_paseo_tool_enabled(Some(&policy), "speak"));
    }

    #[test]
    fn disabled_policy_wins_over_empty_disabled_tools_except_speak() {
        let policy = ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: Some(Vec::new()),
        };
        assert!(!is_paseo_tool_policy_enabled(Some(&policy)));
        assert!(!is_paseo_tool_enabled(Some(&policy), "list_providers"));
        assert!(is_paseo_tool_enabled(Some(&policy), "speak"));
    }

    #[test]
    fn resolve_uses_exact_provider_key_without_inheritance() {
        let claude_policy = ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: Some(vec!["cancel_agent".to_string()]),
        };
        let mut providers = BTreeMap::new();
        providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(claude_policy.clone()),
            },
        );
        providers.insert("codex".to_string(), ProviderConfig { paseo_tools: None });

        assert_eq!(
            resolve_paseo_tool_policy("claude", &providers),
            Some(&claude_policy)
        );
        assert_eq!(resolve_paseo_tool_policy("claude-custom", &providers), None);
        assert_eq!(resolve_paseo_tool_policy("codex", &providers), None);
        assert_eq!(resolve_paseo_tool_policy("unknown", &providers), None);
    }

    #[test]
    fn mcp_grant_name_validator_rejects_injection_and_accepts_safe_identifiers() {
        for valid in ["paseo", "list_workspaces", "my-server.v1", "A0_b-c.2"] {
            assert!(
                is_valid_mcp_grant_name(valid),
                "expected {valid:?} to be accepted"
            );
        }

        for invalid in [
            "",
            " ",
            "list_workspaces,Bash",
            "*",
            "mcp__paseo__*",
            "Bash(*)",
            "list workspaces",
            "a\nb",
            "a\tb",
            "a/b",
            "a:b",
            "paseo\0",
        ] {
            assert!(
                !is_valid_mcp_grant_name(invalid),
                "expected {invalid:?} to be rejected"
            );
        }
    }
}
