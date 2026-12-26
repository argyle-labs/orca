use anyhow::Result;
use plugin_toolkit::endpoint_resource;
use utils::id::Id;

/// One `natural_key -> uuidv7` binding. `name` (PK) is the natural key; `uuid`
/// is the minted canonical identity, stored as its hyphenated string form.
#[endpoint_resource(
    plugin = "unit.identity",
    table = "unit_identities",
    skip = "create, update, delete"
)]
pub struct UnitIdentity {
    pub name: String,
    /// The canonical identity: a uuidv7, hyphenated string form.
    pub uuid: String,
    pub enabled: bool,
}

/// Resolve `natural_key` to its canonical uuidv7, minting one (time-ordered) on
/// first sight and persisting the binding so it is stable forever after.
pub fn resolve_or_mint(natural_key: &str) -> Result<Id> {
    bind(natural_key, Id::mint())
}

fn bind(natural_key: &str, minted: Id) -> Result<Id> {
    if let Some(row) = endpoint_db::get(natural_key)?
        && let Ok(existing) = row.uuid.parse::<Id>()
    {
        return Ok(remember(natural_key, existing));
    }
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
        Some(won) => won.uuid.parse::<Id>().map_or_else(
            |_| {
                tracing::warn!(natural_key, "unit identity: stored id is not a UUIDv7");
                MALFORMED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(natural_key.to_owned());
                Err(MalformedStoredId.into())
            },
            |id| Ok(remember(natural_key, id)),
        ),
        None => inserted
            .map(|()| minted)
            .map_err(|e| e.context(format!("persist the unit identity for '{natural_key}'"))),
    }
}

struct KnownIds {
    db: Option<std::path::PathBuf>,
    ids: std::collections::HashMap<String, Id>,
}

impl KnownIds {
    fn load(db: Option<std::path::PathBuf>) -> Result<Self> {
        let ids = endpoint_db::list()?
            .into_iter()
            .filter_map(|row| Some((row.name, row.uuid.parse::<Id>().ok()?)))
            .collect();
        Ok(Self { db, ids })
    }

    fn get(&self, natural_key: &str) -> Option<Id> {
        self.ids.get(natural_key).cloned()
    }

    fn remember(&mut self, natural_key: &str, id: &Id) {
        self.ids.insert(natural_key.to_owned(), id.clone());
    }
}

static KNOWN: std::sync::LazyLock<std::sync::RwLock<Option<KnownIds>>> =
    std::sync::LazyLock::new(std::sync::RwLock::default);

fn current_db() -> Option<std::path::PathBuf> {
    db::default_db_path().ok()
}

fn remember(natural_key: &str, id: Id) -> Id {
    let db = current_db();
    let mut known = KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if known.as_ref().is_none_or(|k| k.db != db) {
        match KnownIds::load(db) {
            Ok(loaded) => *known = Some(loaded),
            Err(e) => {
                tracing::warn!(error = %format!("{e:#}"), "unit identity: warming the id cache failed");
                return id;
            }
        }
    }
    if let Some(known) = known.as_mut() {
        known.remember(natural_key, &id);
    }
    drop(known);
    id
}

pub fn reload() -> Result<()> {
    let db = current_db();
    let mut known = KNOWN
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *known = Some(KnownIds::load(db)?);
    drop(known);
    Ok(())
}

pub fn lookup(natural_key: &str) -> Result<Option<Id>> {
    let db = current_db();
    Ok(KNOWN
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .filter(|known| known.db == db)
        .and_then(|known| known.get(natural_key)))
}

#[derive(Debug, Clone, Copy)]
pub struct MalformedStoredId;

impl std::fmt::Display for MalformedStoredId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the stored unit identity is not a UUIDv7")
    }
}

impl std::error::Error for MalformedStoredId {}

static MALFORMED: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
    std::sync::LazyLock::new(std::sync::Mutex::default);

#[must_use]
pub fn is_malformed(natural_key: &str) -> bool {
    MALFORMED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(natural_key)
}

fn retries(e: &anyhow::Error) -> bool {
    !e.is::<MalformedStoredId>()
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

static UNADOPTED: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeMap<String, Id>>> =
    std::sync::LazyLock::new(std::sync::Mutex::default);

pub fn queue_adopt(natural_key: &str, reported: &Id) {
    UNADOPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(natural_key.to_owned())
        .or_insert_with(|| reported.clone());
}

fn adopt_queued(errors: &mut Vec<anyhow::Error>) -> usize {
    let queued = std::mem::take(
        &mut *UNADOPTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let mut adopted = 0;
    for (key, reported) in queued {
        match bind(&key, reported.clone()) {
            Ok(_) => adopted += 1,
            Err(e) => {
                if retries(&e) {
                    queue_adopt(&key, &reported);
                }
                errors.push(e);
            }
        }
    }
    adopted
}

fn mint_unminted(errors: &mut Vec<anyhow::Error>) -> usize {
    let queued = std::mem::take(
        &mut *UNMINTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let mut minted = 0;
    for key in queued {
        match resolve_or_mint(&key) {
            Ok(_) => minted += 1,
            Err(e) => {
                if retries(&e) {
                    UNMINTED
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(key);
                }
                errors.push(e);
            }
        }
    }
    minted
}

pub fn mint_queued() -> Result<usize> {
    let mut errors = Vec::new();
    let bound = adopt_queued(&mut errors) + mint_unminted(&mut errors);
    if let Err(e) = reload() {
        errors.push(e);
    }
    if errors.is_empty() {
        return Ok(bound);
    }
    let summary = errors
        .iter()
        .map(|e| format!("{e:#}"))
        .collect::<Vec<_>>()
        .join("; ");
    Err(anyhow::anyhow!(
        "unit identity: {} failure(s) while binding queued ids: {summary}",
        errors.len()
    ))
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
    fn a_reported_id_is_adopted_off_the_read_path() {
        with_db(|| {
            let reported = Id::mint();
            queue_adopt("h\u{1f}/opt/stacks/arr", &reported);
            assert_eq!(stored("h\u{1f}/opt/stacks/arr"), 0);
            mint_queued().expect("adopt");
            assert_eq!(
                lookup("h\u{1f}/opt/stacks/arr").expect("lookup"),
                Some(reported.clone())
            );
            queue_adopt("h\u{1f}/opt/stacks/arr", &Id::mint());
            mint_queued().expect("adopt again");
            assert_eq!(
                lookup("h\u{1f}/opt/stacks/arr").expect("lookup"),
                Some(reported),
                "an id already held is never replaced"
            );
        });
    }

    #[test]
    fn a_malformed_row_neither_stalls_the_queue_nor_retries_forever() {
        with_db(|| {
            endpoint_db::insert(&EndpointRow {
                name: "h\u{1f}/opt/stacks/bad".to_owned(),
                uuid: "not-a-uuid".to_owned(),
                routes: plugin_toolkit::route::Routes::default(),
                enabled: true,
            })
            .expect("insert");
            queue_adopt("h\u{1f}/opt/stacks/bad", &Id::mint());
            assert_eq!(lookup_or_queue("cluster:a/lxc/302").expect("queue"), None);
            assert!(mint_queued().is_err());
            assert!(is_malformed("h\u{1f}/opt/stacks/bad"));
            assert!(
                lookup("cluster:a/lxc/302").expect("lookup").is_some(),
                "the mint queue drains and the cache reloads despite the adopt failure"
            );
            assert_eq!(
                mint_queued().expect("nothing left"),
                0,
                "a malformed row is not re-queued"
            );
        });
    }

    #[test]
    fn a_write_outside_the_resolver_is_seen_after_a_reload() {
        with_db(|| {
            assert_eq!(lookup("cluster:a/lxc/300").expect("lookup"), None);
            let id = Id::mint();
            endpoint_db::insert(&EndpointRow {
                name: "cluster:a/lxc/300".to_owned(),
                uuid: id.to_string(),
                routes: plugin_toolkit::route::Routes::default(),
                enabled: true,
            })
            .expect("insert");
            reload().expect("reload");
            assert_eq!(lookup("cluster:a/lxc/300").expect("lookup"), Some(id));
        });
    }

    #[test]
    fn the_cache_follows_the_active_database() {
        let minted = with_db(|| resolve_or_mint("cluster:a/lxc/301").expect("mint"));
        with_db(|| {
            assert_eq!(
                lookup("cluster:a/lxc/301").expect("lookup"),
                None,
                "a second database does not see the first one's ids"
            );
        });
        assert!(utils::id::is_uuidv7(minted.as_str()));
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
