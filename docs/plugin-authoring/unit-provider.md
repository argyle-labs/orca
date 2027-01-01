# Unit-shaped resources (`UnitProvider`)

Containers and VMs are unit-shaped: they appear as
[workloads](../api/workloads.md). You implement the
`contract::unit::UnitProvider` trait and advertise it with the `Plugin`
builder's `.unit(..)` facet.

Core dispatches the six generic verbs (`List` / `Detail` / `Create` / `Update` /
`Delete` / `Upsert`) to your provider; the args carry all domain semantics, so
no domain concept leaks into core. Full type surface:
[`../MANAGED-UNIT.md`](../MANAGED-UNIT.md) and
[`../../projects/contract/src/unit.rs`](../../projects/contract/src/unit.rs).

The `.unit(..)` facet emits the `BackendDef` and routes core's calls to the
provider:

```rust
plugin_toolkit::instrument::bootstrap!();
use plugin_toolkit::plugin::Plugin;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("docker", plugin_toolkit::plugin_version!())
        .unit(docker::registration::unit_provider())
        .serve()
}
```

- The `.unit(provider)` facet and `unit_backend_def`:
  [`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs)
  and [`../../projects/plugin-toolkit/src/backend_def.rs`](../../projects/plugin-toolkit/src/backend_def.rs)
- Worked example: `argyle-labs/docker`, `src/registration.rs` (also `dockge`,
  `proxmox`).
