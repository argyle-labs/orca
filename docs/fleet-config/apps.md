# Apps and environments

This page explains how the config repo declares an app: something that ships its own orca plugin and deploys to any target through a set of fixed environments.

Status: Proposal.

## The app

`apps/<app>/app.toml` declares:
- `name`, `plugin`, `repo` ([plugins.md](plugins.md#repo)), `channel`
- `environments`: the only environments allowed to exist
- `max_workloads`: the most workloads an environment may run

Example: [`apps/example-app/app.toml`](https://github.com/argyle-labs/meerkat/blob/main/apps/example-app/app.toml).

**The app owns its workloads.** `apps/<app>/` declares only the app (plugin, source or repo, channel, environments, budgets) and each environment's target, routes, secrets and data policy. The app's plugin publishes its stack (services, images, internal networks, the mounts it needs) from the app's own repo, and orca imports it into the target at deploy time. The config repo never lists an app's containers, networks or images, and no system folder holds a workload file for them. `orca config export` folds such running containers into their app instead of writing them as workloads.

**Small by declaration.** orca fails a plugin release that would exceed `max_workloads`. It reports and removes any workload of the app that is not part of a declared environment.

## Environments

Each `apps/<app>/environments/<env>.toml` declares:
- `target = { provider, … }`: the deploy provider and its settings
- `version`, `auto_update`
- `[[environment.route]]`, `[environment.secrets]`
- `data`, `[environment.data]`
- `[environment.policy]`

Examples: [`dev.toml`](https://github.com/argyle-labs/meerkat/blob/main/apps/example-app/environments/dev.toml), [`uat.toml`](https://github.com/argyle-labs/meerkat/blob/main/apps/example-app/environments/uat.toml), [`prod.toml`](https://github.com/argyle-labs/meerkat/blob/main/apps/example-app/environments/prod.toml).

**Deploy anywhere.** orca core owns the generic artifact-to-target flow. Each provider is a plugin: docker, proxmox, cloudflare, digitalocean, aws, gcp and so on. The app's plugin describes its artifacts (images, database, workers, routes), and the provider plugin decides how they land on the target. To move an environment, change its `target`.

**Prod stays off the fleet.** `[environment.policy] never_on = ["fleet"]` refuses any target that is one of the fleet's systems. Prod releases set `auto_update = false`, so each prod release is an approved plan.

## Environment data: dev from uat, never prod

uat is the data source. Its `[environment.data]` names:
- the `database` workload and the backup it restores from
- the `media` dataset
- a `refresh` cron

dev sets `data = { from = "uat" }`. On each refresh, orca restores dev's database from uat's latest backup and mirrors uat's media bucket. Data flows one way: dev writes never flow back. Prod data is never copied.

## Lint rules

- `data = { from = "<env>" }` names an environment of the same app that has an `[environment.data]` block.
- Copies are one-way, from source to copy, and never use prod as either the source or the copy target.
- `never_on = ["fleet"]` refuses any target that is a fleet system.
- An environment exists only if it is listed in `environments`.
- A plugin release that exceeds `max_workloads` fails.
- A workload file under a system that belongs to a declared app's stack fails.
- A cloud environment target provides the `kind` each of the app's workloads uses.
- Prod secrets are in a vault that no fleet system can resolve ([secrets.md](secrets.md#lint-rules)).
