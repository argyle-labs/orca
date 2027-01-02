# API cutover gaps

Generated from the committed [`openapi.json`](../../../openapi.json) and
[`cutover.toml`](../../../projects/api-docs/src/cutover.toml) by `orca docs generate`. Do not edit by hand.

Every `/v1` endpoint that exists or is planned. A row is `built` when the committed spec serves it
(a `?watch=true` row also needs the `watch` query parameter); built endpoints are documented in
[`docs/api/`](../../api/index.md). `planned` rows name the legacy tool ids they absorb: add them to
`cutover.toml`. [removed.md](removed.md) lists every legacy route and what absorbs it.

## Endpoints

### accounts

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/accounts` | built | account.list |
| `POST /v1/accounts` | built | account.create |
| `PATCH /v1/accounts` | built |  |
| `GET /v1/accounts/{id}` | built | account.detail |
| `PATCH /v1/accounts/{id}` | built | account.update |
| `DELETE /v1/accounts/{id}` | built | account.delete |
| `GET /v1/accounts/{id}/holders` | built | account.holder.list |
| `POST /v1/accounts/{id}/holders` | built | account.holder.create |
| `POST /v1/accounts/{id}/recover` | built | account.recover |
| `POST /v1/accounts/{id}/rotate` | built | account.rotate |
| `GET /v1/accounts/{id}/rotations` | built | account.rotation.list |
| `POST /v1/accounts/{id}/unbind` | built |  |
| `POST /v1/accounts/{id}/verify` | built | account.verify |
| `DELETE /v1/accounts/{id}/holders/{holder}` | planned | account.holder.delete |

### activities

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/activities` | built |  |
| `PATCH /v1/activities` | built |  |
| `GET /v1/activities/{id}` | built |  |
| `PATCH /v1/activities/{id}` | built |  |
| `POST /v1/activities` | planned | backup.run, backup.check, backup.restore, backup.sync, backup.verify, db.update, reclaim.plan, reclaim.apply |
| `GET /v1/activities?watch=true` | built | config.source.event.list |

### agents

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/agents` | planned | agent.list |
| `GET /v1/agents/{id}` | planned | agent.detail |
| `GET /v1/agents/{id}/hooks` | planned | agent_hook.list |
| `PATCH /v1/agents/{id}/hooks/{hook}` | planned | agent_hook.approve |

### alerts

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/alerts` | built |  |
| `POST /v1/alerts` | built |  |
| `PATCH /v1/alerts` | built |  |
| `GET /v1/alerts/{id}` | built |  |
| `PATCH /v1/alerts/{id}` | built |  |
| `GET /v1/alerts?watch=true` | built | disk.guard.config.upsert, security.scan, system.refusal_detail |

### approvals

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/approvals` | built |  |
| `PATCH /v1/approvals` | built |  |
| `GET /v1/approvals/{id}` | built |  |
| `PATCH /v1/approvals/{id}` | built |  |

### areas

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/areas` | built |  |
| `POST /v1/areas` | built |  |
| `PATCH /v1/areas` | built |  |
| `GET /v1/areas/{id}` | built |  |
| `PATCH /v1/areas/{id}` | built |  |
| `DELETE /v1/areas/{id}` | built |  |

### automations

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/automations` | built |  |
| `POST /v1/automations` | built |  |
| `PATCH /v1/automations` | built |  |
| `GET /v1/automations/{id}` | built |  |
| `PATCH /v1/automations/{id}` | built |  |
| `DELETE /v1/automations/{id}` | built |  |
| `POST /v1/automations/{id}/run` | planned | schedule.create |

### backups

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/backups` | built |  |
| `GET /v1/backups/{id}` | built |  |
| `POST /v1/backups/{id}/restore` | built |  |
| `POST /v1/backups/{id}/run` | built |  |
| `GET /v1/backups/{id}/runs` | built |  |

### certs

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/certs` | built |  |
| `POST /v1/certs` | built |  |
| `GET /v1/certs/{id}` | built |  |
| `GET /v1/workloads/{id}/certs` | planned | system.certs.list, pki.list |
| `POST /v1/workloads/{id}/certs` | planned | pki.create |

### ci-runners

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/ci-runners` | built |  |
| `PUT /v1/ci-runners` | built |  |
| `GET /v1/ci-runners/{id}` | built |  |
| `DELETE /v1/ci-runners/{id}` | built |  |
| `POST /v1/ci-runners/{id}/migrate` | built |  |

### dev

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/dev` | built |  |
| `PATCH /v1/dev` | built |  |

### devices

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/devices` | built |  |
| `PATCH /v1/devices` | built |  |
| `GET /v1/devices/{id}` | built |  |
| `PATCH /v1/devices/{id}` | built |  |

### disk-guard

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/disk-guard` | built |  |
| `PUT /v1/disk-guard` | built |  |

### hardening-policies

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/hardening-policies` | built |  |
| `PUT /v1/hardening-policies` | built |  |
| `GET /v1/hardening-policies/{id}` | built |  |
| `DELETE /v1/hardening-policies/{id}` | built |  |

### instances

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/instances` | built |  |
| `POST /v1/instances` | built |  |
| `PATCH /v1/instances` | built |  |
| `GET /v1/instances/{id}` | built |  |
| `PATCH /v1/instances/{id}` | built |  |
| `DELETE /v1/instances/{id}` | built |  |

### meshes

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/meshes` | built |  |
| `POST /v1/meshes` | built |  |
| `PATCH /v1/meshes` | built |  |
| `GET /v1/meshes/{id}` | built |  |
| `PATCH /v1/meshes/{id}` | built |  |
| `DELETE /v1/meshes/{id}` | built |  |
| `GET /v1/meshes/{id}/grants` | built |  |
| `POST /v1/meshes/{id}/invite` | built |  |

### models

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/models` | built |  |
| `POST /v1/models` | built |  |
| `PATCH /v1/models` | built |  |
| `GET /v1/models/{id}` | built |  |
| `PATCH /v1/models/{id}` | built |  |
| `DELETE /v1/models/{id}` | built |  |

### mounts

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/mounts` | built |  |
| `POST /v1/mounts` | built |  |
| `PATCH /v1/mounts` | built |  |
| `GET /v1/mounts/{id}` | built |  |
| `PATCH /v1/mounts/{id}` | built |  |
| `DELETE /v1/mounts/{id}` | built |  |
| `POST /v1/mounts/{id}/remount` | built |  |

### networks

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/networks` | built |  |
| `POST /v1/networks` | built |  |
| `PATCH /v1/networks` | built |  |
| `GET /v1/networks/{id}` | built |  |
| `PATCH /v1/networks/{id}` | built |  |
| `DELETE /v1/networks/{id}` | built |  |

### openapi

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/openapi.json` | built |  |

### plugins

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/plugins` | built | plugin.list, plugin.update.pin.list |
| `POST /v1/plugins` | built | plugin.create |
| `PATCH /v1/plugins` | built |  |
| `GET /v1/plugins/{id}` | built | plugin.detail |
| `PATCH /v1/plugins/{id}` | built | plugin.update, plugin.update.pin.set, plugin.update.pin.clear |
| `DELETE /v1/plugins/{id}` | built | plugin.delete |
| `GET /v1/plugins/{id}/files` | built | plugin.file_fetch, plugin.serve_asset |
| `POST /v1/plugins/{id}/updates` | built |  |
| `GET /v1/plugins/{id}/data` | planned | plugin.data.list, plugin.data.detail |
| `POST /v1/plugins/{id}/data` | planned | plugin.data.create |
| `PATCH /v1/plugins/{id}/data/{key}` | planned | plugin.data.update |
| `DELETE /v1/plugins/{id}/data/{key}` | planned | plugin.data.delete |

### profiles

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/profiles` | built | namespace.list |
| `POST /v1/profiles` | built | namespace.create |
| `PATCH /v1/profiles` | built |  |
| `GET /v1/profiles/{id}` | built | namespace.detail |
| `PATCH /v1/profiles/{id}` | built |  |
| `DELETE /v1/profiles/{id}` | built | namespace.delete |

### releases

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/releases` | built |  |
| `PATCH /v1/releases` | built |  |
| `GET /v1/releases/{id}` | built |  |
| `PATCH /v1/releases/{id}` | built |  |

### rollouts

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/workloads/{id}/rollouts` | planned | rollout.list, rollout.detail |
| `PATCH /v1/workloads/{id}/rollouts/{rollout}` | planned | rollout.control |
| `GET /v1/rollouts?watch=true` | planned | /api/subscribe/fleet-update |

### routes

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/routes` | built |  |
| `POST /v1/routes` | built |  |
| `PATCH /v1/routes` | built |  |
| `GET /v1/routes/{id}` | built |  |
| `PATCH /v1/routes/{id}` | built |  |
| `DELETE /v1/routes/{id}` | built |  |
| `GET /v1/routes?watch=true` | built |  |

### rules

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/rules` | built |  |
| `POST /v1/rules` | built |  |
| `PATCH /v1/rules` | built |  |
| `GET /v1/rules/{id}` | built |  |
| `PATCH /v1/rules/{id}` | built |  |
| `DELETE /v1/rules/{id}` | built |  |

### schemas

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/schemas` | planned | schema.list |
| `GET /v1/schemas/{id}` | planned | schema.detail |
| `POST /v1/schemas` | planned | schema.create |
| `DELETE /v1/schemas/{id}` | planned | schema.delete |

### secret-holders

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/secret-holders` | built |  |
| `POST /v1/secret-holders` | built |  |
| `GET /v1/secret-holders/{id}` | built |  |
| `DELETE /v1/secret-holders/{id}` | built |  |

### secrets

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/secrets` | built |  |
| `POST /v1/secrets` | built |  |
| `PUT /v1/secrets` | built |  |
| `PATCH /v1/secrets` | built |  |
| `GET /v1/secrets/{id}` | built |  |
| `PATCH /v1/secrets/{id}` | built |  |
| `DELETE /v1/secrets/{id}` | built |  |
| `POST /v1/secrets/{id}/reveals` | built |  |

### sessions

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `POST /v1/sessions` | built |  |
| `PATCH /v1/sessions` | built | namespace.use |
| `GET /v1/sessions/{id}` | built |  |
| `PATCH /v1/sessions/{id}` | built |  |
| `DELETE /v1/sessions/{id}` | built |  |
| `POST /v1/sessions/{id}/password` | built |  |
| `POST /v1/sessions/{id}/second_factor` | built |  |
| `POST /v1/sessions/{id}/step_up` | built |  |

### settings

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/settings` | built |  |
| `PATCH /v1/settings` | built |  |
| `POST /v1/settings/config-repo/apply` | planned | config.source.apply |
| `POST /v1/settings/config-repo/diff` | planned | config.source.diff |
| `POST /v1/settings/config-repo/propose` | planned | config.source.propose |
| `POST /v1/settings/config-repo/pull` | planned | config.source.pull |
| `POST /v1/settings/config-repo/sync` | planned | config.source.sync |
| `POST /v1/settings/validate` | planned | config.lint |
| `GET /v1/settings/config-objects` | planned | config.source.object.list |
| `GET /v1/settings/rollout-policies/{id}` | planned | rollout.policy.detail |
| `PATCH /v1/settings/rollout-policies/{id}` | planned | rollout.policy.apply |
| `DELETE /v1/settings/rollout-policies/{id}` | planned | rollout.policy.retire |
| `GET /v1/settings/signers` | planned | config.source.signer.list |
| `PATCH /v1/settings/signers/{id}` | planned | config.source.signer.upsert |
| `DELETE /v1/settings/signers/{id}` | planned | config.source.signer.delete |

### shares

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/shares` | built |  |
| `POST /v1/shares` | built |  |
| `PATCH /v1/shares` | built |  |
| `GET /v1/shares/{id}` | built |  |
| `PATCH /v1/shares/{id}` | built |  |
| `DELETE /v1/shares/{id}` | built |  |
| `POST /v1/shares/{id}/lock` | planned | storage.lock |
| `POST /v1/shares/{id}/unlock` | planned | storage.unlock, storage.lock.reset |
| `POST /v1/shares/{id}/enforce` | planned | storage.quota.enforce |
| `GET /v1/shares/{id}/files` | planned | files.list, files.tree, files.read, files.stat, files.search |

### signup

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/signup` | built |  |

### specs

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/specs` | planned | spec.list |
| `POST /v1/specs` | planned | spec.create |
| `PATCH /v1/specs/{id}` | planned | spec.update |
| `DELETE /v1/specs/{id}` | planned | spec.delete |
| `GET /v1/specs/{id}/graphql` | planned | spec.detail |

### storage

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/storage` | built |  |
| `GET /v1/storage/{id}` | built |  |

### systems

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/systems` | built |  |
| `POST /v1/systems` | built |  |
| `PATCH /v1/systems` | built |  |
| `GET /v1/systems/{id}` | built |  |
| `PATCH /v1/systems/{id}` | built |  |
| `DELETE /v1/systems/{id}` | built |  |
| `POST /v1/systems/{id}/accept` | built |  |
| `POST /v1/systems/{id}/arm` | built |  |
| `POST /v1/systems/{id}/cancel_offer` | built |  |
| `POST /v1/systems/{id}/cron` | built |  |
| `POST /v1/systems/{id}/crontab` | built |  |
| `GET /v1/systems/{id}/discovered` | built |  |
| `POST /v1/systems/{id}/forget` | built |  |
| `POST /v1/systems/{id}/forget_asleep` | built |  |
| `POST /v1/systems/{id}/grant` | built |  |
| `POST /v1/systems/{id}/init` | built |  |
| `POST /v1/systems/{id}/join_token` | built |  |
| `POST /v1/systems/{id}/migrate-runtime` | built |  |
| `GET /v1/systems/{id}/offers` | built |  |
| `POST /v1/systems/{id}/pin` | built |  |
| `GET /v1/systems/{id}/power` | built |  |
| `POST /v1/systems/{id}/recover` | built |  |
| `POST /v1/systems/{id}/rejoin` | built |  |
| `POST /v1/systems/{id}/release` | built |  |
| `POST /v1/systems/{id}/repair` | built | disk.cleanup (kind `disk_cleanup`), disk.logs.repair (kind `log_repair`) |
| `POST /v1/systems/{id}/repin` | built |  |
| `POST /v1/systems/{id}/require_bound` | built |  |
| `POST /v1/systems/{id}/restart` | built |  |
| `POST /v1/systems/{id}/revoke` | built |  |
| `POST /v1/systems/{id}/roll` | built |  |
| `GET /v1/systems/{id}/roster` | built |  |
| `POST /v1/systems/{id}/rotate_ca` | built |  |
| `POST /v1/systems/{id}/rotate_identity` | built |  |
| `POST /v1/systems/{id}/run_schedule` | built |  |
| `GET /v1/systems/{id}/schedules` | built |  |
| `POST /v1/systems/{id}/sleep` | built |  |
| `GET /v1/systems/{id}/status` | built |  |
| `POST /v1/systems/{id}/unpin` | built |  |
| `POST /v1/systems/{id}/update` | built |  |
| `POST /v1/systems/{id}/wake` | built |  |

### titles

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/titles` | built |  |
| `POST /v1/titles` | built |  |
| `PATCH /v1/titles` | built |  |
| `GET /v1/titles/{id}` | built |  |
| `PATCH /v1/titles/{id}` | built |  |
| `DELETE /v1/titles/{id}` | built |  |
| `POST /v1/titles/{id}/scan` | planned | media.library.scan |
| `POST /v1/titles/{id}/dedupe` | planned | media.library.dedupe |
| `POST /v1/titles/{id}/renumber` | planned | media.series.renumber |

### topology

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/topology` | built |  |
| `GET /v1/topology/{id}` | built |  |

### tunnels

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/tunnels` | planned | tunnel.list |
| `PATCH /v1/tunnels/{id}` | planned | tunnel.apply |
| `PATCH /v1/routes/{id}/port-aliases` | planned | tunnel.port_alias_set |

### ups

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/ups` | planned | ups.state, ups.config |
| `PATCH /v1/ups` | planned | ups.configure |

### users

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/users` | built |  |
| `POST /v1/users` | built |  |
| `PATCH /v1/users` | built |  |
| `GET /v1/users/{id}` | built |  |
| `PATCH /v1/users/{id}` | built |  |
| `DELETE /v1/users/{id}` | built |  |
| `POST /v1/users/{id}/bootstrap` | built |  |
| `POST /v1/users/{id}/credentials` | built |  |
| `GET /v1/users/{id}/passkeys` | built |  |
| `POST /v1/users/{id}/passkeys` | built |  |
| `POST /v1/users/{id}/password` | built |  |
| `POST /v1/users/{id}/recovery_codes` | built |  |
| `POST /v1/users/{id}/second_factor` | built |  |
| `POST /v1/users/{id}/tokens` | built |  |
| `GET /v1/users/{id}/credentials` | planned | account.credential.overview |
| `POST /v1/users/{id}/credentials/{credential}/reveal` | planned | account.credential.reveal |
| `POST /v1/users/{id}/credentials/{credential}/rotate` | planned | account.credential.rotate |

### views

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/views` | built |  |

### vpn-sessions

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `POST /v1/vpn-sessions` | planned | vpn.session |
| `POST /v1/vpn-sessions/{id}/port-forward` | planned | vpn.port_forward |

### workloads

| Endpoint | CutoverStatus | Absorbs |
|---|---|---|
| `GET /v1/workloads` | built |  |
| `GET /v1/workloads/{id}` | built |  |
| `POST /v1/workloads/{id}/devices` | built |  |
| `POST /v1/workloads/{id}/exec` | built | guest.exec, container.create |
| `POST /v1/workloads/{id}/files` | built | guest.write_file |
| `POST /v1/workloads/{id}/harden` | built |  |
| `GET /v1/workloads/{id}/logs` | built | container.detail |
| `POST /v1/workloads/{id}/packages` | built |  |
| `POST /v1/workloads/{id}/reconcile` | built | container.update |
| `GET /v1/workloads?watch=true` | built |  |
| `POST /v1/workloads` | planned | service.create |
| `PATCH /v1/workloads/{id}` | planned | service.update, system.update.pin.set, system.update.pin.clear, system.power.forget_asleep, lxc.dev_passthrough |
| `DELETE /v1/workloads/{id}` | planned | service.instance.delete, system.mesh.delete |
| `POST /v1/workloads/{id}/wake` | planned | system.power.wake |
| `POST /v1/workloads/{id}/sleep` | planned | system.power.sleep |
| `POST /v1/workloads/{id}/arm-wol` | planned | system.power.arm |
| `POST /v1/workloads/{id}/repair-privilege` | planned | identity.privilege.repair |
| `POST /v1/workloads/{id}/update` | planned | quick.update.apply, quick.update.skip |
| `GET /v1/workloads/{id}/cron` | planned | system.cron.list |
| `PATCH /v1/workloads/{id}/cron` | planned | system.cron.update, system.cron.diff |
| `POST /v1/workloads/{id}/units/{unit}/restart` | planned | system.service.restart |

## Blockers

Kept because deleting them breaks startup, mesh join or self-update.

| Tool | Breaks | Replaced by |
|---|---|---|
| `/api/v1/{name}` | CLI transport to the daemon | CLI generated over `/v1` |
| `system.install` | package postinst | `workloads/{id}` install action |
| `system.uninstall` | binary swap during self-update | `workloads/{id}` uninstall action |
| `system.join` | mesh join | `workloads` create (join) |
| `system.list` | roster sync over mesh exec | `workloads.list` |
| `system.update` | self-update; peer probe | `workloads/{id}/update` |
| `system.serve_release` | release relay for peers without a GitHub token | `plugins/{id}/files` |
| `system.mesh.update` | promotion handshake | `workloads.patch` (mesh trust) |
| `system.mesh.tier.update` | secure-tier promotion/demotion | `workloads.patch` (tier) |
| `plugin.list` | self-update per member | `plugins.list` |
| `plugin.update` | self-update per member | `plugins.patch` (`version`) |
| `GET /v1/meshes` | built |  |
| `POST /v1/meshes` | built |  |
| `PATCH /v1/meshes` | built |  |
| `GET /v1/meshes/{id}` | built |  |
| `PATCH /v1/meshes/{id}` | built |  |
| `DELETE /v1/meshes/{id}` | built |  |
| `GET /v1/meshes/{id}/grants` | built |  |
| `POST /v1/meshes/{id}/invite` | built |  |
| `GET /v1/signup` | built |  |
