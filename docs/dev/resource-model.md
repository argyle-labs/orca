# How orca resources work

A resource is one declaration on a type. From it orca generates the table, migrations, queries, store, API verbs, watch streams and views. You write only validation and side effects.

## Start here

Four Rust ideas you need:

- **struct**: a record with named fields. **enum**: a value that is exactly one of several named choices.
- **Attribute `#[...]`**: a note above code. A *macro* attribute is a compiler plugin that writes extra code next to yours at compile time.
- **trait**: a list of functions a type promises to provide. `impl Trait for Type { ... }` keeps the promise.
- **`Option<T>`** is "a T or nothing" (SQL NULL). **`Result<T>`** is "a T or an error".

The path a request takes:

1. **Declaration**: `#[orca::object(...)]` on the struct.
2. **Table**: generated from the fields, changed only through generated migrations.
3. **Store**: an in-memory copy of the table, updated in the same step as every write.
4. **Query**: filter, search, sort and paging run in SQL with a keyset cursor.
5. **Verbs**: list, get, create, patch, bulk patch, delete. You add validation and side effects.
6. **Surfaces**: REST, MCP, CLI, OpenAPI, watch and views, all generated.

## One declaration

```rust
use orca::prelude::*;

#[orca::object(
    description = "A model orca can talk to.",
    resource = "models",
    verbs(list, get, create, patch, delete, watch),
    nav = "agents",
    icon = "model",
)]
pub struct Model {
    #[orca(key)]
    pub id: Id,
    #[orca(filter, sort(default), search, unique, primary, create)]
    pub name: String,
    #[orca(filter, sort, create, patch)]
    pub provider: ModelProvider,
    #[orca(optional, create, patch)]
    pub endpoint: Option<Url>,
    #[orca(secret, create, patch)]
    pub api_key: Option<SecretRef>,
    #[orca(filter, patch, default = false)]
    pub is_default: bool,
    #[orca(badge, computed)]
    pub health: Health,
    pub created_at: Timestamp,
}

impl Validate for Model {
    fn validate(&self, ctx: &ToolCtx) -> Result<()> { ... }
}
```

| Item key | Means |
| --- | --- |
| `description` | Help text for the schema, OpenAPI, MCP, CLI and views |
| `table = "x"` | On a row struct, not an API type: SQLite table `x`, migrations generated (see Database) |
| `resource = "x"` | Served at `/v1/x` |
| `verbs(...)` | Which of list, get, create, patch, delete, watch exist. `patch` also gives bulk patch |
| `replicate(lww = field)` | Synced across members, last writer wins |
| `sub(name = Type)` | A sub-resource at `/v1/x/{id}/name` (list and/or action) |
| `nav`, `icon`, `breakdown = [field]` | Where the resource sits in nav, its icon, and what list pages count by |
| `aliases = snake` | Also accept snake_case input |
| `error` | On an enum: it is an error type (`Display`, `Error`, `From`) |

| Field key | Means |
| --- | --- |
| `key` | The id. Always a UUIDv7 |
| `filter`, `sort`, `sort(default)`, `search` | Clients may filter, sort, default-sort or `q`-search on it |
| `create`, `patch` | Accepted in the create body (Draft) or patch body (Changes). Draft, Changes and Key types are generated |
| `optional`, `default = v` | May be missing; default value |
| `clear` | An `Option` field a patch may set back to null |
| `sticky` | An `Option` field that may start empty, but once set can change and never go back to null |
| `immutable` | Set at create, never changed by a patch |
| `secret` | Masked in output, marked secret in the schema, redacted in `Debug` |
| `computed` | Not stored; filled by `Computed::compute` when read |
| `primary`, `badge`, `hidden`, `column = N` (priority), `group`, `span`, `min_width` | View hints |

Field types decide wire format and display: `Bytes`, `Duration`, `Timestamp`, `Url`, enums (chips), `Health` (state with findings and remedies).

You write only:

- `impl Validate`: refuse bad input with `invalid_field`, `conflict` or `not_found`.
- `impl Effects` (optional): side effects in the same transaction, such as storing a secret on create and forgetting it on delete.
- `impl Computed` (optional): fields derived at read time, such as health.

## Database

**DB models and API types are separate.** A table is a row struct; a resource is an API type. One resource may read and write many tables.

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

- **The row struct is the only source of truth for the schema.** It lives in the domain crate, next to that domain's store. It may hold internal columns the API never shows.
- **Column keys**: one of `key`, `auto` (an `INTEGER PRIMARY KEY AUTOINCREMENT` the store assigns; `insert` skips it and `insert_returning` reads it back) (one per table, or a composite `key = ["a", "b"]` on the table attribute, whose `get` and `delete` take a tuple such as `&(a, b)`), `unique` or `index`; `references = Row` (with `cascade` for `ON DELETE CASCADE`), `default = <literal>` or `default = now`, `optional` (nullable), `clear` (an `Option` column `update` may set to NULL), `was = "old"` (rename), `drop` (remove; the field reads as its `Default`).
- **Table keys**: `index(name = "x", columns = ["a", "b"], unique, filter = "a = 1")` declares a named, unique or partial index; `trigger(name = "x", sql = "CREATE TRIGGER ...")` declares a trigger; `conflict(columns = ["a", "b"])` names the unique columns `upsert` and `insert_new` resolve on (the key when absent).
- **Columns follow field types.** `String`, `Id` and `Timestamp` are `TEXT`; integers and `bool` are `INTEGER`; `f64` is `REAL`; `Vec<u8>` is `BLOB`; `Option<T>` is nullable. Enums are `TEXT`: `db::text_column!` for a serde enum, or `impl db::schema::Column` with `KIND = Text` for an `orca::object` enum, which already reads and writes its string and refuses an unknown one with an error naming it. Any other type is a compile error.
- **Each table gets a typed store**, `db::table::Table<Row>`: `get`, `matching` (a `Null` filter value matches `IS NULL`), `count`, `page` (filter, search, sort and keyset cursor in SQL), `insert`, `insert_new` (skips a conflicting row), `insert_returning`, `update(key, changes)`, `update_returning`, `update_matching(filter, changes)`, `upsert`, `delete`, `delete_matching`, `delete_below_matching`, `latest(filter, by, limit)`, `latest_per(group_by, order_by)`, and `writing(|tx| ...)` for several writes to it in one announced transaction. `update` writes only the fields set in the generated `<Row>Changes`: every column but the key is an `Option` of its value, and a `clear` column is an `Option<Option<T>>`. `Table::<Row>::held()` returns the rows from memory, reloaded after any write or replication merge to the table. `db::table::in_transaction(|tx| ...)` runs writes to several tables in one transaction; `db::table::reading(|tx| ...)` reads. Callers never see a connection.
- **The resource composes the tables.** Its `Resource` impl loads and stores through the table stores, with every write in one transaction. Draft, Changes and the response type stay separate from the rows. A plain hand-written `From` is fine where a resource maps from one row. A resource whose fields differ from its columns overrides `Resource::list` and builds a `db::table::Listing` that names the columns.
- **`schema.lock`**, at the repo root, holds every declared table: TOML, sorted, one entry per table. Tables nobody declares are not in it and are left alone.
- **`orca db migrate --name <change>`** (run from the repo root) diffs the declarations against `schema.lock`, writes `projects/db/migrations/<YYYYMMDDHHMMSS>__<change>.up.sql` and `.down.sql`, and updates the lock. `--check` writes nothing and fails on drift.
- **What it generates**: create and drop table, add column, rename column, create and drop index. A change SQLite cannot `ALTER` (type, nullability, key, reference or default) rebuilds the table: create, copy, drop, rename, then recreate every index and trigger. Its up file starts `-- orca:irreversible`, and the runner copies the database page by page to `<db>.before-<version>-<slug>`, under the same SQLCipher key, before applying it. Its down file is marked `-- irreversible`.
- **Refused**: a column in `schema.lock` with no field, `drop` or `was` fails to compile (`orca-macros-impl` embeds the lock, so editing it recompiles every table); a new required column without `default` fails `migrate`.
- **The drift gate**: each table-declaring crate has a test that `include_str!`s `schema.lock` and fails when its declarations disagree, so a change to the lock, the db crate or the crate selects that test in pre-push and in CI's crate hashes. `scripts/check-migration-order.sh` fails pre-push and CI when a new migration is not newer than main's newest.
- **A table that predates the generator** gets its lock entry seeded to match the live table, so its first `migrate` writes nothing for it.
- **Hand-written migrations** carry data reshapes (backfills), next to the generated ones, with a later timestamp.
- **Hand-written SQL** lives only in the db crate's generics: the migration runner, the replication merge engine, and the plugin-private store seam over generic tables. Every domain table is a row declaration in the crate that owns the domain and goes through `Table<Row>`.
- **At startup** each database runs pending migrations once, records them in `schema_migrations`, and rolls back any that fail.

## Store and caching

- **Held rows.** `Table::<Row>::held()` keeps a table's rows in memory. A write through the table store, or a replication merge, commits to SQLite and then marks the held rows stale, and the next read reloads them. No TTL.
- **One change feed.** The same step announces the table on `db::replicate::changes`. Watch streams and held rows both follow it.
- **External data.** Plugin and remote data (backups, Plex, Proxmox) is refreshed in the background, on a schedule or on events, into the same store. Requests never call a plugin or host.
- **Bounded.** Each table has a memory budget and leak tests.

## Queries and paging

- Filter, search and sort compile to SQL `WHERE` and `ORDER BY`.
- **Keyset cursor.** The cursor is an opaque token holding the sort key, direction, last sort value and last id. The next page is `(value, id) > (last value, last id)`. New rows never shift a page. A cursor reused with a different sort is refused.
- The default limit is 50 and the maximum is 200.

## Verbs

**Patching nullable fields.** A patch field has three states, generated as `Patch<T>`:

| JSON | CLI | Means |
| --- | --- | --- |
| field missing | flag absent | Keep the current value |
| `"field": null` | `--clear field` | Clear it. Only allowed on `clear` fields; otherwise `invalid_field` |
| `"field": value` | `--field value` | Set it |

A `sticky` field refuses `null` once it has a value. An `immutable` field refuses any change after create.


| Verb | Request | Returns |
| --- | --- | --- |
| list | `GET /v1/x?q=&<filter>=&sort=&limit=&cursor=` | `Page { items, nextCursor, total, findings }` |
| get | `GET /v1/x/{id}` | The item, or `not_found` |
| create | `POST /v1/x` with Draft; `?dryRun=true` | `Applied { value }` or `Plan { plan }` |
| patch | `PATCH /v1/x/{id}` with Changes | `Applied` or `Plan` |
| bulk patch | `PATCH /v1/x` with `{filter, changes}`, then `{planId}` | A plan, then the result per row |
| delete | `DELETE /v1/x/{id}` | The deleted row, or a plan |

Every verb checks the caller's role (reads `any`, writes `admin` unless declared otherwise). A caller can never change a user ranked above them. Sensitive verbs need step-up approval. Bulk patch refuses an empty filter unless `filter.all=true`.

## Surfaces

One declaration gives the REST path, MCP tool, CLI command, OpenAPI entry and watch stream; the generated [REST](../api/index.md), [MCP](../mcp/index.md) and [CLI](../cli/index.md) references list them. `/v1/openapi.json` is the only contract for clients.

**Watch** is opt-in through the `watch` verb. It streams `Change { cursor, op, value }` frames:

- `upsert`: the item is new or changed (a get watch starts with one);
- `delete`: the item is gone (a get watch then closes);
- `leave`: the caller lost access (a get watch then closes);
- `resync`: the server cannot vouch for continuity; re-read.

Access is checked before the upgrade and on every refresh.

**Cross-member reads** come from the synced store (openraft and SQLite). Any member answers from its own copy.

## Views

Each resource gets an `x-orca-view` object in `openapi.json`, built at compile time. Clients (peacock, iOS, Android) render it generically.

- **List**: columns (primary, badge, then filter fields, at most 6), filters, sort, search, paging, row actions, counts by `breakdown`.
- **Detail**: one section per nested struct, plus sub-resource tabs.
- **Forms**: create from Draft, edit from Changes. `secret` fields are masked inputs; dry runs preview as a plan.
- **Bulk patch**: filter, changes, then a plan confirm.
- **Nav**: every readable resource, filtered by role, placed by `nav`.
- **Live**: watch frames update open lists and details.
- **Problems**: `health.findings` show their cause and remedy actions.

**Responsive by default.** Views never specify pixels. They declare meaning, and each renderer lays it out for three size classes:

| Size class | Width | Layout |
| --- | --- | --- |
| compact | under 600 | One column. Lists become rows or cards showing primary, badge and up to 2 more fields. Detail sections stack. Forms are one column. Nav is a bottom bar or a drawer |
| medium | 600 to 1024 | Lists show the top columns by priority. Detail uses 2 columns. Nav is a rail |
| expanded | over 1024 | Full tables. Detail uses a grid, with sub-resources beside it. Nav is a sidebar |

- Column `priority` (the `column = N` key) decides which columns drop first as width shrinks. The primary field and badge never drop.
- Blocks and plugin components declare `span` (1 to 4 grid units) and `min_width`. When a slot is narrower, a component stacks or collapses to its summary.
- Charts, tables and code scroll inside their own box; the page never scrolls sideways.
- Defaults come from the types, so a resource with no layout keys is still responsive.
- The size classes are part of the `x-orca-view` contract, so web, iOS and Android render them the same way.

**Plugins have no API of their own.** Orca exposes every API. A plugin implements generic seams, and its data and actions reach clients only through core resources and seam ops. When a plugin needs something no seam covers, we add a generic seam to orca, never a plugin endpoint. Installing a plugin never changes the API. Orca manages plugins themselves (install, configure, enable, update, remove) through the core `plugins` resource.

**Plugin views.** A plugin declares views with the same generics as core:

- It builds its own views and **components** from the generic UI elements (rows, facts, stages, breakdowns, series, actions, forms), bound to orca's generic APIs: core resources and seam ops.
- Each component declares a **placement**: the view it appears on and the slot, such as `workloads` detail tab, `home` section, or a resource's row actions. For example `placement(view = "workloads.detail", slot = "tab", when = "runtime = docker")`.
- When a plugin loads, its view spec merges into the server's catalog. When it unloads, its components disappear.

**Two render paths.**
- **Orca views render statically.** Each app is generated from orca's `x-orca-view` at build time, so core screens are compiled in, fast, and type-checked.
- **Plugin views render dynamically.** The app fetches a plugin's view spec at runtime and draws it with the same generic UI elements. No plugin code runs in a client, and a new plugin never needs an app release.
- **Orca owns most views.** Seam data appears in core resources, and orca's static views show it for most plugins. A plugin view is the exception, for what no core view covers.

Seam data still lands in core resources first; a plugin component is for what a core view cannot show. Home, quick and topology are composite pages with slots that core and plugins fill.

## Rules that keep it correct

**Data tiers.** Every object declares `tier`:

| Tier | Stored in | Use for |
| --- | --- | --- |
| `durable` | Local SQLite | Per-member state |
| `replicated` | SQLite, synced across members | Shared config and inventory |
| `ephemeral` | Memory only, synced by an in-memory raft group, with quotas | Presence, live status |
| `object` | The storage seam (garage, B2); the row holds a pointer | Media, logs, history, large blobs |

**Cache policy.** `cache = full | lru(N) | none`. Small tables are `full`. Large or append-only tables are `none` and are answered from SQL. Over budget, a table falls back to SQL and raises an alert. Startup load has a time budget.

**One writer.** Every write goes through the store's writer: create, patch, delete, replication merges, migrations and the CLI. SQLite (or the raft log for `replicated`) is the source of truth. Memory is updated only after commit. A write from outside the writer is detected through `PRAGMA data_version` and triggers a `resync`.

**One query evaluator.** A list is answered from memory when the table is cached, and from SQL otherwise, with the same semantics either way. A `computed` field cannot carry `filter` or `sort` unless the refresher stores it. The compiler rejects that combination.

**Keyset details.**
- The id tiebreaker follows the sort direction.
- NULLs sort last, with an explicit predicate for them.
- Sort on more than one field is not supported.
- A row updated across the cursor boundary can move between pages.
- `total` is returned only on request (`?count=true`).

**Migrations.**
- Any change SQLite cannot do in place is generated as a table rebuild: copy, swap, recreate indexes, `foreign_key_check`.
- Generated migrations are always atomic and never declare tolerance.
- A field that disappears without `drop` or `was` is a compile error.
- `was` stays for 3 releases.
- Destructive migrations are marked irreversible and take a backup first. Their down step is a no-op; restore from the backup.
- CI runs up, down, up on a copy of real data.

**Compatibility.** Any two adjacent releases (N and N+1) must run together in one mesh, and CI proves it.

- **Cluster version.** The mesh agrees through raft on one active cluster version: the lowest version any member runs. A schema change, frame format or feature that older members cannot read stays off until every member runs N+1 and the cluster version is raised.
- **Expand, then contract.** A release only adds: new columns are optional or defaulted. Drops, renames and type changes come one release later, once the cluster version shows nothing reads the old shape.
- **Readers tolerate.** Frames, rows and bodies carry their schema version. Unknown fields pass through, never dropped. Unknown enum values map to `Unknown`. A frame from a newer schema is held until this member upgrades.
- **Writers stay compatible.** Until the cluster version rises, N+1 writes only what N can read.
- **API versions.** Within `/v1`, changes are additive only. A breaking change starts `/v2`, served alongside `/v1` for a deprecation window, with both generated from the same declarations. A CI check diffs the OpenAPI spec against the last release and fails on any breaking change that is not under a new API version. `since.json` records when each op and field appeared.
- **Seam versions.** The plugin seam ABI is versioned the same way. Orca serves the current and previous seam version, and a plugin declares which one it implements.
- **Clients.** Apps built against N keep working with an N+1 server. Dynamic views declare the `x-orca-view` version they need.
- **Rollback.** Until the cluster version is raised, any member can roll back to N with no data loss.
- **Proof in CI.** A mixed-version test runs N and N+1 members in one mesh. It replicates both ways, runs every API op from each side, upgrades and rolls back one member, then raises the cluster version. A release is blocked unless it passes.

**`schema.lock` merges.** The lock is sorted, one entry per table. The drift gate rebuilds it from the declarations after merging main, and fails when a new migration's timestamp is older than main's newest.

**Tool ids.**
- Derived ids are `domain.verb`. Plugin seam implementations are keyed by seam op and plugin id, never by a plugin tool name.
- A collision fails the build, or the plugin load.
- A rename keeps `was = "old.id"` as an alias for 3 releases.

**Watch.**
- Each connection has a bounded queue. Overflow sends `resync`.
- Role changes and token revokes are events on the change feed, so `leave` is immediate.
- A restart resumes from the client's cursor instead of resyncing everyone.
- Clients re-read with jitter.

**Authz.**
- Verbs declare `role = ...` and `step_up`.
- `purchase` marks an op that requires super admin and step-up every time, and forbids bulk, agent and token callers.
- A caller can never change a user ranked above them.
- Secrets are `{source, path}` refs. The serializer masks them on every surface: responses, watch frames, plans, dry-run diffs, audit entries and logs.

**Plugin views and tables.**
- A plugin's own `#[orca::object]` tables live in its private store, prefixed `plugin_<id>_`, with their own migration tracking. They are never exposed as endpoints; their data leaves the plugin only through seams. Uninstall keeps the data until it is purged explicitly.
- Plugin components may only invoke seam ops. The server checks the op's role and step-up.
- Plugin content carries a provenance badge. Core-only slots are reserved.
- `when` is a closed grammar (`field op literal`), validated at load.
- `x-orca-view` is versioned. Renderers skip unknown blocks and show a placeholder.

**Bulk patch.** A plan records each row's version. Applying it refuses rows changed since planning, and a plan expires after 15 minutes.

**Also in scope**, each as an object key:
- `backup` (every resource backs up and restores);
- `audit` (every mutation is logged);
- `search = fts` (FTS5 with generated triggers);
- bulk delete;
- `singleton`;
- `expand = field` for references;
- `rate = N/min`.

## Macros

Four macros, all from `use orca::prelude::*;` and one `orca-macros` crate.

| Macro | Put it on | Generates |
| --- | --- | --- |
| `#[orca::object]` | struct or enum | Types, schema, table, migrations, store, queries, verbs, watch, views, replication, error impls |
| `#[orca::tool]` | fn | One non-resource tool with its CLI, MCP and OpenAPI entries. `endpoint = Client` resolves a plugin endpoint client. Its id is derived from `domain.verb` |
| `#[orca::seam]` | trait | The op names, the plugin proxy, the registration, and boxing for `dyn` use |
| `#[orca::route]` | async axum handler | A raw HTTP route (streaming, downloads). `auth` is required |

Registration is collected at compile time and `link_all()` is generated; nothing is listed by hand. Every field and member key uses `#[orca(...)]`.

A crate gets clap, serde and schemars through `orca::` and does not depend on them directly. clap's derives emit unqualified `clap::` paths, so for `args` types the macro also emits `use ::<anchor>::clap_in_scope::*;`. The anchor is the first of `orca`, `plugin_toolkit` and `utils` that the crate depends on. That glob import is safe to repeat once per type in a module. The server's `link_all.rs` skips any crate that `src/lib.rs` already anchors with `use <crate> as _;`.

## Recipes

**Add a resource**

1. Declare the row with `#[orca::object(table = "x")]` and the API type with `#[orca::object(resource = "x", verbs(...))]`.
2. Implement `Resource` on the API type over the table stores (and `Validate`, `Effects` or `Computed` if needed).
3. Run `orca db migrate` and commit the migration and `schema.lock`.

**Add a column**: add the field to the row with its keys, then run `orca db migrate --name <change>`.

**Add a filter or sort**: add `filter` or `sort` to the field.

**Rename a column**: rename the row field, add `was = "old"`, run `orca db migrate --name <change>`.

**Add a sub-resource**: add `sub(name = Type)` to the parent and declare `Type`.

**Add a raw route**: `#[orca::route("/path", auth = Session)]` on an async handler.

**Expose plugin data**: implement the seam in the plugin. The rows appear in the core resource.

## Delivery

All of this ships as one PR from `refactor/v1-combined`, built in rounds:

| Round | Work |
| --- | --- |
| 0 | Keyset cursor; review fixes (user role ranks, token minting, bootstrap mint, error codes, role parsing) |
| 1 | 4 macros and `orca::prelude`; call-site rewrite; derived tool ids; generated `link_all()` |
| 2 | `table`, `schema.lock`, `orca db migrate`, drift gate; generated SQL and pushdown; write-through store; detail watch |
| 3 | `Bytes`/`Duration`/`Timestamp` types; view builder and keys; `x-orca-view`; generated nav; watch in the spec |
| 4 | Docs rewrite, fleet e2e run, final independent review, PR with `Closes #N` |

Each round ends with a green commit and its own independent review. The call-site rewrite is a separate mechanical commit, so it can be checked on its own.

Real versions in `Cargo.toml` ship as a separate PR.

## Glossary

| Term | Meaning |
| --- | --- |
| Resource | One typed thing the API exposes, such as `models` |
| Verb | list, get, create, patch, bulk patch or delete |
| Draft | The create body, generated from `create` fields |
| Changes | The patch body, generated from `patch` fields; a missing field means keep |
| Mutation | A write's result: `Applied` (done) or `Plan` (what would happen) |
| Plan | A description of changes; bulk patch saves one under a `planId` you confirm |
| Page | One slice of a list, with `nextCursor` |
| Keyset cursor | A cursor holding the last item's sort value and id |
| Store | The in-memory copy of a table, updated by every write |
| Change feed | The stream of upsert, delete, leave and resync events |
| Migration | A numbered SQL file applied once per database |
| `schema.lock` | The committed snapshot of declared tables |
| Seam | A trait plugins implement so their data appears in core resources |
| Raft | The protocol members use to agree on shared state |
| Watch | A streaming list or get that pushes changes |
