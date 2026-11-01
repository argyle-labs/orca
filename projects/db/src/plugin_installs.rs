//! Plugin install registry — channel/lock policy and reconciliation state per (system, plugin).

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

/// `system_id` written before installs were keyed by the stamped host id.
const LEGACY_LOCAL_SYSTEM: &str = "local";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PluginInstallRow {
    pub id: String,
    pub system_id: String,
    pub plugin_id: String,
    /// "latest" | "latest-rc" | "locked"
    pub channel: String,
    /// Required when `channel == "locked"`; ignored otherwise.
    pub locked_version: Option<String>,
    /// Last resolved version for the channel. The reconciler uses this as
    /// the target for binary sync.
    pub desired_version: Option<String>,
    /// Version actually present on disk; None until the reconciler reports
    /// success.
    pub installed_version: Option<String>,
    pub installed_at: Option<String>,
    pub updated_at: String,
}

/// Set or update the install record for `(system_id, plugin_id)`. Channel +
/// lock policy may be changed at any time; the reconciler picks up changes
/// on its next pass and pulls the matching binary.
pub fn upsert(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
    channel: &str,
    locked_version: Option<&str>,
) -> Result<()> {
    if !matches!(channel, "latest" | "latest-rc" | "locked") {
        anyhow::bail!("channel must be 'latest', 'latest-rc' or 'locked', got '{channel}'");
    }
    if channel == "locked" && locked_version.is_none() {
        anyhow::bail!("locked_version is required when channel = 'locked'");
    }
    conn.execute(
        "INSERT INTO plugin_installs
            (id, system_id, plugin_id, channel, locked_version, updated_at)
         VALUES (?5, ?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(system_id, plugin_id) DO UPDATE SET
            channel        = excluded.channel,
            locked_version = excluded.locked_version,
            updated_at     = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![
            system_id,
            plugin_id,
            channel,
            locked_version,
            utils::id::new()
        ],
    )?;
    Ok(())
}

/// Record reconciliation progress: the reconciler resolved `desired_version`
/// and (if successful) installed `installed_version`. `installed_version=None`
/// is allowed — used to mark "resolved but not yet downloaded".
pub fn set_versions(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
    desired_version: Option<&str>,
    installed_version: Option<&str>,
) -> Result<bool> {
    let installed_at = if installed_version.is_some() {
        "strftime('%Y-%m-%dT%H:%M:%SZ', 'now')"
    } else {
        "installed_at"
    };
    let sql = format!(
        "UPDATE plugin_installs SET
            desired_version   = ?3,
            installed_version = ?4,
            installed_at      = {installed_at},
            updated_at        = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE system_id = ?1 AND plugin_id = ?2"
    );
    let n = conn.execute(
        &sql,
        rusqlite::params![system_id, plugin_id, desired_version, installed_version],
    )?;
    Ok(n > 0)
}

/// Remove the install record for `(system_id, plugin_id)`. Returns true if a
/// row was deleted. Does not delete the actual binary — that's the file-sync
/// layer's job to reconcile.
pub fn delete(conn: &Connection, system_id: &str, plugin_id: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM plugin_installs WHERE system_id = ?1 AND plugin_id = ?2",
        rusqlite::params![system_id, plugin_id],
    )?;
    Ok(n > 0)
}

/// Fetch the install record for `(system_id, plugin_id)`, or None.
pub fn get(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
) -> Result<Option<PluginInstallRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, system_id, plugin_id, channel, locked_version, desired_version,
                installed_version, installed_at, updated_at
         FROM plugin_installs WHERE system_id = ?1 AND plugin_id = ?2",
    )?;
    let row = stmt
        .query_row(rusqlite::params![system_id, plugin_id], |r| {
            Ok(PluginInstallRow {
                id: r.get(0)?,
                system_id: r.get(1)?,
                plugin_id: r.get(2)?,
                channel: r.get(3)?,
                locked_version: r.get(4)?,
                desired_version: r.get(5)?,
                installed_version: r.get(6)?,
                installed_at: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })
        .optional()?;
    Ok(row)
}

/// List every install record for `system_id`. Used by the reconciler to walk
/// the desired plugin set for this node.
pub fn list(conn: &Connection, system_id: &str) -> Result<Vec<PluginInstallRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, system_id, plugin_id, channel, locked_version, desired_version,
                installed_version, installed_at, updated_at
         FROM plugin_installs WHERE system_id = ?1 ORDER BY plugin_id",
    )?;
    let rows = stmt.query_map([system_id], |r| {
        Ok(PluginInstallRow {
            id: r.get(0)?,
            system_id: r.get(1)?,
            plugin_id: r.get(2)?,
            channel: r.get(3)?,
            locked_version: r.get(4)?,
            desired_version: r.get(5)?,
            installed_version: r.get(6)?,
            installed_at: r.get(7)?,
            updated_at: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

/// Move rows written under the legacy `'local'` system id onto `local_id`.
/// Where `local_id` already has a row for the same plugin, that row wins and
/// only fills its unset version fields from the legacy row. No-op when
/// `local_id` is empty. Returns how many legacy rows were folded in.
pub fn reconcile_local_system(conn: &Connection, local_id: &str) -> Result<usize> {
    if local_id.is_empty() || local_id == LEGACY_LOCAL_SYSTEM {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE plugin_installs AS cur SET
            desired_version   = COALESCE(cur.desired_version, old.desired_version),
            installed_version = COALESCE(cur.installed_version, old.installed_version),
            installed_at      = COALESCE(cur.installed_at, old.installed_at)
         FROM plugin_installs AS old
         WHERE cur.system_id = ?1 AND old.system_id = ?2 AND old.plugin_id = cur.plugin_id",
        rusqlite::params![local_id, LEGACY_LOCAL_SYSTEM],
    )?;
    let merged = tx.execute(
        "DELETE FROM plugin_installs
         WHERE system_id = ?2
           AND plugin_id IN (SELECT plugin_id FROM plugin_installs WHERE system_id = ?1)",
        rusqlite::params![local_id, LEGACY_LOCAL_SYSTEM],
    )?;
    let moved = tx.execute(
        "UPDATE plugin_installs SET system_id = ?1 WHERE system_id = ?2",
        rusqlite::params![local_id, LEGACY_LOCAL_SYSTEM],
    )?;
    tx.commit()?;
    Ok(merged + moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    const LOCAL_SYSTEM: &str = "host-a";

    #[test]
    fn upsert_get_list_delete() {
        let conn = test_conn();

        upsert(&conn, LOCAL_SYSTEM, "dockge", "latest", None).unwrap();
        upsert(
            &conn,
            LOCAL_SYSTEM,
            "homeassistant",
            "locked",
            Some("0.3.1"),
        )
        .unwrap();

        let row = get(&conn, LOCAL_SYSTEM, "dockge").unwrap().unwrap();
        assert_eq!(row.channel, "latest");
        assert!(row.locked_version.is_none());
        assert!(row.installed_version.is_none());

        let locked = get(&conn, LOCAL_SYSTEM, "homeassistant").unwrap().unwrap();
        assert_eq!(locked.channel, "locked");
        assert_eq!(locked.locked_version.as_deref(), Some("0.3.1"));

        // Reconciler reports installed version.
        let updated = set_versions(
            &conn,
            LOCAL_SYSTEM,
            "dockge",
            Some("0.0.1-alpha.1"),
            Some("0.0.1-alpha.1"),
        )
        .unwrap();
        assert!(updated);
        let row = get(&conn, LOCAL_SYSTEM, "dockge").unwrap().unwrap();
        assert_eq!(row.installed_version.as_deref(), Some("0.0.1-alpha.1"));
        assert!(row.installed_at.is_some());

        let all = list(&conn, LOCAL_SYSTEM).unwrap();
        assert_eq!(all.len(), 2);

        // Switching channel back to latest should clear lock requirement.
        upsert(&conn, LOCAL_SYSTEM, "homeassistant", "latest-rc", None).unwrap();
        let row = get(&conn, LOCAL_SYSTEM, "homeassistant").unwrap().unwrap();
        assert_eq!(row.channel, "latest-rc");
        assert!(row.locked_version.is_none());

        assert!(delete(&conn, LOCAL_SYSTEM, "dockge").unwrap());
        assert!(!delete(&conn, LOCAL_SYSTEM, "dockge").unwrap());
    }

    #[test]
    fn rejects_invalid_channel() {
        let conn = test_conn();
        let err = upsert(&conn, LOCAL_SYSTEM, "dockge", "stable", None).unwrap_err();
        assert!(err.to_string().contains("channel"));
    }

    #[test]
    fn locked_requires_version() {
        let conn = test_conn();
        let err = upsert(&conn, LOCAL_SYSTEM, "dockge", "locked", None).unwrap_err();
        assert!(err.to_string().contains("locked_version"));
    }

    #[test]
    fn upsert_mints_id_once_and_keeps_it() {
        let conn = test_conn();
        upsert(&conn, LOCAL_SYSTEM, "dockge", "latest", None).unwrap();
        let first = get(&conn, LOCAL_SYSTEM, "dockge").unwrap().unwrap();
        assert!(utils::id::is_uuidv7(&first.id));

        upsert(&conn, LOCAL_SYSTEM, "dockge", "locked", Some("1.0.0")).unwrap();
        let again = get(&conn, LOCAL_SYSTEM, "dockge").unwrap().unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(again.channel, "locked");

        upsert(&conn, LOCAL_SYSTEM, "plex", "latest", None).unwrap();
        let other = get(&conn, LOCAL_SYSTEM, "plex").unwrap().unwrap();
        assert_ne!(other.id, first.id);
        assert_eq!(list(&conn, LOCAL_SYSTEM).unwrap()[0].id, first.id);
    }

    #[test]
    fn reconcile_local_system_moves_and_merges_legacy_rows() {
        let conn = test_conn();
        upsert(&conn, LEGACY_LOCAL_SYSTEM, "dockge", "latest", None).unwrap();
        upsert(&conn, LEGACY_LOCAL_SYSTEM, "plex", "latest", None).unwrap();
        set_versions(&conn, LEGACY_LOCAL_SYSTEM, "plex", Some("2.0"), Some("2.0")).unwrap();
        upsert(&conn, LOCAL_SYSTEM, "plex", "latest-rc", None).unwrap();
        let moved_id = get(&conn, LEGACY_LOCAL_SYSTEM, "dockge")
            .unwrap()
            .unwrap()
            .id;
        let kept_id = get(&conn, LOCAL_SYSTEM, "plex").unwrap().unwrap().id;

        assert_eq!(reconcile_local_system(&conn, LOCAL_SYSTEM).unwrap(), 2);
        assert!(list(&conn, LEGACY_LOCAL_SYSTEM).unwrap().is_empty());
        let dockge = get(&conn, LOCAL_SYSTEM, "dockge").unwrap().unwrap();
        assert_eq!(dockge.id, moved_id);
        let plex = get(&conn, LOCAL_SYSTEM, "plex").unwrap().unwrap();
        assert_eq!(plex.id, kept_id);
        assert_eq!(plex.channel, "latest-rc");
        assert_eq!(plex.installed_version.as_deref(), Some("2.0"));

        assert_eq!(reconcile_local_system(&conn, LOCAL_SYSTEM).unwrap(), 0);
        assert_eq!(list(&conn, LOCAL_SYSTEM).unwrap().len(), 2);
    }

    #[test]
    fn reconcile_local_system_noop_on_empty_id() {
        let conn = test_conn();
        upsert(&conn, LEGACY_LOCAL_SYSTEM, "dockge", "latest", None).unwrap();
        assert_eq!(reconcile_local_system(&conn, "").unwrap(), 0);
        assert!(get(&conn, LEGACY_LOCAL_SYSTEM, "dockge").unwrap().is_some());
    }
}
