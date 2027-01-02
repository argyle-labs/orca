# `orca networks`

Manage networks

## `orca networks bulk-patch`

Plan a PATCH of every networks a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | no |  |  |
| `--vlan` | `VLAN` | no |  | Networks tagged with this VLAN. |
| `--ssid` | `SSID` | no |  | Networks broadcasting this SSID. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca networks create`

Create networks; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--name` | `NAME` | yes |  | The network's name; rules address it by this name. |
| `--vlan` | `VLAN` | no |  | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `--subnet` | `SUBNET` | no |  | The subnet in CIDR form; an empty value removes it. |
| `--wifi` | `WIFI` | no |  | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |

## `orca networks delete`

Delete networks; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |

## `orca networks get`

Read networks.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca networks list`

List networks: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--vlan` | `VLAN` | no |  | Networks tagged with this VLAN. |
| `--ssid` | `SSID` | no |  | Networks broadcasting this SSID. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| vlan` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## `orca networks patch`

Set fields of networks; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--name` | `NAME` | no |  | A new name; rules that use the network follow it. |
| `--vlan` | `VLAN` | no |  | The VLAN tag, 1 to 4094; 0 removes the tag. |
| `--subnet` | `SUBNET` | no |  | The subnet in CIDR form; an empty value removes it. |
| `--wifi` | `WIFI` | no |  | The Wi-Fi as JSON, e.g. `{"ssid":"things"}`; an empty SSID removes it. |

## `orca networks watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--name` | `NAME` | no |  |  |
| `--vlan` | `VLAN` | no |  | Networks tagged with this VLAN. |
| `--ssid` | `SSID` | no |  | Networks broadcasting this SSID. |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `name \| vlan` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca networks bulk-patch
```
