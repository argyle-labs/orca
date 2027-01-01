# Build profiles

The Cargo profiles in the workspace [`Cargo.toml`](../Cargo.toml), which build
uses which, and the build-speed rules that sit around them.

## Profiles

| Profile | Used by | Shape |
| --- | --- | --- |
| `release` | stable release tags, `make build` / `make deploy` | opt-level 3, thin LTO, 16 codegen units, `strip = "debuginfo"` |
| `rc` | rc tags, `make release rc` (`scripts/release-local.sh`), the `scripts/dev.sh --serve-binary` Linux build | inherits `release`; opt-level 1, no LTO, 256 codegen units, no incremental |
| `dev` | `cargo build`, `cargo nextest`, clippy, the pre-push gate | opt-level 0, no debuginfo, incremental; hot deps (`tokio`, `aws-lc-sys`, `rustls`, regex, `futures-util`) get a per-package opt-level |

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

The graph standardizes on `syn` 2. These crates have no `syn` 3 release, so
moving to `syn` 3 waits on each of them (checked 2026-12-22):

| Crate | Newest | Requires | Reaches the graph through |
| --- | --- | --- | --- |
| `windows-implement`, `windows-interface` | 0.101.0 | `syn` 2 | `windows-core`, from `sysinfo` and from `chrono` → `iana-time-zone` |
| `zerocopy-derive` | 0.9.0-alpha.0 | `syn` 2 | `zerocopy`, from `ahash`, `ppv-lite86` and `jsonschema` |
| `strum_macros` | 0.28.0 | `syn` 2 | `strum`, from `ratatui` and `jsonschema` |
| `phf_macros` | 0.14.0 | `syn` 2 | `phf`, from `tokio-postgres` |
| `rust-embed-impl` | 8.14.0 | `syn` 2 | `rust-embed` |
| `axum-macros` | 0.5.1 | `syn` 2 | `axum`'s `macros` feature and `utoipa-axum` |
| `curve25519-dalek-derive` | 0.1.1 | `syn` 2 | `curve25519-dalek`, from `ed25519-dalek` |
| `derive_more-impl` | 2.1.1 | `syn` 2 | `derive_more`, from `crossterm` and `oas3` |
| `enumflags2_derive` | 0.7.12 | `syn` 2 | `enumflags2`, from `zbus` and `zvariant` |
| `jni-sys-macros` | 0.4.1 | `syn` 2 | `jni-sys`, from `rustls-platform-verifier` (Android) |
| `mysql-common-derive` | 0.32.2 | `syn` 2 | `mysql_common`, from `mysql_async` |
| `asn1-rs-derive`, `asn1-rs-impl` | 0.7.0, 0.3.0 | `syn` 2 | `asn1-rs`, from `x509-parser` |

Replacing `sysinfo` in `utils::procs` alone removes neither `sysinfo` nor the
`windows` crates: `system::system_info`, `system-storage` and
`system-lifecycle` also use `sysinfo`, and `chrono` brings `windows-core` on
its own.

The workspace's derive crates and `plugin-toolkit-build` use `syn` 2. One
`syn` 3 copy remains: `thiserror` 2.0.21 needs `thiserror-impl` 2.0.21, which
is on `syn` 3 (every `thiserror-impl` from 2.0.19 on is), and `rsqlite-vfs`
0.2.0 (the wasm VFS under `rusqlite`) requires `thiserror` 2.0.20 or newer,
which rules out 2.0.18, the last `syn` 2 release. `rsqlite-vfs` stays in
`Cargo.lock` even with `rusqlite`'s default features off, because the lockfile
keeps the optional `sqlite-wasm-rs` dependency.

To re-check a crate, compare its newest release's `syn` requirement:

```
curl -s https://crates.io/api/v1/crates/<crate>/<version>/dependencies \
  | jq -r '.dependencies[] | select(.crate_id=="syn") | .req'
```

`Cargo.lock` holds these crates below their newest release:

| Crate | Held at | Newest | Why |
| --- | --- | --- | --- |
| `serde`, `serde_core`, `serde_derive` | 1.0.228 | 1.0.230 | `serde_derive` 1.0.230 is on `syn` 3, and `serde_core` pins `serde_derive` exactly |
| `clap`, `clap_derive` (`clap_builder` 4.6.2) | 4.6.3 | 4.6.10 | `clap_derive` 4.6.4+ is on `syn` 3, and `clap` pins it exactly |
| `futures-*` | 0.3.33 | 0.3.34 | `futures-macro` 0.3.34 is on `syn` 3, and `futures-util` pins it exactly |
| `async-trait` | 0.1.89 | 0.1.92 | 0.1.90+ is on `syn` 3 |
| `async-recursion` | 1.1.1 | 1.2.0 | 1.2.0 is on `syn` 3 |
| `displaydoc` | 0.2.6 | 0.2.7 | 0.2.7 is on `syn` 3 |
| `ref-cast`, `ref-cast-impl` | 1.0.25 | 1.0.27 | `ref-cast-impl` 1.0.26+ is on `syn` 3, and `ref-cast` pins it exactly |
| `serde_repr` | 0.1.20 | 0.1.21 | 0.1.21 is on `syn` 3 |
| `tokio-macros` | 2.7.1 | 2.7.2 | 2.7.2 is on `syn` 3 |
| `tracing-attributes` | 0.1.31 | 0.1.32 | 0.1.32 is on `syn` 3 |
| `schemars`, `schemars_derive` | 1.2.1 | 1.2.3 | `schemars_derive` 1.2.2+ is on `syn` 3 and `serde_derive_internals` 0.30 |
| `instability` | 0.3.12 | 0.3.14 | 0.3.13+ is on `syn` 3 and `darling` 0.24 |
| `graphql_client_codegen` | 0.16.0 | 0.16.1 | 0.16.1 accepts `syn` 2 or 3 and resolves to 3 while `syn` 3 is in the graph, so the `syn::Visibility` that `plugin-toolkit-build` passes to `set_module_visibility` no longer matches |
| `progenitor` / `typify-impl` | 0.16 / 0.8 | 0.17 / 0.11 | `progenitor` 0.17 uses `typify` 0.10, which adds `typespace` and a second `jsonschema` (0.61 beside 0.66) and still builds on `schemars` 0.8 |
| `zbus`, `zbus_macros` | 5.18.0 | 5.19.0 | `zbus_macros` 5.19 is on `syn` 3 |
| `zbus_names` | 4.3.4 | 4.3.5 | 4.3.5 requires `zvariant` 5.15 |
| `zvariant`, `zvariant_derive` | 5.13.1 | 5.15.1 | 5.14+ requires `zvariant_utils` 4, which is on `syn` 3 |
| `zvariant_utils` | 3.5.0 | 4.2.0 | 4.x is on `syn` 3 |
| `yoke` / `yoke-derive` | 0.8.3 / 0.8.2 | 0.8.4 | `yoke-derive` 0.8.3+ is on `syn` 3 |
| `zerofrom-derive` | 0.1.7 | 0.1.8 | 0.1.8 is on `syn` 3 |
| `zerovec` / `zerovec-derive` | 0.11.6 / 0.11.3 | 0.11.9 / 0.11.7 | `zerovec-derive` 0.11.4+ is on `syn` 3 |
| `tinystr`, `potential_utf`, `zerotrie` | 0.8.3, 0.1.5, 0.2.4 | 0.8.5, 0.1.6, 0.2.5 | newer releases require `zerovec` 0.11.7+ or `yoke` 0.8.4 |
| ICU (`icu_collections`, `icu_locale_core`, `icu_normalizer`, `icu_properties`, `icu_provider` and their data crates) | 2.2.0 | 2.4.0 | 2.4 requires `zerovec` 0.11.9 and `yoke` 0.8.4 |
| `wasm-bindgen` family | 0.2.127 | 0.2.130 | `wasm-bindgen-macro-support` 0.2.128+ is on `syn` 3; the family pins itself exactly |
| `js-sys`, `web-sys` / `wasm-bindgen-futures` | 0.3.104 / 0.4.77 | 0.3.107 / 0.4.80 | each pins one `wasm-bindgen` release exactly |
| `windows-registry` | 0.6.1 | 0.101.0 | 0.101 brings the `windows-link`/`-result`/`-strings`/`-sys` 0.101 generation alongside 0.2/0.4/0.5/0.61 |

`zvariant` 5.14 fixed missing tail padding when encoding fixed-size structs and
dictionary entries (for example `(uy)` and `a{uy}`). 5.13 lacks that fix. orca's
only D-Bus use is the logind proxy in
[`projects/mesh/src/power/linux.rs`](../projects/mesh/src/power/linux.rs), whose
one struct, `(ssssuu)` from `ListInhibitors`, contains strings and so is not
fixed-size. Holding 5.13 is safe only while no proxy sends or receives a
fixed-size struct or dictionary entry.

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
or set `OPENSSL_INCLUDE_DIR`): the bundled SQLCipher and `openssl-sys` compile
against them, and the script points `openssl-sys` at that install for the
target. Nothing links, so no Linux `libcrypto` is needed.

### OpenSSL per target

Linux gnu builds link the system OpenSSL 3 (SQLCipher, and `native-tls` for
the Socket.IO transport). musl builds vendor it (`openssl-src`), because a
static binary can't load the system library: `db` enables
`bundled-sqlcipher-vendored-openssl` and `plugin-toolkit` enables
`native-tls/vendored` only under `cfg(target_env = "musl")`. Apple targets use
CommonCrypto and Security.framework. The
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
