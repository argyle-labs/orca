# orca macros

Four attribute macros declare everything orca serves: `#[orca::object]`, `#[orca::tool]`, `#[orca::seam]` and `#[orca::route]`. `use orca::prelude::*;` brings in all four, plus `Result`, `anyhow` and `OrcaError` ([`projects/orca/src/lib.rs`](../projects/orca/src/lib.rs)). The macros are implemented in [`projects/orca-macros-impl`](../projects/orca-macros-impl/src). The full key reference is [`dev/resource-model.md`](dev/resource-model.md).

`orca docs generate` writes the reference docs from these declarations: [`api/`](api/index.md) (REST), [`cli/`](cli/index.md), [`mcp/`](mcp/index.md) and [`seams/`](seams/index.md).

## A resource with verbs

```rust
#[orca::object(
    description = "A person who signs in to orca.",
    filter(name = UserFilter, description = "Which users a list returns."),
    sort(name = UserSortKey, description = "What a user list is ordered by."),
    resource = "users",
    verbs(list, get, create, patch, delete),
)]
pub struct OrcaUser {
    pub id: Id,
    #[orca(filter, sort(default), search)]
    pub username: String,
}
```

Source: `OrcaUser` in [`projects/auth/src/users.rs`](../projects/auth/src/users.rs).

- REST: one `/v1/users` route per verb: `GET` list and get, `POST`, `PATCH` and `DELETE`, with cursor pages, search, `filter` and `sort` ([`api/users.md`](api/users.md)).
- CLI: `orca users list|get|create|patch|delete` ([`cli/users.md`](cli/users.md)).
- MCP: one tool per verb, for example `users_list` ([`mcp/users.md`](mcp/users.md)).
- `watch` adds a live stream of changes.

## Per-verb `step_up` and `second_factor`

```rust
#[orca::object(
    resource = "meshes",
    verbs(list, get, create(step_up), patch(step_up), delete(step_up), watch),
)]
pub struct MeshView { /* ... */ }
```

Source: `MeshView` in [`projects/mesh/src/federation/resource.rs`](../projects/mesh/src/federation/resource.rs). A verb can take both, as `patch(step_up, second_factor)` does.

- `step_up`: the verb needs a recent re-authentication. `second_factor`: it needs a verified second factor. The guards run on REST, CLI and MCP alike.
- `step_up(a, b)` and `second_factor(a)` at the top level put the same guards on the named `sub` actions (`OrcaUser` guards `credentials` this way).
- The generated [`api/`](api/index.md) pages list each operation's guard.

## A `table=` DB model separate from the API type

```rust
#[orca::object(table = "models")]
#[derive(Debug, Clone)]
pub struct ModelRow {
    #[orca(key)]
    pub id: String,
    #[orca(optional, unique)]
    pub uuid: String,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
}
```

Source: `ModelRow` in [`projects/model/src/rows.rs`](../projects/model/src/rows.rs). The API type is declared separately with `resource = "models"`. [`projects/scenes`](../projects/scenes/src) is the smallest whole example: `SceneRow`, its generated migration, and the `scenes` resource on REST, CLI and MCP.

- The row struct owns the table's schema. It has no REST, CLI or MCP surface.
- Column keys: `key`, `auto`, `unique`, `index`, `optional`, `clear`, `references = Row`, `cascade` (`ON DELETE CASCADE`), `default = <literal or now>`, `was = "old"`, `drop`. Table keys: `key = ["a", "b"]` (composite key; `get` and `delete` take a tuple), `index(name, columns, unique, filter)`, `trigger(name, sql)` and `conflict(columns)`.
- `db::table::Table<Row>` is its store: `get`, `matching`, `count`, `page`, `held`, `insert`, `insert_new`, `insert_returning`, `update(key, changes)`, `update_returning`, `update_matching`, `upsert`, `delete`, `delete_matching`, `writing`, and `db::table::in_transaction` across tables.
- A column in `schema.lock` with no field, `drop` or `was` fails to compile.
- On an API type, `patch(clear)` on an `Option` field makes its `Changes` field an `Option<Option<T>>`: an absent field is left alone, `null` (or the bare CLI flag) clears it.
- `orca db migrate --name <change>` (run from the repo root) diffs every declared table against `schema.lock`. It writes `projects/db/migrations/<timestamp>__<change>.up.sql` and `.down.sql` and updates the lock. `--check` fails on drift. See [`cli/db.md`](cli/db.md).
- Commit the migration and `schema.lock` together.

## `federated`

```rust
#[orca::object(
    resource = "systems",
    federated,
    verbs(list, get, create, patch, delete, watch),
)]
pub struct MeshInstance { /* ... */ }
```

Source: `MeshInstance` in [`projects/mesh/src/lib.rs`](../projects/mesh/src/lib.rs).

- List and watch also answer for meshes linked to this one. Each page carries a per-mesh cursor.
- REST, CLI and MCP are the same as for a local resource ([`api/systems.md`](api/systems.md), [`cli/systems.md`](cli/systems.md), [`mcp/systems.md`](mcp/systems.md)).

## `replicate(signed, immutable_fields, ...)`

```rust
#[orca::object(
    table = "user_passkeys",
    replicate(crate = ::orca, table = "user_passkeys", lww = "updated_at", signed = "true",
        immutable_fields = "user_id,user_handle,rp_id,public_key,aaguid,created_at",
        sealed_fields = "suspect", max = "sign_count",
        peer_writable = "name,sign_count,backup,last_used_at",
        verify = owner_is_a_local_user),
    index(name = "user_passkeys_user", columns = ["user_id"])
)]
pub struct StoredPasskey { /* ... */ }
```

Source: `StoredPasskey` in [`projects/auth/src/passkeys/store.rs`](../projects/auth/src/passkeys/store.rs).

- This generates peer-to-peer row sync for the table. `lww` resolves conflicts: the last write wins. `signed` seals rows: it requires `sealed_by`, `sealed_at` and `seal` fields plus `immutable_fields`, and rejects rows whose seal does not verify. `ca_signed` requires `signature`, `signer_id` and `ca_fp` fields and a `ca_signature_holds(&self, conn) -> bool` method; merge rejects rows whose mesh CA signature fails, and readers verify it again. `immutable_fields` (or `immutable = "true"` for the whole row) rejects changes to those columns. `peer_writable` limits what a peer may change. `max` keeps the larger value. `verify` runs a custom check.
- Other keys: `pk`, `unique`, `peer_delete`.
- On a `table = "..."` row it syncs that table's rows, and the row derives its serde itself.
- It has no API surface. See [`replication.md`](replication.md).

## An action

```rust
#[orca::object(
    resource = "systems",
    verbs(list, get, create, patch, delete, watch),
    sub(restart = systems::Restart),
)]
pub struct MeshInstance { /* ... */ }

impl SubResource for Restart {
    type Of = MeshInstance;
    type Body = RestartBody;
    type Output = ServiceRestart;
    fn post(key: SystemKey, body: RestartBody, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<ServiceRestart>>> { /* ... */ }
}
```

Source: `Restart` in [`projects/mesh/src/systems.rs`](../projects/mesh/src/systems.rs). `sublist(name = Type)` declares a read-only child list.

- REST: `POST /v1/systems/{id}/restart`.
- CLI: `orca systems restart create`.
- MCP: `systems_restart_create`.

## A seam a plugin implements

```rust
#[orca::seam(
    description = "Reads UPS state and sets when the host shuts down on battery.",
    domain = "ups",
    register = register_provider,
    deregister = deregister_provider,
)]
pub trait UpsProvider: Send + Sync {
    fn name(&self) -> &str;
    fn state(&self, args: UpsQueryArgs) -> BoxFuture<'_, Result<Vec<UpsState>>>;
}
```

Source: `UpsProvider` in [`projects/contract/src/ups.rs`](../projects/contract/src/ups.rs).

- Each method is one op. A plugin registers a backend under `domain`. Core wraps that backend in a proxy that implements the trait.
- `#[orca::seam]` on an `impl` block implements the seam.
- This generates [`seams/UpsProvider.md`](seams/UpsProvider.md). See [`seams/index.md`](seams/index.md) for versioning and op shapes.

## A route

```rust
#[orca::route("/v1/openapi.json", auth = Session, mount = Rest, crate = crate)]
async fn spec() -> Response { /* ... */ }
```

Source: `spec` in [`projects/dispatch/src/v1.rs`](../projects/dispatch/src/v1.rs).

- This mounts a raw axum handler at the path. `auth` is `Session` or `Public`. `mount` and `layer` choose the router and the middleware.
- It is HTTP only, with no CLI or MCP surface. Use it for endpoints that are not resources, such as the spec itself.

## `#[orca::tool]`

`#[orca::tool(id, domain, verb, role, description, ...)]` registers an async function as a dispatch tool. Keys: `role`, `owner`, `second_factor`, `sensitive`, `risk`, `remote_ok`, `remote_admin`, `local_only`, `dry_run_aware`, `reaches` and others, parsed in [`projects/orca-macros-impl/src/tool.rs`](../projects/orca-macros-impl/src/tool.rs).
