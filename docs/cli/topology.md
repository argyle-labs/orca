# `orca topology`

Manage topology

## `orca topology node`

One system or workload in the topology: its details and where to go from it.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--node-id` | `NODE_ID` | yes |  | The system or workload in the topology. |

## `orca topology view`

The fleet as one tree: clusters, systems and what each runs, filtered to any system, with what needs attention in the part shown.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--filter-id` | `FILTER_ID` | no |  | The system to show the subtree of, or none for everything. |

## Example

```sh
orca topology node --node-id <NODE_ID>
```
