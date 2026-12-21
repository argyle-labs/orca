# Self-update restart

After `system.update` swaps the binary in place, the daemon restarts itself
onto the new binary. `system::update::schedule_self_restart` spawns a short
shell helper that performs the restart, then the daemon keeps serving until
the helper replaces it.

## Linux

Under a system-mode systemd unit the daemon runs as an unprivileged user, and
`systemctl restart` needs polkit authorization that user lacks. The helper
sends the daemon `SIGTERM` instead; `Restart=always` in the unit brings it
back on the new binary.

## macOS

The daemon is a launchd job. The helper first sends the daemon a graceful
`launchctl kill TERM`, then `kickstart`s the job so launchd relaunches it.

The helper must not belong to the daemon's launchd job. If it does, launchd
treats it as part of the job being stopped: the helper takes the `TERM` and
exits before it reaches `kickstart`. The old daemon is gone, nothing
relaunches it, and the host is left with the new binary on disk while the
previous version kept serving. That happened once with rc.37 installed and
rc.36 still serving.

So the helper is spawned in its own process group (`process_group(0)`).
launchd signals the job's process group, not the helper's, and the helper
survives long enough to relaunch the daemon.

If a restart does not take, `system_update` reports a non-null
`pending_restart`; see the [force-update runbook](force-update-runbook.md).
