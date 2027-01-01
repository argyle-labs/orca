# RuntimeAdapter

Runs and inspects containers on one container engine.

| Trait | Domain | Version | Feeds |
|---|---|---|---|
| `RuntimeAdapter` | `container_runtime` | 1 | `workloads` |

## Ops

### `container_log_files`

#### Args

None.

#### Output (`ContainerLogFile[]`)

Errors: `AdapterError`

### `daemon_security`

#### Args

None.

#### Output (`DaemonSecurity`)

| Field | Type | Required | Description |
|---|---|---|---|
| `rootless` | `boolean` | yes |  |
| `user` | `string or null` | no | The daemon's user, e.g. `root` or `podman`. |

Errors: `AdapterError`

### `engine_log_policy`

#### Args

None.

#### Output (`EngineLogPolicy`)

| Field | Type | Required | Description |
|---|---|---|---|
| `bounded` | `boolean` | yes |  |
| `detail` | `string` | yes | Where the engine keeps this setting, in its own words. |
| `driver` | `string or null` | no |  |
| `maxFiles` | `integer or null` | no |  |
| `maxSizeMb` | `integer or null` | no |  |

Errors: `AdapterError`

### `exec`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `cmd` | `string[]` | yes |  |
| `id` | `string` | yes |  |
| `stdin` | `string or null` | yes |  |

#### Output (`ContainerExecOutput`)

| Field | Type | Required | Description |
|---|---|---|---|
| `exitCode` | `integer or null` | no | Process exit code, when the runtime reported it. |
| `stderr` | `string` | yes |  |
| `stdout` | `string` | yes |  |

Errors: `AdapterError`

### `harden`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `change` | `HardeningChange` | yes | One hardening change a runtime adapter applies to a workload or its engine. One of: `convert-to-rootless-podman`, `drop-socket-mount`, `drop-privileged`, `drop-host-network`, `drop-host-pid`, `set-non-root-user`, `drop-capability`, `make-mount-read-only`, `stop-root-daemon`. |
| `id` | `string or null` | no | The container id; absent for an engine-wide change. |
| `sourcePath` | `string or null` | no | The compose file or quadlet the workload is declared in. |
| `target` | `string or null` | no | The socket, capability or mount source the change applies to. |

#### Output (`HardenOutcome`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | yes |  |
| `detail` | `string` | yes |  |

Errors: `AdapterError`

### `inspect`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output (`Container`)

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

Errors: `AdapterError`

### `list`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `all` | `boolean` | yes | When true, includes stopped / exited / dead containers. Default is to fetch every container regardless of state (matches `docker ps -a`). |
| `labels` | `array[]` | yes | Only return containers whose labels match all of these `key=value` pairs. |

#### Output (`Container[]`)

Errors: `AdapterError`

### `logs`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |
| `tail` | `LogTail` | yes | Maximum number of log lines [`RuntimeAdapter::logs`] returns. Modeled as a typed wrapper rather than a bare `u32` to make the call sites' intent obvious and to prevent accidental misuse as a byte budget. |

#### Output (`string`)

Errors: `AdapterError`

### `observe`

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

#### Output (`HostObservation`)

| Field | Type | Required | Description |
|---|---|---|---|
| `lxc_journal_tail` | `string or null` | no |  |
| `lxc_previous_state` | `ContainerState or null` | no | One of: `created`, `starting`, `running`, `paused`, `stopping`, `exited`, `dead`, `unknown`. |

Errors: —

### `probe_liveness`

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

#### Output (`Liveness`)

Errors: —

### `recreate`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output

None.

Errors: `AdapterError`

### `restart`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output

None.

Errors: `AdapterError`

### `set_engine_log_policy`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | yes |  |
| `maxFiles` | `integer (uint64)` | yes |  |
| `maxSizeMb` | `integer (uint64)` | yes |  |
| `restart` | `boolean` | yes | Restart the engine so the new default loads. Stops every container on a daemon engine. |

#### Output (`EngineLogPolicyChange`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changed` | `boolean` | yes |  |
| `detail` | `string` | yes |  |
| `restartRequired` | `boolean` | yes |  |

Errors: `AdapterError`

### `start`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output

None.

Errors: `AdapterError`

### `stop`

#### Args

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string` | yes |  |

#### Output

None.

Errors: `AdapterError`
