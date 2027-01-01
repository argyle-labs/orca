# Removed legacy routes

Generated from [legacy-openapi.json](legacy-openapi.json) and [README.md](README.md) by `orca docs generate`. Do not edit by hand.

| Tool | Legacy route | Now |
|---|---|---|
| `/api/auth/native/token` | `POST /api/auth/native/token` | — |
| `/api/auth/web/change_password` | `POST /api/auth/web/change_password` | — |
| `/api/auth/web/me` | `GET /api/auth/web/me` | — |
| `/api/auth/web/signin` | `POST /api/auth/web/signin` | — |
| `/api/auth/web/signout` | `POST /api/auth/web/signout` | — |
| `/api/auth/web/signup` | `POST /api/auth/web/signup` | — |
| `/api/auth/web/signup_status` | `GET /api/auth/web/signup_status` | — |
| `/api/auth/web/signup_status` | `POST /api/auth/web/signup_status` | — |
| `/api/discovery` | `GET /api/discovery` | — |
| `/api/subscribe/fleet-update` | `GET /api/subscribe/fleet-update` | `GET /v1/rollouts?watch=true` (planned) |
| `/api/subscribe/systems` | `GET /api/subscribe/systems` | — |
| `account.create` | `POST /api/v1/account.create` | `POST /v1/accounts` (built) |
| `account.credential.overview` | `POST /api/v1/account.credential.overview` | `GET /v1/users/{id}/credentials` (planned) |
| `account.credential.reveal` | `POST /api/v1/account.credential.reveal` | `POST /v1/users/{id}/credentials/{credential}/reveal` (planned) |
| `account.credential.rotate` | `POST /api/v1/account.credential.rotate` | `POST /v1/users/{id}/credentials/{credential}/rotate` (planned) |
| `account.delete` | `POST /api/v1/account.delete` | `DELETE /v1/accounts/{id}` (built) |
| `account.detail` | `POST /api/v1/account.detail` | `GET /v1/accounts/{id}` (built) |
| `account.holder.create` | `POST /api/v1/account.holder.create` | `POST /v1/accounts/{id}/holders` (built) |
| `account.holder.delete` | `POST /api/v1/account.holder.delete` | `DELETE /v1/accounts/{id}/holders/{holder}` (planned) |
| `account.holder.list` | `POST /api/v1/account.holder.list` | `GET /v1/accounts/{id}/holders` (built) |
| `account.list` | `POST /api/v1/account.list` | `GET /v1/accounts` (built) |
| `account.overview` | `POST /api/v1/account.overview` | — |
| `account.recover` | `POST /api/v1/account.recover` | `POST /v1/accounts/{id}/recover` (built) |
| `account.rotate` | `POST /api/v1/account.rotate` | `POST /v1/accounts/{id}/rotate` (built) |
| `account.rotation.list` | `POST /api/v1/account.rotation.list` | `GET /v1/accounts/{id}/rotations` (built) |
| `account.update` | `POST /api/v1/account.update` | `PATCH /v1/accounts/{id}` (built) |
| `account.verify` | `POST /api/v1/account.verify` | `POST /v1/accounts/{id}/verify` (built) |
| `acquire.overview` | `POST /api/v1/acquire.overview` | — |
| `action.plan` | `POST /api/v1/action.plan` | — |
| `agent.detail` | `POST /api/v1/agent.detail` | `GET /v1/agents/{id}` (planned) |
| `agent.list` | `POST /api/v1/agent.list` | `GET /v1/agents` (planned) |
| `agent_hook.approve` | `POST /api/v1/agent_hook.approve` | `PATCH /v1/agents/{id}/hooks/{hook}` (planned) |
| `agent_hook.list` | `POST /api/v1/agent_hook.list` | `GET /v1/agents/{id}/hooks` (planned) |
| `auth.trusted_proxies.detail` | `POST /api/v1/auth.trusted_proxies.detail` | — |
| `auth.trusted_proxies.update` | `POST /api/v1/auth.trusted_proxies.update` | — |
| `backup.check` | `POST /api/v1/backup.check` | `POST /v1/activities` (planned) |
| `backup.detail` | `POST /api/v1/backup.detail` | — |
| `backup.list` | `POST /api/v1/backup.list` | — |
| `backup.overview` | `POST /api/v1/backup.overview` | — |
| `backup.restore` | `POST /api/v1/backup.restore` | `POST /v1/activities` (planned) |
| `backup.run` | `POST /api/v1/backup.run` | `POST /v1/activities` (planned) |
| `backup.sync` | `POST /api/v1/backup.sync` | `POST /v1/activities` (planned) |
| `backup.verify` | `POST /api/v1/backup.verify` | `POST /v1/activities` (planned) |
| `change.overview` | `POST /api/v1/change.overview` | — |
| `ci.runner.env.set` | `POST /api/v1/ci.runner.env.set` | — |
| `config.delete` | `POST /api/v1/config.delete` | — |
| `config.detail` | `POST /api/v1/config.detail` | — |
| `config.lint` | `POST /api/v1/config.lint` | `POST /v1/settings/validate` (planned) |
| `config.list` | `POST /api/v1/config.list` | — |
| `config.source.apply` | `POST /api/v1/config.source.apply` | `POST /v1/settings/config-repo/apply` (planned) |
| `config.source.diff` | `POST /api/v1/config.source.diff` | `POST /v1/settings/config-repo/diff` (planned) |
| `config.source.event.list` | `POST /api/v1/config.source.event.list` | `GET /v1/activities?watch=true` (planned) |
| `config.source.object.list` | `POST /api/v1/config.source.object.list` | `GET /v1/settings/config-objects` (planned) |
| `config.source.propose` | `POST /api/v1/config.source.propose` | `POST /v1/settings/config-repo/propose` (planned) |
| `config.source.pull` | `POST /api/v1/config.source.pull` | `POST /v1/settings/config-repo/pull` (planned) |
| `config.source.signer.delete` | `POST /api/v1/config.source.signer.delete` | `DELETE /v1/settings/signers/{id}` (planned) |
| `config.source.signer.list` | `POST /api/v1/config.source.signer.list` | `GET /v1/settings/signers` (planned) |
| `config.source.signer.upsert` | `POST /api/v1/config.source.signer.upsert` | `PATCH /v1/settings/signers/{id}` (planned) |
| `config.source.status` | `POST /api/v1/config.source.status` | — |
| `config.source.sync` | `POST /api/v1/config.source.sync` | `POST /v1/settings/config-repo/sync` (planned) |
| `config.upsert` | `POST /api/v1/config.upsert` | — |
| `container.create` | `POST /api/v1/container.create` | `POST /v1/workloads/{id}/exec` (built) |
| `container.detail` | `POST /api/v1/container.detail` | `GET /v1/workloads/{id}/logs` (built) |
| `container.list` | `POST /api/v1/container.list` | — |
| `container.update` | `POST /api/v1/container.update` | `POST /v1/workloads/{id}/reconcile` (built) |
| `db.detail` | `POST /api/v1/db.detail` | — |
| `db.update` | `POST /api/v1/db.update` | `POST /v1/activities` (planned) |
| `deploy.list` | `POST /api/v1/deploy.list` | — |
| `disk.cleanup` | `POST /api/v1/disk.cleanup` | `POST /v1/systems/{id}/repair` (built) |
| `disk.guard.config.upsert` | `POST /api/v1/disk.guard.config.upsert` | `GET /v1/alerts?watch=true` (planned) |
| `disk.logs.repair` | `POST /api/v1/disk.logs.repair` | `POST /v1/systems/{id}/repair` (built) |
| `files.delete` | `POST /api/v1/files.delete` | — |
| `files.list` | `POST /api/v1/files.list` | `GET /v1/shares/{id}/files` (planned) |
| `files.read` | `POST /api/v1/files.read` | `GET /v1/shares/{id}/files` (planned) |
| `files.search` | `POST /api/v1/files.search` | `GET /v1/shares/{id}/files` (planned) |
| `files.stat` | `POST /api/v1/files.stat` | `GET /v1/shares/{id}/files` (planned) |
| `files.tree` | `POST /api/v1/files.tree` | `GET /v1/shares/{id}/files` (planned) |
| `files.update` | `POST /api/v1/files.update` | — |
| `guest.exec` | `POST /api/v1/guest.exec` | `POST /v1/workloads/{id}/exec` (built) |
| `guest.read_packages` | `POST /api/v1/guest.read_packages` | — |
| `guest.write_file` | `POST /api/v1/guest.write_file` | `POST /v1/workloads/{id}/files` (built) |
| `home.view` | `POST /api/v1/home.view` | — |
| `host.inventory` | `POST /api/v1/host.inventory` | — |
| `host.usage` | `POST /api/v1/host.usage` | — |
| `identity.privilege.repair` | `POST /api/v1/identity.privilege.repair` | `POST /v1/workloads/{id}/repair-privilege` (planned) |
| `lxc.dev_passthrough` | `POST /api/v1/lxc.dev_passthrough` | `PATCH /v1/workloads/{id}` (planned) |
| `media.detail` | `POST /api/v1/media.detail` | — |
| `media.library.dedupe` | `POST /api/v1/media.library.dedupe` | `POST /v1/titles/{id}/dedupe` (planned) |
| `media.library.scan` | `POST /api/v1/media.library.scan` | `POST /v1/titles/{id}/scan` (planned) |
| `media.library.status` | `POST /api/v1/media.library.status` | — |
| `media.list` | `POST /api/v1/media.list` | — |
| `media.overview` | `POST /api/v1/media.overview` | — |
| `media.series.renumber` | `POST /api/v1/media.series.renumber` | `POST /v1/titles/{id}/renumber` (planned) |
| `namespace.create` | `POST /api/v1/namespace.create` | `POST /v1/profiles` (built) |
| `namespace.delete` | `POST /api/v1/namespace.delete` | `DELETE /v1/profiles/{id}` (built) |
| `namespace.detail` | `POST /api/v1/namespace.detail` | `GET /v1/profiles/{id}` (built) |
| `namespace.list` | `POST /api/v1/namespace.list` | `GET /v1/profiles` (built) |
| `namespace.use` | `POST /api/v1/namespace.use` | `PATCH /v1/sessions` (built) |
| `nav.search` | `POST /api/v1/nav.search` | — |
| `nav.view` | `POST /api/v1/nav.view` | — |
| `notify.create` | `POST /api/v1/notify.create` | — |
| `notify.overview` | `POST /api/v1/notify.overview` | — |
| `notify.update` | `POST /api/v1/notify.update` | — |
| `pki.create` | `POST /api/v1/pki.create` | `POST /v1/workloads/{id}/certs` (planned) |
| `pki.list` | `POST /api/v1/pki.list` | `GET /v1/workloads/{id}/certs` (planned) |
| `plugin.create` | `POST /api/v1/plugin.create` | `POST /v1/plugins` (built) |
| `plugin.data.create` | `POST /api/v1/plugin.data.create` | `POST /v1/plugins/{id}/data` (built) |
| `plugin.data.delete` | `POST /api/v1/plugin.data.delete` | `DELETE /v1/plugins/{id}/data/{key}` (planned) |
| `plugin.data.detail` | `POST /api/v1/plugin.data.detail` | `GET /v1/plugins/{id}/data` (built) |
| `plugin.data.list` | `POST /api/v1/plugin.data.list` | `GET /v1/plugins/{id}/data` (built) |
| `plugin.data.update` | `POST /api/v1/plugin.data.update` | `PATCH /v1/plugins/{id}/data/{key}` (planned) |
| `plugin.delete` | `POST /api/v1/plugin.delete` | `DELETE /v1/plugins/{id}` (built) |
| `plugin.detail` | `POST /api/v1/plugin.detail` | `GET /v1/plugins/{id}` (built) |
| `plugin.file_fetch` | `POST /api/v1/plugin.file_fetch` | `GET /v1/plugins/{id}/files/{path}` (planned) |
| `plugin.list` | `POST /api/v1/plugin.list` | `GET /v1/plugins` (built) |
| `plugin.overview` | `POST /api/v1/plugin.overview` | — |
| `plugin.serve_asset` | `POST /api/v1/plugin.serve_asset` | `GET /v1/plugins/{id}/files/{path}` (planned) |
| `plugin.update` | `POST /api/v1/plugin.update` | `PATCH /v1/plugins/{id}` (built) |
| `plugin.update.pin.clear` | `POST /api/v1/plugin.update.pin.clear` | `PATCH /v1/plugins/{id}` (built) |
| `plugin.update.pin.list` | `POST /api/v1/plugin.update.pin.list` | `GET /v1/plugins` (built) |
| `plugin.update.pin.set` | `POST /api/v1/plugin.update.pin.set` | `PATCH /v1/plugins/{id}` (built) |
| `plugin.view` | `POST /api/v1/plugin.view` | — |
| `quick.update.apply` | `POST /api/v1/quick.update.apply` | `POST /v1/workloads/{id}/update` (planned) |
| `quick.update.skip` | `POST /api/v1/quick.update.skip` | `POST /v1/workloads/{id}/update` (planned) |
| `quick.view` | `POST /api/v1/quick.view` | — |
| `reclaim.apply` | `POST /api/v1/reclaim.apply` | `POST /v1/activities` (planned) |
| `reclaim.monitor` | `POST /api/v1/reclaim.monitor` | — |
| `reclaim.plan` | `POST /api/v1/reclaim.plan` | `POST /v1/activities` (planned) |
| `reclaim.policy.show` | `POST /api/v1/reclaim.policy.show` | — |
| `reclaim.policy.upsert` | `POST /api/v1/reclaim.policy.upsert` | — |
| `release.promote` | `POST /api/v1/release.promote` | — |
| `rollout.control` | `POST /api/v1/rollout.control` | `PATCH /v1/workloads/{id}/rollouts/{rollout}` (planned) |
| `rollout.detail` | `POST /api/v1/rollout.detail` | `GET /v1/workloads/{id}/rollouts` (planned) |
| `rollout.list` | `POST /api/v1/rollout.list` | `GET /v1/workloads/{id}/rollouts` (planned) |
| `rollout.overview` | `POST /api/v1/rollout.overview` | — |
| `rollout.policy.apply` | `POST /api/v1/rollout.policy.apply` | `PATCH /v1/settings/rollout-policies/{id}` (planned) |
| `rollout.policy.detail` | `POST /api/v1/rollout.policy.detail` | `GET /v1/settings/rollout-policies/{id}` (planned) |
| `rollout.policy.retire` | `POST /api/v1/rollout.policy.retire` | `DELETE /v1/settings/rollout-policies/{id}` (planned) |
| `schedule.create` | `POST /api/v1/schedule.create` | `POST /v1/automations/{id}/run` (planned) |
| `schedule.detail` | `POST /api/v1/schedule.detail` | — |
| `schedule.list` | `POST /api/v1/schedule.list` | — |
| `schedule.owner.list` | `POST /api/v1/schedule.owner.list` | — |
| `schema.create` | `POST /api/v1/schema.create` | `POST /v1/schemas` (planned) |
| `schema.delete` | `POST /api/v1/schema.delete` | `DELETE /v1/schemas/{id}` (planned) |
| `schema.detail` | `POST /api/v1/schema.detail` | `GET /v1/schemas/{id}` (planned) |
| `schema.list` | `POST /api/v1/schema.list` | `GET /v1/schemas` (planned) |
| `secret.overview` | `POST /api/v1/secret.overview` | — |
| `security.scan` | `POST /api/v1/security.scan` | `GET /v1/alerts?watch=true` (planned) |
| `service.create` | `POST /api/v1/service.create` | `POST /v1/workloads` (planned) |
| `service.detail` | `POST /api/v1/service.detail` | — |
| `service.health` | `POST /api/v1/service.health` | — |
| `service.instance.create` | `POST /api/v1/service.instance.create` | — |
| `service.instance.delete` | `POST /api/v1/service.instance.delete` | `DELETE /v1/workloads/{id}` (planned) |
| `service.instance.detail` | `POST /api/v1/service.instance.detail` | — |
| `service.instance.endpoint.create` | `POST /api/v1/service.instance.endpoint.create` | — |
| `service.instance.endpoint.delete` | `POST /api/v1/service.instance.endpoint.delete` | — |
| `service.instance.endpoint.list` | `POST /api/v1/service.instance.endpoint.list` | — |
| `service.instance.endpoint.update` | `POST /api/v1/service.instance.endpoint.update` | — |
| `service.instance.list` | `POST /api/v1/service.instance.list` | — |
| `service.instance.update` | `POST /api/v1/service.instance.update` | — |
| `service.list` | `POST /api/v1/service.list` | — |
| `service.overview` | `POST /api/v1/service.overview` | — |
| `service.update` | `POST /api/v1/service.update` | `PATCH /v1/workloads/{id}` (planned) |
| `service.view` | `POST /api/v1/service.view` | — |
| `spec.create` | `POST /api/v1/spec.create` | `POST /v1/specs` (planned) |
| `spec.delete` | `POST /api/v1/spec.delete` | `DELETE /v1/specs/{id}` (planned) |
| `spec.detail` | `POST /api/v1/spec.detail` | `GET /v1/specs/{id}/graphql` (planned) |
| `spec.list` | `POST /api/v1/spec.list` | `GET /v1/specs` (planned) |
| `spec.update` | `POST /api/v1/spec.update` | `PATCH /v1/specs/{id}` (planned) |
| `storage.detail` | `POST /api/v1/storage.detail` | — |
| `storage.disk.overview` | `POST /api/v1/storage.disk.overview` | — |
| `storage.export.delete` | `POST /api/v1/storage.export.delete` | — |
| `storage.export.update` | `POST /api/v1/storage.export.update` | — |
| `storage.exports` | `POST /api/v1/storage.exports` | — |
| `storage.list` | `POST /api/v1/storage.list` | — |
| `storage.lock` | `POST /api/v1/storage.lock` | `POST /v1/shares/{id}/lock` (planned) |
| `storage.lock.list` | `POST /api/v1/storage.lock.list` | — |
| `storage.lock.reset` | `POST /api/v1/storage.lock.reset` | `POST /v1/shares/{id}/unlock` (planned) |
| `storage.mount.create` | `POST /api/v1/storage.mount.create` | — |
| `storage.mount.delete` | `POST /api/v1/storage.mount.delete` | — |
| `storage.mount.detail` | `POST /api/v1/storage.mount.detail` | — |
| `storage.mount.list` | `POST /api/v1/storage.mount.list` | — |
| `storage.mount.overview` | `POST /api/v1/storage.mount.overview` | — |
| `storage.mount.update` | `POST /api/v1/storage.mount.update` | — |
| `storage.mount.view` | `POST /api/v1/storage.mount.view` | — |
| `storage.overview` | `POST /api/v1/storage.overview` | — |
| `storage.quota.config.upsert` | `POST /api/v1/storage.quota.config.upsert` | — |
| `storage.quota.enforce` | `POST /api/v1/storage.quota.enforce` | `POST /v1/shares/{id}/enforce` (planned) |
| `storage.quota.list` | `POST /api/v1/storage.quota.list` | — |
| `storage.replication.create` | `POST /api/v1/storage.replication.create` | — |
| `storage.replication.delete` | `POST /api/v1/storage.replication.delete` | — |
| `storage.replication.detail` | `POST /api/v1/storage.replication.detail` | — |
| `storage.replication.list` | `POST /api/v1/storage.replication.list` | — |
| `storage.replication.overview` | `POST /api/v1/storage.replication.overview` | — |
| `storage.replication.reconcile` | `POST /api/v1/storage.replication.reconcile` | — |
| `storage.replication.repair` | `POST /api/v1/storage.replication.repair` | — |
| `storage.replication.update` | `POST /api/v1/storage.replication.update` | — |
| `storage.unlock` | `POST /api/v1/storage.unlock` | `POST /v1/shares/{id}/unlock` (planned) |
| `system.build` | `POST /api/v1/system.build` | — |
| `system.certs.list` | `POST /api/v1/system.certs.list` | `GET /v1/workloads/{id}/certs` (planned) |
| `system.cron.diff` | `POST /api/v1/system.cron.diff` | `PATCH /v1/workloads/{id}/cron` (planned) |
| `system.cron.list` | `POST /api/v1/system.cron.list` | `GET /v1/workloads/{id}/cron` (planned) |
| `system.cron.update` | `POST /api/v1/system.cron.update` | `PATCH /v1/workloads/{id}/cron` (planned) |
| `system.detail` | `POST /api/v1/system.detail` | — |
| `system.disk_usage` | `POST /api/v1/system.disk_usage` | — |
| `system.health` | `POST /api/v1/system.health` | — |
| `system.history` | `POST /api/v1/system.history` | — |
| `system.info.claims.list` | `POST /api/v1/system.info.claims.list` | — |
| `system.info.detail` | `POST /api/v1/system.info.detail` | — |
| `system.install` | `POST /api/v1/system.install` | blocker: `workloads/{id}` install action |
| `system.join` | `POST /api/v1/system.join` | blocker: `workloads` create (join) |
| `system.list` | `POST /api/v1/system.list` | blocker: `workloads.list` |
| `system.mesh.delete` | `POST /api/v1/system.mesh.delete` | `DELETE /v1/workloads/{id}` (planned) |
| `system.mesh.neighbour.list` | `POST /api/v1/system.mesh.neighbour.list` | — |
| `system.mesh.tier.update` | `POST /api/v1/system.mesh.tier.update` | blocker: `workloads.patch` (tier) |
| `system.mesh.update` | `POST /api/v1/system.mesh.update` | blocker: `workloads.patch` (mesh trust) |
| `system.power.arm` | `POST /api/v1/system.power.arm` | `POST /v1/workloads/{id}/arm-wol` (planned) |
| `system.power.config.upsert` | `POST /api/v1/system.power.config.upsert` | — |
| `system.power.forget_asleep` | `POST /api/v1/system.power.forget_asleep` | `PATCH /v1/workloads/{id}` (planned) |
| `system.power.inspect` | `POST /api/v1/system.power.inspect` | — |
| `system.power.sleep` | `POST /api/v1/system.power.sleep` | `POST /v1/workloads/{id}/sleep` (planned) |
| `system.power.status` | `POST /api/v1/system.power.status` | — |
| `system.power.wake` | `POST /api/v1/system.power.wake` | `POST /v1/workloads/{id}/wake` (planned) |
| `system.profile` | `POST /api/v1/system.profile` | — |
| `system.refusal_detail` | `POST /api/v1/system.refusal_detail` | `GET /v1/alerts?watch=true` (planned) |
| `system.remediation.get` | `POST /api/v1/system.remediation.get` | — |
| `system.remediation.set` | `POST /api/v1/system.remediation.set` | — |
| `system.serve_release` | `POST /api/v1/system.serve_release` | blocker: `plugins/{id}/files` |
| `system.service.restart` | `POST /api/v1/system.service.restart` | `POST /v1/workloads/{id}/units/{unit}/restart` (planned) |
| `system.telemetry.list` | `POST /api/v1/system.telemetry.list` | — |
| `system.topology` | `POST /api/v1/system.topology` | — |
| `system.uninstall` | `POST /api/v1/system.uninstall` | blocker: `workloads/{id}` uninstall action |
| `system.update` | `POST /api/v1/system.update` | blocker: `workloads/{id}/update` |
| `system.update.pin.clear` | `POST /api/v1/system.update.pin.clear` | `PATCH /v1/workloads/{id}` (planned) |
| `system.update.pin.list` | `POST /api/v1/system.update.pin.list` | — |
| `system.update.pin.set` | `POST /api/v1/system.update.pin.set` | `PATCH /v1/workloads/{id}` (planned) |
| `system.update.status` | `POST /api/v1/system.update.status` | — |
| `topology.node` | `POST /api/v1/topology.node` | — |
| `topology.view` | `POST /api/v1/topology.view` | — |
| `unit.identity.detail` | `POST /api/v1/unit.identity.detail` | — |
| `unit.identity.list` | `POST /api/v1/unit.identity.list` | — |
| `web.update` | `POST /api/v1/web.update` | — |
| `workload.overview` | `POST /api/v1/workload.overview` | — |
| `workload.view` | `POST /api/v1/workload.view` | — |
| `/signin` | `GET /signin` | — |
| `/signin` | `POST /signin` | — |
