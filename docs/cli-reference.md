# CLI reference

`orca` is the command-line surface. Everything is one of two shapes:

1. **Tool nouns** — `orca <noun> <verb>`. `dispatch` projects every
   `#[orca::tool]` in a domain crate to a clap subcommand, and the same tool
   definition drives the REST and MCP surfaces.
2. **Built-in commands** — a small curated set (`serve`, `run`, `daemon`, …)
   that are process entrypoints rather than tools.

Run `orca --help` for the build-current top level, and `orca <noun> --help`
for a noun's verbs — those are always authoritative. This page is the map.

## Remote dispatch

A verb that takes a system id runs on the system that id names, over the mTLS
mesh; that system enforces the same role checks as a local call. Ids are the
UUIDs in the `id` column of `orca system list`. To run a non-`local_only` verb
with no id argument on another system, address it with the interim selector,
`--peer <system-id>`, until verbs address systems by id themselves (orca#815).
Example: `orca config list --peer <system-id>`.

---

## Managed Unit nouns

A VM, an LXC, and a Docker container are all things you CRUD, so they share
one verb set — the **Managed Unit** surface (`MANAGED-UNIT.md`). The
canonical tool name is `<kind>.<verb>` (e.g. `vm.list`), and the CLI exposes
each kind as a **top-level noun**:

| Noun | Example | Provided by |
|---|---|---|
| `container` | `orca container list`, `orca container exec <id> -- <cmd>` | docker plugin |
| `vm` | `orca vm start <id>`, `orca vm snapshot <id>` | proxmox plugin |
| `lxc` | `orca lxc list`, `orca lxc reconcile <id>` | proxmox plugin |

Canonical verbs: `list`, `detail`, `create`, `update`, `delete`, `upsert`,
plus provider-specific actions (`exec`, `start`, `stop`, `snapshot`, …). Each
kind's noun appears once its providing plugin is loaded — kinds live in plugins,
and core owns the shared verb surface.

---

## Tool nouns by area

Core domains (always present). Verbs shown are representative — use
`orca <noun> --help` for the full, current list.

### Config & data
| Noun | Verbs | What |
|---|---|---|
| `config` | list, detail, upsert, delete | declarative config rows (host-owned, mesh-routed) |
| `schema` | list, detail, create, delete | JSON schemas for config nouns |
| `spec` | list, detail, create, update, delete | OpenAPI / GraphQL spec registry |
| `db` | detail, update | local SQLite maintenance (`detail` reports, `update` runs sweep/compact actions) |
| `files` | list, read, update, delete, stat, search, tree | filesystem surface |
| `models` | list, get, create, patch, bulk-patch, delete | the models agents talk to (backends themselves ship in plugins) |

### Identity & secrets
| Noun | Verbs | What |
|---|---|---|
| `secrets` | list, detail, upsert, delete | encrypted secret store |
| `users` | list, get, create, patch, bulk-patch, delete, tokens create | users, invites, their roles, profiles and API tokens |
| `sessions` | create, delete | sign this host's CLI in and out (`$ORCA_HOME/session`) |
| `auth` | trusted_proxies | the proxies whose X-Forwarded-For is believed; provider credentials (Anthropic, GitHub, Atlassian) are `secrets` granted to a user |
| `pki` | list, create | CA / peer certificate material |
| `account` | list, detail, create, update, delete, rotate, recover, verify | credentials on every unit; `account.holder` records which units hold a credential, `account.rotation` lists the rotation journal |

### Fleet & mesh
| Noun | Verbs | What |
|---|---|---|
| `system` | list, join, mesh.update, mesh.delete, topology, certs.list, telemetry.list | the systems in the mesh, and membership |
| `areas` | list, get, create, patch, bulk-patch, delete | homes, floors and rooms, filled from area providers such as Home Assistant |
| `automations` | list, get, create, patch, bulk-patch, delete | automations kept by automation providers such as Home Assistant |
| `devices` | list, get, patch, bulk-patch | every device the providers and workloads report, merged by identity |
| `namespace` | list, detail, create, use, delete | per-user shareable workspaces (access is granted through a user's `profiles`) |

There is no `pod` noun. A peer is just another **system**, reached locally or
over a route, and membership lives on `system join` / `system mesh update` /
`system mesh delete` — see [`mesh.md`](mesh.md) for the full pairing and trust
model.

### Lifecycle & ops
| Noun | Verbs | What |
|---|---|---|
| `system` | detail, health, install, uninstall, update, build, serve_release, history, logs | host + orca lifecycle (capabilities/retention are `detail`/`update` views + actions). `system health` reports on EVERY system in the mesh; `--id <id>` on one. |
| `schedule` | list, detail, create | cron / periodic jobs |
| `service` | list, detail, create, update, health | managed services |
| `backup` | list, detail, run | service backup jobs |
| `alerts` | list, get, create, patch, bulk-patch | everything orca and external sources raised; `patch --state dismissed\|suppressed\|active` |
| `titles` | list, get, create, patch, bulk-patch, delete | media titles across every media backend; create requests one |
| `shares` | list, get, create, patch, bulk-patch, delete | shares mounts fail over between; `patch --repair <uuid>` repairs permission drift |
| `storage` | list, detail, exports | NFS / SMB client mounts (`storage mount` owns mount CRUD; shares are the `shares` resource) |
| `notify` | list, create, update | notification endpoint config |
| `activities` | list, get, patch, bulk-patch | what waits on a person: actions a blocked call raised ([plugin rules](plugin-authoring/action-required.md)) and the caller's recorded plans; `patch --state completed` completes an action or applies a plan, `--state dismissed` drops it |

### Extend
| Noun | Verbs | What |
|---|---|---|
| `plugin` | list, detail, create, delete | plugin registry (see `plugin-loading.md`); `plugin.data` sub-noun for per-plugin state |
| `agent` | list, detail, create | registered agents (rosters supplied by plugins) |

---

## Built-in commands

Process entrypoints, not tools:

| Command | What |
|---|---|
| `orca` | print help |
| `orca serve` | web UI + REST + MCP-over-HTTP on `:12000` / `:12443` |
| `orca mcp-serve` | MCP stdio server (register with Claude Code) |
| `orca daemon` | run the orca daemon in the foreground (SIGUSR1 park / SIGUSR2 reclaim) |
| `orca dev` | isolated dev daemon from the working checkout |
| `orca dev-serve` | serve a locally built linux binary for fleet hot-reload |
| `orca hook` | handlers invoked by Claude Code hooks |
| `orca openapi emit` | print orca's OpenAPI 3 spec to stdout |
| `orca admin` | local-only user recovery and privileged appliers (never exposed over REST/MCP) |

An unknown first argument fails with `unknown command '<name>'`. Plugin verbs
run as `orca <domain> <verb>` once the plugin is loaded on the daemon.
