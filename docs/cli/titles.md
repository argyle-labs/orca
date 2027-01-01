# `orca titles`

Manage titles

## `orca titles bulk-patch`

Plan a PATCH of every titles a filter matches, then apply the plan by `planId`.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--media-type` | `movies \| tv \| music \| podcasts \| audiobooks \| ebooks \| comics` | no |  |  |
| `--wanted` | `wanted \| searching \| snatched \| downloading \| imported \| failed \| skipped \| unmonitored \| unknown` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--all` | `flag` | no | `false` | Match every row; required when no filter field is set. |
| `--changes` | `CHANGES` | no |  | The fields to set on every matched row; needed to plan. |
| `--plan-id` | `PLAN_ID` | no |  | Apply this plan; the filter and changes are taken from it. |
| `--max-concurrent` | `MAX_CONCURRENT` | no |  | The most rows patched at once; 8 when omitted, and never more than 8. |

## `orca titles create`

Create titles; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--media-type` | `movies \| tv \| music \| podcasts \| audiobooks \| ebooks \| comics` | yes |  |  |
| `--external-id` | `EXTERNAL_IDS...` | no |  | Repeatable: `--external-id <source>:<id>`, e.g. `tvdb:121361`. |
| `--title` | `TITLE` | no |  |  |
| `--prefer` | `PREFER...` | no |  | Preferred quality or format, best first. |
| `--reject` | `REJECT...` | no |  | A quality or format never to grab. |
| `--search-now` | `flag` | no | `false` | Search now instead of only monitoring. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca titles delete`

Delete titles; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca titles get`

Read titles.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--id` | `ID` | yes |  |  |

## `orca titles list`

List titles: paged, searchable, filterable and sortable.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--media-type` | `movies \| tv \| music \| podcasts \| audiobooks \| ebooks \| comics` | no |  |  |
| `--wanted` | `wanted \| searching \| snatched \| downloading \| imported \| failed \| skipped \| unmonitored \| unknown` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `media-type \| title \| year` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |
| `--mesh` | `MESH` | no |  | Only rows whose home is this mesh. |

## `orca titles patch`

Set fields of titles; `dryRun` returns the plan.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no | `false` | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--id` | `ID` | yes |  |  |
| `--wanted` | `true \| false` | no |  | `true` asks every acquirer to want the title, `false` stops wanting it; held copies are kept. |
| `--prefer` | `PREFER...` | no |  | With `wanted: true`: preferred quality or format. |
| `--reject` | `REJECT...` | no |  | With `wanted: true`: a quality or format never to grab. |
| `--rescan` | `RESCAN` | no |  | Tell every server to re-read the title. A token already run changes nothing. |
| `--search` | `SEARCH` | no |  | Search every acquirer for the title now. A token already run changes nothing. |
| `--import` | `IMPORT` | no |  | Import the title's completed downloads. A token already run changes nothing. |
| `--blocklist` | `BLOCKLIST` | no |  | The acquirer-local id of a bad release never to grab again; a search follows. |
| `--field` | `METADATA...` | no |  | Metadata to set, e.g. `--field series_index=2`; each server maps the keys onto its own fields. |
| `--collection` | `COLLECTIONS...` | no |  | The collections that hold the title, by name; it joins the end of each new one and leaves the rest. A name no server holds is created. |
| `--mesh` | `MESH` | no |  | The row's home mesh; this mesh when absent. |

## `orca titles watch`

Stream every change to the rows a query matches, as it happens.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--cursor` | `CURSOR` | no |  | Cursor from the previous page's `nextCursor`; omit for the first page. |
| `--limit` | `LIMIT` | no |  | Rows per page, 1 to 200; 50 when omitted. |
| `--q` | `Q` | no |  | Server-side search text. |
| `--media-type` | `movies \| tv \| music \| podcasts \| audiobooks \| ebooks \| comics` | no |  |  |
| `--wanted` | `wanted \| searching \| snatched \| downloading \| imported \| failed \| skipped \| unmonitored \| unknown` | no |  |  |
| `--health` | `ok \| degraded \| down \| unknown` | no |  |  |
| `--sort` | `media-type \| title \| year` | no |  | The resource's sort key. |
| `--dir` | `asc \| desc` | no | `asc` |  |

## Example

```sh
orca titles bulk-patch
```
