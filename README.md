# orca

> [!WARNING]
> **Pre-alpha — not ready for public release.** orca is under active,
> sweeping development. Interfaces, the domain model, the plugin ABI, the
> on-disk schema, and the tool surface all change frequently and without
> notice, and releases may break compatibility between versions. There is no
> stability guarantee and no support commitment yet. Run it only to explore or
> contribute — **do not deploy it to anything you care about.** A public,
> supported release will be announced when the project reaches alpha.

[![CI](https://github.com/argyle-labs/orca/actions/workflows/ci.yml/badge.svg)](https://github.com/argyle-labs/orca/actions/workflows/ci.yml)
[![Stable](https://img.shields.io/github/v/release/argyle-labs/orca?sort=semver&display_name=tag&label=stable&color=blue)](https://github.com/argyle-labs/orca/releases/latest)
[![RC](https://img.shields.io/github/v/release/argyle-labs/orca?include_prereleases&sort=semver&display_name=tag&label=rc&color=orange)](https://github.com/argyle-labs/orca/releases)
[![Coverage](https://img.shields.io/badge/coverage-%E2%89%A572%25%20%E2%86%92%20100%25-blue)](docs/coverage-baseline.md)
![Rust](https://img.shields.io/badge/rust-stable-orange?logo=rust)

A declarative control plane for a self-hosted fleet, driven over REST, MCP, and
CLI from a single pane of glass. orca core is one Rust binary that runs on every
host in the mesh and exposes one tool surface across all three protocols. It manages
fleet & host lifecycle (install, update, PKI, mesh), runtime & service
orchestration (systems, services, containers, schedules), the storage data plane
(mounts, shares, replication, exports, backups), networking, power/UPS and DNS
failover, secrets/auth/namespaces, and diagnostics & self-healing. The generic
core defines *what* each domain does; out-of-process plugins define *how* —
services, storage, containers, model runners, agents, and more.

Plugins extend the surface without touching core. The web UI ships as the
out-of-process `peacock` plugin
([argyle-labs/peacock](https://github.com/argyle-labs/peacock)), which owns the
root route `/`. The model layer (the `ModelBackend` trait + registry) and the
agents domain are core; concrete model backends (LM Studio, Ollama, hosted
escalation) and the base agent roster are supplied by plugins that register over
those seams.

## Quick start

One script. It auto-detects your OS/arch, downloads the matching release
binary, verifies its sha256, and installs to `~/.local/bin`:

```sh
curl -fsSL https://github.com/argyle-labs/orca/releases/latest/download/install.sh | sh
```

Then run it:

```sh
orca <noun> <verb>       # the CLI surface — every capability, e.g. `orca system list`
orca serve               # web UI + REST + MCP over HTTP on :12000 / :12443
orca --help              # full, build-current command list
```

To build and run from source instead, see [Development](#development).

## Installation

The installer above (`install.sh`) is the supported install path for every
platform — there is no separate per-OS step. Linux releases are x86_64 only.
On a glibc host that provides OpenSSL 3 (`libssl.so.3` + `libcrypto.so.3`) it installs the
`x86_64-unknown-linux-gnu` binary, which links those libraries at runtime;
otherwise it installs the statically linked `x86_64-unknown-linux-musl` binary.
The musl binary ignores `/etc/nsswitch.conf`: it resolves names only from
`/etc/hosts` and `/etc/resolv.conf`, so nss-mdns `.local` lookups, nss-resolve
and LDAP are unavailable, and `search`/`ndots` handling differs from glibc.

Useful flags (all also settable as
env vars):

```sh
# Pin a version / channel
sh install.sh --version v0.0.4-rc.1
sh install.sh --rc                      # newest pre-release (beta channel; tags are -rc.N)

# Choose target / location
sh install.sh --target x86_64-unknown-linux-musl
sh install.sh --dir /usr/local/bin

# Bootstrap a dev box (also installs the Rust toolchain + cargo-watch)
sh install.sh --dev-setup
```

Run as `root` and it auto-provisions a least-privileged `orca` service user and
enables the user-systemd session (pass `--admin-pubkey "<ssh key>"`). The
channel marker (`stable` / `rc`) is written to `~/.orca/channel` and drives
`orca update`.

The daemon itself never runs as root. On Linux, root work goes through a scoped
sudoers grant for the root-owned helper `/usr/local/libexec/orca/orca`. If that
helper is missing, privileged ops fail outright; run `sudo orca identity
privilege repair`. Privileged ops are Linux-only; on macOS they fail with a
clear error. Every privileged call has a timeout, `ORCA_PRIVILEGED_REFUSE` disables
them all, and test builds can never reach them. See
[the install runbook](docs/install-runbook.md#privileged-helper).

## Usage

The binary wears three hats from one build: CLI, web server, and MCP server.

```sh
orca serve                     # start web UI + REST + MCP-over-HTTP on :12000 / :12443
orca mcp-serve                 # MCP stdio server (register with Claude Code)
orca <noun> <verb>             # any capability from the CLI (see Tool surface below)
orca logs                      # interactive daemon log viewer
```

Register as an MCP server with Claude Code:

```sh
claude mcp add orca-local -- orca mcp-serve
```

### Tool surface

Every `#[orca_tool]` in a domain crate is emitted to all three surfaces. On the
CLI they appear as `orca <noun> <verb>`:

```sh
# Fleet & host
orca system detail
orca system list
orca system join --action connect <addr>

# Storage data plane
orca storage list
orca backup list

# Containers
orca container list
orca container detail <id>

# Plugins
orca plugin create ~/code/my-plugin/orca-plugin.toml
orca plugin list
orca plugin data create my-plugin my-key "value"

# MCP server federation
orca mcp list
orca mcp run <server> <tool> '{"arg":"value"}'

# Models & agents
orca model list
orca agent list
```

Run `orca --help` for the full, build-current command list — it is generated
from the registered tools, not hand-maintained.

## Config

Runtime state lives under `~/.orca/`:

- `~/.orca/orca.toml` — app config (LLM endpoints, ports, channels, plugin paths)
- `~/.orca/orca.db` — encrypted SQLite/SQLCipher (config rows, secrets, registries, install state)
- `~/.orca/.db_key` — DB encryption key (back this up)

Ports are per-host configurable via `~/.orca/orca.toml [ports]` or env
(`ORCA_HTTP_PORT` / `ORCA_HTTPS_PORT` / `ORCA_MESH_PORT`). Registry data is
managed through the CLI/tool surface — do not edit the DB directly.

## Development

Build and run from a checkout:

```sh
git clone https://github.com/argyle-labs/orca && cd orca
make init      # verify/install build prerequisites (rust, node, etc.)
make install   # install git hooks + toolchain + cargo tooling (cargo-watch, sccache)
make dev       # hot-reload dev mode: Rust API on :12000 + peacock Vite dev server on :12004
```

`make build` produces a release binary without installing it; `make deploy`
builds, installs to `~/.local/bin/orca`, and registers the system daemon
(launchd on macOS, systemd on Linux).

**Local dev secrets.** `make dev` / `make run` use the 1Password CLI to inject
secrets and require `OP_ACCOUNT` set in your environment (from `dotfiles/.zshrc`,
overridable via a gitignored `.env.local`). Find your account UUID with
`op account list`.

**Before you open a PR**, run the same gates CI enforces:

```sh
make lint        # lint ratchet against .config/lint-baseline.json
make test        # cargo nextest + doctests
make coverage    # llvm-cov workspace floor (ratcheting to 100% — see below)
```

Contribution workflow, PR acceptance criteria, and the coverage policy:

- [Contributing](CONTRIBUTING.md) — branch flow, PR checklist, acceptance criteria
- [Coverage baseline](docs/coverage-baseline.md) — the 100% coverage goal + ratchet rule

## Docs

- [Architecture](docs/architecture.md) — the three-surface model, ports, identity, state ownership
- [Backup subsystem](docs/BACKUP-SUBSYSTEM.md) — the KIND/TARGET axes, taxonomy, target selection, fleet-wide collision detection
- [Plugin loading](docs/plugin-loading.md) — how orca loads plugins at runtime (subprocess model)
- [Repo structure](docs/repo-structure.md) — where everything lives and why
- [Crate responsibilities](CRATE_RESPONSIBILITIES.md) — what each workspace crate owns
- [Plugins](PLUGINS.md) — first-party plugins + how to author your own
- [Plugin authoring](docs/plugin-authoring/README.md) — how to write a plugin, split by concept
- [Developer docs](docs/dev/00-tour.md) — codebase tour, patterns, Rust primer
- [Contributing](CONTRIBUTING.md) — how to land a change (branch flow, PR criteria)
- [Docs index](docs/README.md) — current state: how orca works now
- [Planned work](docs/planned/README.md) — the roadmap: forward-looking initiatives and plans

## Make targets

| Target | Description |
|--------|-------------|
| `make init` | Verify/install build prerequisites |
| `make install` | Install git hooks + toolchain + cargo tooling |
| `make dev` | Hot-reload dev mode (dev.sh: Rust API :12000 + peacock Vite dev server :12004) |
| `make build` | Build the release binary (no install) |
| `make deploy` | Build, install to `~/.local/bin/orca`, install the daemon |
| `make run` | Run the installed binary with 1Password secrets |
| `make test` | cargo nextest + doctests |
| `make coverage` | llvm-cov workspace line-coverage gate (mirrors CI) |
| `make coverage-touched` | line coverage for the `.rs` files this branch touched (the 100% rule) |
| `make lint` | lint ratchet (clippy counts vs `.config/lint-baseline.json`) |
| `make format` | rustfmt (+ taplo for TOML) |
| `make check` | `cargo check --workspace` (no link) |
| `make audit` | cargo deny |
| `make migration [up\|down\|status\|<slug>]` | Apply/scaffold DB migrations |
| `make clean` | Remove build artifacts |
| `make sync` | Refresh synced OpenAPI specs from upstream repos |

Releases are user-owned. Never run `make release`/`make deploy` or
`gh release create` from an agent, and never `git commit`.
