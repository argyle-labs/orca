# Stores

A domain declares what it keeps and which kind of store keeps it. It never sees
tables, SQL, connections, transactions, raft or migrations; `db::store` derives
all of that from the declaration.

## Declare

```rust
#[orca::object(store = persistent, table = "settings")]
#[derive(Debug, Clone)]
pub struct Setting {
    #[orca(key)]
    pub key: String,
    pub value: String,
    pub updated_at: String,
}
```

`table` is optional; it defaults to the type name in snake case. Field
attributes are the ones tables already take: `key`, `unique`, `index`/`filter`,
`sort` (adds a keyset index), `search`, `references = Type`, `cascade`,
`default`, `optional`, `clear`, `drop`, `was`.

## Kinds

| Declaration | Kept | Built on |
|---|---|---|
| `store = persistent` | durable, on this member | the member's SQLite file; table, `schema.lock` entry and migration come from the declaration |
| `store = ephemeral` / `ephemeral(cap = N)` | in memory, gone on restart; oldest rows beyond the cap (default 10 000) are evicted | one in-process in-memory SQLite, tables created on first use; no migration |
| `store = replicated` / `replicated(admit, verify, on_apply)` | shared across the mesh | the raft-replicated consistent store; every write is one raft transaction |
| `Kind = Cache` | in memory, bounded by `QUOTA` (cap, ttl, max bytes), never backed up or replicated | the same in-memory SQLite as ephemeral; expired rows are dropped before the next in-memory access |

A type can combine kinds:

| Combination | Meaning |
|---|---|
| persistent or replicated + `CACHED = true` | read-through cache: `get` serves from memory, fills on a miss, and drops a table's entries whenever that table announces a write; bounded by the type's `QUOTA` |
| any kind + `Secret<T>` field | the field is sealed with the installed `secret::Sealer` before it is stored; `Debug` and serialization print `<sealed>`; deserializing plaintext seals it; `reveal(why)` unseals and reports to the installed `RevealAudit` |
| any kind + `BlobRef` field | the large object lives in the blob store and the row keeps its key and size |

## What the macro emits

`#[orca::object(store = ...)]` emits one `impl db::store::Stored`. Only
`Kind` and `TABLES` are required; everything else has a default:

```rust
impl db::store::Stored for Scene {
    type Kind = db::store::Persistent;          // Persistent | Ephemeral | Cache | Replicated
    const TABLES: &'static [&'static str] = &["scenes"];
    const SEARCH: &'static [&'static str] = &[]; // fields marked `search`
    const CAP: usize = 0;                        // ephemeral(cap = N)
    const QUOTA: Quota = Quota::rows(Self::CAP); // cap / ttl / max_bytes
    const CACHED: bool = false;                  // read-through cache layer
}
```

`Quota::rows(n).ttl(d).max_bytes(b)` builds a quota in a const.

A replicated type that names hooks implements `db::store::Invariants`:

```rust
impl Invariants for Ledger {
    fn admit(&self, view: &View<'_>) -> bool { self.amount >= 0 }
}
```

`admit` and `verify` run on every member when the write applies, so a peer cannot
bypass them. `View` reads other stored rows.

Every write, on every kind, runs `Stored::validate` first and refuses with
`StoreError::Rejected`; replicated tables also run it at apply.

## Use

Every stored type has its verbs on itself through the blanket
`db::store::Record` trait:

```rust
Scene::get("id")?;
Scene::find(&filter)?;
Scene::list(&list)?;
Scene::count(&filter)?;
scene.save()?;              // upsert, the default write
scene.create()?;            // insert only; StoreError::Conflict if it exists
Scene::update("id", &changes)?;
Scene::delete("id")?;
Scene::delete_where(&filter)?;
Scene::related::<Shot, _>("id")?;
Scene::with::<Shot>(scenes)?;
Scene::watch();
```

`Store::<T>` is the same API spelled on the store:

```rust
Store::<Setting>::get("host.fqdn")?;
Store::<Setting>::find(&Filter::all().starts_with(SettingColumn::Key, "secrets."))?;
Store::<Book>::list(
    &List::of(Filter::all().eq(BookColumn::Shelf, "s"))
        .sort(BookColumn::Rank, SortDir::Desc)
        .search("dune")
        .after(cursor)
        .limit(50),
)?;
Store::<Setting>::count(&Filter::all())?;
Store::<Setting>::insert(&row)?;
Store::<Setting>::put(&row)?;
Store::<Shelf>::update("a", &ShelfChanges { label: Some("Poetry".into()) })?;
Store::<Setting>::delete("k")?;
Store::<Setting>::delete_where(&filter)?;
Store::<Shelf>::related::<Book, _>("a")?;
Store::<Shelf>::with::<Book>(shelves)?;
Store::<Setting>::watch();
Store::<Shelf>::atomically(|s| {
    s.put(&shelf)?;
    s.delete::<Book, _>("b1")
})?;
```

`Store::query(&Query<Q>)` pages an API resource query. Filters use the
generated `<Type>Column` enum, never strings.

`Store::atomically` is one SQLite transaction for persistent rows, one raft
transaction for replicated rows and one locked transaction for ephemeral rows.
Any error rolls back every write in the scope. Inside the scope, use the scope
`s`, not `Store`.

## Mixing kinds in one write

```rust
db::store::atomically(|s| {
    s.save(&ledger_entry)?;   // replicated
    s.save(&local_index)?;    // persistent
    s.save(&recent)?;         // ephemeral or cache
    Ok(())
})?;
```

`s.get`, `s.save`, `s.create` and `s.delete` take any kind. Guarantees:

1. Every write is validated while the closure runs; any error writes nothing.
2. Replicated writes commit first, as one raft transaction: all or nothing. If
   it is refused, nothing local is written.
3. Persistent writes then apply in one local transaction. Before the raft
   commit they are written to the outbox (`use_outbox(dir)` at startup). If the
   process dies after the raft commit, `replay_outbox()` at the next start
   applies them, but only when every replicated row still reads exactly as
   committed; an entry whose commit never landed (or was overwritten since) is
   discarded.
4. Ephemeral and cache writes apply last; they are lost on restart anyway.

`create` of a local row checks for the key during the closure.

## Memory

Ephemeral, cache and read-through rows are charged to one process-wide budget
(`set_budget(bytes)`, default 64 MiB) on top of each type's own `QUOTA`. A
type over its cap or `max_bytes` evicts its own least recently used rows; a
process over budget evicts the least recently used row of any type.
`usage()` reports rows, bytes and evictions per type; `pressure(n)` lists the
types evicted at least `n` times by budget pressure, which is what raises a
finding.

## Blobs

`Blobs::put(reader, max_bytes)` streams a content-addressed object
(`sha256/<hex>`); `Blobs::put_at(key, reader, max_bytes)` stores a keyed one.
Both refuse bodies over `max_bytes` while streaming. `Blobs::open`,
`Blobs::delete` and `Blobs::sweep(prefix, older_than, keep)` complete the
lifecycle. The backend is a `BlobBackend` installed by the storage seam
(`Blobs::install`); `Blobs::on_disk(dir)` is the local-disk fallback.

## Errors

Errors are `StoreError`: `NotFound`, `Conflict`, `Rejected(reason)`,
`Unavailable(reason)` or `Failed`.

Plugins reach the same API as `plugin_toolkit::db::store`.
