# Build profiles

The Cargo profiles in the workspace [`Cargo.toml`](../Cargo.toml), which build
uses which, and the build-speed rules that sit around them.

## Profiles

| Profile | Used by | Shape |
| --- | --- | --- |
| `release` | stable release tags, `make build` / `make deploy` | opt-level 3, thin LTO, 16 codegen units, `strip = "debuginfo"` |
| `rc` | rc tags, `make release rc` (`scripts/release-local.sh`), the `scripts/dev.sh --serve-binary` Linux build | inherits `release`; opt-level 1, no LTO, 256 codegen units, no incremental |
| `dev` | `cargo build`, `cargo nextest`, clippy, the pre-push gate | opt-level 0, no debuginfo, incremental; hot deps (`tokio`, `ring`, `rustls`, regex, `futures-util`) get a per-package opt-level |

`release` keeps the ELF symbol table so jemalloc heap profiles symbolize on the
fleet. `rc` trades runtime speed for build time: release candidates exist to be
installed and exercised, and the stable tag rebuilds with `release`.

## `RELEASE_PROFILE`

[`scripts/release-lib.sh`](../scripts/release-lib.sh) builds with
`--profile "$RELEASE_PROFILE"` and defaults it to `release`. `cmd_rc` in
[`scripts/release-local.sh`](../scripts/release-local.sh) sets it to `rc`. Every
path that reads the built binary follows the same variable:
`target/<triple>/<RELEASE_PROFILE>/orca`. That covers `make deploy` (the
Makefile's `RELEASE_PROFILE ?= release`),
[`scripts/build-host.sh`](../scripts/build-host.sh), and
[`scripts/unraid-install-plg.sh`](../scripts/unraid-install-plg.sh).

CI release jobs (`job-release-build`, `job-release-build-macos` in
`argyle-labs/.github`) build rc tags with `rc` when the tag's `Cargo.toml`
defines `[profile.rc]` and with `release` otherwise, so older tags still
rebuild.

## Linux cross builds use 4 codegen units

Linux targets build with `cargo zigbuild`. The Zig linker opens every object
file at once, and 16 codegen units across the dependency graph exceed macOS's
per-process file limit (`EMFILE`). `cargo_build_target` sets
`CARGO_PROFILE_<PROFILE>_CODEGEN_UNITS=4` for those builds only, whichever
profile is active. Native Apple builds keep the profile's own value.

## Build scripts and proc-macros share the dev profile

The workspace sets no `[profile.dev.build-override]`.
[`scripts/check-dup-crates.sh`](../scripts/check-dup-crates.sh) fails if one
appears. An override gives host-side units (build scripts, proc-macros and
their dependencies) a different profile from target-side units, so every crate
used on both sides compiles twice.

Measured on an Apple M3 Max (14 cores, 36 GB), `cargo build -p orca-server`, no sccache,
fresh target directory, with `opt-level = 3` in the override versus none. The
incremental build adds a private function to `projects/spec/src/lib.rs`. The
machine was shared with other builds, so wall times are noisy; unit counts are
exact.

| | Units | Cold build | Incremental build |
| --- | --- | --- | --- |
| with build-override | 1019 | 5m57s, 6m05s | 42.8s, 20.9s, 30.3s, 33.3s (median 31.8s) |
| without | 790 | 6m57s, 2m46s | 28.6s, 38.7s, 11.8s, 12.6s (median 20.6s) |

The override compiles 229 more units and is slower incrementally, so the dev
profile keeps one set of host and target units.

## Duplicate crate versions

`clippy::cargo` is on at `warn`, so `clippy::multiple_crate_versions` reports
through the lint ratchet like any other lint, with its sites in
[`.config/lint-baseline.json`](../.config/lint-baseline.json).
[`scripts/check-dup-crates.sh`](../scripts/check-dup-crates.sh) is a second
gate: it compares the exact list of duplicated `crate vX.Y.Z` entries from
`cargo tree -d` against [`dup-baseline.txt`](dup-baseline.txt). A new duplicate
fails; a resolved one fails until `scripts/check-dup-crates.sh update` shrinks
the list. `update` refuses to add entries.

### Versions held back to keep one `syn`

Every proc-macro in the graph builds on `syn` 2: `windows-implement`,
`windows-interface`, `zerocopy-derive`, `strum_macros`, `phf_macros`,
`rust-embed-impl`, `axum-macros` and others have no `syn` 3 release. The
workspace's own derive crates and `plugin-toolkit-build` use `syn` 2, and
`Cargo.lock` holds the newest `syn` 2 release of each dependency whose later
releases moved to `syn` 3: `serde` 1.0.228, `clap` 4.6.3, `futures` 0.3.33,
`async-trait` 0.1.89, `tokio-macros` 2.7.1, `tracing-attributes` 0.1.31,
`schemars` 1.2.1, `instability` 0.3.12, `zbus` 5.18 / `zvariant` 5.13, ICU 2.2,
and `wasm-bindgen` 0.2.127.

Two codegen constraints follow:

- `graphql_client_codegen` stays at 0.16.0. 0.16.1 accepts `syn` 2 or 3 and
  resolves to 3 whenever `syn` 3 is anywhere in the graph, so the `syn::Visibility`
  that `plugin-toolkit-build` hands to `set_module_visibility` no longer matches.
- `progenitor` stays at 0.14 and `typify-impl` at 0.6, their last `syn` 2
  releases. Both still build on `schemars` 0.8.

A blanket `cargo update` moves these forward again, and
`scripts/check-dup-crates.sh` then fails.

## Linux clippy from macOS

Code under `#[cfg(target_os = "linux")]` is not compiled by a macOS clippy run,
so its lints otherwise surface only in CI's build job.
[`scripts/clippy-linux.sh`](../scripts/clippy-linux.sh) runs
`cargo-zigbuild clippy --all-features --all-targets` for
`x86_64-unknown-linux-gnu` (override with `CLIPPY_LINUX_TARGET`) and then the
lint ratchet with `--os linux`, so it reports exactly what CI's ratchet would:
new Linux violations, and Linux baseline entries that can come down. It then
lists every baselined Linux-only warning (Linux baseline entries with no macOS
counterpart) by file and line.

Both steps run under `rustup run` with the channel from `rust-toolchain.toml`.
A `RUSTUP_TOOLCHAIN` in the environment (mise exports `stable` when it manages
Rust) would otherwise replace the pinned clippy with a newer one that reports
lints CI's toolchain doesn't have.

```
scripts/clippy-linux.sh                 # whole workspace
scripts/clippy-linux.sh orca-utils      # named crates only
```

It needs `cargo-zigbuild`, `zig`, and OpenSSL headers (`brew install openssl`,
or set `OPENSSL_INCLUDE_DIR`): the bundled SQLCipher compiles against
`openssl/crypto.h`. Nothing links, so no Linux `libcrypto` is needed. The
cargo JSON goes to `$TMPDIR/orca-clippy-linux.json` (override with
`CLIPPY_LINUX_JSON`). Run it before pushing a change that touches Linux-only
code.

## The pre-push gate is hermetic

[`.githooks/pre-push`](../.githooks/pre-push) exports
`LMSTUDIO_URL=http://127.0.0.1:1` and `OLLAMA_URL=http://127.0.0.1:1`. The
model-backend integration tests in the server crate probe a live LM Studio or
Ollama and run real inference when one answers, up to the per-test chat
timeout. Pointing both at an unreachable port makes the availability probe fail
fast, so those tests skip the same way they do in CI, and the gate's runtime and
outcome do not depend on whether a model server happens to be running.

## `scripts/dev.sh` runs one `cargo watch`

[`scripts/dev.sh`](../scripts/dev.sh) runs a single `cargo watch` process. It
builds `orca-server` (dev), then, with `--serve-binary`, starts the Linux `rc`
build as a background shell step, then respawns the dev server. Keeping both
builds under one watcher means they queue on one Cargo lock instead of two
watchers fighting over it. The watcher covers every crate under `projects/`, so
an edit to any crate the server depends on rebuilds and respawns it.

## Integration tests are one binary per crate

The server crate and `orca-inventory-tests` each compile their integration
tests into a single binary: `tests/integration/main.rs` declares every test file
as a module. One binary links once instead of once per file.

`orca-inventory-tests` verifies the `#[orca_tool]` registry end to end, which
only works if every crate that hosts a tool is linked into that binary. A
crate's `inventory::submit!` statics are linked only when something references
the crate, so [`main.rs`](../projects/inventory-tests/tests/integration/main.rs)
holds one `use <crate> as _;` line per bucket. The
`every_bucket_dev_dependency_is_linked_into_the_binary` test in
[`bucket_links.rs`](../projects/inventory-tests/tests/integration/bucket_links.rs)
compares those lines with the crate's `[dev-dependencies]` and fails when a
bucket is missing from either side. To add a bucket: add the dev-dependency and
its `use <crate> as _;` line together.
