use contract::api::SortDir;

use super::{Invariants, List, Store, StoreError, StoreFilter, View};

#[orca::object(store = persistent, table = "store_shelves")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shelf {
    #[orca(key)]
    id: String,
    #[orca(index, search)]
    label: String,
}

#[orca::object(store = persistent, table = "store_books")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Book {
    #[orca(key)]
    id: String,
    #[orca(references = Shelf, cascade)]
    shelf: String,
    #[orca(sort)]
    rank: i64,
}

impl Book {
    fn new(id: &str, shelf: &str, rank: i64) -> Self {
        Self {
            id: id.to_owned(),
            shelf: shelf.to_owned(),
            rank,
        }
    }
}

#[orca::object(store = ephemeral(cap = 3), table = "store_recent")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Recent {
    #[orca(key)]
    id: String,
    seen: i64,
}

#[orca::object(store = replicated(admit), table = "store_ledger")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Ledger {
    #[orca(key)]
    id: String,
    amount: i64,
}

impl Invariants for Ledger {
    fn admit(&self, _view: &View<'_>) -> Result<(), String> {
        if self.amount < 0 {
            return Err(format!("amount {} is negative", self.amount));
        }
        Ok(())
    }
}

fn shelf(id: &str, label: &str) -> Shelf {
    Shelf {
        id: id.to_owned(),
        label: label.to_owned(),
    }
}

fn in_db(test: impl FnOnce()) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    let conn = crate::open_unencrypted(&path).unwrap();
    for schema in [
        &<Shelf as crate::schema::DeclaredTable>::SCHEMA,
        &<Book as crate::schema::DeclaredTable>::SCHEMA,
        &<Ledger as crate::schema::DeclaredTable>::SCHEMA,
    ] {
        conn.execute_batch(&crate::schema::create_sql(schema))
            .unwrap();
    }
    drop(conn);
    crate::with_thread_db_path(&path, test);
}

#[test]
fn persistent_crud_round_trips_with_typed_errors() {
    in_db(|| {
        Store::<Shelf>::insert(&shelf("a", "Fiction")).unwrap();
        assert!(matches!(
            Store::<Shelf>::insert(&shelf("a", "Again")),
            Err(StoreError::Conflict)
        ));
        let changed = Store::<Shelf>::update(
            "a",
            &ShelfChanges {
                label: Some("Poetry".to_owned()),
            },
        )
        .unwrap();
        assert_eq!(changed.label, "Poetry");
        assert!(matches!(
            Store::<Shelf>::update("zz", &ShelfChanges::default()),
            Err(StoreError::NotFound)
        ));
        Store::<Shelf>::put(&shelf("b", "Prose")).unwrap();
        let found = Store::<Shelf>::find(&StoreFilter::all().starts_with(ShelfColumn::Label, "Po"))
            .unwrap();
        assert_eq!(found, [shelf("a", "Poetry")]);
        assert_eq!(Store::<Shelf>::count(&StoreFilter::all()).unwrap(), 2);
        assert!(Store::<Shelf>::delete("b").unwrap());
        assert!(!Store::<Shelf>::delete("b").unwrap());
        assert_eq!(Store::<Shelf>::get("b").unwrap(), None);
    });
}

#[test]
fn filtered_keyset_pages_walk_every_row_once() {
    in_db(|| {
        Store::<Shelf>::put(&shelf("s", "Main")).unwrap();
        Store::<Shelf>::put(&shelf("t", "Other")).unwrap();
        for rank in 0..7 {
            Store::<Book>::put(&Book::new(&format!("b{rank}"), "s", rank)).unwrap();
        }
        Store::<Book>::put(&Book::new("x", "t", 3)).unwrap();
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let page = Store::<Book>::list(
                &List::of(StoreFilter::all().eq(BookColumn::Shelf, "s"))
                    .sort(BookColumn::Rank, SortDir::Desc)
                    .after(cursor)
                    .limit(3),
            )
            .unwrap();
            seen.extend(page.items.into_iter().map(|b| b.rank));
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen, [6, 5, 4, 3, 2, 1, 0]);
        let searched = Store::<Shelf>::list(&List::of(StoreFilter::all()).search("oth")).unwrap();
        assert_eq!(searched.items, [shelf("t", "Other")]);
    });
}

#[test]
fn a_parent_reads_its_children() {
    in_db(|| {
        Store::<Shelf>::put(&shelf("s", "Main")).unwrap();
        Store::<Book>::put(&Book::new("b1", "s", 1)).unwrap();
        Store::<Book>::put(&Book::new("b2", "s", 2)).unwrap();
        let mut books = Store::<Shelf>::related::<Book, _>("s").unwrap();
        books.sort_by_key(|b| b.rank);
        assert_eq!(books, [Book::new("b1", "s", 1), Book::new("b2", "s", 2)]);
        let grouped = Store::<Shelf>::with::<Book>(Store::<Shelf>::all().unwrap()).unwrap();
        assert_eq!(grouped.first().map(|(_, books)| books.len()), Some(2));
    });
}

#[test]
fn atomically_rolls_back_every_write_when_one_fails() {
    in_db(|| {
        Store::<Shelf>::put(&shelf("keep", "Kept")).unwrap();
        let failed = Store::<Shelf>::atomically(|s| {
            s.save(&shelf("new", "New"))?;
            s.delete::<Shelf, _>("keep")?;
            s.create(&shelf("new", "Twice"))
        });
        assert!(matches!(failed, Err(StoreError::Conflict)));
        assert_eq!(Store::<Shelf>::get("new").unwrap(), None);
        assert!(Store::<Shelf>::get("keep").unwrap().is_some());
    });
}

#[test]
fn ephemeral_rows_keep_only_the_newest_up_to_the_cap() {
    for seen in 0..5 {
        Store::<Recent>::put(&Recent {
            id: format!("r{seen}"),
            seen,
        })
        .unwrap();
    }
    let mut kept: Vec<i64> = Store::<Recent>::all()
        .unwrap()
        .into_iter()
        .map(|r| r.seen)
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, [2, 3, 4]);
    let changed = Store::<Recent>::update("r4", &RecentChanges { seen: Some(9) }).unwrap();
    assert_eq!(changed.seen, 9);
    assert_eq!(
        Store::<Recent>::delete_where(&StoreFilter::all().eq(RecentColumn::Seen, &9_i64)).unwrap(),
        1
    );
}

#[test]
fn replicated_writes_go_through_consensus_and_honour_admit() {
    crate::consistent::testing::solo();
    in_db(|| {
        Store::<Ledger>::put(&Ledger {
            id: "l".to_owned(),
            amount: 5,
        })
        .unwrap();
        let updated = Store::<Ledger>::update("l", &LedgerChanges { amount: Some(7) }).unwrap();
        assert_eq!(updated.amount, 7);
        assert_eq!(
            Store::<Ledger>::get("l").unwrap().map(|l| l.amount),
            Some(7)
        );
        assert!(matches!(
            Store::<Ledger>::put(&Ledger {
                id: "bad".to_owned(),
                amount: -1,
            }),
            Err(StoreError::Rejected(_) | StoreError::Unavailable(_) | StoreError::Failed(_))
        ));
        assert_eq!(Store::<Ledger>::get("bad").unwrap(), None);
        assert!(Store::<Ledger>::delete("l").unwrap());
        assert_eq!(Store::<Ledger>::count(&StoreFilter::all()).unwrap(), 0);
    });
}

#[orca::object(table = "store_sessions")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Session {
    #[orca(key)]
    id: String,
    user: String,
}

impl super::Stored for Session {
    type Tier = super::Cache;
    const TABLES: &'static [&'static str] = &["store_sessions"];
    const QUOTA: super::Quota = super::Quota::rows(0).ttl(std::time::Duration::ZERO);
}

#[orca::object(table = "store_profiles")]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Profile {
    #[orca(key)]
    id: String,
    name: String,
    token: super::Sealed<String>,
}

impl super::Stored for Profile {
    type Tier = super::Persistent;
    const TABLES: &'static [&'static str] = &["store_profiles"];
    const CACHED: bool = true;
}

fn in_store_db(test: impl FnOnce()) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orca.db");
    let conn = crate::open_unencrypted(&path).unwrap();
    for schema in [
        &<Shelf as crate::schema::DeclaredTable>::SCHEMA,
        &<Ledger as crate::schema::DeclaredTable>::SCHEMA,
        &<Profile as crate::schema::DeclaredTable>::SCHEMA,
    ] {
        conn.execute_batch(&crate::schema::create_sql(schema))
            .unwrap();
    }
    drop(conn);
    crate::with_thread_db_path(&path, test);
}

#[test]
fn methods_live_on_the_type_and_save_upserts_while_create_refuses() {
    use super::StoredRecord;
    in_db(|| {
        shelf("r", "One").save().unwrap();
        shelf("r", "Two").save().unwrap();
        assert!(matches!(
            shelf("r", "Three").create(),
            Err(StoreError::Conflict)
        ));
        assert_eq!(
            Shelf::get("r").unwrap().map(|s| s.label),
            Some("Two".to_owned())
        );
        assert_eq!(Shelf::count(&StoreFilter::all()).unwrap(), 1);
        assert!(Shelf::delete("r").unwrap());
    });
}

#[test]
fn a_cache_kind_row_past_its_ttl_is_gone() {
    use super::StoredRecord;
    Session {
        id: "s".to_owned(),
        user: "u".to_owned(),
    }
    .save()
    .unwrap();
    assert_eq!(Session::get("s").unwrap(), None);
}

#[test]
fn secret_fields_are_sealed_at_rest_redacted_and_revealed_on_request() {
    use super::StoredRecord;
    super::secret::testing::sealing();
    in_store_db(|| {
        let profile = Profile {
            id: "p".to_owned(),
            name: "n".to_owned(),
            token: super::Sealed::seal(&"hunter2".to_owned()).unwrap(),
        };
        profile.save().unwrap();
        assert!(!format!("{profile:?}").contains("hunter2"));
        assert_eq!(
            serde_json::to_string(&profile.token).unwrap(),
            "\"<sealed>\""
        );
        let raw: Vec<u8> = crate::table::reading(|tx| {
            Ok(tx
                .conn()
                .query_row("SELECT token FROM store_profiles", [], |r| r.get(0))?)
        })
        .unwrap();
        assert!(!raw.windows(7).any(|w| w == b"hunter2"));
        let back = Profile::get("p").unwrap().unwrap();
        assert!(super::cache::cached(
            "store_profiles",
            &[rusqlite::types::Value::Text("p".to_owned())]
        ));
        assert_eq!(back.token.reveal("test").unwrap(), "hunter2");
    });
}

#[test]
fn atomically_mixes_kinds_replicated_first_then_local() {
    use super::StoredRecord;
    crate::consistent::testing::solo();
    in_store_db(|| {
        let outbox = tempfile::tempdir().unwrap();
        super::use_outbox(outbox.path()).unwrap();
        super::atomically(|s| {
            s.save(&Ledger {
                id: "m".to_owned(),
                amount: 1,
            })?;
            s.save(&shelf("m", "Mixed"))?;
            s.save(&Recent {
                id: "mixed".to_owned(),
                seen: 1,
            })
        })
        .unwrap();
        assert!(Ledger::get("m").unwrap().is_some());
        assert!(Shelf::get("m").unwrap().is_some());
        assert!(Recent::get("mixed").unwrap().is_some());
        let refused = super::atomically(|s| {
            s.save(&Ledger {
                id: "n".to_owned(),
                amount: -1,
            })?;
            s.save(&shelf("n", "Never"))
        });
        assert!(refused.is_err());
        assert_eq!(Shelf::get("n").unwrap(), None);
        assert_eq!(super::replay_outbox().unwrap(), 0);
    });
}
