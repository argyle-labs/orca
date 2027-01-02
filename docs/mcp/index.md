# orca MCP reference

Generated from the registered tools by `orca docs generate`. Do not edit by hand.

## Connect

| Transport | How |
|---|---|
| stdio | run `orca mcp-serve`; it serves the local daemon's tool catalog |
| HTTP | `POST /api/mcp` with JSON-RPC 2.0 bodies; `GET /api/mcp/catalog` lists the tools |

## Auth

| Transport | Credential |
|---|---|
| stdio | `ORCA_TOKEN`, else `ORCA_MCP_TOKEN` |
| HTTP | `Authorization: Bearer <token>` or the `orca_session` cookie |

`tools/list` returns only the tools your role may call.

## Names

A resource tool's MCP name replaces `.` with `_`. Each tool maps to the REST
operation in its row; the MCP input is that operation's request body.

## Tools

| Tool | Description | REST |
|---|---|---|
| [`accounts_bulk_patch`](accounts.md) | Plan a PATCH of every accounts a filter matches, then apply the plan by `planId`. | `PATCH /v1/accounts` |
| [`accounts_create`](accounts.md) | Create accounts; `dryRun` returns the plan. | `POST /v1/accounts` |
| [`accounts_delete`](accounts.md) | Delete accounts; `dryRun` returns the plan. | `DELETE /v1/accounts/{id}` |
| [`accounts_get`](accounts.md) | Read accounts. | `GET /v1/accounts/{id}` |
| [`accounts_holders_create`](accounts.md) | Record one of the holders of accounts by `id`. | `POST /v1/accounts/{id}/holders` |
| [`accounts_holders_list`](accounts.md) | List the holders of one of accounts by `id`, paged. | `GET /v1/accounts/{id}/holders` |
| [`accounts_list`](accounts.md) | List accounts: paged, searchable, filterable and sortable. | `GET /v1/accounts` |
| [`accounts_patch`](accounts.md) | Set fields of accounts; `dryRun` returns the plan. | `PATCH /v1/accounts/{id}` |
| [`accounts_recover_create`](accounts.md) | Record one of the recover of accounts by `id`. | `POST /v1/accounts/{id}/recover` |
| [`accounts_rotate_create`](accounts.md) | Record one of the rotate of accounts by `id`. | `POST /v1/accounts/{id}/rotate` |
| [`accounts_rotations_list`](accounts.md) | List the rotations of one of accounts by `id`, paged. | `GET /v1/accounts/{id}/rotations` |
| [`accounts_unbind_create`](accounts.md) | Record one of the unbind of accounts by `id`. | `POST /v1/accounts/{id}/unbind` |
| [`accounts_verify_create`](accounts.md) | Record one of the verify of accounts by `id`. | `POST /v1/accounts/{id}/verify` |
| [`activities_bulk_patch`](activities.md) | Plan a PATCH of every activities a filter matches, then apply the plan by `planId`. | `PATCH /v1/activities` |
| [`activities_get`](activities.md) | Read activities. | `GET /v1/activities/{id}` |
| [`activities_list`](activities.md) | List activities: paged, searchable, filterable and sortable. | `GET /v1/activities` |
| [`activities_patch`](activities.md) | Set fields of activities; `dryRun` returns the plan. | `PATCH /v1/activities/{id}` |
| [`alerts_bulk_patch`](alerts.md) | Plan a PATCH of every alerts a filter matches, then apply the plan by `planId`. | `PATCH /v1/alerts` |
| [`alerts_create`](alerts.md) | Create alerts; `dryRun` returns the plan. | `POST /v1/alerts` |
| [`alerts_get`](alerts.md) | Read alerts. | `GET /v1/alerts/{id}` |
| [`alerts_list`](alerts.md) | List alerts: paged, searchable, filterable and sortable. | `GET /v1/alerts` |
| [`alerts_patch`](alerts.md) | Set fields of alerts; `dryRun` returns the plan. | `PATCH /v1/alerts/{id}` |
| [`approvals_bulk_patch`](approvals.md) | Plan a PATCH of every approvals a filter matches, then apply the plan by `planId`. | `PATCH /v1/approvals` |
| [`approvals_get`](approvals.md) | Read approvals. | `GET /v1/approvals/{id}` |
| [`approvals_list`](approvals.md) | List approvals: paged, searchable, filterable and sortable. | `GET /v1/approvals` |
| [`approvals_patch`](approvals.md) | Set fields of approvals; `dryRun` returns the plan. | `PATCH /v1/approvals/{id}` |
| [`areas_bulk_patch`](areas.md) | Plan a PATCH of every areas a filter matches, then apply the plan by `planId`. | `PATCH /v1/areas` |
| [`areas_create`](areas.md) | Create areas; `dryRun` returns the plan. | `POST /v1/areas` |
| [`areas_delete`](areas.md) | Delete areas; `dryRun` returns the plan. | `DELETE /v1/areas/{id}` |
| [`areas_get`](areas.md) | Read areas. | `GET /v1/areas/{id}` |
| [`areas_list`](areas.md) | List areas: paged, searchable, filterable and sortable. | `GET /v1/areas` |
| [`areas_patch`](areas.md) | Set fields of areas; `dryRun` returns the plan. | `PATCH /v1/areas/{id}` |
| [`automations_bulk_patch`](automations.md) | Plan a PATCH of every automations a filter matches, then apply the plan by `planId`. | `PATCH /v1/automations` |
| [`automations_create`](automations.md) | Create automations; `dryRun` returns the plan. | `POST /v1/automations` |
| [`automations_delete`](automations.md) | Delete automations; `dryRun` returns the plan. | `DELETE /v1/automations/{id}` |
| [`automations_get`](automations.md) | Read automations. | `GET /v1/automations/{id}` |
| [`automations_list`](automations.md) | List automations: paged, searchable, filterable and sortable. | `GET /v1/automations` |
| [`automations_patch`](automations.md) | Set fields of automations; `dryRun` returns the plan. | `PATCH /v1/automations/{id}` |
| [`backups_get`](backups.md) | Read backups. | `GET /v1/backups/{id}` |
| [`backups_list`](backups.md) | List backups: paged, searchable, filterable and sortable. | `GET /v1/backups` |
| [`backups_restore_create`](backups.md) | Record one of the restore of backups by `id`. | `POST /v1/backups/{id}/restore` |
| [`backups_run_create`](backups.md) | Record one of the run of backups by `id`. | `POST /v1/backups/{id}/run` |
| [`backups_runs_list`](backups.md) | List the runs of one of backups by `id`, paged. | `GET /v1/backups/{id}/runs` |
| [`certs_create`](certs.md) | Create certs; `dryRun` returns the plan. | `POST /v1/certs` |
| [`certs_get`](certs.md) | Read certs. | `GET /v1/certs/{id}` |
| [`certs_list`](certs.md) | List certs: paged, searchable, filterable and sortable. | `GET /v1/certs` |
| [`ci-runners_delete`](ci-runners.md) | Delete ci-runners; `dryRun` returns the plan. | `DELETE /v1/ci-runners/{id}` |
| [`ci-runners_get`](ci-runners.md) | Read ci-runners. | `GET /v1/ci-runners/{id}` |
| [`ci-runners_list`](ci-runners.md) | List ci-runners: paged, searchable, filterable and sortable. | `GET /v1/ci-runners` |
| [`ci-runners_migrate_create`](ci-runners.md) | Record one of the migrate of ci-runners by `id`. | `POST /v1/ci-runners/{id}/migrate` |
| [`ci-runners_upsert`](ci-runners.md) | Create or replace ci-runners by its natural key; `dryRun` returns the plan. | `PUT /v1/ci-runners` |
| [`dev_get`](dev.md) | Read dev. | `GET /v1/dev` |
| [`dev_patch`](dev.md) | Set fields of dev; `dryRun` returns the plan. | `PATCH /v1/dev` |
| [`devices_bulk_patch`](devices.md) | Plan a PATCH of every devices a filter matches, then apply the plan by `planId`. | `PATCH /v1/devices` |
| [`devices_get`](devices.md) | Read devices. | `GET /v1/devices/{id}` |
| [`devices_list`](devices.md) | List devices: paged, searchable, filterable and sortable. | `GET /v1/devices` |
| [`devices_patch`](devices.md) | Set fields of devices; `dryRun` returns the plan. | `PATCH /v1/devices/{id}` |
| [`disk-guard_get`](disk-guard.md) | Read disk-guard. | `GET /v1/disk-guard` |
| [`disk-guard_upsert`](disk-guard.md) | Create or replace disk-guard by its natural key; `dryRun` returns the plan. | `PUT /v1/disk-guard` |
| [`hardening-policies_delete`](hardening-policies.md) | Delete hardening-policies; `dryRun` returns the plan. | `DELETE /v1/hardening-policies/{id}` |
| [`hardening-policies_get`](hardening-policies.md) | Read hardening-policies. | `GET /v1/hardening-policies/{id}` |
| [`hardening-policies_list`](hardening-policies.md) | List hardening-policies: paged, searchable, filterable and sortable. | `GET /v1/hardening-policies` |
| [`hardening-policies_upsert`](hardening-policies.md) | Create or replace hardening-policies by its natural key; `dryRun` returns the plan. | `PUT /v1/hardening-policies` |
| [`instances_bulk_patch`](instances.md) | Plan a PATCH of every instances a filter matches, then apply the plan by `planId`. | `PATCH /v1/instances` |
| [`instances_create`](instances.md) | Create instances; `dryRun` returns the plan. | `POST /v1/instances` |
| [`instances_delete`](instances.md) | Delete instances; `dryRun` returns the plan. | `DELETE /v1/instances/{id}` |
| [`instances_get`](instances.md) | Read instances. | `GET /v1/instances/{id}` |
| [`instances_list`](instances.md) | List instances: paged, searchable, filterable and sortable. | `GET /v1/instances` |
| [`instances_patch`](instances.md) | Set fields of instances; `dryRun` returns the plan. | `PATCH /v1/instances/{id}` |
| [`meshes_bulk_patch`](meshes.md) | Plan a PATCH of every meshes a filter matches, then apply the plan by `planId`. | `PATCH /v1/meshes` |
| [`meshes_create`](meshes.md) | Create meshes; `dryRun` returns the plan. | `POST /v1/meshes` |
| [`meshes_delete`](meshes.md) | Delete meshes; `dryRun` returns the plan. | `DELETE /v1/meshes/{id}` |
| [`meshes_get`](meshes.md) | Read meshes. | `GET /v1/meshes/{id}` |
| [`meshes_grants_list`](meshes.md) | List the grants of one of meshes by `id`, paged. | `GET /v1/meshes/{id}/grants` |
| [`meshes_invite_create`](meshes.md) | Record one of the invite of meshes by `id`. | `POST /v1/meshes/{id}/invite` |
| [`meshes_list`](meshes.md) | List meshes: paged, searchable, filterable and sortable. | `GET /v1/meshes` |
| [`meshes_patch`](meshes.md) | Set fields of meshes; `dryRun` returns the plan. | `PATCH /v1/meshes/{id}` |
| [`models_bulk_patch`](models.md) | Plan a PATCH of every models a filter matches, then apply the plan by `planId`. | `PATCH /v1/models` |
| [`models_create`](models.md) | Create models; `dryRun` returns the plan. | `POST /v1/models` |
| [`models_delete`](models.md) | Delete models; `dryRun` returns the plan. | `DELETE /v1/models/{id}` |
| [`models_get`](models.md) | Read models. | `GET /v1/models/{id}` |
| [`models_list`](models.md) | List models: paged, searchable, filterable and sortable. | `GET /v1/models` |
| [`models_patch`](models.md) | Set fields of models; `dryRun` returns the plan. | `PATCH /v1/models/{id}` |
| [`mounts_bulk_patch`](mounts.md) | Plan a PATCH of every mounts a filter matches, then apply the plan by `planId`. | `PATCH /v1/mounts` |
| [`mounts_create`](mounts.md) | Create mounts; `dryRun` returns the plan. | `POST /v1/mounts` |
| [`mounts_delete`](mounts.md) | Delete mounts; `dryRun` returns the plan. | `DELETE /v1/mounts/{id}` |
| [`mounts_get`](mounts.md) | Read mounts. | `GET /v1/mounts/{id}` |
| [`mounts_list`](mounts.md) | List mounts: paged, searchable, filterable and sortable. | `GET /v1/mounts` |
| [`mounts_patch`](mounts.md) | Set fields of mounts; `dryRun` returns the plan. | `PATCH /v1/mounts/{id}` |
| [`mounts_remount_create`](mounts.md) | Record one of the remount of mounts by `id`. | `POST /v1/mounts/{id}/remount` |
| [`networks_bulk_patch`](networks.md) | Plan a PATCH of every networks a filter matches, then apply the plan by `planId`. | `PATCH /v1/networks` |
| [`networks_create`](networks.md) | Create networks; `dryRun` returns the plan. | `POST /v1/networks` |
| [`networks_delete`](networks.md) | Delete networks; `dryRun` returns the plan. | `DELETE /v1/networks/{id}` |
| [`networks_get`](networks.md) | Read networks. | `GET /v1/networks/{id}` |
| [`networks_list`](networks.md) | List networks: paged, searchable, filterable and sortable. | `GET /v1/networks` |
| [`networks_patch`](networks.md) | Set fields of networks; `dryRun` returns the plan. | `PATCH /v1/networks/{id}` |
| [`plugins_bulk_patch`](plugins.md) | Plan a PATCH of every plugins a filter matches, then apply the plan by `planId`. | `PATCH /v1/plugins` |
| [`plugins_create`](plugins.md) | Create plugins; `dryRun` returns the plan. | `POST /v1/plugins` |
| [`plugins_delete`](plugins.md) | Delete plugins; `dryRun` returns the plan. | `DELETE /v1/plugins/{id}` |
| [`plugins_files_get`](plugins.md) | Get one of the files of one of plugins by `id`. | `GET /v1/plugins/{id}/files` |
| [`plugins_get`](plugins.md) | Read plugins. | `GET /v1/plugins/{id}` |
| [`plugins_list`](plugins.md) | List plugins: paged, searchable, filterable and sortable. | `GET /v1/plugins` |
| [`plugins_patch`](plugins.md) | Set fields of plugins; `dryRun` returns the plan. | `PATCH /v1/plugins/{id}` |
| [`plugins_updates_create`](plugins.md) | Record one of the updates of plugins by `id`. | `POST /v1/plugins/{id}/updates` |
| [`profiles_bulk_patch`](profiles.md) | Plan a PATCH of every profiles a filter matches, then apply the plan by `planId`. | `PATCH /v1/profiles` |
| [`profiles_create`](profiles.md) | Create profiles; `dryRun` returns the plan. | `POST /v1/profiles` |
| [`profiles_delete`](profiles.md) | Delete profiles; `dryRun` returns the plan. | `DELETE /v1/profiles/{id}` |
| [`profiles_get`](profiles.md) | Read profiles. | `GET /v1/profiles/{id}` |
| [`profiles_list`](profiles.md) | List profiles: paged, searchable, filterable and sortable. | `GET /v1/profiles` |
| [`profiles_patch`](profiles.md) | Set fields of profiles; `dryRun` returns the plan. | `PATCH /v1/profiles/{id}` |
| [`releases_bulk_patch`](releases.md) | Plan a PATCH of every releases a filter matches, then apply the plan by `planId`. | `PATCH /v1/releases` |
| [`releases_get`](releases.md) | Read releases. | `GET /v1/releases/{id}` |
| [`releases_list`](releases.md) | List releases: paged, searchable, filterable and sortable. | `GET /v1/releases` |
| [`releases_patch`](releases.md) | Set fields of releases; `dryRun` returns the plan. | `PATCH /v1/releases/{id}` |
| [`routes_bulk_patch`](routes.md) | Plan a PATCH of every routes a filter matches, then apply the plan by `planId`. | `PATCH /v1/routes` |
| [`routes_create`](routes.md) | Create routes; `dryRun` returns the plan. | `POST /v1/routes` |
| [`routes_delete`](routes.md) | Delete routes; `dryRun` returns the plan. | `DELETE /v1/routes/{id}` |
| [`routes_get`](routes.md) | Read routes. | `GET /v1/routes/{id}` |
| [`routes_list`](routes.md) | List routes: paged, searchable, filterable and sortable. | `GET /v1/routes` |
| [`routes_patch`](routes.md) | Set fields of routes; `dryRun` returns the plan. | `PATCH /v1/routes/{id}` |
| [`rules_bulk_patch`](rules.md) | Plan a PATCH of every rules a filter matches, then apply the plan by `planId`. | `PATCH /v1/rules` |
| [`rules_create`](rules.md) | Create rules; `dryRun` returns the plan. | `POST /v1/rules` |
| [`rules_delete`](rules.md) | Delete rules; `dryRun` returns the plan. | `DELETE /v1/rules/{id}` |
| [`rules_get`](rules.md) | Read rules. | `GET /v1/rules/{id}` |
| [`rules_list`](rules.md) | List rules: paged, searchable, filterable and sortable. | `GET /v1/rules` |
| [`rules_patch`](rules.md) | Set fields of rules; `dryRun` returns the plan. | `PATCH /v1/rules/{id}` |
| [`secret-holders_create`](secret-holders.md) | Create secret-holders; `dryRun` returns the plan. | `POST /v1/secret-holders` |
| [`secret-holders_delete`](secret-holders.md) | Delete secret-holders; `dryRun` returns the plan. | `DELETE /v1/secret-holders/{id}` |
| [`secret-holders_get`](secret-holders.md) | Read secret-holders. | `GET /v1/secret-holders/{id}` |
| [`secret-holders_list`](secret-holders.md) | List secret-holders: paged, searchable, filterable and sortable. | `GET /v1/secret-holders` |
| [`secrets_bulk_patch`](secrets.md) | Plan a PATCH of every secrets a filter matches, then apply the plan by `planId`. | `PATCH /v1/secrets` |
| [`secrets_create`](secrets.md) | Create secrets; `dryRun` returns the plan. | `POST /v1/secrets` |
| [`secrets_delete`](secrets.md) | Delete secrets; `dryRun` returns the plan. | `DELETE /v1/secrets/{id}` |
| [`secrets_get`](secrets.md) | Read secrets. | `GET /v1/secrets/{id}` |
| [`secrets_list`](secrets.md) | List secrets: paged, searchable, filterable and sortable. | `GET /v1/secrets` |
| [`secrets_patch`](secrets.md) | Set fields of secrets; `dryRun` returns the plan. | `PATCH /v1/secrets/{id}` |
| [`secrets_reveals_create`](secrets.md) | Record one of the reveals of secrets by `id`. | `POST /v1/secrets/{id}/reveals` |
| [`secrets_upsert`](secrets.md) | Create or replace secrets by its natural key; `dryRun` returns the plan. | `PUT /v1/secrets` |
| [`service.instance.create`](service.md) | Register a new service.instance endpoint. Errors if `name` is already taken. | — |
| [`service.instance.update`](service.md) | Modify an existing service.instance endpoint. PATCH semantics — must already exist. | — |
| [`sessions_bulk_patch`](sessions.md) | Plan a PATCH of every sessions a filter matches, then apply the plan by `planId`. | `PATCH /v1/sessions` |
| [`sessions_create`](sessions.md) | Create sessions; `dryRun` returns the plan. | `POST /v1/sessions` |
| [`sessions_delete`](sessions.md) | Delete sessions; `dryRun` returns the plan. | `DELETE /v1/sessions/{id}` |
| [`sessions_get`](sessions.md) | Read sessions. | `GET /v1/sessions/{id}` |
| [`sessions_password_create`](sessions.md) | Record one of the password of sessions by `id`. | `POST /v1/sessions/{id}/password` |
| [`sessions_patch`](sessions.md) | Set fields of sessions; `dryRun` returns the plan. | `PATCH /v1/sessions/{id}` |
| [`sessions_second_factor_create`](sessions.md) | Record one of the second_factor of sessions by `id`. | `POST /v1/sessions/{id}/second_factor` |
| [`sessions_step_up_create`](sessions.md) | Record one of the step_up of sessions by `id`. | `POST /v1/sessions/{id}/step_up` |
| [`settings_get`](settings.md) | Read settings. | `GET /v1/settings` |
| [`settings_patch`](settings.md) | Set fields of settings; `dryRun` returns the plan. | `PATCH /v1/settings` |
| [`shares_bulk_patch`](shares.md) | Plan a PATCH of every shares a filter matches, then apply the plan by `planId`. | `PATCH /v1/shares` |
| [`shares_create`](shares.md) | Create shares; `dryRun` returns the plan. | `POST /v1/shares` |
| [`shares_delete`](shares.md) | Delete shares; `dryRun` returns the plan. | `DELETE /v1/shares/{id}` |
| [`shares_get`](shares.md) | Read shares. | `GET /v1/shares/{id}` |
| [`shares_list`](shares.md) | List shares: paged, searchable, filterable and sortable. | `GET /v1/shares` |
| [`shares_patch`](shares.md) | Set fields of shares; `dryRun` returns the plan. | `PATCH /v1/shares/{id}` |
| [`signup_get`](signup.md) | Read signup. | `GET /v1/signup` |
| [`storage.replication.create`](storage.md) | Register a new storage.replication endpoint. Errors if `name` is already taken. | — |
| [`storage.replication.delete`](storage.md) | Remove a registered storage.replication endpoint. Idempotent. | — |
| [`storage.replication.list`](storage.md) | List registered storage.replication endpoints. | — |
| [`storage.replication.update`](storage.md) | Modify an existing storage.replication endpoint. PATCH semantics — must already exist. | — |
| [`storage_get`](storage.md) | Read storage. | `GET /v1/storage/{id}` |
| [`storage_list`](storage.md) | List storage: paged, searchable, filterable and sortable. | `GET /v1/storage` |
| [`systems_accept_create`](systems.md) | Record one of the accept of systems by `id`. | `POST /v1/systems/{id}/accept` |
| [`systems_arm_create`](systems.md) | Record one of the arm of systems by `id`. | `POST /v1/systems/{id}/arm` |
| [`systems_bulk_patch`](systems.md) | Plan a PATCH of every systems a filter matches, then apply the plan by `planId`. | `PATCH /v1/systems` |
| [`systems_cancel_offer_create`](systems.md) | Record one of the cancel_offer of systems by `id`. | `POST /v1/systems/{id}/cancel_offer` |
| [`systems_create`](systems.md) | Create systems; `dryRun` returns the plan. | `POST /v1/systems` |
| [`systems_cron_create`](systems.md) | Record one of the cron of systems by `id`. | `POST /v1/systems/{id}/cron` |
| [`systems_crontab_create`](systems.md) | Record one of the crontab of systems by `id`. | `POST /v1/systems/{id}/crontab` |
| [`systems_delete`](systems.md) | Delete systems; `dryRun` returns the plan. | `DELETE /v1/systems/{id}` |
| [`systems_discovered_list`](systems.md) | List the discovered of one of systems by `id`, paged. | `GET /v1/systems/{id}/discovered` |
| [`systems_forget_asleep_create`](systems.md) | Record one of the forget_asleep of systems by `id`. | `POST /v1/systems/{id}/forget_asleep` |
| [`systems_forget_create`](systems.md) | Record one of the forget of systems by `id`. | `POST /v1/systems/{id}/forget` |
| [`systems_get`](systems.md) | Read systems. | `GET /v1/systems/{id}` |
| [`systems_grant_create`](systems.md) | Record one of the grant of systems by `id`. | `POST /v1/systems/{id}/grant` |
| [`systems_init_create`](systems.md) | Record one of the init of systems by `id`. | `POST /v1/systems/{id}/init` |
| [`systems_join_token_create`](systems.md) | Record one of the join_token of systems by `id`. | `POST /v1/systems/{id}/join_token` |
| [`systems_list`](systems.md) | List systems: paged, searchable, filterable and sortable. | `GET /v1/systems` |
| [`systems_migrate-runtime_create`](systems.md) | Record one of the migrate-runtime of systems by `id`. | `POST /v1/systems/{id}/migrate-runtime` |
| [`systems_offers_list`](systems.md) | List the offers of one of systems by `id`, paged. | `GET /v1/systems/{id}/offers` |
| [`systems_patch`](systems.md) | Set fields of systems; `dryRun` returns the plan. | `PATCH /v1/systems/{id}` |
| [`systems_pin_create`](systems.md) | Record one of the pin of systems by `id`. | `POST /v1/systems/{id}/pin` |
| [`systems_power_list`](systems.md) | List the power of one of systems by `id`, paged. | `GET /v1/systems/{id}/power` |
| [`systems_recover_create`](systems.md) | Record one of the recover of systems by `id`. | `POST /v1/systems/{id}/recover` |
| [`systems_rejoin_create`](systems.md) | Record one of the rejoin of systems by `id`. | `POST /v1/systems/{id}/rejoin` |
| [`systems_release_create`](systems.md) | Record one of the release of systems by `id`. | `POST /v1/systems/{id}/release` |
| [`systems_repair_create`](systems.md) | Record one of the repair of systems by `id`. | `POST /v1/systems/{id}/repair` |
| [`systems_repin_create`](systems.md) | Record one of the repin of systems by `id`. | `POST /v1/systems/{id}/repin` |
| [`systems_require_bound_create`](systems.md) | Record one of the require_bound of systems by `id`. | `POST /v1/systems/{id}/require_bound` |
| [`systems_restart_create`](systems.md) | Record one of the restart of systems by `id`. | `POST /v1/systems/{id}/restart` |
| [`systems_revoke_create`](systems.md) | Record one of the revoke of systems by `id`. | `POST /v1/systems/{id}/revoke` |
| [`systems_roll_create`](systems.md) | Record one of the roll of systems by `id`. | `POST /v1/systems/{id}/roll` |
| [`systems_roster_list`](systems.md) | List the roster of one of systems by `id`, paged. | `GET /v1/systems/{id}/roster` |
| [`systems_rotate_ca_create`](systems.md) | Record one of the rotate_ca of systems by `id`. | `POST /v1/systems/{id}/rotate_ca` |
| [`systems_rotate_identity_create`](systems.md) | Record one of the rotate_identity of systems by `id`. | `POST /v1/systems/{id}/rotate_identity` |
| [`systems_run_schedule_create`](systems.md) | Record one of the run_schedule of systems by `id`. | `POST /v1/systems/{id}/run_schedule` |
| [`systems_schedules_list`](systems.md) | List the schedules of one of systems by `id`, paged. | `GET /v1/systems/{id}/schedules` |
| [`systems_sleep_create`](systems.md) | Record one of the sleep of systems by `id`. | `POST /v1/systems/{id}/sleep` |
| [`systems_status_list`](systems.md) | List the status of one of systems by `id`, paged. | `GET /v1/systems/{id}/status` |
| [`systems_unpin_create`](systems.md) | Record one of the unpin of systems by `id`. | `POST /v1/systems/{id}/unpin` |
| [`systems_update_create`](systems.md) | Record one of the update of systems by `id`. | `POST /v1/systems/{id}/update` |
| [`systems_wake_create`](systems.md) | Record one of the wake of systems by `id`. | `POST /v1/systems/{id}/wake` |
| [`titles_bulk_patch`](titles.md) | Plan a PATCH of every titles a filter matches, then apply the plan by `planId`. | `PATCH /v1/titles` |
| [`titles_create`](titles.md) | Create titles; `dryRun` returns the plan. | `POST /v1/titles` |
| [`titles_delete`](titles.md) | Delete titles; `dryRun` returns the plan. | `DELETE /v1/titles/{id}` |
| [`titles_get`](titles.md) | Read titles. | `GET /v1/titles/{id}` |
| [`titles_list`](titles.md) | List titles: paged, searchable, filterable and sortable. | `GET /v1/titles` |
| [`titles_patch`](titles.md) | Set fields of titles; `dryRun` returns the plan. | `PATCH /v1/titles/{id}` |
| [`topology_get`](topology.md) | Read topology. | `GET /v1/topology/{id}` |
| [`topology_list`](topology.md) | List topology: paged, searchable, filterable and sortable. | `GET /v1/topology` |
| [`unit.identity.detail`](unit.md) | Detail for a single unit.identity endpoint. | — |
| [`unit.identity.list`](unit.md) | List registered unit.identity endpoints. | — |
| [`users_bootstrap_create`](users.md) | Record one of the bootstrap of users by `id`. | `POST /v1/users/{id}/bootstrap` |
| [`users_bulk_patch`](users.md) | Plan a PATCH of every users a filter matches, then apply the plan by `planId`. | `PATCH /v1/users` |
| [`users_create`](users.md) | Create users; `dryRun` returns the plan. | `POST /v1/users` |
| [`users_credentials_create`](users.md) | Record one of the credentials of users by `id`. | `POST /v1/users/{id}/credentials` |
| [`users_delete`](users.md) | Delete users; `dryRun` returns the plan. | `DELETE /v1/users/{id}` |
| [`users_get`](users.md) | Read users. | `GET /v1/users/{id}` |
| [`users_list`](users.md) | List users: paged, searchable, filterable and sortable. | `GET /v1/users` |
| [`users_passkeys_create`](users.md) | Record one of the passkeys of users by `id`. | `POST /v1/users/{id}/passkeys` |
| [`users_passkeys_list`](users.md) | List the passkeys of one of users by `id`, paged. | `GET /v1/users/{id}/passkeys` |
| [`users_password_create`](users.md) | Record one of the password of users by `id`. | `POST /v1/users/{id}/password` |
| [`users_patch`](users.md) | Set fields of users; `dryRun` returns the plan. | `PATCH /v1/users/{id}` |
| [`users_recovery_codes_create`](users.md) | Record one of the recovery_codes of users by `id`. | `POST /v1/users/{id}/recovery_codes` |
| [`users_second_factor_create`](users.md) | Record one of the second_factor of users by `id`. | `POST /v1/users/{id}/second_factor` |
| [`users_tokens_create`](users.md) | Record one of the tokens of users by `id`. | `POST /v1/users/{id}/tokens` |
| [`workloads_devices_create`](workloads.md) | Record one of the devices of workloads by `id`. | `POST /v1/workloads/{id}/devices` |
| [`workloads_exec_create`](workloads.md) | Record one of the exec of workloads by `id`. | `POST /v1/workloads/{id}/exec` |
| [`workloads_files_create`](workloads.md) | Record one of the files of workloads by `id`. | `POST /v1/workloads/{id}/files` |
| [`workloads_get`](workloads.md) | Read workloads. | `GET /v1/workloads/{id}` |
| [`workloads_harden_create`](workloads.md) | Record one of the harden of workloads by `id`. | `POST /v1/workloads/{id}/harden` |
| [`workloads_list`](workloads.md) | List workloads: paged, searchable, filterable and sortable. | `GET /v1/workloads` |
| [`workloads_logs_list`](workloads.md) | List the logs of one of workloads by `id`, paged. | `GET /v1/workloads/{id}/logs` |
| [`workloads_packages_create`](workloads.md) | Record one of the packages of workloads by `id`. | `POST /v1/workloads/{id}/packages` |
| [`workloads_reconcile_create`](workloads.md) | Record one of the reconcile of workloads by `id`. | `POST /v1/workloads/{id}/reconcile` |
