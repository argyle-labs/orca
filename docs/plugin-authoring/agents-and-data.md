# Agents & per-plugin data

## Contributing agents

Agent registration is one plugin capability among many (`agents.register`,
alongside `db.op` / `secret.op` / `http.request`). The core agents domain
(`projects/agents`) holds the registry; plugins supply the content: agents, hooks, skills, slash commands, and CLAUDE.md fragments. See
[`../CAPABILITY-REGISTRIES.md`](../CAPABILITY-REGISTRIES.md).

A native plugin registers by calling `plugin_toolkit::agents::register` with an
`AgentRegistration` (from `plugin_toolkit::abi`):

```rust
use plugin_toolkit::agents::register;
use plugin_toolkit::abi::AgentRegistration;

register(&AgentRegistration {
    name: "my-plugin".into(),
    agents_json,           // JSON array of agent definitions
    hooks_json,            // JSON array of hooks
    skills_json,           // JSON array of skills
    commands_json,         // JSON array of slash commands
    prompt_fragments_json, // JSON array of CLAUDE.md fragments
})?;
```

This sends the `agents.register` capability; the host routes it into the core
agents domain.

Agent registration flows through the native `agents.register` capability. The
orca runtime's `orca-plugin.toml` parser (`PluginSection` in
`projects/db/src/plugin_manifest.rs`) has no agents key, so a **manifest plugin**
cannot register agents.

## Per-plugin data (`plugin_data`)

Both plugin types can store encrypted per-plugin key/value data: native plugins
through the `db.op` capability, anyone else through the
[`plugins/{id}/data`](../api/plugins.md#plugins_data_list) sub-resource
(`GET` lists, `POST` writes).
