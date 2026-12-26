pub mod agents;
pub mod commands;
pub mod embedded;
pub mod hook_approval;
pub mod registry;
pub mod settings;

pub mod resolve;

pub use registry::{
    AgentDef, AgentProvider, CommandDef, HookDef, HookEvent, InvokeThunk, PromptFragment,
    ProviderPayloads, SkillDef, SkillFile, compose_agents, compose_commands, compose_hooks,
    compose_prompt_fragments, compose_skills, deregister_provider, register_from_def,
    register_from_json, register_provider,
};
pub use settings::{ClaudeSettings, HookMatcherGroup, hooks_to_settings_tree};
