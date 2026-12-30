use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

pub const LOCAL_SYSTEM: &str = "local";

#[derive::orca_struct(no_schema, verbatim)]
pub struct PluginInstallRow {
    pub system_id: String,
    pub plugin_id: String,
    pub channel: String,
    pub locked_version: Option<String>,
    pub desired_version: Option<String>,
    pub installed_version: Option<String>,
    pub installed_at: Option<String>,
    pub updated_at: String,
    pub source: String,
    pub repo_url: Option<String>,
}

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
            (system_id, plugin_id, channel, locked_version, updated_at)
         VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(system_id, plugin_id) DO UPDATE SET
            channel        = excluded.channel,
            locked_version = excluded.locked_version,
            updated_at     = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![system_id, plugin_id, channel, locked_version],
    )?;
    Ok(())
}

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

pub fn record_installed(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
    installed_version: &str,
    source: &str,
) -> Result<()> {
    if !matches!(source, "release" | "sideload") {
        anyhow::bail!("source must be 'release' or 'sideload', got '{source}'");
    }
    conn.execute(
        "INSERT INTO plugin_installs
            (system_id, plugin_id, installed_version, source, installed_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'), strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(system_id, plugin_id) DO UPDATE SET
            installed_version = excluded.installed_version,
            source            = excluded.source,
            installed_at      = excluded.installed_at,
            updated_at        = excluded.updated_at",
        rusqlite::params![system_id, plugin_id, installed_version, source],
    )?;
    Ok(())
}

pub fn set_repo_url(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
    repo_url: &str,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE plugin_installs SET repo_url = ?3 WHERE system_id = ?1 AND plugin_id = ?2",
        rusqlite::params![system_id, plugin_id, repo_url],
    )?;
    Ok(n > 0)
}

pub fn delete(conn: &Connection, system_id: &str, plugin_id: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM plugin_installs WHERE system_id = ?1 AND plugin_id = ?2",
        rusqlite::params![system_id, plugin_id],
    )?;
    Ok(n > 0)
}

fn install_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<PluginInstallRow> {
    Ok(PluginInstallRow {
        system_id: r.get(0)?,
        plugin_id: r.get(1)?,
        channel: r.get(2)?,
        locked_version: r.get(3)?,
        desired_version: r.get(4)?,
        installed_version: r.get(5)?,
        installed_at: r.get(6)?,
        updated_at: r.get(7)?,
        source: r.get(8)?,
        repo_url: r.get(9)?,
    })
}

pub fn get(
    conn: &Connection,
    system_id: &str,
    plugin_id: &str,
) -> Result<Option<PluginInstallRow>> {
    let mut stmt = conn.prepare(
        "SELECT system_id, plugin_id, channel, locked_version, desired_version,
                installed_version, installed_at, updated_at, source, repo_url
         FROM plugin_installs WHERE system_id = ?1 AND plugin_id = ?2",
    )?;
    let row = stmt
        .query_row(rusqlite::params![system_id, plugin_id], install_row)
        .optional()?;
    Ok(row)
}

pub fn list(conn: &Connection, system_id: &str) -> Result<Vec<PluginInstallRow>> {
    let mut stmt = conn.prepare(
        "SELECT system_id, plugin_id, channel, locked_version, desired_version,
                installed_version, installed_at, updated_at, source, repo_url
         FROM plugin_installs WHERE system_id = ?1 ORDER BY plugin_id",
    )?;
    let rows = stmt.query_map([system_id], install_row)?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    #[test]
    fn upsert_get_list_delete() {
        let conn = test_conn().unwrap();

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

        upsert(&conn, LOCAL_SYSTEM, "homeassistant", "latest-rc", None).unwrap();
        let row = get(&conn, LOCAL_SYSTEM, "homeassistant").unwrap().unwrap();
        assert_eq!(row.channel, "latest-rc");
        assert!(row.locked_version.is_none());

        assert!(delete(&conn, LOCAL_SYSTEM, "dockge").unwrap());
        assert!(!delete(&conn, LOCAL_SYSTEM, "dockge").unwrap());
    }

    #[test]
    fn record_installed_creates_then_replaces_the_installed_version() {
        let conn = test_conn().unwrap();
        record_installed(&conn, LOCAL_SYSTEM, "bazarr", "0.1.8", "release").unwrap();
        let row = get(&conn, LOCAL_SYSTEM, "bazarr").unwrap().unwrap();
        assert_eq!(row.channel, "latest");
        assert_eq!(row.installed_version.as_deref(), Some("0.1.8"));
        assert!(row.installed_at.is_some());

        upsert(&conn, LOCAL_SYSTEM, "bazarr", "locked", Some("0.1.8")).unwrap();
        record_installed(&conn, LOCAL_SYSTEM, "bazarr", "0.1.9", "sideload").unwrap();
        assert!(record_installed(&conn, LOCAL_SYSTEM, "bazarr", "0.1.9", "copied").is_err());
        let row = get(&conn, LOCAL_SYSTEM, "bazarr").unwrap().unwrap();
        assert_eq!(row.installed_version.as_deref(), Some("0.1.9"));
        assert_eq!(row.locked_version.as_deref(), Some("0.1.8"));
        assert_eq!(row.source, "sideload");
        assert_eq!(row.repo_url, None);

        assert!(
            set_repo_url(&conn, LOCAL_SYSTEM, "bazarr", "https://forge.test/o/bazarr").unwrap()
        );
        record_installed(&conn, LOCAL_SYSTEM, "bazarr", "0.2.0", "release").unwrap();
        let row = get(&conn, LOCAL_SYSTEM, "bazarr").unwrap().unwrap();
        assert_eq!(row.repo_url.as_deref(), Some("https://forge.test/o/bazarr"));
        assert!(!set_repo_url(&conn, LOCAL_SYSTEM, "plex", "https://forge.test/o/plex").unwrap());
    }

    #[test]
    fn rejects_invalid_channel() {
        let conn = test_conn().unwrap();
        let err = upsert(&conn, LOCAL_SYSTEM, "dockge", "stable", None).unwrap_err();
        assert!(err.to_string().contains("channel"));
    }

    #[test]
    fn locked_requires_version() {
        let conn = test_conn().unwrap();
        let err = upsert(&conn, LOCAL_SYSTEM, "dockge", "locked", None).unwrap_err();
        assert!(err.to_string().contains("locked_version"));
    }
}
