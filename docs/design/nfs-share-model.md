# NFS share model — retire autofs, orca-managed native mounts

Status: **LANDED** (rc.47, orca #187). Both parts shipped: PR 1 (orca core —
core is fstype-agnostic, `OptionSet` holds only the opaque `Raw` form) and PR 2
(the `argyle-labs/nfs` plugin, which owns `NfsOptions` parse/render + the NFS
safety floor + failover). This doc is retained as the design record; core carries
zero NFS-specific option code.

> Caveat (code wins): the **autofs render path still exists in the tree** —
> `projects/system-storage/src/autofs.rs` plus the
> `storage.mount.update{action=apply|recover}` tool in
> `projects/system-storage/src/storage_tools.rs` still renders the
> `managed_mounts` store into an autofs direct map. The native-mount convergence
> path (`mount_converge.rs` / `mount_exec.rs`) landed alongside it; the autofs
> renderer has not yet been deleted. Read "Replace autofs entirely" below as the
> design intent, not a completed removal.

## Why

The storage-mount API is per-host-local and drifts: the same two shares get
registered three different ways across the fleet (differently-prefixed on one
host, bare on another), each re-declaring `source` + `failover_sources` + the
full option string. One host silently lost `softreval,nconnect=4,actimeo=30`
from a hand-edited option string — nothing validated or defaulted it.

autofs itself keeps failing, and the reason is telling: orca already **disables
autofs's two headline features** — `timeout=0` kills idle-unmount, and
`map_line_for` pins a single elected source (orca owns source election), so the
multi-location failover is bypassed too. We pay for `automountd` + the
bind-vs-idle races for features we don't use, on top of re-implementing health
probing, election, and stale recovery ourselves.

## Principles (decided)

1. **orca core is generic; NFS/SMB are separate plugins** (`argyle-labs/nfs`,
   `argyle-labs/smb`). Core has zero protocol-specific option code.
   `mount(2)` is fstype-agnostic, so core mounts *anything* given
   `(source, target, fstype, options_string)`.
2. **Mesh data is eventually consistent.** Fleet-scoped state replicates
   mesh-wide (reuse the `host_status_replica` subscription/watermark pattern);
   each node converges its own slice. No per-host islands (the drift bug), no
   central SPOF.
3. **Two entities, not one flat row.**
   - **Share** (mesh-wide, replicated): the NFS share itself, defined once.
   - **Mount** (per-host desired placement, replicated): "host X mounts share
     Y at target Z." Each host materializes only its own rows.
4. **Options are a typed, self-documenting object** owned by the plugin;
   rendered to the kernel option string at the edge. ms per the ms rule.
5. **uuidv7 identity** for every Share and Mount row; `name` is descriptive.
6. **Render at declare time, apply to the host** — the plugin renders the
   concrete option string when a mount is authored; core stores desired state
   and materializes it on the host via a native mount. No rendered string kept
   as central data.

## Data model (core, generic)

Both tables replicate mesh-wide, LWW-converged on `updated_at`.

### `shares`
| col | type | note |
|---|---|---|
| id | uuidv7 | identity |
| name | text | canonical role: `data` / `backups` / `downloads` |
| backend | text | `nfs` (which plugin owns rendering/validation) |
| fstype | text | `nfs4` |
| sources | json | ordered `["host:/export", …]`, index 0 = primary, rest failover |
| options | text | authored comma-separated mount options; opaque to core |
| credential | text (secret) | optional SecretRef |
| updated_at | int | LWW clock |

Core never interprets `options`. The owning backend renders them per mount at
converge time (so per-target values such as an inline credential's
`credentials=` path are derived, never stored).

The retired `options_rendered` column was folded onto `options` (non-empty
rendered wins) and then dropped. `v0.2.1-rc.38` and `rc.39` ran an earlier fold
that copied rendered only when `options` was empty or JSON, so a share on those
hosts that had both an authored `options` and a different `options_rendered` kept
the authored string. No automatic repair exists, because the dropped column was the
only copy. On a host that ran rc.38 or rc.39, compare `orca storage share list` with the
live `mount -o` options and restore any lost options with `orca storage share update`
(for example, `nosharesock`).

### `mounts`
| col | type | note |
|---|---|---|
| id | uuidv7 | identity |
| share_id | uuidv7 | → shares.id |
| host | text | peer_id this placement targets |
| target | text | absolute mountpoint |
| enabled | bool | |
| remount_policy | json? | per-placement (not share) |
| updated_at | int | LWW clock |

## Apply / maintain (core, generic)

Replace autofs entirely.

- **Convergence loop** (grow `storage_selfheal` from "recover stale only" into
  the lifecycle owner): every tick, for the mounts assigned to *this* host —
  ensure present + healthy. Missing → mount. Stale/unreachable → remount,
  advancing through `sources[]` (primary → failover). Disabled/removed →
  unmount. Unmount (remount or removal) applies only to mounts orca performed
  or adopted after verifying the live source is a desired network source;
  binds and foreign mounts are never released.
- **Native mount**, root side only. The existing privilege boundary stays:
  unprivileged daemon plans, `sudo -n /usr/local/libexec/orca/orca admin storage-apply` executes. The
  root helper's action changes from "write auto.orca + restart autofs" to
  `mount` / `umount`.
  - Mechanism: exec the host's native `mount`/`umount`
    (`mount -t <fstype> -o <opts> <source> <target>`). Robust, portable, uses
    the kernel's own NFS mount helper (handles NFSv4 negotiation), trivially
    loggable. `nix::mount(2)` is a viable pure-syscall alternative (sources are
    raw IPs + pinned `vers`, so the negotiation `mount.nfs` does is
    unneeded) — isolated in the applier, easy to swap.
  - Path/target allowlist stays (traversal-proof), same security posture.
- **No `auto.orca`, no `automountd`, no `timeout=0`.**

## Plugin boundary (`argyle-labs/nfs`, PR 2)

- Owns `NfsOptions` (typed: `version` enum, `failureMode` soft|hard,
  `revalidateOnSoftError`, `timeout` ms, `retransmits`, `connections`,
  `attributeCache` ms, `extra[]`) with canonical `Default`.
- Renders `(fstype, options_string)` + validates at declare time; writes the
  Share/Mount desired state into core (on the target host's daemon).
- Core calls nothing NFS-specific at apply time — it hands `options` to the backend's renderer.

## Migration (gated, not auto-applied)

Collapse the live per-host regs into mesh-wide shares + per-host mounts (concrete
values are the operator's own; the shapes below use neutral placeholders):
- `data` — sources `[<nas-a>:/export/data, <nas-b>:/export/data]`
  (primary → replicated failover). Mounts on the consuming hosts at `/mnt/data`.
- `backups` — same shape at `/mnt/backups`.
- `downloads` — **single source** `[<nas-a>:/export/downloads]`, **no
  failover** (verified not replicated). Mount on one host only.

Applying to the fleet is a separate, explicitly-gated step.

## Sequencing (PR 1)

1. Generic `mount`/`umount`/health native applier module (self-contained). ← start
2. Replicated `shares` + `mounts` tables (host_status_replica pattern, LWW).
3. Convergence loop (grow storage_selfheal).
4. Swap the root helper from autofs-write to native mount; retire autofs render.
5. Surface (`storage.share.*`, `storage.mount.*`), OpenAPI.
6. Migration tool (gated).
