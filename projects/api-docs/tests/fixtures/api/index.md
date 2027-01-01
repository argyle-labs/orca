# orca API reference

Generated from `openapi.json` by `orca docs generate`. Do not edit by hand.

## Auth

Send `Authorization: Bearer <token>` with an API token or a client session
token. Browsers use the `orca_session` cookie. See [auth](../auth.md).

## Lists

`GET /v1/<resource>` returns a page.

| Parameter | Meaning |
|---|---|
| `q` | case-insensitive search over the resource's text fields |
| filters | the resource's typed filter fields, listed on its page |
| `sort` | `key` and `dir` (`asc` or `desc`); ties break by id |
| `limit` | rows per page, 1 to 200, default 50 |
| `cursor` | the `nextCursor` of the previous page |

| Page field | Meaning |
|---|---|
| `items` | the rows of this page |
| `nextCursor` | the cursor for the next page; absent on the last page |
| `total` | rows across all pages, when cheap to count |
| `findings` | findings about the whole collection |

The cursor is a keyset cursor: it holds the sort key, the direction and the
last row's sort value and id. The next page starts strictly after that row, so
writes between pages never duplicate or skip rows. Send it with the same
`sort`; anything else fails with `invalid_field` on `cursor`.

## Watch

On a resource that offers it, `GET /v1/<resource>?watch=true` streams `Change`
frames: `cursor`, `op` (`upsert`, `delete`, `leave` or `resync`) and `value`.

## Writes

Every write takes `dryRun=true`, which returns `{"plan": ...}` and changes
nothing. A real write returns `{"value": ...}`.

## Bulk patch

`PATCH /v1/<resource>` runs in two steps:

1. Send a `filter` (or `filter.all=true`) and `changes`. orca returns a plan
   with a `planId` that expires after 10 minutes and only its caller can use.
2. Send `{"planId": ...}` to apply it. Rows are patched in waves of at most 8
   (`maxConcurrent` lowers that); after the first failure the rest are
   `skipped`.

## Versioning

Every path is under `/v1`. Changes within `/v1` are additive. A breaking change
ships as `/v2`.

## Errors

A failed request returns a non-2xx status and an `ApiError` body.

| Field | Type | Required | Description |
|---|---|---|---|
| `code` | `ErrorKind` | yes | One of: `invalid_field`, `not_found`, `unauthorized`. |
| `message` | `string` | yes | What went wrong. |
| `remediation` | `string[]` | no | Steps that resolve it. |

## Resources

| Resource | Description |
|---|---|
| [`network`](network.md) | A LAN network with an optional VLAN and Wi-Fi. |
| [`settings`](settings.md) | Get the settings. |
