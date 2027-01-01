# Hardening policy

Orca enforces a typed hardening policy over every workload on every system. The audit `container-hardening` raises one finding per violation, with a remediation plan. Nothing is applied without approval.

## Policy

Declared at `fleet`, `class:<name>` or `member:<id>` scope; the most specific scope wins.

| Field | Meaning |
|---|---|
| `requiredRuntime` | `rootless-podman` |
| `extraCapabilities` | Capabilities allowed beyond `CHOWN`, `SETUID`, `SETGID`, `NET_BIND_SERVICE` |
| `writableHostPaths` | Host path prefixes a workload may mount writable |
| `justifications` | `{workload, allowance, reason}` for `host-network`, `host-pid` or `root-user`; an empty reason does not count |

Runtime socket mounts and privileged containers are never allowed.

## Finding kinds

Subject is `<system>/<workload>` (with `:<target>` for a mount or capability), or `<system>` for a daemon.

| Kind | Severity | Plan (`workloads.harden`) |
|---|---|---|
| `rootful-runtime` | warn | `convert-to-rootless-podman` (compose or quadlet) |
| `runtime-socket-mount` | crit | `drop-socket-mount` |
| `privileged` | crit | `drop-privileged` |
| `host-network` | warn | `drop-host-network` |
| `host-pid` | warn | `drop-host-pid` |
| `root-user` | warn | `set-non-root-user` |
| `extra-capability` | warn | `drop-capability` |
| `writable-host-mount` | warn | `make-mount-read-only` |
| `root-daemon` | crit | `systems.migrate-runtime`: inventory, convert each workload, stop the root daemon; approved per host |

Secret holders run only on systems with no third-party workload able to reach host root.
