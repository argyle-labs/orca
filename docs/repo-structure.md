# Repository Structure

Where everything lives and why. For sequencing see
[`planned/`](planned/README.md); for the surface model see
[`architecture.md`](architecture.md).

## Root

```
orca/
  Cargo.toml             Workspace manifest — lists all member crates
  Cargo.lock             Pinned dependency versions
  rust-toolchain.toml    Pins the exact Rust toolchain for reproducible builds
  clippy.toml            Workspace clippy config (disallowed_types etc.)
  Makefile               Developer workflows (build, test, lint, format, release)
  CRATE_RESPONSIBILITIES.md  Boundary doc for the workspace crates
  PLUGINS.md             Plugin author quick-pointer
  CHANGELOG.md           Release notes
  README.md              Quick-start, install, dev commands
  CLAUDE.md              Project-specific rules
  docs/                  This directory (see below)
  hooks/                 Event hooks (safety guards, format/lint)
  images/                Published container images, one directory each
  scripts/               Build + install + release scripts
  tests/                 Workspace-level integration tests
  projects/              All member crates (see architecture.md for the list)
```

## Workspace crates (under `projects/`)

The authoritative list of crates and their responsibilities lives
in `CRATE_RESPONSIBILITIES.md` at the repo root.
[`architecture.md`](architecture.md) groups them by purpose. Quick
pointer:

- **Lifecycle core** — `system/` (install, update, scheduler,
  daemon, host status, topology).
- **Mesh + identity** — `system/mesh/`, `auth/` (CA, mTLS, secrets store).
- **Macros + dispatch** — `derive/`, `dispatch/`, `contract/`.
- **Foundation** — `utils/` (dependency-free primitives) and the
  leaf crates split from it: `scrub/`, `wire/`, `pki/`, `net/`.
- **Storage + sync** — `db/` (SQLite layer + migrations + sync
  primitive), `files/` (fs primitives).
- **Plugins** — the plugin host `runtime/` (package
  `plugins`: registry + KV + manifest install) and the native-plugin
  SDK `plugin-abi/` (plain-serde capability contract) + `plugin-proto/`
  + `plugin-loader/` + `plugin-toolkit/` + `plugin-toolkit-build/`
  live here. Each first-party plugin (docker,
  mcp, smb, jellyfin, plex, …) is a standalone repo, run as
  a subprocess.
- **Domain** — `agents/` (core domain, agent tool registry +
  `agent.{list,detail}`, exposed via the
  `plugin_toolkit::agents` registration seam), `model/` (LLM
  engine + backends), `mcp/` (McpPool JSON-RPC client),
  `service/` and `deploy-target/` (generic service + deploy-target
  domains), `containers/`, `storage/`, `graphql/`, `openapi/`,
  `spec/`, `namespace/`, `conversation/`, `notifications/`,
  `orca-inventory/`. Full responsibilities: `CRATE_RESPONSIBILITIES.md`.
- **Transport** — `server/` (thin HTTP+MCP, binary `orca`). The SvelteKit web UI ships as the
  out-of-process `peacock` plugin
  ([argyle-labs/peacock](https://github.com/argyle-labs/peacock),
  SvelteKit project at `peacock/ui/`), which owns the root route
  `/`; orca proxies unmatched `/` requests to it.

### Naming rules

- No `orca-` prefix on workspace crates
  (`feedback_no_orca_prefix.md`). Flat names: `auth`, `system`,
  `system`, `db`, etc.
- Stable contract types live in their own leaf crate so they cache
  independently of volatile runtime/dispatch
  (`feedback_crate_split_for_cache.md`).
- Every backend under `plugins/` is its own crate; no umbrella
  super-crate beyond a facade re-export
  (`feedback_integrations_one_crate_per_backend.md`).
- No consumer-specific strings (e.g. `meerkat` or any downstream
  plugin name) anywhere in orca core; those are separate downstream
  consumers (`feedback_no_consumer_strings_in_orca.md`).

## On-host layout

Once installed:

```
~/.orca/                       per-user state (when run as a normal user)
  orca.toml                    app config (ports, channels, plugin paths)
  channel                      stable | beta   (dev is a state, not a channel)
  orca.db                      encrypted SQLite (config rows, secrets, install state)
  .db_key                      DB encryption key (back this up)
  plugins/                     installed plugins
  machine_id                   peer identity anchor (or /etc/machine-id)

/var/lib/orca/                 service-user home (when installed via root flow)
  .ssh/authorized_keys         seeded from --admin-pubkey
  .local/bin/orca              installed binary
  .config/systemd/user/orca-daemon.service  user-systemd unit
```

The service user is created by `install.sh` when run as root and
never gets `sudo`. See [`install-runbook.md`](install-runbook.md).

## Scripts

`scripts/`:

| Script | Purpose |
|---|---|
| `install.sh` | Pull install — host fetches binary from GitHub |
| `install-binary.sh` | Lower-level binary placement helper |
| `deploy-host.sh` | Push install — controller ships bytes over SSH |
| `build-host.sh` | Per-OS/arch release build |
| `release-lib.sh` | Shared release logic (single source of truth) |
| `images.sh` | List, build and check the images under `images/` ([`images.md`](images.md)) |
| `release-local.sh` | Local release: Gitea draft, publish, promote |
| `dev.sh` | Dev-mode launcher |
| `setup.sh` | Repo bootstrap (`make init` / `make doctor`) |
| `check-fast.sh` | Quick lint/format gate |
| `test-changed.sh` | nextest on the crates `prepush-scope.sh` selects (`make test-changed`) |
| `linux-coverage.sh` | Linux llvm-cov coverage run |
| `scaffold-plugin.sh` | Generate a new out-of-process plugin skeleton |
| `unraid-install-plg.sh` | Build + install orca on an Unraid host via the plugin manager (`make unraid-install`) |

Release flow is user-owned: never run `make release` or
`gh release create` from an agent
(`feedback_releases_are_user_only.md`, `feedback_no_release_actions.md`).

## Contributor workflow

First-time setup:

```sh
make init       # verify/install build prerequisites (scripts/setup.sh)
make install    # git hooks + toolchain + cargo tooling (cargo-watch, cargo-audit, sccache)
```

The edit / build / run loop:

```sh
make dev        # hot-reload: Rust API :12000 + peacock Vite dev server :12004, secrets from 1Password
make build      # build the release binary (no install)
make deploy     # build, install to ~/.local/bin/orca, install the system daemon
make run        # run the installed binary with 1Password secrets

# Run the daemon directly while iterating:
make kill-dev                 # clear any running dev processes / stale daemon
cargo run -p orca-server -- serve --dev   # backend only, no peacock web UI / HMR
cargo run -p orca-server -- mcp-serve     # MCP stdio server (simulate Claude Code)
```

Dev builds are incremental: sccache caches dependency crates only, while
workspace crates reuse incremental state in `target/`. Reclaim space from a
single crate with `cargo clean -p <crate>`. CI builds with `CARGO_INCREMENTAL=0`.

Version stamping: `Cargo.toml` carries the real version. `[workspace.package]
`version` is the next release (the tag after the latest one), and every
internal path dependency pins `=<that version>`. The release workflow refuses a
tag `vX.Y.Z` unless the workspace version is `X.Y.Z`. On each merge to
`main`, the release-draft workflow sets it to the next release version and
pushes a version-only `chore: version X.Y.Z` commit; the release tags that.
Version fields are excluded from CI crate hashes (`crate-hashes`) and from
`scripts/prepush-scope.sh`, so a version-only commit rebuilds and retests
nothing. Every crate reports `CARGO_PKG_VERSION`;
`orca-server`'s `build.rs` stamps `ORCA_VERSION` and `ORCA_BUILD_KIND` from
`orca-build-env`. A release build (`ORCA_BUILD_KIND=release`, exported by the
release actions) reports the plain version. Any other build is a dev build and
reports `<version>-dev+g<sha>`: CI pins `ORCA_BUILD_SHA=ci`, a local
release-profile build reads the sha from git and rebuilds on HEAD/ref changes,
and a non-release-profile build reports `<version>-dev+local` without watching
git. Self-update compares a dev build by its base version, ignoring the `-dev`
marker: it offers a release newer than that base and skips one at or below it.
Every binary entry point sets its build kind (`utils::set_build_kind!()`, or
`Plugin::serve` for plugins); a test enforces it. Plugins pass
`plugin_toolkit::plugin_version!()` as the required second argument of
`Plugin::named`; it expands to the plugin's own `CARGO_PKG_VERSION` with the
same dev marker.
`orca openapi emit` writes the API version (`1`) as `info.version`, so the
committed spec does not change per commit or per release. It sorts every object key, so the output is byte-stable
across builds. `orca openapi emit > openapi.json` writes it at the repo root, and
the `orca-server` integration test `the_committed_root_spec_matches_emit` fails
when the committed file drifts. `orca system build` normalises the
version per format (deb `0.2.1~rc.21`, rpm release `0.rc.21`, apk `0.2.1_rc21`,
pkgbuild `0.2.1rc21`).

The daemon is installed as a launchd (macOS) / systemd (Linux) service via
`orca install` (run by `make deploy`); `orca uninstall` removes it.
On port handoff the dev process parks the running daemon (SIGUSR1) and reclaims
the port on exit — see `projects/system-lifecycle/src/daemon.rs`.

Quality gates (also run by the git hooks installed via `make install`):

```sh
make check      # cargo check --workspace (no link)
make lint       # lint ratchet (Rust; the web UI lints in the peacock repo)
make format     # rustfmt + taplo (TOML)
make test       # cargo nextest + doctests
make coverage   # llvm-cov, enforces the workspace floor (mirrors CI + pre-push)
```

### Rust style rules

- **Collapse nested `if` / `if let`.** When clippy's `collapsible_if` applies,
  use `&&` let-chains: `if cond && let Some(x) = expr { ... }` — never a nested
  `if let` (project `CLAUDE.md`).
- **Imports at the top** of the file, never inline inside fns.
- **No `let _ = result_returning_call()`.** The workspace denies
  `clippy::let_underscore_must_use`; be explicit with `.ok()`, `.expect(...)`,
  or a typed match (`Cargo.toml [workspace.lints]`).
- **No opaque/untyped JSON types** in tool payloads — model them as typed
  structs deriving `serde` + `schemars`. Enforced by a pre-commit hook.
- **Flat crate names**, no `orca-` prefix; no consumer-specific strings
  (e.g. `meerkat`) in orca core.

### Norms

- **Never `git commit`, push, or stage** from an agent — the user owns commits
  and releases.
- A tool body doing real work inside `projects/server/` is misplaced; it
  belongs in the owning domain crate (see `CRATE_RESPONSIBILITIES.md`).
