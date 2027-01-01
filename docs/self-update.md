# Self-update restart

After an update ([`POST /v1/systems/{id}/update`](api/systems.md#systems_update_create)) swaps the binary in place, the daemon restarts itself
onto the new binary. `system::update::schedule_self_restart` spawns a short
shell helper that performs the restart while the daemon keeps serving until the
helper replaces it.

## Linux

Under a system-mode systemd unit the daemon runs as an unprivileged user, and
`systemctl restart` needs polkit authorization that user lacks. The helper
sends the daemon `SIGTERM`; `Restart=always` in the unit brings it back on the
new binary.

## macOS

The daemon is a launchd job. The helper sends the daemon a graceful
`launchctl kill TERM`, then `kickstart`s the job so launchd relaunches it.

The helper runs in its own process group (`process_group(0)`). Stopping the
daemon's launchd job therefore cannot take the helper down with it, so the
helper always reaches `kickstart` and the job comes back on the new binary.

If a restart does not take, `system_update` reports a non-null
`pending_restart`; see the [force-update runbook](force-update-runbook.md).
