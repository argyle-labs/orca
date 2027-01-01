use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use utils::json::ReplicaJson;
use utils::sync::LockExt;

use ::replicate::ReplicatedRegistration;
use anyhow::Result;
use rusqlite::Connection;
use tokio::sync::broadcast;

#[must_use]
pub fn registrations() -> Vec<&'static ReplicatedRegistration> {
    let mut v: Vec<_> = inventory::iter::<ReplicatedRegistration>().collect();
    v.sort_by_key(|r| r.name);
    v
}

#[must_use]
pub fn is_registered(name: &str) -> bool {
    inventory::iter::<ReplicatedRegistration>().any(|r| r.name == name)
}

#[must_use]
pub fn registered_entity(name: &str) -> Option<&'static str> {
    inventory::iter::<ReplicatedRegistration>()
        .find(|r| r.name == name)
        .map(|r| r.name)
}

pub fn export_all(conn: &Connection) -> Result<BTreeMap<String, ReplicaJson>> {
    let mut out = BTreeMap::new();
    for reg in registrations() {
        out.insert(reg.name.to_owned(), (reg.export)(conn)?);
    }
    Ok(out)
}

pub fn merge_bundle(conn: &Connection, mut bundle: BTreeMap<String, ReplicaJson>) -> Result<usize> {
    let rows: usize = bundle
        .values()
        .map(|v| v.as_array().map_or(0, Vec::len))
        .sum();
    if rows > ::replicate::replicate_table::MAX_BUNDLE_ROWS {
        ::replicate::replicate_table::audit_reject("*", &rows, "bundle exceeds row cap");
        return Ok(0);
    }
    let mut total = 0;

    if let Some(rows) = bundle.remove(crate::replication_ops::ENTITY)
        && let Some(reg) = registrations()
            .into_iter()
            .find(|r| r.name == crate::replication_ops::ENTITY)
    {
        match (reg.merge)(conn, rows) {
            Ok(n) => total += n,
            Err(e) => tracing::warn!("[replicate] merge of op-log failed: {e:#}"),
        }
    }

    for reg in registrations() {
        if reg.name == crate::replication_ops::ENTITY {
            continue;
        }
        if let Some(rows) = bundle.remove(reg.name) {
            match (reg.merge)(conn, rows) {
                Ok(n) => {
                    total += n;
                    if n > 0 && reg.name == "mesh_peers" {
                        crate::mesh::roster_written();
                    }
                    if n > 0 {
                        ::replicate::run_apply_hooks(conn, reg.name);
                    }
                }
                Err(e) => tracing::warn!("[replicate] merge of '{}' failed: {e:#}", reg.name),
            }
        }
    }

    let deleted = match crate::replication_ops::apply_pending_deletes(conn) {
        Ok(n) if n > 0 => {
            tracing::debug!("[replicate] applied {n} pending delete(s)");
            n
        }
        Ok(_) => 0,
        Err(e) => {
            tracing::warn!("[replicate] apply_pending_deletes failed: {e:#}");
            0
        }
    };

    if total > 0 || deleted > 0 {
        invalidate_all_roots();
        for hook in inventory::iter::<MergeHook> {
            if let Err(e) = (hook.run)(conn) {
                tracing::warn!("[replicate] post-merge hook '{}' failed: {e:#}", hook.name);
            }
        }
    }

    Ok(total)
}

#[derive(Debug, Clone, Copy)]
pub struct PeerVersionGate {
    pub table: &'static str,
    pub since: &'static str,
}

inventory::collect!(PeerVersionGate);

static PEER_VERSIONS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

pub fn note_peer_version(conn: &Connection, peer_id: &str, version: &str) -> Result<()> {
    let roster: std::collections::BTreeSet<String> = conn
        .prepare("SELECT peer_id FROM mesh_peers")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut versions = PEER_VERSIONS.locked();
    versions.retain(|peer, _| roster.contains(peer));
    if roster.contains(peer_id) {
        versions.insert(peer_id.to_owned(), version.to_owned());
    }
    drop(versions);
    Ok(())
}

#[must_use]
pub fn withheld_from(peer_id: &str) -> Vec<&'static str> {
    let version = PEER_VERSIONS.locked().get(peer_id).cloned();
    inventory::iter::<PeerVersionGate>()
        .filter(|gate| {
            version
                .as_deref()
                .is_none_or(|v| utils::version::below(v, gate.since))
        })
        .map(|gate| gate.table)
        .collect()
}

pub fn withhold<V>(peer_id: &str, bundle: &mut BTreeMap<String, V>) {
    for table in withheld_from(peer_id) {
        bundle.remove(table);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MergeHook {
    pub name: &'static str,
    pub run: fn(&Connection) -> Result<()>,
}

inventory::collect!(MergeHook);

const WRITE_NOTIFY_CAPACITY: usize = 256;

fn write_notify_sender() -> &'static broadcast::Sender<&'static str> {
    static SENDER: OnceLock<broadcast::Sender<&'static str>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, _rx) = broadcast::channel(WRITE_NOTIFY_CAPACITY);
        tx
    })
}

pub fn notify_write(entity: &'static str) {
    invalidate_root(entity);
    announce(entity);
}

pub(crate) fn announce(entity: &'static str) {
    drop(write_notify_sender().send(entity));
}

#[must_use]
pub fn subscribe() -> broadcast::Receiver<&'static str> {
    write_notify_sender().subscribe()
}

const MERGED: &str = "*";

inventory::submit! {
    MergeHook {
        name: "watch",
        run: |_conn| {
            announce(MERGED);
            Ok(())
        },
    }
}

#[derive(Debug)]
struct ReplicatedChanges {
    entities: &'static [&'static str],
    rx: broadcast::Receiver<&'static str>,
}

impl contract::resource::ChangeFeed for ReplicatedChanges {
    fn next(&mut self) -> utils::BoxFuture<'_, contract::resource::ChangeSignal> {
        use contract::resource::ChangeSignal;
        use tokio::sync::broadcast::error::RecvError;
        Box::pin(async move {
            loop {
                match self.rx.recv().await {
                    Ok(entity) if entity == MERGED || self.entities.contains(&entity) => {
                        return ChangeSignal::Changed;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => return ChangeSignal::Lagged,
                    Err(RecvError::Closed) => return ChangeSignal::Closed,
                }
            }
        })
    }
}

#[must_use]
pub fn changes(entities: &'static [&'static str]) -> Box<dyn contract::resource::ChangeFeed> {
    Box::new(ReplicatedChanges {
        entities,
        rx: subscribe(),
    })
}

use sha2::{Digest, Sha256};

type RootMap = std::collections::HashMap<&'static str, String>;
static ROOTS_CACHE: OnceLock<Mutex<std::collections::HashMap<String, RootMap>>> = OnceLock::new();

fn roots_cache() -> &'static Mutex<std::collections::HashMap<String, RootMap>> {
    ROOTS_CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn cache_key(conn: &Connection) -> Option<String> {
    match conn.path() {
        Some(p) if !p.is_empty() && p != ":memory:" => Some(p.to_owned()),
        _ => None,
    }
}

pub fn invalidate_root(entity: &str) {
    for m in roots_cache().locked().values_mut() {
        m.remove(entity);
    }
}

pub fn invalidate_all_roots() {
    roots_cache().locked().clear();
}

fn compute_root(conn: &Connection, reg: &ReplicatedRegistration) -> Result<String> {
    root_of((reg.export)(conn)?, reg.unhashed)
}

pub(crate) fn root_of(mut rows: ReplicaJson, unhashed: &[&str]) -> Result<String> {
    if let Some(arr) = rows.as_array_mut() {
        for obj in arr.iter_mut().filter_map(ReplicaJson::as_object_mut) {
            for key in unhashed {
                obj.remove(*key);
            }
        }
    }
    let canonical = serde_json::to_vec(&rows)?;
    let mut hasher = Sha256::new();
    hasher.update(&canonical);
    let digest = hasher.finalize();
    Ok(hex::encode(digest))
}

pub fn roots(conn: &Connection) -> Result<BTreeMap<String, String>> {
    let key = cache_key(conn);
    let mut out = BTreeMap::new();
    for reg in registrations() {
        let cached = key.as_ref().and_then(|k| {
            roots_cache()
                .locked()
                .get(k)
                .and_then(|m| m.get(reg.name).cloned())
        });
        let hex = if let Some(h) = cached {
            h
        } else {
            let h = compute_root(conn, reg)?;
            if let Some(k) = key.as_ref() {
                roots_cache()
                    .locked()
                    .entry(k.clone())
                    .or_default()
                    .insert(reg.name, h.clone());
            }
            h
        };
        out.insert(reg.name.to_owned(), hex);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;
    use crate::testing::{fx_delete, fx_find, fx_insert};

    fn notify_test_lock() -> &'static tokio::sync::Mutex<()> {
        static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
        L.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    #[test]
    fn a_peer_removed_from_the_roster_loses_its_recorded_version() {
        let conn = test_conn().unwrap();
        let join = |peer: &str| {
            conn.execute(
                "INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at)
                 VALUES (?1, ?1, '', 0, 0)",
                rusqlite::params![peer],
            )
            .unwrap();
        };
        join("gone");
        join("kept");
        note_peer_version(&conn, "gone", "0.2.28").unwrap();
        assert!(PEER_VERSIONS.locked().contains_key("gone"));
        conn.execute("DELETE FROM mesh_peers WHERE peer_id = 'gone'", [])
            .unwrap();
        note_peer_version(&conn, "kept", "0.2.28").unwrap();
        note_peer_version(&conn, "stranger", "0.2.28").unwrap();
        let versions = PEER_VERSIONS.locked().clone();
        assert!(!versions.contains_key("gone"));
        assert!(!versions.contains_key("stranger"));
        assert!(versions.contains_key("kept"));
    }

    #[test]
    fn roots_are_deterministic_for_identical_state() {
        let a = test_conn().unwrap();
        let b = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "h", "2026-01-01T00:00:00Z");
        fx_insert(&b, "u1", "scott", "h", "2026-01-01T00:00:00Z");
        assert_eq!(roots(&a).unwrap(), roots(&b).unwrap());
    }

    #[test]
    fn merge_resolves_divergent_id_same_username_via_natural_key() {
        let a = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "old-hash", "2026-01-01T00:00:00Z");

        let bundle: BTreeMap<String, ReplicaJson> = std::iter::once((
            "replica_fixture".to_owned(),
            serde_json::json!([{
                "id": "u2",
                "name": "scott",
                "name_lower": "scott",
                "payload": "new-hash",
                "updated_at": "2026-02-01T00:00:00Z"
            }]),
        ))
        .collect();

        let merged = merge_bundle(&a, bundle).unwrap();
        assert_eq!(merged, 1, "the newer peer row should be merged");

        let count: i64 = a
            .query_row("SELECT COUNT(*) FROM replica_fixture", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1, "must not create a second row for the same key");
        let (id, payload) = fx_find(&a, "scott").unwrap();
        assert_eq!(
            id, "u1",
            "local pk must be preserved so FK refs stay intact"
        );
        assert_eq!(payload, "new-hash", "LWW: newer peer fields win");
    }

    #[test]
    fn merge_skips_older_peer_row_on_natural_key_collision() {
        let a = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "keep-hash", "2026-03-01T00:00:00Z");
        let bundle: BTreeMap<String, ReplicaJson> = std::iter::once((
            "replica_fixture".to_owned(),
            serde_json::json!([{
                "id": "u2",
                "name": "scott",
                "name_lower": "scott",
                "payload": "stale-hash",
                "updated_at": "2026-01-01T00:00:00Z"
            }]),
        ))
        .collect();
        let merged = merge_bundle(&a, bundle).unwrap();
        assert_eq!(merged, 0, "older peer row must be skipped");
        let (_, payload) = fx_find(&a, "scott").unwrap();
        assert_eq!(
            payload, "keep-hash",
            "fresher local data must not be regressed"
        );
    }

    #[test]
    fn delete_propagates_and_never_resurrects_under_mutual_merge() {
        let a = test_conn().unwrap();
        let b = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "h", "2026-01-01T00:00:00Z");
        fx_insert(&b, "u1", "scott", "h", "2026-01-01T00:00:00Z");

        assert!(fx_delete(&a, "u1"));
        assert!(fx_find(&a, "scott").is_none());

        merge_bundle(&a, export_all(&b).unwrap()).unwrap();
        assert!(
            fx_find(&a, "scott").is_none(),
            "stale peer row must not resurrect the deleted row on A"
        );

        merge_bundle(&b, export_all(&a).unwrap()).unwrap();
        assert!(
            fx_find(&b, "scott").is_none(),
            "delete op must propagate and remove the row on B"
        );
    }

    #[test]
    fn recreate_after_delete_propagates_and_survives() {
        let a = test_conn().unwrap();
        let b = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "h1", "2026-01-01T00:00:00Z");
        merge_bundle(&b, export_all(&a).unwrap()).unwrap();

        fx_delete(&a, "u1");
        fx_insert(&a, "u2", "scott", "h2", "2026-02-01T00:00:00Z");

        merge_bundle(&b, export_all(&a).unwrap()).unwrap();
        let got = fx_find(&b, "scott");
        assert!(
            got.is_some(),
            "re-created row must propagate, not stay deleted"
        );
        assert_eq!(got.unwrap().1, "h2", "newer re-create fields win");
    }

    #[test]
    fn roots_change_when_rows_differ() {
        let a = test_conn().unwrap();
        let b = test_conn().unwrap();
        fx_insert(&a, "u1", "scott", "h", "2026-01-01T00:00:00Z");
        assert_ne!(
            roots(&a).unwrap().get("replica_fixture"),
            roots(&b).unwrap().get("replica_fixture")
        );
    }

    #[test]
    fn roots_cover_every_registered_entity() {
        let conn = test_conn().unwrap();
        let r = roots(&conn).unwrap();
        for reg in registrations() {
            assert!(
                r.contains_key(reg.name),
                "roots missing registered entity '{}'",
                reg.name
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn notify_write_delivers_to_subscriber() {
        let _g = notify_test_lock().lock().await;
        let mut rx = subscribe();
        while rx.try_recv().is_ok() {}
        notify_write("replica_fixture");
        let got = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("recv timeout")
            .expect("recv error");
        assert_eq!(got, "replica_fixture");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn user_insert_fires_notification() {
        let _g = notify_test_lock().lock().await;
        let mut rx = subscribe();
        while rx.try_recv().is_ok() {}
        let conn = test_conn().unwrap();
        fx_insert(&conn, "u1", "alice", "h", "t0");
        let got = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("origin write must notify");
        assert_eq!(got.unwrap(), "replica_fixture");
    }

    #[test]
    fn bundle_over_row_cap_is_rejected() {
        let a = test_conn().unwrap();
        let rows: Vec<ReplicaJson> = (0..=::replicate::replicate_table::MAX_BUNDLE_ROWS)
            .map(|i| serde_json::json!({"id": i.to_string()}))
            .collect();
        let mut bundle = BTreeMap::new();
        bundle.insert("replica_fixture".to_owned(), ReplicaJson::Array(rows));
        assert_eq!(merge_bundle(&a, bundle).unwrap(), 0);
    }
}
