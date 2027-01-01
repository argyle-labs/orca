# `orca workload`

Manage workload

## `orca workload overview`

Every VM, LXC, container and stack the fleet reports, grouped by the system that runs it, with counts by state and provider.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--scope-id` | `SCOPE_ID` | no |  | The system to scope to, or none for the fleet. |

## `orca workload view`

One workload: where it runs, as what, from which image, and its state.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--workload-id` | `WORKLOAD_ID` | yes |  | The workload. |

## Example

```sh
orca workload overview
```
