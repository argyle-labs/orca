# Backend plugins (secrets / service / storage / backup)

A backend plugin registers a *backend* that core dispatches domain callbacks to,
rather than (only) exposing tools.

## Secrets backend — the `.secrets(..)` facet

A secrets backend implements the `SecretsBackend` contract trait — its
`resolve` op maps `{"ref_path": "op://Vault/item/field"}` to a value — and is
wired onto the `Plugin` builder with `.secrets(provider)`. The builder
advertises the `BackendDef` and routes the domain's `{prefix}.{op}` callbacks
through the contract's dispatcher for you. This is how `onepassword` ships —
`argyle-labs/onepassword`, `src/main.rs` is the authoritative wiring.

```rust
plugin_toolkit::instrument::bootstrap!();
use plugin_toolkit::plugin::Plugin;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("onepassword")
        .version(plugin_toolkit::plugin_version!())
        .secrets(onepassword::OnePasswordBackend::new("onepassword"))
        .serve()
}
```

Writes are optional. A backend that supports them overrides `capabilities`
(returning `BackendCapabilities::writable()` or `write_unavailable(reason)`),
`put` and `restore_previous`. Restore is one-shot: `put` keeps exactly one
previous value and `restore_previous` reinstates and forgets it, so a second
restore without an intervening `put` errors. Core enforces the same rule, gates
every write on `secrets::ensure_write_allowed`, and requires `super-admin`; a
backend never authorizes. Backend names are unique per host, so registering a
name already held fails.

A plugin that also exposes an `#[orca_tool]` surface just adds `.tools([..])`
(plus the force-link `use <crate> as _;`) alongside the facet.

Contract + def builders:
- `secrets_backend_def` / the generic `backends_json(&[BackendDef])` serializer —
  [`../../projects/plugin-toolkit/src/backend_def.rs`](../../projects/plugin-toolkit/src/backend_def.rs)
- `SecretsBackend` trait + the generated `SecretsBackendOp` consts (`SecretsBackendOp::RESOLVE`, one per method) —
  [`../../projects/contract/src/secrets_backend.rs`](../../projects/contract/src/secrets_backend.rs)
- The `.secrets(..)` facet method —
  [`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs)

`backend_def.rs` also exposes the same one-line `*_backend_def` builder for the
`topology`, `host_facts`, and `service_identity` domains; the `Plugin` builder
carries matching `.topology(..)` / `.host_facts(..)` facet methods.

## Service / storage / replication — typed facets

Each of these is a typed facet method on the `Plugin` builder taking a `backend`
that implements the matching `contract` trait (see
[`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs)):

```rust
Plugin::named("audiobookshelf")
    .version(plugin_toolkit::plugin_version!())
    .service(AudiobookshelfBackend::new("audiobookshelf"))
    .serve()

Plugin::named("smb")
    .version(plugin_toolkit::plugin_version!())
    .storage(SmbBackend::new("smb"))
    .serve()
```

Shares (`StorageBackend::list_shares`) and replication
(`ReplicationStatusProvider`: `status`, `reconcile`, `repair`) are described in
[storage-seam.md](../storage-seam.md).

## `BackendDef` identity and capabilities

- `kind` is domain-interpreted. Storage uses `network_share`, `disk_storage`, or
  `object`. For `deploy_target` it is the kind axis: how orca manages the
  workload on its runtime (`cli`, `dockge`, `compose`, `proxmox`, `quadlet`).
- `runtime` is the `deploy_target` runtime axis: what executes the workload
  (`docker`, `podman`, `lxc`, `vm`). With the host (`name`) and `kind` it forms
  the `(host, runtime, kind)` identity. Domains that don't use it leave it empty.
- `capabilities` is domain-interpreted. Storage: `list`, `mount`, `unmount`,
  `usage`, `recover_stale`. `deploy_target`: `launch`, `stop`, `restart`, `logs`,
  `shell`, `metrics`, `snapshot`, `migrate`.

Backup-kind / backup-target backends have **no dedicated facet method yet** —
they wire through the generic `.backend(def, dispatcher)` escape hatch on the
builder until typed facets land.

Worked examples: `argyle-labs/audiobookshelf` (service), `argyle-labs/smb`
(storage).
