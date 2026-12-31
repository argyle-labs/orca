# CRUD resources (`#[orca::object(table(...))]`)

`#[orca::object(table(...))]` is a struct **attribute** (not a `!` macro). It generates
the five `{list, detail, create, update, delete}` tools **and** the backing
SQLite table from one struct — CLI / MCP / REST surfaces are automatic.

```rust
use plugin_toolkit::orca::object(table);

#[orca::object(table(plugin = "dockge", table = "dockge_endpoints"))]
pub struct DockgeEndpoint {
    pub base_url: String,
    pub token: String,   // add #[secret] to encrypt at rest
    pub enabled: bool,
}
```

Generates `dockge.{list,detail,create,update,delete}` over `dockge_endpoints`.
You hand-write only upstream API logic and any surface-extension tools. Every
row carries a built-in `routes` column; `Routes::resolve_reachable` (prelude)
picks a live base URL per instance.

- Attribute + `#[secret]`/`table` options:
  [`../../projects/orca-macros/src/endpoint_resource_attr.rs`](../../projects/orca-macros/src/endpoint_resource_attr.rs)
- Real usage: [`../../projects/system/src/unit_identity.rs:23`](../../projects/system/src/unit_identity.rs)

## Generated `endpoint_db` module

Next to the tools, the attribute emits `endpoint_db` with `list`, `get`,
`insert`, `update`, `upsert`, `remove`, and `require(name)`. `require` returns
the row only if it is registered and enabled, and errors otherwise.

Without `table`, rows live in the shared `endpoints` table, and `endpoint_db`
also has:

- `list_with_ids()`, which pairs each row with its minted id, and `get_by_id(id)`,
  which looks a row up by that id.
- `find_key(key)`, which matches `key` against a row's id or name without
  decoding its config, so a row with corrupt config can still be removed.
- `list` and `list_with_ids` skip rows whose config does not decode, and log
  them to the `audit` target.

> CRUD-shaped stored resources only. Containers/VMs (`orca <kind> <verb>`) are
> [unit-shaped](unit-provider.md), a different surface.
