# Cutover gaps: system and workloads

Every tool deleted or kept in this slice. Recover code with `git show f16fb2ebb:<file>`.

## `system.info.detail`

- **Tool id:** `system.info.detail`, REST `/api/v1/system.info.detail`
- **Source:** `projects/system/src/system_info_tool.rs:39` (fn `system_info_detail`)
- **Args:** `SystemInfoDetailArgs`: `chart_width`: `Option<u32>`, optional; `chart_height`: `Option<u32>`, optional; `chart_points`: `Option<usize>`, optional
- **Output:** `SystemInfoDetailOutput`: `host`: `SystemInfoReport`, required; variant `optional`; `charts`: `Option<SystemChartsView>`, optional
- **Flags:** role=default
- **What it does:** Fat host snapshot for one host: OS, hardware, per-process CPU, network interfaces, GPUs, filesystem capacity, and the metrics history ring. Pass `chartWidth`+`chartHeight` to additionally get SVG-projected metric charts. On-demand and peer-dispatchable — never embedded in the mesh roster.
- **Callers:** CLI `orca system info detail`, peacock system detail; `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by systems/{id}/status (summary facet) and systems.get

## `system.info.claims.list`

- **Tool id:** `system.info.claims.list`, REST `/api/v1/system.info.claims.list`
- **Source:** `projects/system/src/system_info_tool.rs:86` (fn `system_info_claims_list`)
- **Args:** `SystemInfoClaimsArgs`: `limit`: `Option<u32>`, optional — Max items to return this page. Clamped to `[1, 200]`; defaults to 50.; `cursor`: `Option<String>`, optional
- **Output:** `SystemInfoClaimsOutput`: `claims`: `Vec<contract::TopologyClaim>`, required; variant `optional`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** Cursor-paginated list of the topology claims this host reports — the one list on the fat host snapshot that grows with hosted VMs/containers. Mirrors `system.list` / `containers.list`.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by workloads.list?parent=<system>

## `system.service.restart`

- **Tool id:** `system.service.restart`, REST `/api/v1/system.service.restart`
- **Source:** `projects/system/src/supervisor.rs:192` (fn `service_restart`)
- **Args:** `ServiceRestartArgs`: `name`: `String`, required — Service name as the init system spells it (e.g. `act_runner`).
- **Output:** `ServiceRestartOutput`: `name`: `String`, required; `init`: `String`, required; `steps`: `Vec<String>`, required; `restarted`: `bool`, required; `error`: `Option<String>`, optional
- **Flags:** role=default
- **What it does:** Restarts a named service via the host init system (systemctl/rc-service zap+start/launchctl kickstart); runs host commands. `restart_plan` stays in `system::supervisor`.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/restart

## `system.remediation.get`

- **Tool id:** `system.remediation.get`, REST `/api/v1/system.remediation.get`
- **Source:** `projects/system/src/remediation.rs:57` (fn `remediation_get`)
- **Args:** `RemediationGetArgs`: `policy`: `RemediationPolicy`, required
- **Output:** `RemediationGetOutput`: `policy`: `RemediationPolicy`, required
- **Flags:** role=default, remote_admin=true, tool_callable=true
- **What it does:** Reads the host self-heal remediation policy from db settings key `remediation.policy` (default `notify`).
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems.get `remediation`

## `system.remediation.set`

- **Tool id:** `system.remediation.set`, REST `/api/v1/system.remediation.set`
- **Source:** `projects/system/src/remediation.rs:88` (fn `remediation_set`)
- **Args:** `RemediationSetArgs`: `policy`: `RemediationPolicy`, required — New remediation policy for this host.
- **Output:** `RemediationSetOutput`: `policy`: `RemediationPolicy`, required
- **Flags:** role=default
- **What it does:** Writes the host self-heal remediation policy to db settings key `remediation.policy`.
- **Callers:** `projects/mesh/src/listener.rs`
- **Status:** replaced-by systems.patch `remediation`

## `system.topology`

- **Tool id:** `system.topology`, REST `/api/v1/system.topology`
- **Source:** `projects/orca-inventory/src/lib.rs:407` (fn `system_topology`)
- **Args:** `SystemTopologyArgs`: variant `Err`(_) => Vec::new()
- **Output:** `MeshTopologyOutput`: `clusters`: `Vec<InventoryCluster>`, required; variant `default`; `causes`: `Vec<contract::Remedy>`, required
- **Flags:** role=default, tool_callable=true
- **What it does:** READ-ONLY. The canonical fleet topology: the deduped cluster → systems → guests tree. Every system (orca peer) is a node; each non-peer entity it runs (VM/LXC/container/stack) is attributed ONCE to the system it runs on (`runs_on`), deduped across every system that reported it — so a Proxmox cluster's guests, which every cluster member reports, appear once under their owning node instead of duplicated under each reporter.
- **Callers:** views/src/topology.rs (tool_calls + fetch), plugin-toolkit/plugin-loader tests; `projects/orca-inventory/src/lib.rs`, `projects/plugin-loader/src/lib.rs`, `projects/plugin-toolkit/src/plugin.rs`, `projects/views/src/topology.rs`
- **Status:** replaced-by workloads.list (tree via `parent`); `orca_inventory::mesh_topology_view` kept public

## `container.list`

- **Tool id:** `container.list`, REST `/api/v1/container.list`
- **Source:** `projects/containers/src/lib.rs:244` (fn `containers_list`)
- **Args:** `ContainersListArgs`: `runtime`: `Option<String>`, optional; `all`: `Option<bool>`, optional; `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional; `system`: `Option<String>`, optional; `all_systems`: `Option<bool>`, optional
- **Output:** `ContainersListOutput`: `runtimes`: `Vec<String>`, required; `containers`: `Vec<Container>`, required; variant `default`; `adapter_errors`: `Vec<AdapterListError>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional; variant `default`; `system_errors`: `Vec<String>`, required; variant `default`; `truncated`: `bool`, required
- **Flags:** role=default
- **What it does:** Lists containers from every registered runtime adapter on this host, or one/all systems by fanning `container.list` out over mesh exec; paged.
- **Callers:** mesh/src/listener.rs tests, inventory-tests container_surface/id_args/mesh_relay_ambient_caller; `projects/containers/src/lib.rs`, `projects/inventory-tests/tests/integration/container_surface.rs`
- **Status:** replaced-by workloads.list?kind=container (fleet fan-out removed; publish audit now lists locally)

## `container.detail`

- **Tool id:** `container.detail`, REST `/api/v1/container.detail`
- **Source:** `projects/containers/src/lib.rs:740` (fn `container_detail`)
- **Args:** `ContainerDetailArgs`: `view`: `ContainerDetailView`, optional, default `logs` — Which facet to report. Defaults to `logs`.; `id`: `String`, required — Container / CT id (docker id-or-name, lxc vmid).; `runtime`: `Option<String>`, optional; `tail`: `Option<u32>`, optional — Maximum number of recent log lines to return (default 200).; `system`: `Option<String>`, optional
- **Output:** `ContainersLogsOutput`: `id`: `String`, required; `runtime`: `String`, required; `logs`: `String`, required
- **Flags:** role=default
- **What it does:** Tails a container's logs via its runtime adapter (docker engine API / pct exec journal), finding the owning system over the mesh when not local; strips audit records for non-admins.
- **Callers:** `projects/containers/src/lib.rs`, `projects/inventory-tests/tests/integration/container_surface.rs`, `projects/inventory-tests/tests/integration/id_args.rs`, `projects/inventory-tests/tests/integration/mesh_relay_ambient_caller.rs`
- **Status:** replaced-by workloads/{id}/logs

## `container.create`

- **Tool id:** `container.create`, REST `/api/v1/container.create`
- **Source:** `projects/containers/src/lib.rs:882` (fn `container_create`)
- **Args:** `ContainerCreateArgs`: `action`: `Option<ContainerCreateAction>`, optional — Which create action to run. `exec` is currently the only one.; `id`: `String`, required — Container / CT id (docker id-or-name, lxc vmid).; `cmd`: `Vec<String>`, required; `runtime`: `Option<String>`, optional; `stdin`: `Option<String>`, optional — Optional data fed to the command's standard input.
- **Output:** `ContainerExecOutput`
- **Flags:** role=default
- **What it does:** Runs a one-shot command inside a container via the runtime adapter (`docker exec`/`pct exec`) and forgets the container listing cache.
- **Callers:** `projects/inventory-tests/tests/integration/id_args.rs`, `projects/mesh/src/listener.rs`, `projects/mesh/src/wire_compat.rs`
- **Status:** replaced-by workloads/{id}/exec

## `container.update`

- **Tool id:** `container.update`, REST `/api/v1/container.update`
- **Source:** `projects/containers/src/reconciler.rs:1194` (fn `container_update`)
- **Args:** `ContainerUpdateArgs`: `action`: `Option<ContainerUpdateAction>`, optional — Which update action to run.; `runtime`: `Option<String>`, optional; `host`: `Option<String>`, optional — Host the container lives on. Required for `unhold`/`unwedge`.; `container_id`: `Option<String>`, optional
- **Output:** `ContainerUpdateOutput`: variant `Reconcile`(ReconcileOutput); variant `Unhold`(ContainersUnholdOutput); variant `Unwedge`(ContainersUnwedgeOutput)
- **Flags:** role=default
- **What it does:** Runs a real or dry-run reconcile pass over runtime adapters, clears a breaker hold, or unwedges a container (forwarded to the owning system over mesh exec).
- **Callers:** `projects/containers/src/reconciler.rs`, `projects/inventory-tests/tests/integration/container_surface.rs`, `projects/inventory-tests/tests/integration/id_args.rs`
- **Status:** replaced-by workloads/{id}/reconcile (`dryRun` plans)

## `system.mesh.neighbour.list`

- **Tool id:** `system.mesh.neighbour.list`, REST `/api/v1/system.mesh.neighbour.list`
- **Source:** `projects/mesh/src/discovery.rs:925` (fn `neighbour_list`)
- **Args:** `NeighbourListArgs` (no fields)
- **Output:** `NeighboursOutput`: `neighbours`: `Vec<Neighbour>`, required; `foreign_meshes`: `Vec<ForeignMeshRecord>`, required
- **Flags:** role=admin
- **What it does:** Lists mDNS-seen unjoined orca instances and foreign-mesh members from the neighbour table; `discovery::neighbours` kept.
- **Callers:** CLI/MCP only
- **Status:** replaced-by workloads.list (legacy mesh name maps there)

## `system.list`

- **Tool id:** `system.list`, REST `/api/v1/system.list`
- **Source:** `projects/mesh/src/lib.rs:1742` (fn `mesh_list`)
- **Args:** `MeshListArgs`: `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional; `snapshot`: `bool`, required; `instances`: `bool`, required
- **Output:** `MeshListResult`: variant `Snapshot`(Box<MeshSnapshotOutput>); variant `Instances`(Box<MeshInstancesOutput>); variant `List`(MeshListOutput)
- **Flags:** role=default
- **What it does:** Unified systems roster: joined members + in-flight handshakes + mDNS-discovered candidates, each row tagged by `state`. A "peer" is just another system, so this is `system.list` — the canonical roster of systems (local + remote), replacing the old `system.list`.
- **Callers:** `projects/contract/src/ctx.rs`, `projects/dispatch/src/cli.rs`, `projects/inventory-tests/tests/integration/db_latency_budget.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/exec.rs`, `projects/mesh/src/lib.rs`, `projects/mesh/src/listener.rs`, `projects/mesh/src/roster_sync.rs`, `projects/views/src/home.rs`, `projects/views/src/service.rs`, `projects/views/src/source.rs`, `projects/views/src/storage.rs`
- **Status:** replaced-by systems.list / systems.get / systems watch; roster wire shape via systems/{id}/roster

## `system.join`

- **Tool id:** `system.join`, REST `/api/v1/system.join`
- **Source:** `projects/mesh/src/lib.rs:1956` (fn `mesh_create`)
- **Args:** `MeshCreateArgs`: `action`: `MeshCreateAction`, optional, default `join` — `join` (default), `offer`, or `accept`.; `addr`: `Option<String>`, optional — (join/offer) Address to dial: host or `host:port`.; `port`: `Option<u16>`, optional — (join/offer) Override the mesh port. Defaults to `APP_PLUGIN_PORT`.; `code`: `Option<String>`, optional — (accept) 6-char pairing code printed on the inviter's CLI.; `token`: `Option<String>`, optional; `id`: `Option<system::system_id::SystemId>`, optional
- **Output:** `MeshCreateOutput`: variant `Accept`(MeshAcceptOutput); variant `Offer`(MeshOfferOutput)
- **Flags:** role=admin
- **What it does:** Establish mesh membership. `action` selects the pairing path:   - `join`   — dial the inviter DIRECTLY over the bootstrap channel (no mDNS     required) and accept in one call (needs `addr` + `token`, optional `port`).   - `offer`  — push a membership offer to a joiner discovered via mDNS     (needs `addr`, optional `port`); returns a pairing code to show the     operator.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by systems.create (token join) and systems/{id}/accept. The `offer` path has no v1 replacement; see [Mesh behaviour with no v1 replacement](#mesh-behaviour-with-no-v1-replacement).

## `system.mesh.update`

- **Tool id:** `system.mesh.update`, REST `/api/v1/system.mesh.update`
- **Source:** `projects/mesh/src/lib.rs:2029` (fn `mesh_update`)
- **Args:** `MeshUpdateArgs`: `action`: `MeshUpdateAction`, optional, default `settings`; `secure`: `Option<bool>`, optional; `grant`: `Option<PromotionGrant>`, optional — (settings) Single-use mesh-CA-signed grant authorising promotion.; `id`: `Option<system::system_id::SystemId>`, optional — (recover/unpin/cancel_offer) Target system.; `peer`: `Option<String>`, optional — (sync) Optional source-peer filter (hostname / peer_id / addr).; `addr`: `Option<String>`, optional; `token`: `Option<String>`, optional — (rejoin) Join token from `action=join_token` on a CA holder.
- **Output:** `MeshUpdateOutput`: variant `Settings`(MeshSettingsOutput); variant `Sync`(MeshSyncOutput); variant `Recover`(MeshRecoverOutput); variant `CancelOffer`(MeshCancelOfferOutput); variant `Unpin`(MeshUnpinOutput); variant `JoinToken`(MeshJoinTokenOutput); variant `Rejoin`(MeshAcceptOutput); variant `RequireBound`(MeshRequireBoundOutput)
- **Flags:** role=admin
- **What it does:** Mutate mesh membership state on this host (or a `--peer` target). `action` selects the operation:   - `settings`     — read this member's tier, or accept a promotion grant     (`secure=true` + `grant`). Default.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`, `projects/inventory-tests/tests/integration/mesh_relay_caller.rs`, `projects/inventory-tests/tests/integration/mesh_tier_gate.rs`, `projects/mesh/src/exec.rs`, `projects/mesh/src/listener.rs`
- **Status:** replaced-by systems/{id}/join_token, rejoin, recover, unpin, cancel_offer, sync, grant, require_bound

## `system.mesh.tier.update`

- **Tool id:** `system.mesh.tier.update`, REST `/api/v1/system.mesh.tier.update`
- **Source:** `projects/mesh/src/lib.rs:2086` (fn `mesh_tier_update`)
- **Args:** `MeshTierArgs`: `action`: `MeshTierAction`, optional, default `promote` — `promote` (default) or `demote`.; `id`: `Option<system::system_id::SystemId>`, optional — (promote, demote) Target system. Omit to demote this member.
- **Output:** `MeshTierOutput`: variant `Settings`(MeshSettingsOutput)
- **Flags:** role=super-admin, sensitive=true, local_only=true
- **What it does:** Change the member tier on this host. `action` selects the operation:   - `promote` — promote member `id` to secure with a mesh-CA-signed grant;     run on a secure member that holds the mesh CA key. Default.
- **Callers:** `projects/inventory-tests/tests/integration/mesh_tier_gate.rs`
- **Status:** replaced-by systems.patch `tier` (secure = promote, insecure = demote)

## `system.mesh.delete`

- **Tool id:** `system.mesh.delete`, REST `/api/v1/system.mesh.delete`
- **Source:** `projects/mesh/src/lib.rs:2119` (fn `mesh_delete`)
- **Args:** `MeshDeleteArgs`: `action`: `MeshDeleteAction`, optional, default `kick` — `kick` (default), `leave`, or `forget`.; `id`: `Option<utils::id::Id<system::system_id::LegacySystem>>`, optional; `stored_id`: `Option<utils::id::Id<system::system_id::StoredSystem>>`, optional
- **Output:** `MeshDeleteOutput`: variant `Kick`(MeshLeaveOutput); variant `Leave`(MeshLeaveSelfOutput); variant `Forget`(MeshForgetOutput)
- **Flags:** role=admin
- **What it does:** Kick a peer (notify + drop mesh_peers rows), leave the mesh, or forget a stale peer mesh-wide; `exec::leave_peer/leave_self/forget` kept.
- **Callers:** system-lifecycle/src/system.rs automatic forget remedy still names it; listener local-only gate updated; `projects/inventory-tests/tests/integration/id_args.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/caller_token.rs`, `projects/mesh/src/listener.rs`, `projects/system-lifecycle/src/system.rs`
- **Status:** replaced-by systems.delete (leave this system, or remove another) and systems/{id}/forget

## `system.update`

- **Tool id:** `system.update`, REST `/api/v1/system.update`
- **Source:** `projects/mesh/src/lib.rs:2174` (fn `update_role_probe`)
- **Args:** `UpdateRoleProbeArgs` (no fields)
- **Output:** `()`
- **Flags:** role=admin, core_planned=false
- **What it does:** Update-verb role fixture.
- **Callers:** `projects/dispatch/src/cli.rs`, `projects/inventory-tests/tests/integration/id_refusal.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/inventory-tests/tests/integration/peer_forward_execute.rs`, `projects/inventory-tests/tests/integration/system_update_args.rs`, `projects/mesh/src/lib.rs`, `projects/mesh/src/listener.rs`, `projects/mesh/src/peer_info.rs`, `projects/mesh/src/wire_compat.rs`, `projects/server/src/serve/mod.rs`, `projects/system-lifecycle/src/config_tools.rs`, `projects/system-ops/src/action_items.rs`, `projects/views/src/updates.rs`
- **Status:** replaced-by systems/{id}/update and systems/{id}/roll (fleet)

## `system.power.wake`

- **Tool id:** `system.power.wake`, REST `/api/v1/system.power.wake`
- **Source:** `projects/mesh/src/power/mod.rs:188` (fn `system_power_wake`)
- **Args:** `PowerWakeArgs`: `id`: `system::system_id::SystemId`, required — The system to wake.
- **Output:** `PowerWakeOutput`: `id`: `String`, required; `sent`: `magic_packet::WakeSent`, required
- **Flags:** role=admin, core_planned=true
- **What it does:** Sends a WoL magic packet broadcast on local nets to the target system's recorded armed MACs.
- **Callers:** `projects/mesh/src/power_state.rs`, `projects/system-lifecycle/src/system.rs`, `projects/views/src/quick.rs`
- **Status:** replaced-by systems/{id}/wake

## `system.power.forget_asleep`

- **Tool id:** `system.power.forget_asleep`, REST `/api/v1/system.power.forget_asleep`
- **Source:** `projects/mesh/src/power/mod.rs:239` (fn `system_power_forget_asleep`)
- **Args:** `PowerForgetAsleepArgs`: `id`: `system::system_id::SystemId`, required — The system to stop treating as asleep.
- **Output:** `PowerForgetAsleepOutput`: `id`: `String`, required; `was_asleep`: `bool`, required
- **Flags:** role=admin, core_planned=true
- **What it does:** Clears this member's asleep record for a peer so it is contacted again.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/forget_asleep

## `system.power.arm`

- **Tool id:** `system.power.arm`, REST `/api/v1/system.power.arm`
- **Source:** `projects/mesh/src/power/mod.rs:271` (fn `system_power_arm`)
- **Args:** `PowerArmArgs`: `iface`: `Option<String>`, optional — Only this interface. Default: every wired interface.
- **Output:** `PowerArmOutput`: `interfaces`: `Vec<ArmReport>`, required
- **Flags:** role=admin, core_planned=true
- **What it does:** Arms magic-packet-only WoL on wired NICs via the power provider (NetworkManager or systemd .link) and records armed MACs.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/arm

## `system.power.sleep`

- **Tool id:** `system.power.sleep`, REST `/api/v1/system.power.sleep`
- **Source:** `projects/mesh/src/power/mod.rs:308` (fn `system_power_sleep`)
- **Args:** `PowerSleepArgs`: `force`: `bool`, required — Sleep even when no member could wake this system.
- **Output:** `PowerSleepOutput`: `announced_to`: `Vec<AnnounceResult>`, required; variant `skip_if_none`; `unreadable_nics`: `Option<String>`, optional; variant `skip_if_none`; `no_wake_path`: `Option<String>`, optional
- **Flags:** role=admin, core_planned=true
- **What it does:** Announces sleep to every member then suspends via the power provider; `power::go_to_sleep` kept.
- **Callers:** `projects/mesh/src/power/mod.rs`, `projects/views/src/quick.rs`
- **Status:** replaced-by systems/{id}/sleep

## `system.power.status`

- **Tool id:** `system.power.status`, REST `/api/v1/system.power.status`
- **Source:** `projects/mesh/src/power/mod.rs:352` (fn `system_power_status`)
- **Args:** `PowerStatusArgs`: `id`: `String`, required; `hostname`: `String`, required; `since_unix`: `Option<i64>`, optional; `wake_macs`: `Vec<String>`, required
- **Output:** `PowerStatusOutput`: `id`: `String`, required; `supported`: `bool`, required; `wol`: `Vec<NicWol>`, required; `wol_unreadable_reason`: `Option<String>`, optional; `asleep_systems`: `Vec<AsleepSystem>`, required; `policy`: `policy::ResolvedPolicy`, required
- **Flags:** role=read
- **What it does:** Reports NIC WoL modes, asleep peers with wake MACs, and the resolved power policy.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/power and systems.get `asleepSince`/`wakeMacs`

## `system.power.config.upsert`

- **Tool id:** `system.power.config.upsert`, REST `/api/v1/system.power.config.upsert`
- **Source:** `projects/mesh/src/power/policy.rs:159` (fn `system_power_config_upsert`)
- **Args:** `PowerConfigUpsertArgs`: `scope`: `Option<String>`, optional; `config`: `PowerConfig`, required
- **Output:** `PowerConfigUpsertOutput`: `scope`: `String`, required; `config`: `PowerConfig`, required; `warning`: `Option<String>`, optional
- **Flags:** role=admin, core_planned=true
- **What it does:** Validates and stores a PowerConfig at fleet/class/member scope in config_store noun `system.power`; `PowerConfig::validate` now public.
- **Callers:** `projects/system-lifecycle/src/config_tools.rs`
- **Status:** replaced-by systems.patch `power`

## `system.power.inspect`

- **Tool id:** `system.power.inspect`, REST `/api/v1/system.power.inspect`
- **Source:** `projects/mesh/src/power_inspect_tools.rs:294` (fn `system_power_inspect`)
- **Args:** `PowerInspectArgs` (no fields)
- **Output:** `PowerInspectOutput`: `mem_sleep`: `Option<MemSleep>`, optional; `sleep_states`: `Vec<String>`, required; `acpi_wakeup`: `Vec<AcpiWakeup>`, required; `device_wakeup`: `Vec<DeviceWakeup>`, required; `nics`: `Vec<NicWake>`, required; `logind`: `Option<LogindState>`, optional; `sleep_events`: `Vec<JournalEntry>`, required; `errors`: `Vec<String>`, required
- **Flags:** role=read
- **What it does:** Reads sysfs sleep modes, ACPI/device wake sources, NIC wake, logind inhibitors and recent suspend journal events.
- **Callers:** `projects/mesh/src/power_inspect_tools.rs`, `projects/orca-macros-impl/src/verb_shape.rs`
- **Status:** replaced-by systems/{id}/power (`inspect`)

## `system.cron.list`

- **Tool id:** `system.cron.list`, REST `/api/v1/system.cron.list`
- **Source:** `projects/system-lifecycle/src/cron.rs:723` (fn `system_cron_list`)
- **Args:** `SystemCronListArgs`: `user`: `String`, required — Login name whose crontab to read.
- **Output:** `SystemCronListOutput`: `user`: `String`, required; `entries`: `Vec<CronEntry>`, required; `raw`: `String`, required; `hash`: `String`, required
- **Flags:** role=admin, remote_admin=true
- **What it does:** Reads a user's crontab via the privileged cron helper and parses entries.
- **Callers:** `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** replaced-by systems/{id}/crontab

## `system.cron.diff`

- **Tool id:** `system.cron.diff`, REST `/api/v1/system.cron.diff`
- **Source:** `projects/system-lifecycle/src/cron.rs:872` (fn `system_cron_diff`)
- **Args:** `CronEditArgs`: `user`: `String`, required — Login name whose crontab to edit.; `action`: `Option<CronAction>`, optional — Edit to make: `enable`, `disable`, `add` or `remove`.; `line`: `Option<usize>`, optional — `enable`/`disable`/`remove`: select the job on this 1-based line.; `command`: `Option<String>`, optional; `schedule`: `Option<String>`, optional — `add`: five time fields or an `@keyword`.; `marker`: `Option<String>`, optional — `disable`: comment line written above the disabled job.; `expected_current`: `Option<String>`, optional
- **Output:** `CronChangeOutput`: `user`: `String`, required; `changed`: `bool`, required; `applied`: `bool`, required; `before`: `String`, required; `after`: `String`, required; `diff`: `Vec<String>`, required; `expected_current`: `String`, required
- **Flags:** role=admin, remote_admin=true
- **What it does:** Plans a crontab edit (add/enable/disable/remove/replace) and returns the line diff and content hashes; writes nothing.
- **Callers:** `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** replaced-by systems/{id}/cron with dryRun

## `system.cron.update`

- **Tool id:** `system.cron.update`, REST `/api/v1/system.cron.update`
- **Source:** `projects/system-lifecycle/src/cron.rs:890` (fn `system_cron_update`)
- **Args:** `CronEditArgs`: `user`: `String`, required — Login name whose crontab to edit.; `action`: `Option<CronAction>`, optional — Edit to make: `enable`, `disable`, `add` or `remove`.; `line`: `Option<usize>`, optional — `enable`/`disable`/`remove`: select the job on this 1-based line.; `command`: `Option<String>`, optional; `schedule`: `Option<String>`, optional — `add`: five time fields or an `@keyword`.; `marker`: `Option<String>`, optional — `disable`: comment line written above the disabled job.; `expected_current`: `Option<String>`, optional
- **Output:** `CronChangeOutput`: `user`: `String`, required; `changed`: `bool`, required; `applied`: `bool`, required; `before`: `String`, required; `after`: `String`, required; `diff`: `Vec<String>`, required; `expected_current`: `String`, required
- **Flags:** role=admin, data_mutation=false
- **What it does:** Applies a crontab edit through the root cron helper, refusing when the current content hash differs from `expected`.
- **Callers:** `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** replaced-by systems/{id}/cron

## `lxc.dev_passthrough`

- **Tool id:** `lxc.dev_passthrough`, REST `/api/v1/lxc.dev_passthrough`
- **Source:** `projects/system-lifecycle/src/lxc_dev.rs:143` (fn `lxc_dev_passthrough`)
- **Args:** `LxcDevPassthroughArgs`: `vmid`: `u32`, required — Target Proxmox LXC vmid.; `dev_path`: `String`, required
- **Output:** `()`
- **Flags:** role=admin
- **What it does:** Binds an allowlisted host device into an LXC's dev0 via the root helper (`pct set`); `run_privileged_dev_passthrough` kept.
- **Callers:** CLI/MCP only
- **Status:** replaced-by workloads/{id}/devices

## `config.list`

- **Tool id:** `config.list`, REST `/api/v1/config.list`
- **Source:** `projects/system-lifecycle/src/config_tools.rs:134` (fn `config_list`)
- **Args:** `ConfigListArgs`: `noun`: `Option<String>`, optional — Filter by noun (service, schedule, backup_job, nfs_watch, …).; `host`: `Option<String>`, optional — Filter by owning system id.; `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional
- **Output:** `ConfigListOutput`: `rows`: `Vec<ConfigRowOut>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=admin
- **What it does:** Lists config_store rows (noun/name/value) with secrets and CSP rows redacted.
- **Callers:** `projects/inventory-tests/tests/integration/mesh_relay_caller.rs`, `projects/inventory-tests/tests/integration/peer_forward_execute.rs`, `projects/system-lifecycle/src/config_tools.rs`
- **Status:** replaced-by settings.list

## `config.detail`

- **Tool id:** `config.detail`, REST `/api/v1/config.detail`
- **Source:** `projects/system-lifecycle/src/config_tools.rs:160` (fn `config_get`)
- **Args:** `ConfigGetArgs`: `noun`: `String`, required — Row noun (service, schedule, backup_job, …).; `name`: `String`, required — Row name (e.g. \"plex\", \"host.backup\").
- **Output:** `ConfigGetOutput`: `row`: `Option<ConfigRowOut>`, optional; `effective_csp`: `Option<String>`, optional; `csp_restart_pending`: `Option<bool>`, optional
- **Flags:** role=admin
- **What it does:** Fetch a single config row by noun+name.
- **Callers:** `projects/inventory-tests/tests/integration/peer_forward_execute.rs`, `projects/system-lifecycle/src/config_tools.rs`
- **Status:** replaced-by settings.get

## `config.upsert`

- **Tool id:** `config.upsert`, REST `/api/v1/config.upsert`
- **Source:** `projects/system-lifecycle/src/config_tools.rs:203` (fn `config_set`)
- **Args:** `ConfigSetArgs`: `noun`: `String`, required; `name`: `String`, required; `json`: `String`, required — JSON payload for the row. Must be a valid JSON document.; `host`: `Option<String>`, optional
- **Output:** `ConfigSetOutput`: `row`: `ConfigRowOut`, required; `created`: `bool`, required
- **Flags:** role=default
- **What it does:** Upsert a config row. Refuses to write rows owned by a different host — cross-host writes route via the mesh once peer-tool dispatch lands (§3.3).
- **Callers:** mesh/src/listener.rs custody test (name only); `projects/mesh/src/listener.rs`, `projects/server/tests/integration/http_api_v1.rs`
- **Status:** replaced-by settings.patch

## `config.delete`

- **Tool id:** `config.delete`, REST `/api/v1/config.delete`
- **Source:** `projects/system-lifecycle/src/config_tools.rs:268` (fn `config_delete`)
- **Args:** `ConfigDeleteArgs`: `noun`: `String`, required; `name`: `String`, required; `host`: `Option<String>`, optional — Owning system id. Defaults to this host.
- **Output:** `ConfigDeleteOutput`: `removed`: `bool`, required
- **Flags:** role=default
- **What it does:** Delete a config row owned by the local host.
- **Callers:** `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/peer_forward_execute.rs`
- **Status:** replaced-by settings.patch (clear)

## `system.build`

- **Tool id:** `system.build`, REST `/api/v1/system.build`
- **Source:** `projects/system-lifecycle/src/package.rs:96` (fn `system_build`)
- **Args:** `PackageBuildArgs`: `format`: `Option<PackageFormat>`, optional; `out_dir`: `PathBuf`, required; `binary`: `Option<PathBuf>`, optional — Binary to package (default: running executable).; `arch`: `Option<String>`, optional; `maintainer`: `String`, required; `codesign_identity`: `Option<String>`, optional — macOS Developer ID Application identity for codesign (binary signing).; `pkg_sign_identity`: `Option<String>`, optional — macOS Developer ID Installer identity for productsign (.pkg signing).; `plg_url`: `Option<String>`, optional; `plg_binary_url`: `Option<String>`, optional
- **Output:** `PackageBuildOutput`: `format`: `PackageFormat`, required; `version`: `String`, required; `arch`: `String`, required; `out_dir`: `PathBuf`, required
- **Flags:** role=default, local_only=true
- **What it does:** Build a distributable package (deb/rpm/apk/PKGBUILD/pkg/homebrew) from the current orca binary. Format auto-detected from host OS when not provided. Postinst scripts delegate to `system install --service-user orca` (which absorbed the old `system.bootstrap` + supervisor-install responsibilities).
- **Callers:** mesh/src/wire_compat.rs, inventory-tests inventory.rs; `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/wire_compat.rs`
- **Status:** replaced-by the local `orca system build` CLI op

## `plugin.update.pin.set`

- **Tool id:** `plugin.update.pin.set`, REST `/api/v1/plugin.update.pin.set`
- **Source:** `projects/system-lifecycle/src/plugin_pin.rs:162` (fn `plugin_pin_set`)
- **Args:** `PluginPinSetArgs`: `plugin`: `String`, required — Plugin to hold.; `version`: `String`, optional — Version to hold at (semver, leading `v` optional).; `id`: `Option<SystemId>`, optional — System to pin it on. Omit to pin it on every system.
- **Output:** `PluginPins`: `pins`: `Vec<PluginPin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** Hold a plugin at one version on one system, or on every system. A pinned plugin is skipped by unpinned `plugin.update` runs and by auto-update. The pin is replicated to every system.
- **Callers:** CLI/MCP only
- **Status:** replaced-by plugins.patch `pin`

## `plugin.update.pin.clear`

- **Tool id:** `plugin.update.pin.clear`, REST `/api/v1/plugin.update.pin.clear`
- **Source:** `projects/system-lifecycle/src/plugin_pin.rs:181` (fn `plugin_pin_clear`)
- **Args:** `PluginPinClearArgs`: `plugin`: `String`, required — Plugin whose pin to clear.; `id`: `Option<SystemId>`, optional — System whose pin to clear. Omit to clear the fleet-wide pin.
- **Output:** `PluginPins`: `pins`: `Vec<PluginPin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** Release a pin set by `plugin.update.pin.set`, fleet-wide or for one system, so unpinned updates and auto-update reach the plugin again.
- **Callers:** CLI/MCP only
- **Status:** replaced-by plugins.patch `pin` (cleared)

## `plugin.update.pin.list`

- **Tool id:** `plugin.update.pin.list`, REST `/api/v1/plugin.update.pin.list`
- **Source:** `projects/system-lifecycle/src/plugin_pin.rs:196` (fn `plugin_pin_list`)
- **Args:** `PluginPinListArgs`: `plugin`: `Option<String>`, optional — Only this plugin's pins.; `id`: `Option<SystemId>`, optional — Only pins on this system, or fleet-wide.; `search`: `Option<String>`, optional — Only pins whose plugin, scope or version contains this text.; `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional
- **Output:** `PluginPins`: `pins`: `Vec<PluginPin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** List the active plugin version pins, fleet-wide and per system.
- **Callers:** CLI/MCP only
- **Status:** replaced-by plugins.list `pin`

## `system.update.pin.set`

- **Tool id:** `system.update.pin.set`, REST `/api/v1/system.update.pin.set`
- **Source:** `projects/system-lifecycle/src/update_pin.rs:181` (fn `update_pin_set`)
- **Args:** `UpdatePinSetArgs`: `version`: `String`, optional — Version to hold at (semver, leading `v` optional).; `id`: `Option<SystemId>`, optional — System to pin. Omit to pin every system, replicated fleet-wide.
- **Output:** `UpdatePins`: `pins`: `Vec<UpdatePin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** Hold a system, or the whole fleet, at one version. A pinned system is skipped by auto-update and by unpinned rolls, and `system.update --id` refuses it until the pin is cleared or `--version` is passed. The pin is replicated to every system.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/pin

## `system.update.pin.clear`

- **Tool id:** `system.update.pin.clear`, REST `/api/v1/system.update.pin.clear`
- **Source:** `projects/system-lifecycle/src/update_pin.rs:196` (fn `update_pin_clear`)
- **Args:** `UpdatePinClearArgs`: `id`: `Option<SystemId>`, optional — System whose pin to clear. Omit to clear the fleet-wide pin.
- **Output:** `UpdatePins`: `pins`: `Vec<UpdatePin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** Release a pin set by `system.update.pin.set`, fleet-wide or for one system, so unpinned rolls and auto-update reach it again.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/pin (no version)

## `system.update.pin.list`

- **Tool id:** `system.update.pin.list`, REST `/api/v1/system.update.pin.list`
- **Source:** `projects/system-lifecycle/src/update_pin.rs:211` (fn `update_pin_list`)
- **Args:** `UpdatePinListArgs`: `search`: `Option<String>`, optional — Only pins whose scope or version contains this text.; `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional
- **Output:** `UpdatePins`: `pins`: `Vec<UpdatePin>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** List the active version pins: the fleet-wide pin, if any, and every per-system pin.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems.list `pinnedTo`

## `system.detail`

- **Tool id:** `system.detail`, REST `/api/v1/system.detail`
- **Source:** `projects/system-lifecycle/src/system.rs:229` (fn `system_detail`)
- **Args:** `SystemDetailArgs`: `view`: `SystemDetailView`, optional, default `summary` — Which facet to report. Defaults to `summary`.; `id`: `Option<SystemId>`, optional
- **Output:** `SystemDetailOutput`: variant `Summary`(Box<SystemStatusReport>); variant `Capabilities`(CapabilityListOutput); variant `Retention`(RetentionListOutput)
- **Flags:** role=default
- **What it does:** Snapshot of orca's installation and state. `view=summary` (default) reports the lean install/state/config snapshot: binary, vault dir, PKI init, each agent host's setup, plus runtime/daemon state and lean topology facts. `view=capabilities` / `view=retention` surface the host capability registry and retention policy.
- **Callers:** `projects/contract/src/remote.rs`, `projects/dispatch/src/remote_ok.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/listener.rs`, `projects/mesh/src/peer_info.rs`, `projects/system-lifecycle/src/system.rs`
- **Status:** replaced-by systems.get and systems/{id}/status

## `system.health`

- **Tool id:** `system.health`, REST `/api/v1/system.health`
- **Source:** `projects/system-lifecycle/src/system.rs:331` (fn `system_health`)
- **Args:** `SystemHealthArgs`: `id`: `Option<SystemId>`, optional
- **Output:** `SystemHealthResult`: variant `Mesh`(Box<MeshHealthReport>); variant `One`(Box<HealthReport>)
- **Flags:** role=default
- **What it does:** Reports this daemon's liveness, identity, version and disk; with no id probes every peer over mesh exec and filters peer automatic remedies.
- **Callers:** remedy text in db/src/sync_guard.rs; system-lifecycle verify texts now name `orca system detail`; `projects/db/src/sync_guard.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/server/tests/integration/http_api_v1.rs`, `projects/system-lifecycle/src/system.rs`
- **Status:** replaced-by systems.list `health`/`state`

## `web.update`

- **Tool id:** `web.update`, REST `/api/v1/web.update`
- **Source:** `projects/system-lifecycle/src/system.rs:898` (fn `web_update`)
- **Args:** `WebRouteArgs`: `path`: `Option<String>`, optional; `owner`: `Option<String>`, optional — Provider name to make the active owner of `--path`. Requires `--path`.
- **Output:** `WebRouteReport`: `routes`: `Vec<WebRouteStatus>`, required; `selected`: `Option<WebRouteStatus>`, optional; `notes`: `Vec<String>`, required
- **Flags:** role=default
- **What it does:** Reads the web route table, or sets and persists the active owner of an exact path via `contract::web::set_owner` and db settings.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/update `component=web` (`webPath`, `webOwner`)

## `schedule.list`

- **Tool id:** `schedule.list`, REST `/api/v1/schedule.list`
- **Source:** `projects/system-lifecycle/src/schedule_tools.rs:156` (fn `schedule_list`)
- **Args:** `ScheduleListArgs`: `host`: `Option<String>`, optional — Filter by host_owner.; `limit`: `Option<u32>`, optional — Max items to return this page (clamped to [1, 200]; default 50).; `cursor`: `Option<String>`, optional
- **Output:** `ScheduleListOutput`: `schedules`: `Vec<ScheduleEntry>`, required; variant `skip_if_none`; `next_cursor`: `Option<String>`, optional; `total`: `Option<u64>`, optional
- **Flags:** role=default
- **What it does:** List schedule rows with their next firing time.
- **Callers:** `projects/system-lifecycle/src/schedule_tools.rs`
- **Status:** replaced-by systems/{id}/schedules

## `schedule.detail`

- **Tool id:** `schedule.detail`, REST `/api/v1/schedule.detail`
- **Source:** `projects/system-lifecycle/src/schedule_tools.rs:194` (fn `schedule_status`)
- **Args:** `ScheduleStatusArgs`: `view`: `ScheduleDetailView`, optional, default `status` — Which facet to report. Defaults to `status`.; `job`: `Option<String>`, optional — If provided, return only this job's status.
- **Output:** `ScheduleStatusOutput`: `jobs`: `Vec<JobStatus>`, required
- **Flags:** role=default
- **What it does:** Show per-job last-run status from the scheduler_runs history. `view=status` (the default and only view) reports the run history.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`, `projects/system-lifecycle/src/schedule_tools.rs`
- **Status:** replaced-by systems/{id}/schedules (last run fields)

## `schedule.owner.list`

- **Tool id:** `schedule.owner.list`, REST `/api/v1/schedule.owner.list`
- **Source:** `projects/system-lifecycle/src/schedule_tools.rs:226` (fn `schedule_owner_list`)
- **Args:** `ScheduleOwnerListArgs`: `name`: `String`, required; `job`: `String`, required; `reason`: `String`, required
- **Output:** `ScheduleOwnerListOutput`: `ownerless`: `Vec<OwnerlessSchedule>`, required
- **Flags:** role=admin, remote_admin=true
- **What it does:** List this host's schedules that the scheduler refuses to run for want of a valid local owner. Re-save each one to take ownership; nothing is assigned.
- **Callers:** `projects/system-lifecycle/src/schedule_tools.rs`
- **Status:** replaced-by systems/{id}/schedules `ownerless`

## `schedule.create`

- **Tool id:** `schedule.create`, REST `/api/v1/schedule.create`
- **Source:** `projects/system-lifecycle/src/schedule_tools.rs:258` (fn `schedule_run`)
- **Args:** `ScheduleRunArgs`: variant `default`; `action`: `ScheduleCreateAction`, required; `name`: `String`, required
- **Output:** `ScheduleRunOutput`: `job`: `String`, required; `ok`: `bool`, required; `duration_ms`: `i64`, required; `error`: `Option<String>`, optional
- **Flags:** role=default
- **What it does:** Invoke a scheduled job immediately, out-of-band from the loop. Useful for testing schedule wiring without waiting for the next firing. `action=run` (the default and only action) runs the row's job now.
- **Callers:** mesh/src/listener.rs custody test (name only); `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/listener.rs`, `projects/system-lifecycle/src/schedule_tools.rs`
- **Status:** replaced-by systems/{id}/run_schedule

## `system.update.status`

- **Tool id:** `system.update.status`, REST `/api/v1/system.update.status`
- **Source:** `projects/system-lifecycle/src/fleet_update.rs:1057` (fn `fleet_update_status`)
- **Args:** `FleetUpdateStatusArgs`: variant `record_age_secs`
- **Output:** `FleetUpdateStatusOutput`: `run`: `Option<FleetUpdateOutput>`, optional; `run_record`: `Option<String>`, optional; `record_age_secs`: `Option<u64>`, optional; `note`: `Option<String>`, optional
- **Flags:** role=default
- **What it does:** Reads the newest fleet-update run record JSON under the orca logs dir and reports it with its age.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems.get `lastRoll`

## `system.install`

- **Tool id:** `system.install`, REST `/api/v1/system.install`
- **Source:** `projects/system-lifecycle/src/commands.rs:72` (fn `system_create`)
- **Args:** `SystemInstallArgs`: `action`: `SystemCreateAction`, optional, default `install` — Which create action to run. Defaults to `install`.; `service_user`: `Option<String>`, optional; `home_dir`: `Option<String>`, optional; `admin_pubkey`: `Option<String>`, optional; `port`: `Option<u16>`, optional
- **Output:** `InstallReport`
- **Flags:** role=default, local_only=true
- **What it does:** Create/install orca on this host (`action=install`). Always wires the user-level install (binary, PKI, and every registered agent host). When `service_user` is set, also bootstraps a system service user with SSH access — replaces the former separate `system.bootstrap` tool.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/wire_compat.rs`
- **Status:** replaced-by the local `orca system install` bootstrap CLI op

## `system.uninstall`

- **Tool id:** `system.uninstall`, REST `/api/v1/system.uninstall`
- **Source:** `projects/system-lifecycle/src/commands.rs:143` (fn `system_delete`)
- **Args:** `SystemDeleteArgs`: `action`: `SystemDeleteAction`, optional, default `remove` — Which delete action to run. Defaults to `remove` (full uninstall).
- **Output:** `SystemDeleteOutput`: variant `Remove`(InstallReport); variant `Kill`(SystemKillOutput)
- **Flags:** role=default, local_only=true
- **What it does:** Delete orca state on this host. `action=remove` (default) uninstalls: removes binary, what each agent host set up, AND the daemon supervisor unit (launchd / systemd / openrc / unraid) — absorbed the former `system.daemon.uninstall`. `action=kill` reaps stale orca runtime processes (was `system.kill`).
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by the local `orca system uninstall` bootstrap CLI op

## `system.serve_release`

- **Tool id:** `system.serve_release`, REST `/api/v1/system.serve_release`
- **Source:** `projects/system-lifecycle/src/commands.rs:205` (fn `system_serve_release`)
- **Args:** `FetchReleaseAssetArgs`: `version`: `Option<String>`, optional; `target`: `String`, required; `channel`: `Option<String>`, optional
- **Output:** `FetchReleaseAssetOutput`: `asset_b64`: `String`, required; `sha256`: `String`, required; `version`: `String`, required
- **Flags:** role=default, remote_admin=true
- **What it does:** Serve a release asset from GitHub on behalf of a peer that lacks the `github_token` secret. Resolves the token locally, downloads the asset for the requested `target`, verifies sha256 against the release checksum blob, and returns the bytes base64-encoded.
- **Callers:** `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by systems/{id}/release (member-to-member asset relay)

## `system.update`

- **Tool id:** `system.update`, REST `/api/v1/system.update`
- **Source:** `projects/system-lifecycle/src/commands.rs:619` (fn `system_update`)
- **Args:** `SystemUpdateArgs`: `id`: `Option<system::system_id::SystemId>`, optional; `self_only`: `bool`, optional; `scope`: `Option<String>`, optional; `fleet_options`: `Vec<FleetOption>`, optional — Fleet scope only: roll modifiers. Repeat the flag to combine them.; `channel`: `Option<String>`, optional; `version`: `Option<String>`, optional; `expected_digests`: `Vec<system::update::AssetDigest>`, optional; `dry_run_leg`: `bool`, optional; `dev_source`: `Option<String>`, optional; `release_source`: `Option<String>`, optional; `plugin_signatures`: `Option<String>`, optional; `versions_page`: `Option<usize>`, optional; `versions_per_page`: `Option<usize>`, optional; `view`: `Option<UpdateView>`, optional; `hostname`: `Option<String>`, optional; `fqdn`: `Option<String>`, optional — Set the host's FQDN setting (no DNS write — UI/peer-display only).; `local_login`: `Option<bool>`, optional; `lan_v4`: `Option<String>`, optional — Manual LAN IPv4 override.; `lan_v6`: `Option<String>`, optional — Manual LAN IPv6 override.; `tailscale_v4`: `Option<String>`, optional — Manual Tailscale IPv4 override.; `tailscale_v6`: `Option<String>`, optional — Manual Tailscale IPv6 override.; `host_actions`: `Vec<HostAction>`, optional; `daemon`: `Option<String>`, optional; `action`: `Option<SystemUpdateAction>`, optional; `name`: `Option<String>`, optional; `reason`: `Option<String>`, optional — Operator-visible reason for `disable_cap`.; `retention`: `RetentionSetArgs`, required — Retention knobs for `action=set_retention`.
- **Output:** `SystemUpdateResult`: variant `Fleet`(Box<system::fleet::FleetUpdateOutput>); variant `Update`(Box<SystemUpdateOutput>); variant `Capability`(CapabilityRow); variant `Retention`(RetentionSetOutput)
- **Flags:** role=default, dry_run_aware=true, core_planned=false
- **What it does:** The single system-update tool. Covers orca binary updates, host identity (hostname/fqdn/addressing), and OS package upgrades. Fires by default — omit every arg to apply the channel-latest update; pass `dryRun`/`--dry-run` for a read-only preview instead.
- **Callers:** `projects/dispatch/src/cli.rs`, `projects/inventory-tests/tests/integration/id_refusal.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/inventory-tests/tests/integration/peer_forward_execute.rs`, `projects/inventory-tests/tests/integration/system_update_args.rs`, `projects/mesh/src/lib.rs`, `projects/mesh/src/listener.rs`, `projects/mesh/src/peer_info.rs`, `projects/mesh/src/wire_compat.rs`, `projects/server/src/serve/mod.rs`, `projects/system-lifecycle/src/config_tools.rs`, `projects/system-ops/src/action_items.rs`, `projects/views/src/updates.rs`
- **Status:** replaced-by systems/{id}/update and systems/{id}/roll (fleet)

## `identity.privilege.repair`

- **Tool id:** `identity.privilege.repair`, REST `/api/v1/identity.privilege.repair`
- **Source:** `projects/system-lifecycle/src/privilege_tools.rs:424` (fn `identity_privilege_repair`)
- **Args:** `IdentityPrivilegeRepairArgs`: `service_user`: `Option<String>`, optional
- **Output:** `crate::sysadmin::SudoersRepairPlan`
- **Flags:** role=admin, dry_run_aware=true, local_only=true, core_planned=false, data_mutation=false
- **What it does:** Rewrites /etc/sudoers.d/orca (and Unraid flash copy) for the service user; dry run returns the diff. `sysadmin::sudoers_repair` kept.
- **Callers:** CLI/MCP only
- **Status:** replaced-by systems/{id}/repair `kind=privilege`

## `guest.exec`

- **Tool id:** `guest.exec`, REST `/api/v1/guest.exec`
- **Source:** `projects/system-lifecycle/src/guest_exec_provider.rs:172` (fn `guest_exec_run`)
- **Args:** `GuestExecArgs`: `id`: `String`, required; `argv`: `Vec<String>`, required; `timeout_ms`: `Option<u64>`, optional — Overall deadline in milliseconds. Omit for the provider default.; `scope`: `Option<String>`, optional; `node`: `Option<String>`, optional
- **Output:** `ExecOutput`
- **Flags:** role=admin
- **What it does:** Runs an allowlisted command in a Proxmox LXC/VM through the guest_exec seam, forwarding to the owning node.
- **Callers:** `projects/inventory-tests/tests/integration/id_args.rs`, `projects/system-lifecycle/src/guest_exec_provider.rs`
- **Status:** replaced-by workloads/{id}/exec

## `guest.read_packages`

- **Tool id:** `guest.read_packages`, REST `/api/v1/guest.read_packages`
- **Source:** `projects/system-lifecycle/src/guest_exec_provider.rs:236` (fn `guest_read_packages`)
- **Args:** `GuestReadPackagesArgs`: `id`: `String`, required — Target guest id (a Proxmox vmid — LXC or VM).; `scope`: `Option<String>`, optional; `node`: `Option<String>`, optional — PVE node within the scope. Only the VM/guest-agent backend needs it.
- **Output:** `GuestPackagesOutput`: `os_release`: `Option<String>`, optional; `dpkg_status`: `Option<String>`, optional; `apk_installed`: `Option<String>`, optional; `rpm_packages`: `Option<String>`, optional; `truncated`: `bool`, required
- **Flags:** role=admin, tool_callable=true, core_planned=false
- **What it does:** Read a guest's OS release and installed-package databases through a fixed command set.
- **Callers:** security plugins via tool_calls (plugin-loader, plugin-toolkit tests); `projects/inventory-tests/tests/integration/id_args.rs`, `projects/plugin-loader/src/lib.rs`, `projects/plugin-toolkit/src/plugin.rs`, `projects/system-lifecycle/src/guest_exec_provider.rs`
- **Status:** replaced-by workloads/{id}/packages

## `guest.write_file`

- **Tool id:** `guest.write_file`, REST `/api/v1/guest.write_file`
- **Source:** `projects/system-lifecycle/src/guest_exec_provider.rs:359` (fn `guest_write_file`)
- **Args:** `GuestWriteFileArgs`: `id`: `String`, required; `path`: `String`, required — Absolute destination path inside the guest.; `contents`: `String`, required; `mode`: `Option<String>`, optional; `owner`: `Option<String>`, optional — Owner as `user` or `user:group`. Omit for the guest default.; `scope`: `Option<String>`, optional; `node`: `Option<String>`, optional; `allow_unparseable`: `bool`, required
- **Output:** `()`
- **Flags:** role=admin, tool_callable=true
- **What it does:** Writes a file into a guest via the guest_exec seam (`pct push` / guest-agent) after a config-format parse guard.
- **Callers:** `projects/inventory-tests/tests/integration/id_args.rs`
- **Status:** replaced-by workloads/{id}/files


## Mesh behaviour with no v1 replacement

These mesh paths and the tests that covered them were removed. Recover them with `git show 1fb39b9c4:projects/mesh/src/cli.rs` or `git show 1fb39b9c4:projects/mesh/src/exec.rs`.

- **Offer to a discovered joiner** (`exec::offer`, `cli::resolve_offer_target`, `OfferTargetResolution`): pushed a membership offer to a joiner found by mDNS. The target was picked from the discovery rows by address or hostname. An explicit port narrowed a shared address to one row, the default port ignored port mismatches, and several matches were refused as ambiguous unless a `pubkey_fp` picked one. An address that was not in discovery failed before any dial. The offer replaced the earlier outbound offer to the same joiner and left offers to other joiners at the same address in place. v1 has no way to offer membership to a discovered system. A joiner joins with a token through `systems.create`.
- **Certificate status print** (`cmd_mesh_cert_status`): printed the mesh CA and leaf certificate state, and returned cleanly on a host that is not a member. The `systems` resource reports certificate state as fields of `MeshInstance`. There is no text report.
