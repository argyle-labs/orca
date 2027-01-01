# Runbook: force-updating a misbehaving orca host

When a host is stuck on the wrong version, wedged mid-update, or otherwise
misbehaving, escalate through these levels **in order**. Each level is more
invasive than the last; stop as soon as the host reports the target version. The default path is always the **encrypted
mesh** — SSH is the last resort (see [Mesh-first policy](#mesh-first-policy)).

Throughout, target the host by its **system id**, a UUID shown in the `id`
column of `orca systems list`. Every `systems/{id}/...` call routes to that
system itself; `--id` takes a UUID only and refuses a hostname. The calls are in
the [systems reference](api/systems.md).

## Level 0 — Diagnose before you touch anything

Read-only probes:

- `orca systems get --id <id>`: `version`, `update_available`,
  `update_latest`, reachability. A `-dev+g<hash>` or `-dev+local` version means
  a local build, not a release; only release builds (CI / `release-lib.sh`)
  carry a clean release version.
- `orca systems status list --id <id>`: health and remedies.
- `orca systems update create --id <id> --dry-run`: what an update would do,
  changing nothing.
- Cert expiry has no v1 operation yet
  ([system.certs.list](dev/api-cutover-gaps/slices/storage.md#systemcertslist)).
  A leaf at `0` days is the cert-expiry deadlock (mesh handshakes fail; see [self-heal](#appendix-cert-expiry-deadlock)).
- Log scan on the host (`workloads/{id}/logs` of its workload) for
  `database is locked` (identity convergence failing), `certificate expired`,
  `TLS accept failed`.

## Level 1 — Normal mesh self-update

```
orca systems update create --id <id> --channel beta   # applies the channel's latest release
```

The host downloads its own target-triple asset over the mesh, sha256-verifies,
installs, and restarts. Verify: re-probe → `version == update_latest`.

## Level 2 — A specific version (dirty / dev / stuck)

Symptom: host is on a `…-dev+…` build, or `update_available` is `false` while
running the wrong version.

```
POST /v1/systems/<id>/update   {"version": "<tag>"}   # e.g. 0.2.11; MCP: systems_update_create
```

The CLI has no `--version` flag for this.

An explicit `version` applies that exact release once; it neither sets nor
clears a pin. A pinned host is released with `orca systems unpin create --id <id>`
first. A token-less host is served the asset by a token-holding peer.

## Level 3 — Nudge the daemon if the restart didn't fire

If the new binary is staged but the old one still runs:

```
orca systems update create --id <id> --daemon reclaim   # or stop / park
```

This cycles the supervised daemon onto the staged binary. Re-probe to confirm.

## Level 4 — The id doesn't resolve (stale identity)

If `--id <id>` fails with "no active paired peer matches '<id>'", the caller's
roster holds the host under a stale identity, usually because
`converge_peer_identity` has been failing (look for `database is locked` in the
caller's log). Repair the identity rather than working around it: fix the
caller, let convergence complete (or re-pair the host), then read the host's
current id from `orca systems list` and retry with `--id <id>`.

## Level 5 — SSH force-reinstall (LAST RESORT)

Only when the mesh path is genuinely unavailable: daemon down/wedged, or a
cert-expiry deadlock the mesh can't route around.

1. **Pick the right artifact for the host's libc** — a mismatch won't exec:
   - glibc with OpenSSL 3 (`libssl.so.3` + `libcrypto.so.3`): `x86_64-unknown-linux-gnu`
   - glibc without OpenSSL 3 (Debian 11, Ubuntu 20.04, minimal images):
     `x86_64-unknown-linux-musl`
   - Linux releases are x86_64 only.
   - musl (Alpine): `x86_64-unknown-linux-musl` — a glibc binary fails with
     "No such file or directory" on Alpine (no `/lib64/ld-linux-*`).
   - macOS: `aarch64-apple-darwin` (Apple Silicon).
2. scp to `/tmp`, `sha256sum` against the release checksum, then
   `install -o orca -g orca -m 755 /tmp/orca.new /var/lib/orca/.local/bin/orca`.
3. Restart per the host's init system:
   - systemd: `sudo systemctl restart orca-daemon`
   - OpenRC (Alpine): `sudo rc-service orca restart`
   - supervise-daemon: `sudo kill <daemon-pid>` (supervisor respawns)
4. Keep the previous binary as `orca.bak-<date>` so you can revert; verify the
   daemon comes back and certs are valid before moving on.

## Mesh-first policy

Manual SSH updates are a **last resort**. The install/update flow is designed to
work over the encrypted mesh; if it doesn't, that's a bug to fix in the
update path, not a reason to reach for SSH. SSH bypasses sha-verification,
can't reach hosts your key isn't on, and is easy to get wrong (wrong libc).

## Verification (run after every level)

- `orca systems get --id <id>` → `version` is the target, reachable.
- Host log tail is clean (no lock / cert / handshake errors).

## Appendix: cert-expiry deadlock

A non-secure host whose mesh **leaf** cert expired can't mTLS-authenticate the
very refresh call that would renew it. The daily rotation tick renews it over
the bootstrap channel instead, and a restart triggers the same refresh.

Every operation named here is generated: see [`docs/api/`](api/index.md) and [`docs/cli/`](cli/index.md).
