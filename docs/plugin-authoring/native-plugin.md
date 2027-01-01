# Native plugin: anatomy & the serve loop

An `rlib` crate with a `[[bin]]` target. orca runs the binary as a persistent
child process; it connects back over a Unix socket, sends a `Hello` declaring its
backends, then serves core's seam calls, delegating HTTP / DB / secret work to the daemon
as capabilities.

```
my-plugin/
├── Cargo.toml          ← rlib crate with a [[bin]] target
├── build.rs            ← (optional) codegen typed clients from OpenAPI/GraphQL
├── specs/              ← (optional) vendored spec files
└── src/
    ├── main.rs         ← the Plugin builder chain (the whole fn main)
    └── backend.rs      ← the seam trait impls
```

## `Cargo.toml`

`plugin-toolkit` is the **only** orca dependency a plugin needs. It re-exports
the contract, dispatch, the wire protocol, and the runtime deps a plugin uses
(`serde`, `schemars`, `clap`, `inventory`, `anyhow`) so plugins never pin those
directly.

```toml
[dependencies]
plugin-toolkit = { git = "https://github.com/argyle-labs/orca", branch = "main" }

[build-dependencies] # only if you codegen typed clients in build.rs
plugin-toolkit-build = { git = "https://github.com/argyle-labs/orca", branch = "main" }
```

**Sole-consumer rule:** a plugin depends on its own domain/generated client +
`plugin-toolkit` and nothing else. Anything a *second* plugin would also want
belongs in core, reached over a capability seam. A plugin never names `tokio`,
`reqwest`, `futures`, or `chrono` — see [Toolkit capabilities](toolkit-capabilities.md).

## The serve loop (`main.rs`)

`fn main()` is a short chain on the typed `Plugin` builder ending in
`.serve()` — which clears inherited ambient capabilities, connects
`$ORCA_PLUGIN_SOCKET`, does the `Hello`/`Welcome` check, and serves `Invoke → dispatch → Result` until `Shutdown`. Don't
hand-write the loop. Builder:
[`../../projects/plugin-toolkit/src/plugin.rs`](../../projects/plugin-toolkit/src/plugin.rs).

```rust
plugin_toolkit::instrument::bootstrap!();
use plugin_toolkit::plugin::Plugin;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("audiobookshelf", plugin_toolkit::plugin_version!())
        .service(audiobookshelf::AudiobookshelfBackend::new("audiobookshelf"))
        .serve()
}
```

`plugin_toolkit::plugin_version!()` expands in the plugin crate to its own `CARGO_PKG_VERSION`, so the reported version is the one in the plugin's `Cargo.toml`. A build without `ORCA_BUILD_KIND=release` appends `-dev+g<sha>` (`ORCA_BUILD_SHA`) or `-dev+local`, and orca never replaces an installed dev build with a release unless the update names an explicit version. `Plugin::named` takes the version as a required argument, so every plugin reports its own.

Each seam has a facet method; a plugin chains one per seam it implements:

```rust
Plugin::named("docker", plugin_toolkit::plugin_version!())
    .schema_json(docker::registration::schema_json())
    .container_runtime(docker::runtime_adapter::DockerAdapter::new())
    .unit(docker::registration::unit_provider())
    .serve()
```

The facets are listed in [Backend plugins](backends.md) and the
[seam reference](../seams/index.md). Backup-kind and backup-target backends
use the generic `.backend(def, dispatcher)`.

Worked examples: `argyle-labs/nut` (backend facets), `argyle-labs/docker`
(unit provider and container runtime).
