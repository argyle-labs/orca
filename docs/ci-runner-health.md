# CI runner health

`system-storage`'s CI-runner check (`ci_runner.rs`) reports whether a host's
`act_runner` cache is healthy.

The cache path defaults under the home directory of the user running
`act_runner`, not orca's: on the fleet the runner runs as root (`/root`) while
orca runs as `orca` (`/var/lib/orca`). `runner_home` therefore finds the
`act_runner` process and resolves its owner's home through `/proc/<pid>/status`
and the user database. Both are world-readable, so the lookup works
unprivileged even when the cache directory itself is not.
