//! Host addressing — local host's own addressing snapshot + per-peer
//! address rows. See `project_host_addressing_plan.md` for the model.
//!
//! Two tables, both aligned on the shared `Route` model (`kind`, `value`,
//! `source`, `last_seen_at`):
//!   * `host_addressing` (kind, value, source, last_seen_at) — the local
//!     host's own channels (`display_name`, `fqdn`, `lan_v4`, `lan_v6`,
//!     `tailscale_v4`, `tailscale_v6`). PK = (kind, value), so a dual-homed
//!     host stores every value of a kind as an equal row.
//!   * `mesh_peer_addresses` (peer_id, kind, value, source, last_seen_at)
//!     — one peer → many rows. PK = (peer_id, kind, value).
//!
//! Source vocabulary: `manual` | `autodetect` | `caddy:<origin>`.

use anyhow::Result;
use rusqlite::{Connection, params};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostAddressingRow {
    pub kind: String,
    pub value: String,
    pub source: String,
    pub last_seen_at: i64,
}

impl From<&HostAddressingRow> for Route {
    /// A host_addressing row is a learned mesh route: its channel `kind` and
    /// `last_seen_at` stamp map straight onto `Route`. The single conversion
    /// every "rows → routes" site reuses instead of hand-building a `Route`.
    fn from(r: &HostAddressingRow) -> Route {
        Route::learned(&r.kind, &r.value, &r.source, r.last_seen_at)
    }
}

pub use utils::route::{Route, Routes};

/// The source of rows read from the host's own interfaces.
pub const SOURCE_AUTODETECT: &str = "autodetect";

/// The rows of `routes` the host reported from its own interfaces. Manual
/// and proxy-learned rows are never pruned, so they cannot prove a host still
/// holds an address.
pub fn autodetected(routes: &Routes) -> Routes {
    routes
        .iter()
        .filter(|r| r.source.as_deref() == Some(SOURCE_AUTODETECT))
        .cloned()
        .collect()
}

use utils::time::now_secs_since_epoch as now_secs;

pub fn upsert_host_addressing(
    conn: &Connection,
    kind: &str,
    value: &str,
    source: &str,
) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO host_addressing (kind, value, source, last_seen_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(kind, value) DO UPDATE SET
             source       = excluded.source,
             last_seen_at = excluded.last_seen_at",
        params![kind, value, source, now],
    )?;
    Ok(())
}

/// Replace **all** rows for a single-valued channel (`display_name`, `fqdn`)
/// with exactly one value. Multi-valued channels (`lan_v4`, `tailscale_v4`, …)
/// use [`upsert_host_addressing`] instead, which adds a row per distinct value.
pub fn set_host_addressing(conn: &Connection, kind: &str, value: &str, source: &str) -> Result<()> {
    let now = now_secs();
    conn.execute("DELETE FROM host_addressing WHERE kind = ?1", params![kind])?;
    conn.execute(
        "INSERT INTO host_addressing (kind, value, source, last_seen_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![kind, value, source, now],
    )?;
    Ok(())
}

pub fn list_host_addressing(conn: &Connection) -> Result<Vec<HostAddressingRow>> {
    let mut stmt = conn
        .prepare("SELECT kind, value, source, last_seen_at FROM host_addressing ORDER BY kind")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(HostAddressingRow {
                kind: r.get(0)?,
                value: r.get(1)?,
                source: r.get(2)?,
                last_seen_at: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Delete all host_addressing rows whose `source` matches. Used by the
/// autodetect path to clear stale rows before re-inserting fresh ones.
pub fn clear_host_addressing_by_source(conn: &Connection, source: &str) -> Result<usize> {
    let n = conn.execute(
        "DELETE FROM host_addressing WHERE source = ?1",
        params![source],
    )?;
    Ok(n)
}

pub fn upsert_peer_address(
    conn: &Connection,
    peer_id: &str,
    kind: &str,
    value: &str,
    source: &str,
) -> Result<()> {
    let now = now_secs();
    conn.execute(
        "INSERT INTO mesh_peer_addresses (peer_id, kind, value, source, last_seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(peer_id, kind, value) DO UPDATE SET
             source       = excluded.source,
             last_seen_at = excluded.last_seen_at",
        params![peer_id, kind, value, source, now],
    )?;
    Ok(())
}

/// Atomically replace the set of `mesh_peer_addresses` rows for
/// `(peer_id, source)` with `entries` (`(kind, value)` pairs).
///
/// Used by the ping-driven refresh path: every successful `mesh/ping` carries
/// the peer's full addressing snapshot from one source (`autodetect`), and we
/// want stale rows (addresses the peer no longer reports) to disappear. Other
/// sources (e.g. `manual`, `caddy:*`) are untouched.
pub fn replace_peer_addresses_from_source(
    conn: &mut Connection,
    peer_id: &str,
    source: &str,
    entries: &[(&str, &str)],
) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM mesh_peer_addresses WHERE peer_id = ?1 AND source = ?2",
        params![peer_id, source],
    )?;
    let now = now_secs();
    for (kind, value) in entries {
        tx.execute(
            "INSERT INTO mesh_peer_addresses (peer_id, kind, value, source, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(peer_id, kind, value) DO UPDATE SET
                 source       = excluded.source,
                 last_seen_at = excluded.last_seen_at",
            params![peer_id, kind, value, source, now],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// List a peer's addresses as a shared [`Routes`] set (schemeless mesh form).
/// The `mesh_peer_addresses` columns map onto `Route` via [`Route::learned`]:
/// `kind`/`value` directly, `source`→`Route::source`,
/// `last_seen_at`→`Route::last_seen_at`; `scheme`/`port`/`enabled` have no
/// column (a mesh route is dialed by the dialer, not by URL) so they take their
/// `Route::mesh` defaults.
pub fn list_peer_addresses(conn: &Connection, peer_id: &str) -> Result<Routes> {
    let mut stmt = conn.prepare(
        "SELECT kind, value, source, last_seen_at
         FROM mesh_peer_addresses
         WHERE peer_id = ?1
         ORDER BY kind, value",
    )?;
    let routes = stmt
        .query_map(params![peer_id], |r| {
            Ok(Route::learned(
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Routes::from(routes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn only_autodetected_rows_prove_address_ownership() {
        let conn = test_conn();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.5", SOURCE_AUTODETECT).unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.9", "manual").unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.7", "caddy:x").unwrap();
        let routes: Routes = list_host_addressing(&conn)
            .unwrap()
            .iter()
            .map(Route::from)
            .collect();
        let owned: Vec<String> = autodetected(&routes)
            .iter()
            .map(|r| r.value.clone())
            .collect();
        assert_eq!(owned, vec!["10.0.0.5".to_string()]);
    }

    #[test]
    fn host_addressing_roundtrip() {
        let conn = test_conn();
        set_host_addressing(&conn, "display_name", "host-i", "manual").unwrap();
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.5", "autodetect").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        // set_ replaces a single-valued channel in place.
        set_host_addressing(&conn, "display_name", "host-i-2", "manual").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        let dn: Vec<_> = rows.iter().filter(|r| r.kind == "display_name").collect();
        assert_eq!(dn.len(), 1);
        assert_eq!(dn[0].value, "host-i-2");

        // A dual-homed host stores every LAN IPv4 as an equal row.
        upsert_host_addressing(&conn, "lan_v4", "10.0.0.6", "autodetect").unwrap();
        let rows = list_host_addressing(&conn).unwrap();
        let lan: Vec<_> = rows.iter().filter(|r| r.kind == "lan_v4").collect();
        assert_eq!(lan.len(), 2);

        // Clear by source drops both autodetect lan_v4 rows.
        let n = clear_host_addressing_by_source(&conn, "autodetect").unwrap();
        assert_eq!(n, 2);
        let rows = list_host_addressing(&conn).unwrap();
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn peer_addresses_roundtrip() {
        let conn = test_conn();
        // mesh_peer_addresses has FK to mesh_peers; insert a peer row first.
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, peer_port,
                                    ca_cert_pem, first_seen_at, last_seen_at)
             VALUES ('p1', 'host-g', 9100, '', 0, 0)",
            [],
        )
        .unwrap();
        upsert_peer_address(&conn, "p1", "lan_v4", "10.0.0.6", "autodetect").unwrap();
        upsert_peer_address(&conn, "p1", "tailscale_v4", "100.64.0.1", "autodetect").unwrap();
        // Idempotent on same (peer,kind,value) — refresh source/last_seen_at.
        upsert_peer_address(&conn, "p1", "lan_v4", "10.0.0.6", "manual").unwrap();

        let rows = list_peer_addresses(&conn, "p1").unwrap();
        assert_eq!(rows.len(), 2);
        let lan = rows.iter().find(|r| r.kind == "lan_v4").unwrap();
        assert_eq!(lan.source.as_deref(), Some("manual"));
    }

    #[test]
    fn replace_peer_addresses_replaces_only_matching_source() {
        let mut conn = test_conn();
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, peer_port,
                                    ca_cert_pem, first_seen_at, last_seen_at)
             VALUES ('p1', 'host-g', 9100, '', 0, 0)",
            [],
        )
        .unwrap();

        // Seed: 2 autodetect rows + 1 manual row.
        upsert_peer_address(&conn, "p1", "lan_v4", "10.0.0.6", "autodetect").unwrap();
        upsert_peer_address(&conn, "p1", "lan_v4", "10.0.0.7", "autodetect").unwrap();
        upsert_peer_address(&conn, "p1", "fqdn", "host-g.lan", "manual").unwrap();

        // Replace autodetect rows with a single fresh entry; manual row must survive.
        replace_peer_addresses_from_source(
            &mut conn,
            "p1",
            "autodetect",
            &[("lan_v4", "10.0.0.8"), ("tailscale_v4", "100.64.0.1")],
        )
        .unwrap();

        let rows = list_peer_addresses(&conn, "p1").unwrap();
        assert_eq!(rows.len(), 3);
        // Manual row preserved
        assert!(
            rows.iter()
                .any(|r| r.kind == "fqdn" && r.source.as_deref() == Some("manual"))
        );
        // Old autodetect row gone (10.0.0.6 and 10.0.0.7 both removed)
        assert!(
            !rows
                .iter()
                .any(|r| r.source.as_deref() == Some("autodetect") && r.value == "10.0.0.6")
        );
        // New autodetect rows present
        assert!(rows.iter().any(|r| r.value == "10.0.0.8"));
        assert!(rows.iter().any(|r| r.value == "100.64.0.1"));
    }

    #[test]
    fn replace_peer_addresses_with_empty_entries_clears_source() {
        let mut conn = test_conn();
        conn.execute(
            "INSERT INTO mesh_peers (peer_id, peer_hostname, peer_port,
                                    ca_cert_pem, first_seen_at, last_seen_at)
             VALUES ('p2', 'host-h', 9100, '', 0, 0)",
            [],
        )
        .unwrap();
        upsert_peer_address(&conn, "p2", "lan_v4", "10.0.0.9", "autodetect").unwrap();
        replace_peer_addresses_from_source(&mut conn, "p2", "autodetect", &[]).unwrap();
        let rows = list_peer_addresses(&conn, "p2").unwrap();
        assert!(rows.is_empty());
    }
}
