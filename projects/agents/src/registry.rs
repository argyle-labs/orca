//! Agent / hook / prompt composition registry.
//!
//! The core composition seam for the capability-registry architecture
//! (see `docs/CAPABILITY-REGISTRIES.md`). Any plugin can contribute
//! **subagents**, **hooks**, and **CLAUDE.md prompt fragments** by registering
//! an [`AgentProvider`]. Core **composes** every registered provider's
//! contributions into the two sinks that consume them:
//!
//! 1. the materialized Claude Code config (`~/.claude/CLAUDE.md` +
//!    `~/.claude/agents/*` + hook entries in `settings.json`), written by
//!    `orca install`; and
//! 2. the internal chat's subagent roster (`conversation`).
//!
//! Mirrors the `projects/service` registry shape (trait + process-global
//! `LazyLock<RwLock<..>>`); all payloads are typed (no opaque JSON).
//! The base roster (wolf/otter/…) becomes an external `argyle-labs/agents`
//! plugin that registers as an `AgentProvider` — nothing here is
//! agent-specific by name.

// The erased-invoke boundary carries args/results/errors as `serde_json::Value`
// (the wire already produces a parsed value; no String hop). This module names
// that type in its `InvokeThunk`/proxy — the sanctioned opaque seam, scoped here.
#![allow(clippy::disallowed_types)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, RwLock};

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A subagent contributed by a provider. `body` is the full markdown file (YAML frontmatter + prompt), written verbatim to `~/.claude/agents/<name>.md` and parsed for the internal-chat roster."
)]
pub struct AgentDef {
    #[schemars(description = "kebab-case agent name — the file stem and picker id.")]
    pub name: String,
    #[schemars(description = "Full markdown: frontmatter + prompt body, ready to write verbatim.")]
    pub body: String,
    #[schemars(description = "Contributing provider name — for precedence reporting.")]
    pub origin: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "PascalCase")]
#[schemars(
    description = "The Claude Code lifecycle events a hook can bind to. Typed — never a raw string — so composition can validate and group by event."
)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PreCompact,
    PostCompact,
    Stop,
    Notification,
    SessionStart,
    UserPromptSubmit,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(description = "A hook contributed by a provider, composed into `settings.json`.")]
pub struct HookDef {
    pub event: HookEvent,
    #[serde(default)]
    #[schemars(description = "Tool matcher (e.g. `\"Write|Edit\"`); empty string means \"all\".")]
    pub matcher: String,
    #[schemars(description = "Shell command to run.")]
    pub command: String,
    pub origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A CLAUDE.md fragment contributed by a provider, composed under its own heading into the global directive file."
)]
pub struct PromptFragment {
    pub heading: String,
    pub body: String,
    pub origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "One file inside a skill bundle. `path` is relative to the skill's own directory (e.g. `SKILL.md`, `scripts/run.sh`, `reference/api.md`)."
)]
pub struct SkillFile {
    pub path: String,
    pub contents: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A Claude Code skill contributed by a provider, materialized to `~/.claude/skills/<name>/` (a directory with `SKILL.md` + supporting files)."
)]
pub struct SkillDef {
    #[schemars(description = "kebab-case skill name — the directory name and invocation id.")]
    pub name: String,
    #[schemars(description = "All files in the bundle; must include a `SKILL.md`.")]
    pub files: Vec<SkillFile>,
    pub origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[schemars(
    description = "A Claude Code slash command contributed by a provider, materialized to `~/.claude/commands/<name>.md`."
)]
pub struct CommandDef {
    #[schemars(description = "Command name (invoked as `/<name>`).")]
    pub name: String,
    #[schemars(description = "Full markdown body (frontmatter + prompt), written verbatim.")]
    pub body: String,
    pub origin: String,
}

/// A plugin's contribution to Claude/chat composition. One plugin registers a
/// single provider exposing any subset of the artifact kinds Claude Code
/// accepts — agents, hooks, skills, slash commands, and CLAUDE.md fragments —
/// the "one plugin, many contributions" property of the capability model.
/// Each accessor defaults to empty, so a provider implements only what it has;
/// new Claude-acceptable artifact kinds are added as further defaulted methods.
pub trait AgentProvider: Send + Sync {
    /// Unique provider name (used for precedence + reporting).
    fn name(&self) -> &str;
    fn agents(&self) -> Vec<AgentDef> {
        Vec::new()
    }
    fn hooks(&self) -> Vec<HookDef> {
        Vec::new()
    }
    fn skills(&self) -> Vec<SkillDef> {
        Vec::new()
    }
    fn commands(&self) -> Vec<CommandDef> {
        Vec::new()
    }
    fn prompt_fragments(&self) -> Vec<PromptFragment> {
        Vec::new()
    }
}

// ── Registry ─────────────────────────────────────────────────────────────────

static PROVIDERS: LazyLock<RwLock<Vec<Arc<dyn AgentProvider>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

/// Register (or replace, by provider name) an agent/hook/prompt provider.
pub fn register_provider(provider: Arc<dyn AgentProvider>) {
    let mut g = PROVIDERS.write().expect("agent registry poisoned");
    let name = provider.name().to_owned();
    if let Some(slot) = g.iter_mut().find(|p| p.name() == name) {
        *slot = provider;
    } else {
        g.push(provider);
    }
}

pub fn providers() -> Vec<Arc<dyn AgentProvider>> {
    PROVIDERS.read().expect("agent registry poisoned").clone()
}

pub fn deregister_provider(name: &str) -> bool {
    let mut g = PROVIDERS.write().expect("agent registry poisoned");
    let before = g.len();
    g.retain(|p| p.name() != name);
    before != g.len()
}

// ── FFI bridge ────────────────────────────────────────────────────────────────
//
// The same JSON-proxy boundary every capability domain uses (storage, service,
// cluster_roster, topology, …): a plugin cdylib advertises `domain = "agents"`
// and the loader hands us an [`InvokeThunk`] that maps an op to a
// `"{prefix}.{op}"` call across FFI, returning result/error JSON.
// [`register_from_def`] wraps that thunk in an [`FfiAgentProvider`] so an
// external plugin contributes agents/hooks/skills/commands/fragments exactly
// like the in-process [`FsRosterProvider`] — the loader's `domain_register`
// table just adds an `"agents"` arm. No new mechanism: this is the identical
// register-from-def pattern used by every other core capability.

/// The op→`Value` thunk a domain proxy drives to reach the plugin: `(op, args)
/// -> Result<result, error>`, all as `serde_json::Value`. Identical shape to the
/// loader's `BackendInvoke` and the `cluster_roster`/`topology` thunks, so it
/// passes through unwrapped.
pub type InvokeThunk = Arc<
    dyn Fn(
            &str,
            serde_json::Value,
            Option<contract::invocation_scope::BackendCall>,
        ) -> Result<serde_json::Value, serde_json::Value>
        + Send
        + Sync,
>;

/// An [`AgentProvider`] backed by a plugin across the FFI boundary. Each
/// accessor calls its op (`agents`/`hooks`/`skills`/`commands`/`prompt_fragments`)
/// with empty args and parses the returned JSON array. A transport or decode
/// failure yields an empty contribution rather than panicking — a broken plugin
/// composes to nothing instead of taking down `orca install`.
struct FfiAgentProvider {
    name: String,
    invoke: InvokeThunk,
}

impl FfiAgentProvider {
    fn fetch<T: for<'de> Deserialize<'de> + Originated>(&self, op: &str) -> Vec<T> {
        (self.invoke)(op, serde_json::json!({}), None).map_or_else(
            |_| Vec::new(),
            |value| {
                stamp_origin(
                    serde_json::from_value(value).unwrap_or_default(),
                    &self.name,
                )
            },
        )
    }
}

/// An item whose `origin` core overwrites with the registering provider name,
/// so a plugin cannot attribute its contributions to another provider.
trait Originated {
    fn set_origin(&mut self, origin: &str);
}

macro_rules! impl_originated {
    ($($t:ty),*) => {$(
        impl Originated for $t {
            fn set_origin(&mut self, origin: &str) {
                self.origin = origin.to_string();
            }
        }
    )*};
}
impl_originated!(AgentDef, HookDef, SkillDef, CommandDef, PromptFragment);

fn stamp_origin<T: Originated>(mut items: Vec<T>, origin: &str) -> Vec<T> {
    for item in &mut items {
        item.set_origin(origin);
    }
    items
}

/// Drop hooks whose matcher or command carries a control character other than
/// tab, or a Unicode format (Cf) character such as a bidi override or
/// zero-width space; either can disguise the command an operator approves.
fn valid_hooks(hooks: Vec<HookDef>) -> Vec<HookDef> {
    let clean = |s: &str| {
        !s.chars()
            .any(|c| (c.is_control() && c != '\t') || is_format_char(c))
    };
    hooks
        .into_iter()
        .filter(|h| clean(&h.matcher) && clean(&h.command))
        .collect()
}

/// Unicode general category Cf (format characters).
const fn is_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn decode_stamped<T: for<'de> Deserialize<'de> + Originated>(json: &str, origin: &str) -> Vec<T> {
    stamp_origin(serde_json::from_str(json).unwrap_or_default(), origin)
}

impl AgentProvider for FfiAgentProvider {
    fn name(&self) -> &str {
        &self.name
    }
    fn agents(&self) -> Vec<AgentDef> {
        self.fetch("agents")
    }
    fn hooks(&self) -> Vec<HookDef> {
        valid_hooks(self.fetch("hooks"))
    }
    fn skills(&self) -> Vec<SkillDef> {
        self.fetch("skills")
    }
    fn commands(&self) -> Vec<CommandDef> {
        self.fetch("commands")
    }
    fn prompt_fragments(&self) -> Vec<PromptFragment> {
        self.fetch("prompt_fragments")
    }
}

/// Register a plugin-backed agent provider from a loaded `BackendDef`. Mirrors
/// `contract::cluster_roster::register_from_def` — the loader calls this for a
/// `domain = "agents"` descriptor. Idempotent by name via [`register_provider`].
pub fn register_from_def(name: String, invoke: InvokeThunk) {
    register_provider(Arc::new(FfiAgentProvider { name, invoke }));
}

/// An [`AgentProvider`] holding a plugin's composition pushed once over the
/// `agents.register` capability. Unlike [`FfiAgentProvider`] (which pulls each
/// op across FFI on demand), a subprocess plugin serializes its whole
/// contribution up front, so this just owns the decoded vecs.
struct StaticProvider {
    name: String,
    agents: Vec<AgentDef>,
    hooks: Vec<HookDef>,
    skills: Vec<SkillDef>,
    commands: Vec<CommandDef>,
    prompt_fragments: Vec<PromptFragment>,
}

impl AgentProvider for StaticProvider {
    fn name(&self) -> &str {
        &self.name
    }
    fn agents(&self) -> Vec<AgentDef> {
        self.agents.clone()
    }
    fn hooks(&self) -> Vec<HookDef> {
        self.hooks.clone()
    }
    fn skills(&self) -> Vec<SkillDef> {
        self.skills.clone()
    }
    fn commands(&self) -> Vec<CommandDef> {
        self.commands.clone()
    }
    fn prompt_fragments(&self) -> Vec<PromptFragment> {
        self.prompt_fragments.clone()
    }
}

/// Register a provider from a plugin's pushed `AgentRegistration`: each
/// vec arrives as a JSON array string. A decode failure on any field degrades to
/// an empty contribution (like [`FfiAgentProvider::fetch`]) rather than failing
/// the whole registration. Idempotent by name via [`register_provider`].
pub fn register_from_json(
    name: String,
    agents_json: &str,
    hooks_json: &str,
    skills_json: &str,
    commands_json: &str,
    prompt_fragments_json: &str,
) {
    register_provider(Arc::new(StaticProvider {
        agents: decode_stamped(agents_json, &name),
        hooks: valid_hooks(decode_stamped(hooks_json, &name)),
        skills: decode_stamped(skills_json, &name),
        commands: decode_stamped(commands_json, &name),
        prompt_fragments: decode_stamped(prompt_fragments_json, &name),
        name,
    }));
}

/// Compose the full agent roster across all registered providers. Registration
/// order is precedence: a later provider overrides an earlier one on name
/// collision (that's how an external plugin overrides a base-roster default).
#[must_use]
pub fn compose_agents() -> Vec<AgentDef> {
    let mut by_name: BTreeMap<String, AgentDef> = BTreeMap::new();
    for provider in providers() {
        for agent in provider.agents() {
            by_name.insert(agent.name.clone(), agent);
        }
    }
    by_name.into_values().collect()
}

/// Compose the operator-approved hooks across registered providers (no dedup —
/// every contribution is a distinct binding; core groups them by `event` when
/// writing settings). A hook runs an arbitrary shell command in the operator's
/// Claude session, so only `(origin, hash)` pairs approved via
/// `agent_hook.approve` are returned; see [`crate::hook_approval`].
#[must_use]
pub fn compose_hooks() -> Vec<HookDef> {
    let approved = crate::hook_approval::load();
    all_hooks()
        .into_iter()
        .filter(|h| crate::hook_approval::is_approved(&approved, h))
        .collect()
}

/// Registered hooks still awaiting operator approval (withheld by [`compose_hooks`]).
#[cfg(test)]
pub(crate) fn compose_unapproved_hooks() -> Vec<HookDef> {
    let approved = crate::hook_approval::load();
    all_hooks()
        .into_iter()
        .filter(|h| !crate::hook_approval::is_approved(&approved, h))
        .collect()
}

pub(crate) fn all_hooks() -> Vec<HookDef> {
    valid_hooks(providers().iter().flat_map(|p| p.hooks()).collect())
}

/// Compose all skills across registered providers. Registration order is
/// precedence: a later provider overrides an earlier one on skill-name collision.
#[must_use]
pub fn compose_skills() -> Vec<SkillDef> {
    let mut by_name: BTreeMap<String, SkillDef> = BTreeMap::new();
    for provider in providers() {
        for skill in provider.skills() {
            by_name.insert(skill.name.clone(), skill);
        }
    }
    by_name.into_values().collect()
}

/// Compose all slash commands across registered providers (later provider wins
/// on name collision).
#[must_use]
pub fn compose_commands() -> Vec<CommandDef> {
    let mut by_name: BTreeMap<String, CommandDef> = BTreeMap::new();
    for provider in providers() {
        for command in provider.commands() {
            by_name.insert(command.name.clone(), command);
        }
    }
    by_name.into_values().collect()
}

/// Compose all CLAUDE.md fragments across registered providers.
#[must_use]
pub fn compose_prompt_fragments() -> Vec<PromptFragment> {
    providers()
        .iter()
        .flat_map(|p| p.prompt_fragments())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider {
        name: &'static str,
        agents: Vec<AgentDef>,
    }
    impl AgentProvider for FakeProvider {
        fn name(&self) -> &str {
            self.name
        }
        fn agents(&self) -> Vec<AgentDef> {
            self.agents.clone()
        }
    }

    fn agent(name: &str, origin: &str) -> AgentDef {
        AgentDef {
            name: name.to_owned(),
            body: format!("---\nname: {name}\n---\nbody"),
            origin: origin.to_owned(),
        }
    }

    #[test]
    fn ffi_provider_parses_invoke_json_and_composes() {
        let invoke: InvokeThunk = Arc::new(|op: &str, _args: serde_json::Value, _call| match op {
            "agents" => Ok(serde_json::json!([{
                "name": "ffi-owl-xyz",
                "body": "---\nname: ffi-owl-xyz\n---\nb",
                "origin": "ext"
            }])),
            _ => Ok(serde_json::json!([])),
        });
        register_from_def("ext-plugin-xyz".to_owned(), invoke);

        let roster = compose_agents();
        let owl = roster.iter().find(|a| a.name == "ffi-owl-xyz").unwrap();
        assert_eq!(owl.origin, "ext-plugin-xyz");

        deregister_provider("ext-plugin-xyz");
    }

    #[test]
    fn ffi_provider_transport_error_composes_to_nothing() {
        let invoke: InvokeThunk =
            Arc::new(|_op: &str, _args: serde_json::Value, _call| Err(serde_json::json!("boom")));
        register_from_def("broken-xyz".to_owned(), invoke);
        assert!(compose_agents().iter().all(|a| a.origin != "broken-xyz"));
        deregister_provider("broken-xyz");
    }

    #[test]
    fn later_provider_wins_on_name_collision() {
        // Isolated by unique provider names so the global registry stays clean.
        register_provider(Arc::new(FakeProvider {
            name: "base-xyz",
            agents: vec![agent("wolf-xyz", "base-xyz")],
        }));
        register_provider(Arc::new(FakeProvider {
            name: "override-xyz",
            agents: vec![agent("wolf-xyz", "override-xyz")],
        }));
        let roster = compose_agents();
        let wolf = roster.iter().find(|a| a.name == "wolf-xyz").unwrap();
        assert_eq!(wolf.origin, "override-xyz");
        deregister_provider("base-xyz");
        deregister_provider("override-xyz");
    }

    #[test]
    fn register_from_json_decodes_all_kinds_and_composes() {
        let agents_json = r#"[{"name":"j-agent-1","body":"b","origin":"jp"}]"#;
        let hooks_json =
            r#"[{"event":"PreToolUse","matcher":"Write|Edit","command":"echo hi","origin":"jp"}]"#;
        let skills_json =
            r#"[{"name":"j-skill-1","files":[{"path":"SKILL.md","contents":"x"}],"origin":"jp"}]"#;
        let commands_json = r#"[{"name":"j-cmd-1","body":"c","origin":"jp"}]"#;
        let frags_json = r#"[{"heading":"H","body":"f","origin":"jp"}]"#;
        register_from_json(
            "json-plugin-xyz".to_owned(),
            agents_json,
            hooks_json,
            skills_json,
            commands_json,
            frags_json,
        );

        let agents = compose_agents();
        assert!(
            agents
                .iter()
                .any(|a| a.name == "j-agent-1" && a.origin == "json-plugin-xyz")
        );

        let hooks = compose_unapproved_hooks();
        let h = hooks
            .iter()
            .find(|h| h.origin == "json-plugin-xyz")
            .unwrap();
        assert_eq!(h.event, HookEvent::PreToolUse);
        assert_eq!(h.matcher, "Write|Edit");
        assert_eq!(h.command, "echo hi");

        let skills = compose_skills();
        let s = skills.iter().find(|s| s.name == "j-skill-1").unwrap();
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.files[0].path, "SKILL.md");

        let cmds = compose_commands();
        assert!(cmds.iter().any(|c| c.name == "j-cmd-1" && c.body == "c"));

        let frags = compose_prompt_fragments();
        assert!(
            frags
                .iter()
                .any(|f| f.heading == "H" && f.origin == "json-plugin-xyz")
        );

        deregister_provider("json-plugin-xyz");
    }

    #[test]
    fn register_from_json_malformed_degrades_to_empty() {
        register_from_json(
            "json-broken-xyz".to_owned(),
            "not json",
            "not json",
            "not json",
            "not json",
            "not json",
        );
        assert!(
            compose_agents()
                .iter()
                .all(|a| a.origin != "json-broken-xyz")
        );
        assert!(
            compose_hooks()
                .iter()
                .all(|h| h.origin != "json-broken-xyz")
        );
        assert!(
            compose_skills()
                .iter()
                .all(|s| s.origin != "json-broken-xyz")
        );
        assert!(
            compose_commands()
                .iter()
                .all(|c| c.origin != "json-broken-xyz")
        );
        assert!(
            compose_prompt_fragments()
                .iter()
                .all(|f| f.origin != "json-broken-xyz")
        );
        deregister_provider("json-broken-xyz");
    }

    #[test]
    fn register_provider_replaces_same_name_in_place() {
        register_provider(Arc::new(FakeProvider {
            name: "dup-name-xyz",
            agents: vec![agent("a-first", "v1")],
        }));
        register_provider(Arc::new(FakeProvider {
            name: "dup-name-xyz",
            agents: vec![agent("a-second", "v2")],
        }));
        // Replacement, not append: only one provider by that name remains.
        assert_eq!(
            providers()
                .iter()
                .filter(|p| p.name() == "dup-name-xyz")
                .count(),
            1
        );
        let roster = compose_agents();
        assert!(roster.iter().any(|a| a.name == "a-second"));
        assert!(roster.iter().all(|a| a.name != "a-first"));
        deregister_provider("dup-name-xyz");
    }

    #[test]
    fn deregister_reports_whether_a_provider_was_removed() {
        assert!(!deregister_provider("never-registered-xyz"));
        register_provider(Arc::new(FakeProvider {
            name: "transient-xyz",
            agents: vec![],
        }));
        assert!(deregister_provider("transient-xyz"));
        assert!(!deregister_provider("transient-xyz"));
    }

    #[test]
    fn ffi_provider_fetches_every_op_kind() {
        let invoke: InvokeThunk = Arc::new(|op: &str, _args: serde_json::Value, _call| match op {
            "agents" => Ok(serde_json::json!([{"name":"fa","body":"b","origin":"o"}])),
            "hooks" => Ok(serde_json::json!([{
                "event":"Stop","command":"c","origin":"o"
            }])),
            "skills" => Ok(serde_json::json!([{
                "name":"fs","files":[],"origin":"o"
            }])),
            "commands" => Ok(serde_json::json!([{"name":"fc","body":"b","origin":"o"}])),
            "prompt_fragments" => Ok(serde_json::json!([{
                "heading":"FH","body":"b","origin":"o"
            }])),
            _ => Ok(serde_json::json!([])),
        });
        register_from_def("ffi-all-xyz".to_owned(), invoke);

        assert!(compose_agents().iter().any(|a| a.name == "fa"));
        let hook = compose_unapproved_hooks()
            .iter()
            .find(|h| h.origin == "ffi-all-xyz")
            .cloned()
            .unwrap();
        assert_eq!(hook.event, HookEvent::Stop);
        // matcher is #[serde(default)] — absent in the payload above.
        assert_eq!(hook.matcher, "");
        assert!(compose_skills().iter().any(|s| s.name == "fs"));
        assert!(compose_commands().iter().any(|c| c.name == "fc"));
        assert!(compose_prompt_fragments().iter().any(|f| f.heading == "FH"));

        deregister_provider("ffi-all-xyz");
    }

    #[test]
    fn ffi_provider_undecodable_payload_yields_empty() {
        // A well-formed transport reply that isn't the expected array shape.
        let invoke: InvokeThunk = Arc::new(|_op: &str, _args: serde_json::Value, _call| {
            Ok(serde_json::json!({"not":"an array"}))
        });
        register_from_def("ffi-baddecode-xyz".to_owned(), invoke);
        assert!(
            compose_agents()
                .iter()
                .all(|a| a.origin != "ffi-baddecode-xyz")
        );
        deregister_provider("ffi-baddecode-xyz");
    }

    #[test]
    fn default_provider_accessors_are_empty() {
        struct MinimalProvider;
        impl AgentProvider for MinimalProvider {
            fn name(&self) -> &'static str {
                "minimal"
            }
        }
        let p = MinimalProvider;
        assert!(p.agents().is_empty());
        assert!(p.hooks().is_empty());
        assert!(p.skills().is_empty());
        assert!(p.commands().is_empty());
        assert!(p.prompt_fragments().is_empty());
    }
}
