# Plugin registry: release-derived discovery + org manifests

Status: **planned** · Owner: TBD · Prompted by nut's first release (2026-08)

Discovery from ordered plugin sources, signed `plugin-<name>.json` manifest detection,
per-source signing keys and trust-on-install have landed; see
[`../plugin-discovery.md`](../plugin-discovery.md). What remains is the
third-party trust flow.

## Remaining

- **Loud, 2FA-gated third-party sources.** Adding a source that is not
  first-party is untrusted remote code execution. `plugin.source.create` plans
  and pins the source's key today; the remaining work gates applying that plan
  behind a second factor and makes the step loud in every client.
- **Visible provenance.** Every catalog row and installed plugin shows which
  source it came from, and first-party vs third-party is never ambiguous.
- **Offline bootstrap.** An embedded bootstrap catalog for air-gapped installs,
  used when neither the disk catalog nor any source is reachable.
