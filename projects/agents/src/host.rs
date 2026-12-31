use crate::embedded::{frontmatter_field_from_str, strip_frontmatter};
use crate::registry::{AgentDef, HookDef, PromptFragment};
use contract::agent_host::{AgentHook, AgentRole, ModelTier};
use std::fmt::Write;

#[must_use]
pub fn role_of(agent: &AgentDef) -> AgentRole {
    let field = |name: &str| frontmatter_field_from_str(&agent.body, name).unwrap_or_default();
    AgentRole {
        name: agent.name.clone(),
        description: field("description"),
        tools: field("tools")
            .split(',')
            .map(str::trim)
            .filter(|tool| !tool.is_empty())
            .map(str::to_owned)
            .collect(),
        model_tier: ModelTier::parse(field("tier").trim()).unwrap_or_default(),
        prompt: strip_frontmatter(&agent.body),
    }
}

#[must_use]
pub fn hook_of(hook: &HookDef) -> AgentHook {
    AgentHook {
        event: hook.event,
        matcher: hook.matcher.clone(),
        command: hook.command.clone(),
    }
}

#[must_use]
pub fn instructions_of(fragments: &[PromptFragment]) -> String {
    let mut out = String::new();
    for fragment in fragments {
        _ = write!(
            out,
            "\n\n## {}\n\n{}\n",
            fragment.heading.trim(),
            fragment.body.trim()
        );
    }
    out
}

#[must_use]
pub fn roster() -> Vec<AgentRole> {
    crate::compose_agents().iter().map(role_of).collect()
}

#[must_use]
pub fn hooks() -> Vec<AgentHook> {
    crate::compose_hooks().iter().map(hook_of).collect()
}

#[must_use]
pub fn instructions() -> String {
    instructions_of(&crate::compose_prompt_fragments())
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::agent_host::HookEvent;

    #[test]
    fn frontmatter_becomes_a_typed_role() {
        let role = role_of(&AgentDef {
            name: "owl".to_owned(),
            body: "---\nname: owl\ndescription: reads code\ntools: Read, Grep\ntier: deep\n---\nYou read."
                .to_owned(),
            origin: "t".to_owned(),
        });
        assert_eq!(role.description, "reads code");
        assert_eq!(role.tools, vec!["Read", "Grep"]);
        assert_eq!(role.model_tier, ModelTier::Deep);
        assert!(role.prompt.contains("You read."));
        assert!(!role.prompt.contains("tier:"));
    }

    #[test]
    fn a_role_without_tools_or_tier_allows_all_and_inherits() {
        let role = role_of(&AgentDef {
            name: "x".to_owned(),
            body: "body only".to_owned(),
            origin: "t".to_owned(),
        });
        assert!(role.tools.is_empty());
        assert_eq!(role.model_tier, ModelTier::Inherit);
    }

    #[test]
    fn hooks_and_fragments_keep_their_content() {
        let hook = hook_of(&HookDef {
            event: HookEvent::Stop,
            matcher: String::new(),
            command: "notify".to_owned(),
            origin: "t".to_owned(),
        });
        assert_eq!(hook.command, "notify");
        let md = instructions_of(&[PromptFragment {
            heading: " H ".to_owned(),
            body: "b\n".to_owned(),
            origin: "t".to_owned(),
        }]);
        assert_eq!(md, "\n\n## H\n\nb\n");
        assert!(instructions_of(&[]).is_empty());
    }
}
