# Power and shutdown waves

This page explains how the config repo declares UPS units, and how orca shuts the fleet down and brings it back.

Status: Proposal.

## UPS units

Each UPS is one file under `power/ups/`. It declares:
- `host`: the system that runs its NUT server
- `driver`, `model`
- `nut = { mode, credential }`
- `[ups.policy]`, which holds:
  - `on_battery_after`: how long to ride out a blip
  - `low_battery`: charge and/or runtime, whichever is reached first
  - `power_off_ups`: cut the UPS output at the end, so everything cold-boots when power returns

Examples: [`ups-1.toml`](https://github.com/argyle-labs/meerkat/blob/main/power/ups/ups-1.toml) and [`ups-2.toml`](https://github.com/argyle-labs/meerkat/blob/main/power/ups/ups-2.toml).

A UPS file never lists what it powers. Each consumer declares its UPS instead:
- a system: `[system.power] ups = ["ups-1"]`, with two entries for a dual-PSU machine and `[]` for none
- a workload: `[workload.power]`. A workload without one inherits its parent's UPS.
- a switch, device or access point: a scalar `ups`

orca derives what each UPS feeds from these declarations. It runs the NUT server on the UPS's host and a NUT client on every system that UPS feeds.

## Shutdown waves

[`power/shutdown.toml`](https://github.com/argyle-labs/meerkat/blob/main/power/shutdown.toml) declares the `[[shutdown.wave]]` entries in order, each with a `timeout`. Wave membership comes from the tree, and each system's and workload's `kind`, and is never listed by hand:

1. **containers**: every workload whose `kind` is a container runtime (`docker`, `podman`).
2. **guests**: every VM and LXC, except the gateway and the NUT host.
3. **hosts**: bare metal, except the NUT host's parent and the gateway's parent.
4. **network**: switches and access points, then the gateway, then the gateway's parent node.

**The NUT host goes last, then its parent.** After the network wave, the NUT host shuts down and signals the UPS to power off, and then its parent node shuts down.

**Trigger.** When a UPS goes on battery, orca waits out `on_battery_after`. When any member's UPS crosses `low_battery`, orca starts the waves. Each wave must finish, or time out, before the next one starts.

**Startup** reverses the order (`strategy = "reverse"`): NUT host parent, NUT host, network, hosts, guests, containers. With `wait_for = "healthy"`, each wave waits for the previous wave's health checks.

## Clean reboot

orca's reboot verb reboots a system cleanly. It runs from mesh peers, so it works even when the target's own orca is hung. It goes through plan review like any other plan.

The sequence:

1. **Drain clients.** On each client, lazily unmount every declared `[[mount]]` of the system's exports. Disable any hypervisor storage that points at the system.
2. **Stop workloads** in dependency order.
3. **Stop storage:** stop the array, then `zpool export`.
4. **Reboot.**
5. **Verify on return:** pools are online, workloads are healthy, and clients are remounted from their declarations in the config repo.

**Escalation.** Every step has a timeout, and so does every sync and umount. A step that times out climbs a bounded ladder: stop, kill, emergency sync, read-only remount, sysrq reboot. orca reports each escalation.

Two invariants hold:
- The verb never clears ZFS errors before a scrub.
- Client mounts must be declared in the config repo. A runtime-only mount cannot be drained or restored, so it is never valid.

During a power-loss shutdown, Proxmox nodes unmount pve storage before the hosts wave.

## Lint rules

- Every system declares `[system.power] ups = [...]`, with `ups = []` when it has none. Every switch, device and access point declares a scalar `ups`: a declared UPS or `"none"`.
- A UPS's NUT host is powered by that UPS and does not `sleep_when_idle`.
- A NUT host is excluded from waves. It goes last, then its parent. Startup reverses this order.
- Each system is in exactly one wave. A wave starts when any member's UPS crosses its threshold. Startup runs in reverse order with health gates.
- A system shuts down after its own workloads, and after every system that declares a `[[mount]]` of its datasets. Export `clients` alone impose no order. Proxmox nodes unmount pve storage (vzdump targets, SMB/CIFS) before the hosts wave.
- The sum of the wave timeouts is at most the smallest runtime of any UPS feeding a member.
- The gateway and the switches go down after the systems that need them to coordinate.
- A system or workload with role gateway is always in the network wave. The parent node of a gateway workload is in the network wave too, and goes after the gateway.
