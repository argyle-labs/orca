use crate::registry::{HookDef, HookEvent};
use std::collections::BTreeMap;

#[derive::orca_struct(
    default,
    verbatim,
    description = "The subset of Claude Code `settings.json` orca models. Unmodeled keys are dropped on write — orca only rewrites this file when it has hooks to materialize, so a hand-edited settings file is left alone otherwise. Every field is `Option`/collection with `skip_serializing_if` so a round trip emits only what is actually set."
)]
pub struct ClaudeSettings {
    #[orca(rename = "$schema", skip_if_none)]
    pub schema: Option<String>,
    #[orca(skip_if_none)]
    pub model: Option<String>,
    #[orca(skip_if_none)]
    pub agent: Option<String>,
    #[orca(skip_if_none)]
    pub language: Option<String>,
    #[orca(rename = "alwaysThinkingEnabled", skip_if_none)]
    pub always_thinking_enabled: Option<bool>,
    #[orca(rename = "cleanupPeriodDays", skip_if_none)]
    pub cleanup_period_days: Option<u64>,
    #[orca(rename = "respectGitignore", skip_if_none)]
    pub respect_gitignore: Option<bool>,
    #[orca(skip_if_none)]
    pub permissions: Option<Permissions>,
    #[orca(skip_if = "BTreeMap::is_empty", default)]
    pub env: BTreeMap<String, String>,
    #[orca(rename = "enabledPlugins", skip_if = "BTreeMap::is_empty", default)]
    pub enabled_plugins: BTreeMap<String, bool>,
    #[orca(rename = "enableAllProjectMcpServers", skip_if_none)]
    pub enable_all_project_mcp_servers: Option<bool>,
    #[orca(rename = "enabledMcpjsonServers", skip_if = "Vec::is_empty", default)]
    pub enabled_mcpjson_servers: Vec<String>,
    #[orca(rename = "disabledMcpjsonServers", skip_if = "Vec::is_empty", default)]
    pub disabled_mcpjson_servers: Vec<String>,
    #[orca(skip_if_none)]
    pub attribution: Option<Attribution>,
    #[orca(
        skip_if = "BTreeMap::is_empty",
        default,
        description = "Hook bindings keyed by lifecycle event. This is the subtree orca owns."
    )]
    pub hooks: BTreeMap<HookEvent, Vec<HookMatcherGroup>>,
}

#[derive::orca_struct(
    default,
    verbatim,
    description = "`permissions` block. Rules are plain strings (e.g. `\"Bash(git *)\"`)."
)]
pub struct Permissions {
    #[orca(skip_if = "Vec::is_empty", default)]
    pub allow: Vec<String>,
    #[orca(skip_if = "Vec::is_empty", default)]
    pub deny: Vec<String>,
    #[orca(skip_if = "Vec::is_empty", default)]
    pub ask: Vec<String>,
    #[orca(rename = "defaultMode", skip_if_none)]
    pub default_mode: Option<String>,
    #[orca(rename = "additionalDirectories", skip_if = "Vec::is_empty", default)]
    pub additional_directories: Vec<String>,
}

#[derive::orca_struct(
    default,
    verbatim,
    description = "`attribution` block — controls commit/PR trailers."
)]
pub struct Attribution {
    #[orca(skip_if_none)]
    pub commit: Option<String>,
    #[orca(skip_if_none)]
    pub pr: Option<String>,
}

#[derive::orca_struct(
    verbatim,
    description = "One matcher group under a hook event: a tool matcher plus the commands that run for it. An empty `matcher` means \"all tools\"."
)]
pub struct HookMatcherGroup {
    #[orca(skip_if = "String::is_empty", default)]
    pub matcher: String,
    pub hooks: Vec<HookCommand>,
}

#[derive::orca_struct(
    verbatim,
    description = "A single command hook. Only the `command` type is emitted by composition — `prompt`/`agent` hook types are authored by the user, not orca."
)]
pub struct HookCommand {
    #[orca(rename = "type")]
    pub kind: HookCommandKind,
    pub command: String,
    #[orca(skip_if_none)]
    pub timeout: Option<u64>,
}

#[derive::orca_struct(
    copy,
    eq,
    description = "Hook execution type. Composition only emits `command`."
)]
#[orca(rename_all = "lowercase")]
pub enum HookCommandKind {
    Command,
}

#[must_use]
pub fn hooks_to_settings_tree(hooks: &[HookDef]) -> BTreeMap<HookEvent, Vec<HookMatcherGroup>> {
    let mut by_event: BTreeMap<HookEvent, Vec<HookMatcherGroup>> = BTreeMap::new();
    for hook in hooks {
        let groups = by_event.entry(hook.event).or_default();
        let command = HookCommand {
            kind: HookCommandKind::Command,
            command: hook.command.clone(),
            timeout: None,
        };
        match groups.iter_mut().find(|g| g.matcher == hook.matcher) {
            Some(group) => group.hooks.push(command),
            None => groups.push(HookMatcherGroup {
                matcher: hook.matcher.clone(),
                hooks: vec![command],
            }),
        }
    }
    by_event
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hook(event: HookEvent, matcher: &str, command: &str) -> HookDef {
        HookDef {
            event,
            matcher: matcher.to_owned(),
            command: command.to_owned(),
            origin: "test".to_owned(),
        }
    }

    #[test]
    fn empty_hooks_produce_empty_tree() {
        assert!(hooks_to_settings_tree(&[]).is_empty());
    }

    #[test]
    fn groups_by_event_then_matcher() {
        let tree = hooks_to_settings_tree(&[
            hook(HookEvent::PostToolUse, "Write|Edit", "fmt"),
            hook(HookEvent::PostToolUse, "Write|Edit", "lint"),
            hook(HookEvent::PostToolUse, "Bash", "log"),
            hook(HookEvent::Stop, "", "notify"),
        ]);
        let post = &tree[&HookEvent::PostToolUse];
        assert_eq!(post.len(), 2, "two distinct matchers under PostToolUse");
        let we = post.iter().find(|g| g.matcher == "Write|Edit").unwrap();
        assert_eq!(we.hooks.len(), 2, "both commands merged under one matcher");
        let stop = &tree[&HookEvent::Stop];
        assert_eq!(stop[0].matcher, "");
    }

    #[test]
    fn serializes_to_expected_settings_shape() {
        let settings = ClaudeSettings {
            hooks: hooks_to_settings_tree(&[hook(HookEvent::PreToolUse, "Bash", "guard.sh")]),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(
            json,
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"guard.sh"}]}]}}"#
        );
    }

    #[test]
    fn round_trips_preserving_modeled_keys() {
        let src = r#"{"model":"opus","permissions":{"allow":["Bash(git *)"]},"env":{"DEBUG":"1"}}"#;
        let parsed: ClaudeSettings = serde_json::from_str(src).unwrap();
        assert_eq!(parsed.model.as_deref(), Some("opus"));
        assert_eq!(
            parsed.permissions.as_ref().unwrap().allow,
            vec!["Bash(git *)"]
        );
        assert_eq!(parsed.env.get("DEBUG").map(String::as_str), Some("1"));
    }
}
