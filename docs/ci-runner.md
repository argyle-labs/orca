# CI runner workload

A CI runner is a declared workload (`CiRunnerWorkload` in `projects/system-storage/src/ci_runner_workload.rs`): act_runner in a rootless Podman container, owned by an unprivileged host account.

## Shape

- Image `quay.io/podman/stable` by default, run as uid 1000 inside the container, `UserNS=keep-id`, all capabilities dropped, only `/dev/fuse` added.
- Jobs run in a nested rootless Podman inside the container. act_runner's `container.docker_host` points at the in-container socket; the host's docker or podman socket is never mounted.
- Never `--privileged`. Root (`runAs = root`) requires a `rootJustification`.
- The cache and work directories live on one declared `cacheRoot`, mounted at `/cache`.

## Disk budget

Every runner yields a disk guard config: `ciCacheRoots = [cacheRoot]`, `ciCacheBudgetGb = cacheBudgetGb`, `ciCacheAutoPrune = true`. The hourly prune removes slots beyond the budget, oldest first, skipping locked slots, so a runner host cannot fill its disk.

A CI cache root may lie outside the home directory. System directories are refused, except service data paths at least two levels below `/var/lib` or `/var/cache` (for example `/var/lib/ci-runner/cache`). `/var/lib` and `/var/lib/<svc>` themselves stay refused.

## Policy

`CiRunnerWorkload::findings` reports each violation with its remediation: `root-user`, `privileged`, `host-socket-mount`, `invalid-cache-root`, `no-cache-budget`. `migration_plan` is the per-host approval plan that writes the quadlet and runner config, sets the budget, and retires the rootful runner.

## API

- `ci-runners` (`list`, `get`, `upsert`, `delete`) declares runners; each is also a `WorkloadProfile` (`workload_profile`) so the container hardening audit judges it like any other workload.
- `POST /v1/ci-runners/{id}/migrate` (`ci-runners.migrate.create`) answers the runner's migration plan; nothing changes until the plan is approved.
- `PUT /v1/disk-guard` (`disk-guard.upsert`) sets `config.ciCacheRoots`, `config.ciCacheBudgetGb`, `config.ciCacheAutoPrune` and the other disk guard settings for a `scope`; `GET /v1/disk-guard` reads the settings in effect. REST, MCP and CLI are the same verb.

## Fixed: `disk.guard.config.upsert` with `/var/lib/docker/ci-target-cache`

The CI root check refused every path under `/var`, so the root was rejected at upsert (surfacing as an internal error because the refusal was an untyped error) and silently dropped by the prune, which let the cache grow to 56 GB. Service data paths under `/var/lib` and `/var/cache` are now accepted and a refusal is a typed `config.ciCacheRoots` field error.
