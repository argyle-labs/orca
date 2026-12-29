use anyhow::Result;
use db::settings;
use rusqlite::Connection;
use utils::secret::Secret;

use crate::{BACKEND_INLINE, Principal};

#[derive(Debug)]
pub struct PluginCredential {
    pub key: String,
    pub synced_at: Option<String>,
    pub updated_at: String,
}

fn prefix(plugin_id: &str) -> String {
    format!("{plugin_id}.credentials.")
}

fn secret_name(plugin_id: &str, key: &str) -> String {
    format!("{}{key}", prefix(plugin_id))
}

pub fn set(conn: &Connection, plugin_id: &str, key: &str, value: &str) -> Result<()> {
    let name = secret_name(plugin_id, key);
    crate::upsert(conn, &name, BACKEND_INLINE, "", None)?;
    crate::write_inline_value_as_admin(conn, &name, value)?;
    settings::secret_synced_at_delete(conn, &name)?;
    Ok(())
}

pub fn list(conn: &Connection, plugin_id: &str) -> Result<Vec<PluginCredential>> {
    let prefix = prefix(plugin_id);
    crate::list(conn)?
        .into_iter()
        .filter_map(|r| {
            let key = r.name.strip_prefix(&prefix)?.to_owned();
            Some((r, key))
        })
        .map(|(r, key)| {
            Ok(PluginCredential {
                key,
                synced_at: settings::secret_synced_at_get(conn, &r.name)?,
                updated_at: r.updated_at,
            })
        })
        .collect()
}

pub fn values(
    conn: &Connection,
    plugin_id: &str,
) -> Result<Vec<db::plugin_creds::PushedCredential>> {
    list(conn, plugin_id)?
        .into_iter()
        .map(|c| {
            let name = secret_name(plugin_id, &c.key);
            let value = crate::exec_secret_op(
                conn,
                &Principal::Plugin(plugin_id.to_owned()),
                &plugin_abi::SecretOp::Get { name: name.clone() },
            )?
            .value
            .ok_or_else(|| anyhow::anyhow!("plugin credential '{name}' has no value"))?;
            Ok(db::plugin_creds::PushedCredential {
                key: c.key,
                value: Secret::new(value),
            })
        })
        .collect()
}

pub fn delete(conn: &Connection, plugin_id: &str, key: &str) -> Result<bool> {
    let name = secret_name(plugin_id, key);
    settings::secret_synced_at_delete(conn, &name)?;
    crate::delete(conn, &name)
}

pub fn mark_synced(conn: &Connection, plugin_id: &str, at: &str) -> Result<()> {
    for c in list(conn, plugin_id)? {
        settings::secret_synced_at_set(conn, &secret_name(plugin_id, &c.key), at)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    #[test]
    fn credentials_live_in_the_secrets_store_scoped_to_their_plugin() {
        let conn = test_conn().unwrap();
        set(&conn, "acme", "API_KEY", "secret-val").unwrap();
        set(&conn, "acme", "OTHER", "other-val").unwrap();
        set(&conn, "acmex", "API_KEY", "not-ours").unwrap();
        let keys: Vec<String> = list(&conn, "acme")
            .unwrap()
            .into_iter()
            .map(|c| c.key)
            .collect();
        assert_eq!(keys, vec!["API_KEY".to_owned(), "OTHER".to_owned()]);
        assert_eq!(
            crate::get(&conn, "acme.credentials.API_KEY")
                .unwrap()
                .unwrap()
                .backend,
            "inline"
        );
        let values = values(&conn, "acme").unwrap();
        assert_eq!(values[0].value.expose_secret(), "secret-val");

        mark_synced(&conn, "acme", "2026-12-28T00:00:00Z").unwrap();
        assert!(
            list(&conn, "acme")
                .unwrap()
                .iter()
                .all(|c| c.synced_at.is_some())
        );
        set(&conn, "acme", "API_KEY", "new-val").unwrap();
        let api = list(&conn, "acme")
            .unwrap()
            .into_iter()
            .find(|c| c.key == "API_KEY")
            .unwrap();
        assert!(api.synced_at.is_none());

        assert!(delete(&conn, "acme", "API_KEY").unwrap());
        assert!(!delete(&conn, "acme", "API_KEY").unwrap());
        assert_eq!(list(&conn, "acme").unwrap().len(), 1);
    }

    #[test]
    fn the_retire_migration_moves_rows_into_the_secrets_store() {
        let conn = test_conn().unwrap();
        conn.execute_batch(
            "CREATE TABLE plugin_credentials (
                plugin_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
                synced_at TEXT, updated_at TEXT NOT NULL, PRIMARY KEY (plugin_id, key));
             INSERT INTO plugin_credentials VALUES
                ('acme', 'API_KEY', 'v1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'),
                ('acme', 'OTHER', 'v2', NULL, '2026-01-01T00:00:00Z');",
        )
        .unwrap();
        conn.execute_batch(include_str!(
            "../../db/migrations/20261228000000__retire_plugin_credentials.up.sql"
        ))
        .unwrap();
        let creds = list(&conn, "acme").unwrap();
        assert_eq!(creds.len(), 2);
        assert!(creds[0].synced_at.is_some());
        assert!(creds[1].synced_at.is_none());
        assert_eq!(
            values(&conn, "acme").unwrap()[1].value.expose_secret(),
            "v2"
        );
        assert!(
            conn.prepare("SELECT 1 FROM plugin_credentials").is_err(),
            "the plaintext table is gone"
        );
    }

    const LEGACY_TABLE: &str = "CREATE TABLE plugin_credentials (
        plugin_id TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
        synced_at TEXT, updated_at TEXT NOT NULL, PRIMARY KEY (plugin_id, key));
     INSERT INTO plugin_credentials VALUES
        ('acme', 'API_KEY', 'v1', NULL, '2026-01-01T00:00:00Z');";

    const RETIRE_UP: &str =
        include_str!("../../db/migrations/20261228000000__retire_plugin_credentials.up.sql");

    #[test]
    fn the_retire_migration_aborts_when_a_target_already_exists() {
        for clash in [
            "INSERT INTO secrets (name, backend) VALUES ('acme.credentials.API_KEY', 'inline')",
            "INSERT INTO settings (key, value) VALUES ('secrets.acme.credentials.API_KEY', 'mine')",
        ] {
            let conn = test_conn().unwrap();
            conn.execute_batch(LEGACY_TABLE).unwrap();
            conn.execute(clash, []).unwrap();
            assert!(conn.execute_batch(RETIRE_UP).is_err(), "{clash}");
            let left: i64 = conn
                .query_row("SELECT COUNT(*) FROM plugin_credentials", [], |r| r.get(0))
                .unwrap();
            assert_eq!(left, 1, "{clash}");
        }
    }

    #[test]
    fn the_retire_down_migration_copies_credentials_back() {
        let conn = test_conn().unwrap();
        conn.execute_batch(LEGACY_TABLE).unwrap();
        conn.execute_batch(RETIRE_UP).unwrap();
        conn.execute_batch(include_str!(
            "../../db/migrations/20261228000000__retire_plugin_credentials.down.sql"
        ))
        .unwrap();
        let row: (String, String, String) = conn
            .query_row(
                "SELECT plugin_id, key, value FROM plugin_credentials",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("acme".into(), "API_KEY".into(), "v1".into()));
    }
}
