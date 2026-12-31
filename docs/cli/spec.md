# `orca spec`

Manage spec

## `orca spec create`

Fetch a JSON OpenAPI spec from `url` and persist it under `name` in orca.db.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | yes |  |  |
| `<URL>` | `URL` | yes |  |  |

## `orca spec delete`

Remove a spec from orca.db. Returns `removed: true` when a row was deleted.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `<NAME>` | `NAME` | yes |  |  |

## `orca spec detail`

Detail for a spec surface. `format=openapi` (default) dumps orca's own OpenAPI JSON document (used by build pipelines that don't want to spin up the HTTP server); `format=graphql` parses a registered `<repo>.graphql` SDL into a structured types/queries/mutations view.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--format` | `openapi \| graphql` | no | `openapi` | Which spec surface to report. Defaults to `openapi`. |
| `--repo` | `REPO` | no |  | `format=graphql`: the repo whose `<repo>.graphql` schema to parse. |

## `orca spec list`

List every registered OpenAPI / GraphQL spec — filesystem-resident, DB-backed, and plugin-declared — with per-source metadata.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca spec update`

Update a spec surface. `format=openapi` (default) drives the registry: `action=refresh` re-fetches a registered OpenAPI spec from its stored URL; `action=sync_mcp` connects to an MCP server and upserts every advertised repo. `format=graphql` proxies a GraphQL request to a Shopify shop using the supplied shop+token and returns the raw upstream JSON body.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--format` | `openapi \| graphql` | no | `openapi` | Which spec surface to mutate. Defaults to `openapi`. |
| `--action` | `refresh \| sync-mcp` | no |  | `format=openapi`: which registry action to run (`refresh`\|`sync_mcp`). |
| `--name` | `NAME` | no |  | `action=refresh`: the registered spec name to re-fetch. |
| `--server` | `SERVER` | no |  | `action=sync_mcp`: the MCP server to sync specs from. |
| `--repo` | `REPO` | no |  | `format=graphql`: the repo whose `<repo>.graphql` schema to proxy against. |
| `--shop` | `SHOP` | no |  | `format=graphql`: the Shopify shop domain. |
| `--token` | `TOKEN` | no |  | `format=graphql`: the Shopify Admin API token. |
| `--query` | `QUERY` | no |  | `format=graphql`: the GraphQL query to send. |
| `--operation-name` | `OPERATION_NAME` | no |  | `format=graphql`: the GraphQL operation name. |

## Example

```sh
orca spec create <NAME> <URL>
```
