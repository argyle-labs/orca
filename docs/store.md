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

## The three kinds

| Declaration | Kept | Built on |
|---|---|---|
| `store = persistent` | durable, on this member | the member's SQLite file; table, `schema.lock` entry and migration come from the declaration |
| `store = ephemeral` / `ephemeral(cap = N)` | in memory, gone on restart; oldest rows beyond the cap (default 10 000) are evicted | one in-process in-memory SQLite, tables created on first use; no migration |
| `store = replicated` / `replicated(admit, verify, on_apply)` | shared across the mesh | the raft-replicated consistent store; every write is one raft transaction |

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

The API is the same for every kind:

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

`atomically` is one SQLite transaction for persistent rows, one raft
transaction for replicated rows and one locked transaction for ephemeral rows.
Any error rolls back every write in the scope. Inside the scope, use the scope
`s`, not `Store`.

Errors are `StoreError`: `NotFound`, `Conflict`, `Rejected(reason)`,
`Unavailable(reason)` or `Failed`.

Plugins reach the same API as `plugin_toolkit::db::store`.
