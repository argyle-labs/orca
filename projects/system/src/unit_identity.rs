use anyhow::Result;
use plugin_toolkit::endpoint_resource;
use utils::id::Id;

/// One `natural_key -> uuidv7` binding. `name` (PK) is the natural key; `uuid`
/// is the minted canonical identity, stored as its hyphenated string form.
#[endpoint_resource(plugin = "unit.identity", table = "unit_identities")]
pub struct UnitIdentity {
    pub name: String,
    /// The canonical identity: a uuidv7, hyphenated string form.
    pub uuid: String,
    pub enabled: bool,
}

/// Resolve `natural_key` to its canonical uuidv7, minting one (time-ordered) on
/// first sight and persisting the binding so it is stable forever after.
pub fn resolve_or_mint(natural_key: &str) -> Result<Id> {
    if let Some(row) = endpoint_db::get(natural_key)?
        && let Ok(existing) = row.uuid.parse::<Id>()
    {
        return Ok(remember(natural_key, existing));
    }
    let minted = Id::mint();
    let row = EndpointRow {
        name: natural_key.to_owned(),
        uuid: minted.to_string(),
        routes: plugin_toolkit::route::Routes::default(),
        enabled: true,
    };
    let inserted = endpoint_db::insert(&row);
    if inserted.is_ok() {
        return Ok(remember(natural_key, minted));
    }
    match endpoint_db::get(natural_key)? {
        Some(won) => won
            .uuid
            .parse::<Id>()
            .map(|id| remember(natural_key, id))
            .map_err(|e| anyhow::anyhow!("unit_identity row for '{natural_key}': {e}")),
        None => inserted
            .map(|()| minted)
            .map_err(|e| e.context(format!("persist the unit identity for '{natural_key}'"))),
    }
}

type KnownIds = std::collections::HashMap<String, Id>;

static KNOWN: std::sync::LazyLock<std::sync::RwLock<Option<KnownIds>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

fn remember(natural_key: &str, id: Id) -> Id {
    if let Some(known) = KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        known.insert(natural_key.to_owned(), id.clone());
    }
    id
}

fn load_known() -> Result<KnownIds> {
    Ok(endpoint_db::list()?
        .into_iter()
        .filter_map(|row| Some((row.name, row.uuid.parse::<Id>().ok()?)))
        .collect())
}

pub fn lookup(natural_key: &str) -> Result<Option<Id>> {
    if let Some(known) = KNOWN
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        return Ok(known.get(natural_key).cloned());
    }
    let loaded = load_known()?;
    let found = loaded.get(natural_key).cloned();
    KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert(loaded);
    Ok(found)
}

static UNMINTED: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
    std::sync::LazyLock::new(std::sync::Mutex::default);

pub fn lookup_or_queue(natural_key: &str) -> Result<Option<Id>> {
    let found = lookup(natural_key)?;
    if found.is_none() {
        UNMINTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(natural_key.to_owned());
    }
    Ok(found)
}

pub fn mint_queued() -> Result<usize> {
    let queued = std::mem::take(
        &mut *UNMINTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let mut minted = 0;
    let mut first_error = None;
    for key in queued {
        match resolve_or_mint(&key) {
            Ok(_) => minted += 1,
            Err(e) => {
                UNMINTED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key);
                first_error.get_or_insert(e);
            }
        }
    }
    first_error.map_or(Ok(minted), Err)
}

#[must_use]
pub fn spawn_mint_task() -> tokio::task::JoinHandle<()> {
    crate::periodic::spawn(
        crate::periodic::PeriodicSpec {
            name: "unit.identity.mint.run",
            initial_delay: std::time::Duration::ZERO,
            interval: std::time::Duration::from_mins(1),
        },
        crate::periodic::boxed(|| async move {
            tokio::task::spawn_blocking(mint_queued).await??;
            Ok(())
        }),
    )
}

pub fn exists(uuid: &str) -> Result<bool> {
    db::pool::with_read_pooled_or_open(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM unit_identities WHERE uuid = ?1)",
            [uuid],
            |r| r.get::<_, bool>(0),
        )?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_db<T>(f: impl FnOnce() -> T) -> T {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("unit-identity.db");
        db::with_thread_db_path(&path, || {
            let conn = db::open_default().expect("open temp db");
            db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
            drop(conn);
            f()
        })
    }

    #[test]
    fn mint_is_stable_for_the_same_key() {
        with_db(|| {
            let a = resolve_or_mint("cluster:a/lxc/100").expect("mint");
            let b = resolve_or_mint("cluster:a/lxc/100").expect("resolve");
            assert_eq!(a, b, "the same natural key must resolve to the same uuid");
            // uuidv7 (version nibble == 7).
            assert!(utils::id::is_uuidv7(a.as_str()), "identity must be uuidv7");
        });
    }

    fn stored(natural_key: &str) -> i64 {
        db::open_default()
            .expect("open")
            .query_row(
                "SELECT COUNT(*) FROM unit_identities WHERE name = ?1",
                [natural_key],
                |r| r.get(0),
            )
            .expect("count")
    }

    #[test]
    fn lookup_reads_and_never_mints() {
        with_db(|| {
            assert_eq!(lookup("cluster:a/lxc/200").expect("lookup"), None);
            assert_eq!(stored("cluster:a/lxc/200"), 0);
            let minted = resolve_or_mint("cluster:a/lxc/200").expect("mint");
            assert_eq!(lookup("cluster:a/lxc/200").expect("lookup"), Some(minted));
        });
    }

    #[test]
    fn a_queued_miss_is_minted_off_the_read_path() {
        with_db(|| {
            assert_eq!(lookup_or_queue("cluster:a/lxc/201").expect("lookup"), None);
            assert_eq!(stored("cluster:a/lxc/201"), 0);
            assert!(mint_queued().expect("mint queued") >= 1);
            let minted = lookup("cluster:a/lxc/201")
                .expect("lookup")
                .expect("minted");
            assert!(utils::id::is_uuidv7(minted.as_str()));
        });
    }

    #[test]
    fn a_failed_persist_is_an_error() {
        with_db(|| {
            db::open_default()
                .expect("open")
                .execute_batch(
                    "CREATE TRIGGER refuse_units BEFORE INSERT ON unit_identities
                     BEGIN SELECT RAISE(ABORT, 'refused'); END;",
                )
                .expect("trigger");
            let err = resolve_or_mint("cluster:a/lxc/202").expect_err("persist refused");
            assert!(format!("{err:#}").contains("cluster:a/lxc/202"), "{err:#}");
            assert_eq!(lookup("cluster:a/lxc/202").expect("lookup"), None);
        });
    }

    #[test]
    fn uuid_lookup_is_indexed() {
        with_db(|| {
            let conn = db::open_default().expect("open");
            let plan: String = conn
                .query_row(
                    "EXPLAIN QUERY PLAN SELECT 1 FROM unit_identities WHERE uuid = 'x'",
                    [],
                    |r| r.get(3),
                )
                .expect("plan");
            assert!(plan.contains("unit_identities_uuid"), "{plan}");
        });
    }

    #[test]
    fn exists_finds_only_minted_ids() {
        with_db(|| {
            let a = resolve_or_mint("cluster:a/lxc/102").expect("mint");
            assert!(exists(a.as_str()).expect("lookup"));
            assert!(!exists(Id::mint().as_str()).expect("lookup"));
        });
    }

    #[test]
    fn distinct_keys_get_distinct_ids() {
        with_db(|| {
            let a = resolve_or_mint("cluster:a/lxc/100").expect("mint a");
            let b = resolve_or_mint("cluster:a/lxc/101").expect("mint b");
            assert_ne!(
                a, b,
                "distinct real units must not collapse to one identity"
            );
        });
    }
}
