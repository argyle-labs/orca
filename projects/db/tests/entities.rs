use db::{Column as _, Db, DbError, Entity, Exec, FromRow, Order, sql};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Entity)]
#[entity(table = "probe_owners", pk = "id")]
#[has_many(name = "pets", entity = ProbePet, fk = "owner_id")]
struct ProbeOwner {
    id: String,
    name: String,
    age: i64,
    nickname: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, FromRow, Entity)]
#[entity(table = "probe_pets", pk = "id")]
#[belongs_to(name = "owner", entity = ProbeOwner, fk = "owner_id", references = "id")]
struct ProbePet {
    id: String,
    owner_id: String,
    species: String,
}

fn owner(id: &str, name: &str, age: i64) -> ProbeOwner {
    ProbeOwner {
        id: id.to_owned(),
        name: name.to_owned(),
        age,
        nickname: None,
    }
}

fn pet(id: &str, owner_id: &str, species: &str) -> ProbePet {
    ProbePet {
        id: id.to_owned(),
        owner_id: owner_id.to_owned(),
        species: species.to_owned(),
    }
}

fn probe_db(path: &std::path::Path) -> anyhow::Result<db::BlockingDb> {
    db::with_thread_db_path(path, || {
        let db = Db::process().blocking()?;
        db.write(
            sql!("CREATE TABLE probe_owners (id TEXT PRIMARY KEY, name TEXT NOT NULL, age INTEGER NOT NULL, nickname TEXT)"),
            &[],
        )?;
        db.write(
            sql!("CREATE TABLE probe_pets (id TEXT PRIMARY KEY, owner_id TEXT NOT NULL, species TEXT NOT NULL)"),
            &[],
        )?;
        Ok(db)
    })
}

fn with_probe_db(f: impl FnOnce(&db::BlockingDb)) -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    f(&probe_db(&dir.path().join("orca.db"))?);
    Ok(())
}

#[test]
fn entity_sql_is_generated_at_compile_time() {
    const SELECT: &str = ProbeOwner::SELECT.as_str();
    assert_eq!(SELECT, "SELECT id, name, age, nickname FROM probe_owners");
    assert_eq!(
        ProbeOwner::UPDATE.as_str(),
        "UPDATE probe_owners SET name = ?2, age = ?3, nickname = ?4 WHERE id = ?1"
    );
    assert_eq!(ProbePetCol::OwnerId.name(), "owner_id");
}

#[test]
fn entities_insert_find_update_upsert_and_delete() {
    with_probe_db(|db| {
        assert_eq!(owner("a", "ada", 36).insert(db).unwrap(), 1);
        assert!(matches!(
            owner("a", "dup", 1).insert(db),
            Err(DbError::Constraint(_))
        ));
        let mut ada = ProbeOwner::find(db, "a").unwrap().unwrap();
        assert_eq!(ada, owner("a", "ada", 36));
        ada.nickname = Some("countess".to_owned());
        assert_eq!(ada.update(db).unwrap(), 1);
        assert_eq!(ProbeOwner::find(db, "a").unwrap(), Some(ada));
        owner("a", "ada lovelace", 37).upsert(db).unwrap();
        owner("b", "bob", 20).upsert(db).unwrap();
        assert_eq!(ProbeOwner::all(db).unwrap().len(), 2);
        assert_eq!(
            ProbeOwner::find(db, "a").unwrap().map(|o| o.name),
            Some("ada lovelace".to_owned())
        );
        assert_eq!(ProbeOwner::delete(db, "b").unwrap(), 1);
        assert_eq!(ProbeOwner::find(db, "b").unwrap(), None);
    })
    .unwrap();
}

#[test]
fn filters_order_and_limit_compose() {
    with_probe_db(|db| {
        for (id, age) in [("a", 30), ("b", 40), ("c", 50), ("d", 60)] {
            owner(id, id, age).insert(db).unwrap();
        }
        let older: Vec<String> = ProbeOwner::filter(ProbeOwnerCol::Age.ge(&40))
            .filter(ProbeOwnerCol::Nickname.is_null())
            .order(ProbeOwnerCol::Age, Order::Desc)
            .limit(2)
            .all(db)
            .unwrap()
            .into_iter()
            .map(|o| o.id)
            .collect();
        assert_eq!(older, ["d", "c"]);
        assert_eq!(
            ProbeOwner::filter(ProbeOwnerCol::Name.eq("b"))
                .one(db)
                .unwrap()
                .age,
            40
        );
        assert_eq!(
            ProbeOwner::filter(ProbeOwnerCol::Age.gt(&99))
                .opt(db)
                .unwrap(),
            None
        );
        assert!(matches!(
            ProbeOwner::filter(ProbeOwnerCol::Age.gt(&99)).one(db),
            Err(DbError::NotFound)
        ));
    })
    .unwrap();
}

#[test]
fn has_many_and_belongs_to_load_in_one_query_each() {
    with_probe_db(|db| {
        for o in [
            owner("a", "ada", 1),
            owner("b", "bob", 2),
            owner("c", "cy", 3),
        ] {
            o.insert(db).unwrap();
        }
        for p in [
            pet("1", "a", "cat"),
            pet("2", "b", "dog"),
            pet("3", "a", "owl"),
        ] {
            p.insert(db).unwrap();
        }
        let owners = ProbeOwner::select()
            .order(ProbeOwnerCol::Id, Order::Asc)
            .all(db)
            .unwrap();
        let pets = ProbeOwner::load_pets(db, &owners).unwrap();
        let species: Vec<Vec<&str>> = pets
            .iter()
            .map(|group| group.iter().map(|p| p.species.as_str()).collect())
            .collect();
        assert_eq!(species, vec![vec!["cat", "owl"], vec!["dog"], vec![]]);
        let all_pets = ProbePet::all(db).unwrap();
        let owners_of: Vec<Option<String>> = ProbePet::load_owner(db, &all_pets)
            .unwrap()
            .into_iter()
            .map(|o| o.map(|o| o.name))
            .collect();
        assert_eq!(
            owners_of,
            [
                Some("ada".to_owned()),
                Some("bob".to_owned()),
                Some("ada".to_owned())
            ]
        );
        assert!(ProbeOwner::load_pets(db, &[]).unwrap().is_empty());
    })
    .unwrap();
}

#[test]
fn row_decodes_by_index_and_name() {
    with_probe_db(|db| {
        owner("a", "ada", 7).insert(db).unwrap();
        let (name, age): (String, u16) = db
            .query_one(
                sql!("SELECT name, age FROM probe_owners WHERE id = ?1"),
                &db::params!["a"],
            )
            .unwrap();
        assert_eq!((name.as_str(), age), ("ada", 7));
        assert!(matches!(
            db.query_one::<(String,)>(sql!("SELECT age FROM probe_owners"), &[]),
            Err(DbError::Decode { .. })
        ));
    })
    .unwrap();
}

#[test]
fn tx_rolls_back_on_error_and_commits_on_ok() {
    with_probe_db(|db| {
        let failed = db.tx(|tx| -> anyhow::Result<()> {
            owner("a", "ada", 1).insert(tx)?;
            anyhow::bail!("refused")
        });
        assert!(failed.is_err());
        assert_eq!(ProbeOwner::find(db, "a").unwrap(), None);
        db.tx(|tx| Ok(owner("a", "ada", 1).insert(tx)?)).unwrap();
        assert!(ProbeOwner::find(db, "a").unwrap().is_some());
    })
    .unwrap();
}

#[test]
fn a_busy_error_from_the_closure_is_never_retried() {
    with_probe_db(|db| {
        let attempts = AtomicUsize::new(0);
        let gave_up = db.tx(|tx| -> anyhow::Result<()> {
            attempts.fetch_add(1, Ordering::SeqCst);
            owner("a", "ada", 1).insert(tx)?;
            tx.write(
                sql!("INSERT INTO probe_owners VALUES ('a', 'ada', 1, NULL)"),
                &[],
            )?;
            Ok(())
        });
        assert!(gave_up.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);

        let attempts = AtomicUsize::new(0);
        let refused = db.tx(|_| -> anyhow::Result<()> {
            attempts.fetch_add(1, Ordering::SeqCst);
            anyhow::bail!("not busy")
        });
        assert!(refused.is_err());
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    })
    .unwrap();
}

#[test]
fn a_contended_tx_runs_its_closure_exactly_once() {
    with_probe_db(|db| {
        let (held, holding) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let db = db.clone();
            move || {
                db.tx(|tx| {
                    owner("h", "holder", 1).insert(tx)?;
                    held.send(())?;
                    released.recv()?;
                    Ok(())
                })
            }
        });
        holding.recv().unwrap();
        let runs = std::sync::Arc::new(AtomicUsize::new(0));
        let contender = std::thread::spawn({
            let db = db.clone();
            let runs = std::sync::Arc::clone(&runs);
            move || {
                db.tx(|tx| {
                    runs.fetch_add(1, Ordering::SeqCst);
                    Ok(owner("c", "contender", 2).insert(tx)?)
                })
            }
        });
        std::thread::park_timeout(std::time::Duration::from_millis(50));
        release.send(()).unwrap();
        holder.join().unwrap().unwrap();
        assert_eq!(contender.join().unwrap().unwrap(), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(ProbeOwner::all(db).unwrap().len(), 2);
    })
    .unwrap();
}

#[tokio::test]
async fn async_operations_run_off_the_runtime_and_honour_the_db_override() {
    let dir = tempfile::tempdir().unwrap();
    db::with_db_path(dir.path().join("orca.db"), async {
        let db = Db::process();
        db.execute(
            sql!("CREATE TABLE probe_kv (k TEXT PRIMARY KEY, v INTEGER NOT NULL)"),
            &[],
        )
        .await
        .unwrap();
        let key = String::from("k");
        assert_eq!(
            db.execute(
                sql!("INSERT INTO probe_kv VALUES (?1, ?2)"),
                &db::params![key, 5_i64]
            )
            .await
            .unwrap(),
            1
        );
        let rows: Vec<(String, i64)> = db
            .query(sql!("SELECT k, v FROM probe_kv"), &[])
            .await
            .unwrap();
        assert_eq!(rows, [("k".to_owned(), 5)]);
        let v: Option<(i64,)> = db
            .query_opt(
                sql!("SELECT v FROM probe_kv WHERE k = ?1"),
                &db::params!["missing"],
            )
            .await
            .unwrap();
        assert_eq!(v, None);
        let total = db
            .tx_async(|tx| {
                tx.write(sql!("UPDATE probe_kv SET v = v + 1"), &[])?;
                Ok(tx
                    .query_one::<(i64,)>(sql!("SELECT SUM(v) FROM probe_kv"), &[])?
                    .0)
            })
            .await
            .unwrap();
        assert_eq!(total, 6);
    })
    .await;
}
