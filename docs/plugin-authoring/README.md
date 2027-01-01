# Plugin Authoring

How to write an orca plugin. Each page covers
one concept; read the ones you need.

A plugin implements [seams](../seams/index.md) and adds no API surface:
installing one never adds a `/v1` path, MCP tool or CLI command. Its data shows
up in the existing [v1 resources](../api-v1.md), and core calls it over the
plugin ABI as `<domain>.__backend.<provider>.<verb>`.

| | **Native plugin** | **Manifest plugin (`orca-plugin.toml`)** |
|---|---|---|
| Language | Rust | any (MCP SDK) |
| Runs | own process, spoken to over a Unix socket | external process / HTTP endpoint |
| Contributes | seam facets on the `Plugin` builder | an external MCP server orca federates |
| Author depends on | `plugin-toolkit` | the MCP SDK of your language |

Both run out-of-process. The mechanism (wire protocol, capability delegation,
loader supervisor) is [`../plugin-loading.md`](../plugin-loading.md); the design
is [`../OUT-OF-PROCESS-PLUGINS.md`](../OUT-OF-PROCESS-PLUGINS.md).

## Native plugins (Rust)

1. [Anatomy & the serve loop](native-plugin.md): crate shape, `Cargo.toml`,
   the `Plugin` builder.
2. [Backend plugins](backends.md): seam facets (secrets, service, storage, ...).
3. [Unit-shaped resources](unit-provider.md): containers and VMs via
   `contract::unit::UnitProvider`.
4. [Plugin tools](registering-tools.md): `#[orca::tool]` verbs core calls.
5. [Plugin config tables](endpoint-resource-crud.md):
   `#[orca::object(table(...))]`.
6. [Toolkit capabilities](toolkit-capabilities.md): host capabilities and the
   prelude.
7. [Access gaps and action items](action-required.md): answering an access
   refusal with the operator's exact steps.

## Manifest plugins & shared surfaces

8. [Manifest plugins](manifest-plugins.md): `orca-plugin.toml`, MCP servers.
9. [Agents & plugin data](agents-and-data.md): contributing agents and storing
   per-plugin data.

## Keeping this doc honest

The code snippets on these pages are pinned against real source so a renamed or
removed symbol **fails orca CI**:

- **Compiled anchor** — [`../../projects/plugin-toolkit/tests/integration/doc_authoring_anchor.rs`](../../projects/plugin-toolkit/tests/integration/doc_authoring_anchor.rs)
  applies `#[orca::tool]` and `#[orca::object(table(...))]` with the documented forms
  and coerces every cited toolkit function
  to its documented type. `cargo nextest` compiles it in CI; a rename/removal
  breaks the build.
- **Path check** — [`lint/repo-paths.ts`](../../lint/repo-paths.ts), run by the
  CI lint job, asserts every `projects/…` path (and `:line`) these pages cite
  still exists.

Cross-repo links to sibling plugins (`argyle-labs/jellyfin`, `…/docker`,
`…/onepassword`, `…/ntfy`) are illustrative: orca CI cannot compile another
repo, so they are not path-checked. The in-repo authority files are.
