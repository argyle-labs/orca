# Registering tools

A tool is an `async fn` under `#[orca_tool]`. Its **first** parameter is a typed
args struct, its **second** is `&ToolCtx`, and it returns **`anyhow::Result<T>`**
— a plugin never names a bespoke error type. (The prelude re-exports
`anyhow::Result`; there is no `OrcaError` in the authoring surface.)

```rust
use plugin_toolkit::prelude::*;

#[orca_tool(
    id = "c717bcfc-013e-7202-a0b2-4243e3dc8109",
    domain = "jellyfin",
    verb = "server_info",
    description = "Return Jellyfin server identity + version."
)]
pub async fn server_info(_args: ServerInfoArgs, _ctx: &ToolCtx) -> anyhow::Result<ServerInfo> {
    // reach the network via the orca-owned HTTP client — never a linked reqwest
    let resp = plugin_toolkit::client::Client::new().get("https://jellyfin.local/System/Info")?;
    let info: ServerInfo = resp.json()?;
    Ok(info)
}
```

`id` and `description` are required. A missing `id`, a missing or empty
`description`, or a `///` doc comment on the fn is a compile error.

`id` is the tool's stable identity: a lowercase canonical UUIDv7 that never
changes, even when the tool is renamed. The compile error for a missing `id`
prints the exact line to add, derived from `<domain>.<verb>` with
`derive_support::derived_tool_id`, the same id that generated tools (GraphQL and
OpenAPI surfaces, `#[endpoint_resource]` CRUD) carry. Commit that literal and
keep it. Describe args and output fields the same way:
an `#[orca_struct]` type takes `description = "..."` in its one
`#[orca_struct(...)]` line, and its fields and variants take
`#[orca(description = "...")]`; both feed the JSON schema and the clap `--help`.
A doc comment on an `#[orca_struct]` item is a compile error. `#[orca_struct(args)]`
structs refuse unknown fields; see [data types](../dev/02-patterns.md#8-data-types-orca_struct).

The macro emits an `OrcaTool` impl and an `inventory::submit!` registration named
`jellyfin.server_info`. That signature is compile-pinned by the
[drift anchor](README.md#keeping-this-doc-honest). Worked example: jellyfin's
tool surface (`argyle-labs/jellyfin`, `src/tools.rs`).

## Dev-only tools

`dev_only = true` registers a tool only when the process resolved
`DevMode::On`. Outside dev mode the tool is absent from MCP `tools/list`, the
CLI tree and OpenAPI, and calling it returns `unknown tool`. The gate is applied
once, where the registry builds the tool set; see
[Dev mode](../dev/06-dev-mode.md).

## Three surfaces, three mechanisms — do not conflate them

| You want… | Use | Page |
|---|---|---|
| Ad-hoc typed tools (calls, actions, queries) | `#[orca_tool]` (above) | this page |
| A stored `{list,detail,create,update,delete}` resource | `#[endpoint_resource]` | [CRUD resources](endpoint-resource-crud.md) |
| A unit-shaped resource (`orca <kind> <verb>`: containers, VMs) | `contract::unit::UnitProvider` | [Unit-shaped resources](unit-provider.md) |
| A typed backend (secrets/service/storage/backup) | a `BackendDef` + serve macro | [Backend plugins](backends.md) |

CRUD and unit-shaped are **separate surfaces** — `#[endpoint_resource]` is not
for containers/VMs, and unit-shaped resources are not `#[endpoint_resource]`.
