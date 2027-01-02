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

## Per-plugin settings and store

Native plugins declare a typed settings struct and keep private key/value data
through the `store.op` capability, wrapped by `plugin_toolkit::store`:

- `declare_settings::<T>()` registers `T`'s JSON schema and defaults; `settings::<T>()`
  reads the current value. Users edit settings through the `settings` field of
  [`plugins/{id}`](../api/plugins.md) (`PATCH`), validated against that schema.
- `get` / `set` / `delete` / `keys` address a store namespaced to the calling
  plugin; no plugin can name another's. Each store is capped at 1 MiB and each
  key at 256 bytes.
