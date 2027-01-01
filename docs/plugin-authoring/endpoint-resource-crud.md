# Plugin config tables (`#[orca::object(table(...))]`)

`#[orca::object(table(...))]` declares a plugin's stored rows (upstream
endpoints, identities) and their SQLite table from one struct, with a
generated `endpoint_db` module to read and write them.

```rust
use plugin_toolkit::prelude::*;

#[orca::object(table(plugin = "dockge", table = "dockge_endpoints"))]
pub struct DockgeEndpoint {
    pub base_url: String,
    pub token: String,   // add #[secret] to encrypt at rest
    pub enabled: bool,
}
```

Every row carries a built-in `routes` column; `Routes::resolve_reachable` (prelude)
picks a live base URL per instance.

- Attribute and `#[secret]`/`table` options:
  [`../../projects/orca-macros-impl/src/endpoint_resource.rs`](../../projects/orca-macros-impl/src/endpoint_resource.rs)
- Real usage: [`../../projects/system/src/unit_identity.rs:23`](../../projects/system/src/unit_identity.rs)

## Generated `endpoint_db` module

The attribute emits `endpoint_db` with `list`, `get`,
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

Containers and VMs are [unit-shaped](unit-provider.md), not table rows.
