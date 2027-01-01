# spec

## `spec.create`

Fetch a JSON OpenAPI spec from `url` and persist it under `name` in orca.db.

REST: `POST /api/v1/spec.create` (`specCreate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `url` | `string` | yes |  |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `cachedAt` | `string or null` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `pathCount` | `integer or null` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `sourceMcp` | `string or null` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `url` | `string or null` | no |  |

## `spec.delete`

Remove a spec from orca.db. Returns `removed: true` when a row was deleted.

REST: `POST /api/v1/spec.delete` (`specDelete`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `name` | `string` | yes |  |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `removed` | `boolean` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |

## `spec.detail`

Detail for a spec surface. `format=openapi` (default) dumps orca's own OpenAPI JSON document (used by build pipelines that don't want to spin up the HTTP server); `format=graphql` parses a registered `<repo>.graphql` SDL into a structured types/queries/mutations view.

REST: `POST /api/v1/spec.detail` (`specDetail`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `format` | `SpecDetailFormat` | no | Which spec surface to report. Defaults to `openapi`. One of: `openapi`, `graphql`. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `repo` | `string or null` | no | `format=graphql`: the repo whose `<repo>.graphql` schema to parse. |

### Output (`SpecDetailReport or GraphQlInfoData`)

| Field | Type | Required | Description |
|---|---|---|---|
| `enums` | `GraphQlEnum[]` | no |  |
| `inputs` | `GraphQlType[]` | no |  |
| `mutations` | `GraphQlOperation[]` | no |  |
| `queries` | `GraphQlOperation[]` | no |  |
| `repo` | `string` | no |  |
| `spec` | `string` | no | Orca's own OpenAPI JSON document, pretty-printed. |
| `subscriptions` | `GraphQlOperation[]` | no |  |
| `types` | `GraphQlType[]` | no |  |

## `spec.list`

List every registered OpenAPI / GraphQL spec — filesystem-resident, DB-backed, and plugin-declared — with per-source metadata.

REST: `POST /api/v1/spec.list` (`specList`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `cursor` | `string or null` | no | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |
| `limit` | `integer or null` | no | Max items to return this page (clamped to [1, 200]; default 50). |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |

### Output (`object`)

| Field | Type | Required | Description |
|---|---|---|---|
| `nextCursor` | `string or null` | no | Opaque cursor for the next page, or absent on the last page. |
| `specs` | `SpecMetaRow[]` | yes |  |
| `total` | `integer or null` | no | Total rows across all pages. |

## `spec.update`

Update a spec surface. `format=openapi` (default) drives the registry: `action=refresh` re-fetches a registered OpenAPI spec from its stored URL; `action=sync_mcp` connects to an MCP server and upserts every advertised repo. `format=graphql` proxies a GraphQL request to a Shopify shop using the supplied shop+token and returns the raw upstream JSON body.

REST: `POST /api/v1/spec.update` (`specUpdate`)

### Input

| Field | Type | Required | Description |
|---|---|---|---|
| `action` | `SpecUpdateAction or null` | no | `format=openapi`: which registry action to run (`refresh`\|`sync_mcp`). One of: `refresh`, `sync_mcp`. |
| `dryRun` | `boolean` | no | Describe the change without applying it: returns an ExecutionPlan and changes nothing. Omitted or false applies the change. |
| `format` | `SpecFormat` | no | Which spec surface to mutate. Defaults to `openapi`. One of: `openapi`, `graphql`. |
| `name` | `string or null` | no | `action=refresh`: the registered spec name to re-fetch. |
| `operationName` | `string or null` | no | `format=graphql`: the GraphQL operation name. |
| `peer` | `string` | no | Optional. Run this tool on a remote system over the mesh — universal peer-dispatch. Accepts the peer's machine_id (peer_id), hostname/display name, or LAN address (any of the three). Prefer the stable machine_id — the display name is mutable and can duplicate, in which case a name/addr selector is rejected as ambiguous and you must use the machine_id. Omit to run on the local host. |
| `query` | `string or null` | no | `format=graphql`: the GraphQL query to send. |
| `repo` | `string or null` | no | `format=graphql`: the repo whose `<repo>.graphql` schema to proxy against. |
| `server` | `string or null` | no | `action=sync_mcp`: the MCP server to sync specs from. |
| `shop` | `string or null` | no | `format=graphql`: the Shopify shop domain. |
| `token` | `string or null` | no | `format=graphql`: the Shopify Admin API token. |
| `variables` | `object` | no | `format=graphql`: GraphQL variables (JSON object). MCP/REST only. |

### Output (`RegisterSpecResult or SyncMcpSpecsResult or GraphqlProxyResult or ExecutionPlan`)

| Field | Type | Required | Description |
|---|---|---|---|
| `body` | `any` | no |  |
| `cachedAt` | `string or null` | no |  |
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `any` | no |  |
| `detailed` | `boolean` | no | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | no | Always `true`. Nothing was changed. |
| `enabled` | `boolean` | no |  |
| `errors` | `string[]` | no |  |
| `expiresAtMs` | `integer or null` | no | Unix milliseconds after which `activities.patch` answers `plan_expired`. |
| `howToExecute` | `string` | no | How to actually apply it. |
| `inputs` | `any` | no |  |
| `name` | `string` | no |  |
| `pathCount` | `integer or null` | no |  |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `risk` | `any` | no |  |
| `server` | `string` | no |  |
| `sourceMcp` | `string or null` | no |  |
| `status` | `integer (uint16)` | no |  |
| `summary` | `string` | no | One-line human summary of the intent. |
| `synced` | `integer (uint32)` | no |  |
| `tool` | `string` | no | Canonical `<domain>.<verb>` name of the tool that was planned. |
| `url` | `string or null` | no |  |
