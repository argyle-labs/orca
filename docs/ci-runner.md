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

## Fixed: `disk.guard.config.upsert` with `/var/lib/docker/ci-target-cache`

The CI root check refused every path under `/var`, so the root was rejected at upsert (surfacing as an internal error because the refusal was an untyped error) and silently dropped by the prune, which let the cache grow to 56 GB. Service data paths under `/var/lib` and `/var/cache` are now accepted and a refusal is a typed `ciCacheRoots` field error.
