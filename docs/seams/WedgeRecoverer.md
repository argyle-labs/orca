# WedgeRecoverer

Recovers a container engine that has stopped answering.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `WedgeRecoverer` | `container_runtime` | 1 | `workloads` |

## Ops

### `attempt_unwedge`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `exitCode` | `integer or null` | no |  |
| `finishedAt` | `string or null` | no | RFC 3339 timestamp the container last exited. |
| `health` | `Health` | no | Operational health, populated by runtime adapters per the layered precedence rule in [`contract::health`]. Defaults to [`contract::health::Health::Unknown`] until an adapter reports. One of: `healthy`, `starting`, `degraded`, `unhealthy`, `unknown`, `not_applicable`. |
| `host` | `string` | yes | Hostname of the machine running this container. Stamped by the adapter from the local host's identity at list time; downstream consumers (sort, inventory aggregator) key on this without an additional hop. Empty string is reserved for the "unknown host" case where the adapter couldn't determine its own hostname. |
| `id` | `string` | yes |  |
| `image` | `string or null` | no |  |
| `labels` | `array[]` | yes |  |
| `mounts` | `ContainerMount[]` | yes |  |
| `name` | `string` | yes |  |
| `ports` | `ContainerPort[]` | yes |  |
| `restartCount` | `integer (uint32)` | yes |  |
| `restartPolicy` | `RestartPolicy` | yes | Restart policy as declared by the runtime, normalized across docker / lxc / podman / nspawn. The reconciler treats `UnlessStopped` and `Always` as "desired = running" (§2.1 source of truth). `No` and `OnFailure` are read-only signals — the reconciler will not auto-restart these. One of: `no`, `on-failure`, `unless-stopped`, `always`. |
| `runtime` | `RuntimeKind` | yes | Which container runtime backs an adapter / container row. `RuntimeKind` is the single discriminator the reconciler keys on when it picks a remediation primitive (e.g. `docker start` vs `pct start` vs `machinectl start`). Adding a new runtime in the future means adding a variant here, implementing [`RuntimeAdapter`] for it, and teaching [`detect_available_runtimes`] to probe for it. One of: `docker`, `lxc`, `podman`, `nspawn`. |
| `security` | `ContainerSecurity` | no | A container's security-relevant settings, as its runtime reports them on inspect. |
| `startedAt` | `string or null` | no | RFC 3339 timestamp the container last entered `Running`. |
| `startup` | `StartupOrdering or null` | no | Boot-time ordering hints (LXC only today). `None` when the runtime has no ordering primitive (docker). |
| `state` | `ContainerState` | yes | Observed lifecycle state, normalized across runtimes. docker's full set (`created`, `restarting`, `running`, `removing`, `paused`, `exited`, `dead`) maps directly. lxc's `STOPPED`/`RUNNING`/`FROZEN`/`ABORTING`/ `STARTING`/`STOPPING` map to the closest equivalents. One of: `created`, `starting`, `running`, `paused`, `stopping`, `exited`, `dead`, `unknown`. |

#### Output

None.

Errors: `AdapterError`
