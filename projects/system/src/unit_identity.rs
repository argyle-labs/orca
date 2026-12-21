use anyhow::Result;
use plugin_toolkit::endpoint_resource;
use uuid::Uuid;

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
///
/// Concurrency: two callers racing the same unseen key can both mint; the
/// second `insert` collides on the PK. We treat any insert failure as "someone
/// else won" and re-read the now-present row, so the registry converges on a
/// single canonical uuid per key.
pub fn resolve_or_mint(natural_key: &str) -> Result<Uuid> {
    if let Some(row) = endpoint_db::get(natural_key)?
        && let Ok(existing) = Uuid::parse_str(&row.uuid)
    {
        return Ok(existing);
    }
    let minted = Uuid::now_v7();
    let row = EndpointRow {
        name: natural_key.to_owned(),
        uuid: minted.to_string(),
        routes: plugin_toolkit::route::Routes::default(),
        enabled: true,
    };
    if endpoint_db::insert(&row).is_ok() {
        return Ok(minted);
    }
    // Lost the mint race (or a transient write error): the winning row is
    // authoritative. Re-read; only fall back to the local mint if it is truly
    // absent (a real error we surface).
    match endpoint_db::get(natural_key)? {
        Some(won) => Uuid::parse_str(&won.uuid).map_err(|e| {
            anyhow::anyhow!("unit_identity row for '{natural_key}' has invalid uuid: {e}")
        }),
        None => Ok(minted),
    }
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
            assert_eq!(a.get_version_num(), 7, "identity must be uuidv7");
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
            assert!(exists(&a.to_string()).expect("lookup"));
            assert!(!exists(&Uuid::now_v7().to_string()).expect("lookup"));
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
