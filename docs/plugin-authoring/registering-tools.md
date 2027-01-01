# Plugin tools

A plugin tool is a verb core calls, such as an access coverage check
([action items](action-required.md)). It is never a `/v1` operation. A tool is
an `async fn` under `#[orca::tool]`. Its **first** parameter is a typed
args struct, its **second** is `&ToolCtx`, and it returns `anyhow::Result<T>`
(the prelude's `Result`).

```rust
use plugin_toolkit::prelude::*;

#[orca::tool(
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

`description` is required. A missing or empty `description`, or a `///` doc
comment on the fn, is a compile error.

`id` is optional. It defaults to `orca_macros_impl::derived_tool_id` of
`<domain>.<verb>`. Set `id = "..."` only to keep an
existing id after a rename. Describe args and output fields the same way:
an `#[orca::object]` type takes `description = "..."` in its one
`#[orca::object(...)]` line, and its fields and variants take
`#[orca(description = "...")]`; both feed the JSON schema.
A doc comment on an `#[orca::object]` item is a compile error. `#[orca::object(args)]`
structs refuse unknown fields; see [data types](../dev/02-patterns.md#8-data-types-orcaobject).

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

## Which mechanism

| You want... | Use | Page |
|---|---|---|
| To feed a v1 resource | a seam facet on the `Plugin` builder | [Backend plugins](backends.md) |
| Containers or VMs as workloads | `contract::unit::UnitProvider` | [Unit-shaped resources](unit-provider.md) |
| Stored config rows | `#[orca::object(table(...))]` | [Plugin config tables](endpoint-resource-crud.md) |
| A verb core calls back | `#[orca::tool]` | this page |
