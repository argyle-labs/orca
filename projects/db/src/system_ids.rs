//! Resolving stored references to a system to its canonical id.
//!
//! The SQL migration `20261007000000__system_ids_repair` repairs the mesh
//! tables and records each legacy peer id it rewrote in `system_id_aliases`.
//! `mounts.host` is repaired here instead: its table is a schema fragment that
//! may not exist when migrations run, and naming THIS system needs the local
//! identity, which lives outside the database. Replication merges resolve an
//! incoming row's host the same way, so a peer still on an older release cannot
//! write a hostname back over a repaired row.

use std::sync::RwLock;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

/// This system's id and OS hostname, registered at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalIdentity {
    pub id: String,
    pub hostname: String,
}

static LOCAL: RwLock<Option<LocalIdentity>> = RwLock::new(None);

/// Register this system's identity so a host named by its own hostname or
/// display name resolves to its id.
pub fn set_local_identity(identity: LocalIdentity) {
    *LOCAL.write().expect("local identity lock") = Some(identity);
}

fn local_identity() -> Option<LocalIdentity> {
    LOCAL.read().expect("local identity lock").clone()
}

/// The canonical system id `raw` refers to, or `None` when it names no system
/// unambiguously. Sources, first match wins: `raw` as an id in any UUID
/// spelling; a legacy peer id the repair migration rewrote; a hostname or
/// display name that exactly one system carries (this one or an active peer).
///
/// Hostnames are acceptable here and nowhere near trust: this resolves where a
/// mount placement belongs, which grants nothing.
pub fn resolve_host(conn: &Connection, raw: &str) -> Result<Option<String>> {
    resolve_host_with(conn, raw, local_identity().as_ref())
}

fn resolve_host_with(
    conn: &Connection,
    raw: &str,
    local: Option<&LocalIdentity>,
) -> Result<Option<String>> {
    if let Some(id) = utils::id::Id::recover(raw) {
        return Ok(Some(id.into_string()));
    }
    let aliased: Option<Option<String>> = conn
        .query_row(
            "SELECT new FROM system_id_aliases WHERE old = ?1",
            [raw],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(Some(id)) = aliased {
        return Ok(Some(id));
    }
    let name = raw.trim();
    if name.is_empty() {
        return Ok(None);
    }
    let mut candidates: Vec<String> = Vec::new();
    if let Some(local) = local
        && local_names(conn, local)?
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
    {
        candidates.push(local.id.clone());
    }
    let mut st = conn.prepare(
        "SELECT DISTINCT peer_id FROM mesh_peers
          WHERE departed_at IS NULL AND lower(peer_hostname) = lower(?1)",
    )?;
    let peers = st
        .query_map([name], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    candidates.extend(
        peers
            .into_iter()
            .filter(|p| p.parse::<utils::id::Id>().is_ok()),
    );
    candidates.sort();
    candidates.dedup();
    Ok(match candidates.as_slice() {
        [one] => Some(one.clone()),
        _ => None,
    })
}

fn local_names(conn: &Connection, local: &LocalIdentity) -> Result<Vec<String>> {
    let mut names = vec![local.hostname.clone()];
    if let Some(display) = crate::settings::get(conn, "host.display_name")? {
        names.push(display);
    }
    let mut st = conn.prepare("SELECT value FROM host_addressing WHERE kind = 'display_name'")?;
    names.extend(
        st.query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?,
    );
    Ok(names
        .into_iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect())
}

/// Rewrite every `mounts.host` that is not a canonical system id. A host that
/// resolves to no system is dropped with a delete marker, since no host would
/// ever materialize it — but only once this system's identity is registered,
/// so a placement naming THIS host by hostname is never mistaken for an orphan.
pub fn repair_mount_hosts(conn: &Connection) -> Result<()> {
    repair_mount_hosts_with(conn, local_identity().as_ref())
}

fn repair_mount_hosts_with(conn: &Connection, local: Option<&LocalIdentity>) -> Result<()> {
    let has_mounts: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'mounts'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !has_mounts {
        return Ok(());
    }
    let mut st = conn.prepare("SELECT id, name, host, target FROM mounts")?;
    let stale: Vec<(String, String, String, String)> = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<Vec<(String, String, String, String)>>>()?
        .into_iter()
        .filter(|(_, _, host, _)| {
            host.parse::<utils::id::Id>()
                .map_or(true, |id| id.as_str() != host.as_str())
        })
        .collect();
    drop(st);
    if stale.is_empty() {
        return Ok(());
    }

    let tx = conn.unchecked_transaction()?;
    for (id, name, host, target) in stale {
        let Some(new_host) = resolve_host_with(&tx, &host, local)? else {
            if local.is_none() {
                tracing::debug!(
                    table = "mounts",
                    id,
                    host,
                    "host unresolved until this system's id is known"
                );
                continue;
            }
            purge_mount(&tx, &id)?;
            tracing::warn!(
                table = "mounts",
                column = "host",
                id,
                old = host,
                "dropped unrecoverable id"
            );
            continue;
        };
        let occupant: Option<(String, String)> = tx
            .query_row(
                "SELECT id, target FROM mounts WHERE host = ?1 AND name = ?2",
                params![new_host, name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match occupant {
            None => {
                tx.execute(
                    "UPDATE mounts SET host = ?2 WHERE id = ?1",
                    params![id, new_host],
                )?;
                tracing::warn!(
                    table = "mounts",
                    column = "host",
                    id,
                    old = host,
                    new = new_host,
                    "repaired id"
                );
            }
            Some((other, other_target)) if other_target == target => {
                purge_mount(&tx, &id)?;
                tracing::warn!(
                    table = "mounts",
                    column = "host",
                    id,
                    old = host,
                    new = new_host,
                    duplicate_of = other,
                    "dropped placement: duplicate of one already under the repaired id"
                );
            }
            Some((other, other_target)) => {
                // `(host, name)` is unique, so a different placement keeps both
                // only under a new name.
                let renamed = format!("{name}-{}", id.get(..8).unwrap_or(&id));
                let free: bool = tx
                    .query_row(
                        "SELECT 1 FROM mounts WHERE host = ?1 AND name = ?2",
                        params![new_host, renamed],
                        |_| Ok(()),
                    )
                    .optional()?
                    .is_none();
                if free {
                    tx.execute(
                        "UPDATE mounts SET host = ?2, name = ?3 WHERE id = ?1",
                        params![id, new_host, renamed],
                    )?;
                    tracing::warn!(
                        table = "mounts",
                        column = "host",
                        id,
                        old = host,
                        new = new_host,
                        renamed,
                        conflicts_with = other,
                        "repaired id; renamed to keep both placements"
                    );
                } else {
                    purge_mount(&tx, &id)?;
                    tracing::warn!(
                        table = "mounts",
                        column = "host",
                        id,
                        old = host,
                        new = new_host,
                        name,
                        target,
                        conflicts_with = other,
                        conflicting_target = other_target,
                        "dropped placement: its name is taken under the repaired id"
                    );
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn purge_mount(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM mounts WHERE id = ?1", [id])?;
    crate::replication_ops::note_delete(
        conn,
        "mounts",
        "id",
        id,
        utils::time::now_millis_since_epoch(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const SELF: &str = "019f9f7b-0000-7e40-9e30-4987d8d12dcb";
    const FREYR: &str = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
    const LOKI: &str = "019f9f7b-2222-7e40-9e30-4987d8d12dcb";

    fn conn() -> Connection {
        let conn = crate::testing::test_conn();
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS mounts (id TEXT PRIMARY KEY, name TEXT NOT NULL,
                 share_id TEXT NOT NULL, host TEXT NOT NULL, target TEXT NOT NULL,
                 UNIQUE(host, name));
             DELETE FROM mounts;
             INSERT INTO mesh_peers (peer_id, peer_hostname, ca_cert_pem, first_seen_at, last_seen_at)
                 VALUES ('{FREYR}', 'freyr', '', 0, 0), ('{LOKI}', 'loki', '', 0, 0),
                        ('019f9f7b-4444-7e40-9e30-4987d8d12dcb', 'twin', '', 0, 0),
                        ('019f9f7b-5555-7e40-9e30-4987d8d12dcb', 'twin', '', 0, 0);
             INSERT INTO system_id_aliases (old, new)
                 VALUES ('peer.c56ccc7c2039', '{LOKI}'), ('gone', NULL);"
        ))
        .expect("seed");
        conn
    }

    fn local() -> LocalIdentity {
        LocalIdentity {
            id: SELF.into(),
            hostname: "mint".into(),
        }
    }

    fn mounts(conn: &Connection) -> Vec<String> {
        let mut st = conn
            .prepare("SELECT id || ' ' || name || ' ' || host FROM mounts ORDER BY id")
            .unwrap();
        st.query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[test]
    fn resolves_ids_aliases_and_unique_hostnames() {
        let conn = conn();
        crate::settings::set(&conn, "host.display_name", "Mint Studio").unwrap();
        let resolve = |raw: &str| resolve_host_with(&conn, raw, Some(&local())).unwrap();
        assert_eq!(resolve(&FREYR.to_uppercase()).as_deref(), Some(FREYR));
        assert_eq!(resolve("peer.c56ccc7c2039").as_deref(), Some(LOKI));
        assert_eq!(resolve("FREYR").as_deref(), Some(FREYR));
        assert_eq!(resolve("mint").as_deref(), Some(SELF));
        assert_eq!(resolve("mint studio").as_deref(), Some(SELF));
        for unresolved in ["twin", "gone", "nowhere", "", "  "] {
            assert_eq!(resolve(unresolved), None, "{unresolved}");
        }
        assert_eq!(resolve_host_with(&conn, "mint", None).unwrap(), None);
    }

    #[test]
    fn repairs_mount_hosts_and_marks_purges() {
        let conn = conn();
        conn.execute_batch(&format!(
            "INSERT INTO mounts (id, name, share_id, host, target) VALUES
                 ('m1', 'data', 's', 'freyr', '/mnt/a'),
                 ('m2', 'data', 's', 'mint', '/mnt/a'),
                 ('m3', 'data', 's', '{LOKI}', '/mnt/c'),
                 ('m4', 'data', 's', 'peer.c56ccc7c2039', '/mnt/c'),
                 ('m5', 'data', 's', 'loki', '/mnt/other'),
                 ('m6', 'data', 's', 'nowhere', '/mnt/d'),
                 ('m7', 'data', 's', 'twin', '/mnt/e');"
        ))
        .unwrap();

        repair_mount_hosts_with(&conn, Some(&local())).unwrap();

        assert_eq!(
            mounts(&conn),
            [
                format!("m1 data {FREYR}"),
                format!("m2 data {SELF}"),
                format!("m3 data {LOKI}"),
                format!("m5 data-m5 {LOKI}"),
            ]
        );
        for purged in ["m4", "m6", "m7"] {
            assert!(
                crate::replication_ops::is_deleted(
                    &conn,
                    "mounts",
                    purged,
                    utils::time::now_millis_since_epoch(),
                    60_000
                )
                .unwrap(),
                "{purged} carries a delete marker"
            );
        }
    }

    #[test]
    fn unknown_local_identity_purges_nothing() {
        let conn = conn();
        conn.execute_batch(
            "INSERT INTO mounts (id, name, share_id, host, target)
                 VALUES ('m1', 'data', 's', 'mint', '/mnt/a');",
        )
        .unwrap();
        repair_mount_hosts_with(&conn, None).unwrap();
        assert_eq!(mounts(&conn), ["m1 data mint"]);
    }
}
