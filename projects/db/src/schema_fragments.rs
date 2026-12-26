use anyhow::Result;
use macro_runtime::SchemaFragment;
use rusqlite::{Connection, OptionalExtension};

pub fn apply_fragments(conn: &Connection) -> Result<()> {
    for f in inventory::iter::<SchemaFragment> {
        reconcile_fragment(conn, f)?;
    }
    reconcile_mounts(conn)?;
    reconcile_shares(conn)?;
    for table in ["shares", "managed_mounts"] {
        reconcile_legacy_credentials(conn, table)?;
    }
    warn_legacy_secret_names(conn)?;
    Ok(())
}

fn reconcile_fragment(conn: &Connection, f: &SchemaFragment) -> Result<()> {
    conn.execute_batch(f.sql)
        .map_err(|e| anyhow::anyhow!("schema fragment `{}` failed to apply: {e}", f.name))?;
    if f.sql.contains("routes TEXT") {
        rename_column_if_present(conn, f.name, "addresses", "routes").map_err(|e| {
            anyhow::anyhow!("schema fragment `{}` addresses→routes rename: {e}", f.name)
        })?;
        rename_column_if_present(conn, f.name, "sources", "routes").map_err(|e| {
            anyhow::anyhow!("schema fragment `{}` sources→routes rename: {e}", f.name)
        })?;
        ensure_column(conn, f.name, "routes", "TEXT NOT NULL DEFAULT '[]'")
            .map_err(|e| anyhow::anyhow!("schema fragment `{}` routes migration: {e}", f.name))?;
        drop_column_if_present(conn, f.name, "sources").map_err(|e| {
            anyhow::anyhow!("schema fragment `{}` drop legacy sources: {e}", f.name)
        })?;
    }
    if f.sql.contains("failover_sources TEXT") {
        ensure_column(conn, f.name, "failover_sources", "TEXT").map_err(|e| {
            anyhow::anyhow!(
                "schema fragment `{}` failover_sources migration: {e}",
                f.name
            )
        })?;
    }
    if f.name == "unit_identities" {
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS unit_identities_uuid ON unit_identities(uuid)",
        )
        .map_err(|e| anyhow::anyhow!("schema fragment `unit_identities` uuid index: {e}"))?;
    }
    if f.name == "mounts" {
        migrate_mounts_to_id_pk(conn, f.sql)
            .map_err(|e| anyhow::anyhow!("schema fragment `mounts` id-PK migration: {e}"))?;
    }
    Ok(())
}

fn reconcile_mounts(conn: &Connection) -> Result<()> {
    if table_exists(conn, "mounts")? {
        for (col, decl) in [
            ("remount_policy", "TEXT"),
            ("health", "TEXT NOT NULL DEFAULT 'missing'"),
            ("active_route", "TEXT"),
            ("active_options", "TEXT"),
            ("drift", "INTEGER NOT NULL DEFAULT 0"),
            ("multi_mounted", "INTEGER NOT NULL DEFAULT 0"),
            ("guest", "TEXT"),
        ] {
            ensure_column(conn, "mounts", col, decl)
                .map_err(|e| anyhow::anyhow!("mounts `{col}` unconditional reconcile: {e}"))?;
        }
        drop_column_if_present(conn, "mounts", "routes")
            .map_err(|e| anyhow::anyhow!("mounts drop dead routes unconditional: {e}"))?;
        conn.execute_batch("UPDATE mounts SET health = 'missing' WHERE health IS NULL;")
            .map_err(|e| anyhow::anyhow!("mounts health null backfill: {e}"))?;
        conn.execute_batch("UPDATE mounts SET id = uuidv7() WHERE id IS NULL OR id = '';")
            .map_err(|e| anyhow::anyhow!("mounts null-id backfill: {e}"))?;
    }
    Ok(())
}

fn reconcile_shares(conn: &Connection) -> Result<()> {
    if table_exists(conn, "shares")? {
        rename_column_if_present(conn, "shares", "sources", "routes")
            .map_err(|e| anyhow::anyhow!("shares sources→routes unconditional rename: {e}"))?;
        ensure_column(conn, "shares", "routes", "TEXT NOT NULL DEFAULT '[]'")
            .map_err(|e| anyhow::anyhow!("shares routes unconditional reconcile: {e}"))?;
        drop_column_if_present(conn, "shares", "sources")
            .map_err(|e| anyhow::anyhow!("shares drop legacy sources unconditional: {e}"))?;
        ensure_column(conn, "shares", "replication", "TEXT")
            .map_err(|e| anyhow::anyhow!("shares replication ref reconcile: {e}"))?;
        ensure_column(conn, "shares", "id", "TEXT NOT NULL DEFAULT ''")
            .map_err(|e| anyhow::anyhow!("shares id reconcile: {e}"))?;
        ensure_column(conn, "shares", "fstype", "TEXT NOT NULL DEFAULT ''")
            .map_err(|e| anyhow::anyhow!("shares fstype reconcile: {e}"))?;
        ensure_column(conn, "shares", "options", "TEXT NOT NULL DEFAULT ''")
            .map_err(|e| anyhow::anyhow!("shares options reconcile: {e}"))?;
        retire_shares_options_rendered(conn)?;
        ensure_column(conn, "shares", "credential", "TEXT")
            .map_err(|e| anyhow::anyhow!("shares credential reconcile: {e}"))?;
        ensure_column(conn, "shares", "sync_targets", "TEXT NOT NULL DEFAULT '[]'")
            .map_err(|e| anyhow::anyhow!("shares sync_targets reconcile: {e}"))?;
        ensure_column(conn, "shares", "fleet_export", "INTEGER NOT NULL DEFAULT 0")
            .map_err(|e| anyhow::anyhow!("shares fleet_export reconcile: {e}"))?;
    }
    Ok(())
}

fn canonical_credential(stored: &str) -> Option<String> {
    let candidate = match stored {
        "github_token" => "orca.github_token",
        s => s.strip_prefix("secret:")?,
    };
    utils::secret::SecretRef::parse(candidate)
        .ok()
        .map(|r| r.as_str().to_owned())
}

fn reconcile_legacy_credentials(conn: &Connection, table: &str) -> Result<()> {
    if !table_exists(conn, table)? || !column_exists(conn, table, "credential")? {
        return Ok(());
    }
    let has_clock = column_exists(conn, table, "updated_at")?;
    let tx = conn.unchecked_transaction()?;
    let rows: Vec<(String, String)> = tx
        .prepare(&format!(
            "SELECT name, credential FROM {table} WHERE credential LIKE 'secret:%' \
             OR credential = 'github_token' \
             OR (credential != '' AND instr(credential, '.') = 0 AND instr(credential, '://') = 0)"
        ))?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (name, stored) in rows {
        if utils::secret::SecretRef::parse(stored.as_str()).is_ok() {
            continue;
        }
        if let Some(canonical) = canonical_credential(&stored) {
            if has_clock {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET credential = ?1, updated_at = ?2 WHERE name = ?3 AND credential = ?4"
                    ),
                    rusqlite::params![canonical, utils::time::now_millis_since_epoch(), name, stored],
                )?;
            } else {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET credential = ?1 WHERE name = ?2 AND credential = ?3"
                    ),
                    rusqlite::params![canonical, name, stored],
                )?;
            }
            tracing::info!("{table} `{name}`: rewrote legacy credential ref to canonical form");
        } else {
            tracing::warn!(
                "{table} `{name}`: credential ref is not canonical (<scheme>://… or dotted name); re-set it"
            );
        }
    }
    tx.commit()?;
    Ok(())
}

fn warn_legacy_secret_names(conn: &Connection) -> Result<()> {
    if !table_exists(conn, "secrets")? {
        return Ok(());
    }
    let names: Vec<String> = conn
        .prepare("SELECT name FROM secrets WHERE instr(name, '.') = 0 AND instr(name, '://') = 0")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let has_new: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM secrets WHERE name = 'orca.github_token')",
        [],
        |r| r.get(0),
    )?;
    for name in names {
        if name == "github_token" && has_new {
            tracing::warn!(
                "secret `github_token` remains alongside `orca.github_token`; delete the legacy secret once unused"
            );
        } else {
            tracing::warn!(
                "secret `{name}` has an undotted name; rename it to <provider>.<instance>.<field>"
            );
        }
    }
    Ok(())
}

fn migrate_mounts_to_id_pk(conn: &Connection, create_sql: &str) -> Result<()> {
    type LegacyMount = (String, String, String, String, Option<String>, i64);

    if !table_exists(conn, "mounts")? || column_exists(conn, "mounts", "id")? {
        return Ok(());
    }

    let legacy: Vec<LegacyMount> = {
        let mut stmt = conn
            .prepare("SELECT name, share_id, host, target, remount_policy, enabled FROM mounts")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })?;
        rows.filter_map(std::result::Result::ok).collect()
    };

    conn.execute_batch("ALTER TABLE mounts RENAME TO mounts_legacy;")?;
    conn.execute_batch(create_sql)?;
    for (name, share_id, host, target, remount_policy, enabled) in legacy {
        conn.execute(
            "INSERT INTO mounts \
             (id, name, share_id, host, target, remount_policy, enabled) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                utils::id::new(),
                deprefix_mount_name(&name),
                share_id,
                host,
                target,
                remount_policy,
                enabled,
            ],
        )?;
    }
    conn.execute_batch("DROP TABLE mounts_legacy;")?;
    Ok(())
}

fn deprefix_mount_name(name: &str) -> String {
    for role in ["data", "backups", "downloads"] {
        if let Some(prefix) = name.strip_suffix(role)
            && let Some(host) = prefix.strip_suffix('-')
            && !host.is_empty()
        {
            return role.to_owned();
        }
    }
    name.to_owned()
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let found: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            [table],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    Ok(found)
}

fn ensure_column(conn: &Connection, table: &str, column: &str, decl: &str) -> Result<()> {
    if column_exists(conn, table, column)? {
        return Ok(());
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl};"))?;
    Ok(())
}

fn rename_column_if_present(conn: &Connection, table: &str, from: &str, to: &str) -> Result<()> {
    if column_exists(conn, table, from)? && !column_exists(conn, table, to)? {
        conn.execute_batch(&format!(
            "ALTER TABLE {table} RENAME COLUMN {from} TO {to};"
        ))?;
    }
    Ok(())
}

fn retire_shares_options_rendered(conn: &Connection) -> Result<()> {
    if !column_exists(conn, "shares", "options_rendered")? {
        return Ok(());
    }
    conn.execute_batch(
        "UPDATE shares SET options = options_rendered \
         WHERE options_rendered IS NOT NULL AND TRIM(options_rendered) != '';",
    )
    .map_err(|e| anyhow::anyhow!("shares options_rendered fold: {e}"))?;
    drop_column_if_present(conn, "shares", "options_rendered")
        .map_err(|e| anyhow::anyhow!("shares drop options_rendered: {e}"))
}

fn drop_column_if_present(conn: &Connection, table: &str, column: &str) -> Result<()> {
    if column_exists(conn, table, column)? {
        conn.execute_batch(&format!("ALTER TABLE {table} DROP COLUMN {column};"))?;
    }
    Ok(())
}

pub(crate) fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let found = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(std::result::Result::ok)
        .any(|name| name == column);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(Result::ok)
            .collect()
    }

    #[test]
    fn deprefix_strips_host_prefix_for_known_roles_only() {
        assert_eq!(deprefix_mount_name("node-11-data"), "data");
        assert_eq!(deprefix_mount_name("node-12-downloads"), "downloads");
        assert_eq!(deprefix_mount_name("node-11-backups"), "backups");
        assert_eq!(deprefix_mount_name("data"), "data");
        assert_eq!(deprefix_mount_name("backups"), "backups");
        assert_eq!(deprefix_mount_name("node-11-media"), "node-11-media");
        assert_eq!(deprefix_mount_name("-data"), "-data");
    }

    #[test]
    fn mounts_id_pk_migration_rebuilds_and_deprefixes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE mounts (\
                name TEXT PRIMARY KEY, share_id TEXT NOT NULL, host TEXT NOT NULL, \
                target TEXT NOT NULL, remount_policy TEXT, routes TEXT NOT NULL DEFAULT '[]', \
                enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (name, share_id, host, target, enabled) \
             VALUES ('node-11-data', 's1', 'node-11', '/mnt/data', 1)",
            [],
        )
        .unwrap();

        let new_sql = "CREATE TABLE IF NOT EXISTS mounts (\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
            target TEXT NOT NULL, remount_policy TEXT, routes TEXT NOT NULL DEFAULT '[]', \
            enabled INTEGER NOT NULL DEFAULT 1, \
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')), \
            updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));";
        migrate_mounts_to_id_pk(&conn, new_sql).unwrap();

        assert!(cols(&conn, "mounts").contains(&"id".to_owned()));
        let (id_len, name): (i64, String) = conn
            .query_row("SELECT length(id), name FROM mounts", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap();
        assert!(id_len > 0, "id minted");
        assert_eq!(name, "data", "de-prefixed");
        migrate_mounts_to_id_pk(&conn, new_sql).unwrap();
    }

    #[test]
    fn apply_fragments_reconciles_mounts_columns_even_when_fragment_not_iterated() {
        let conn = Connection::open_in_memory().unwrap();
        crate::register_sql_functions(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE mounts (\
                id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
                target TEXT NOT NULL, remount_policy TEXT, routes TEXT NOT NULL DEFAULT '[]', \
                enabled INTEGER NOT NULL DEFAULT 1, \
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')), \
                updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (id, name, share_id, host, target, routes, enabled, updated_at) \
             VALUES ('id-existing','data','s1','node-11','/mnt/data','[]',1,100)",
            [],
        )
        .unwrap();
        assert!(!cols(&conn, "mounts").contains(&"health".to_owned()));

        apply_fragments(&conn).unwrap();

        let after = cols(&conn, "mounts");
        assert!(after.contains(&"health".to_owned()));
        assert!(after.contains(&"active_route".to_owned()));
        assert!(after.contains(&"remount_policy".to_owned()));
        let health: String = conn
            .query_row(
                "SELECT health FROM mounts WHERE id='id-existing'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(health, "missing");
    }

    #[test]
    fn apply_fragments_retires_dead_mounts_routes_and_adds_multi_mounted() {
        let conn = Connection::open_in_memory().unwrap();
        crate::register_sql_functions(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE mounts (\
                id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
                target TEXT NOT NULL, remount_policy TEXT, routes TEXT NOT NULL DEFAULT '[]', \
                enabled INTEGER NOT NULL DEFAULT 1, \
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')), \
                updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (id, name, share_id, host, target, routes, enabled, updated_at) \
             VALUES ('id-1','data','s1','node-11','/mnt/data','[{\"kind\":\"lan_v4\",\"value\":\"10.0.0.1\"}]',1,100)",
            [],
        )
        .unwrap();
        assert!(cols(&conn, "mounts").contains(&"routes".to_owned()));

        apply_fragments(&conn).unwrap();

        let after = cols(&conn, "mounts");
        assert!(
            !after.contains(&"routes".to_owned()),
            "dead `routes` column must be dropped"
        );
        assert!(after.contains(&"multi_mounted".to_owned()));
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM mounts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn apply_fragments_backfills_nullable_health_left_by_an_earlier_path() {
        let conn = Connection::open_in_memory().unwrap();
        crate::register_sql_functions(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE mounts (\
                id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
                target TEXT NOT NULL, remount_policy TEXT, health TEXT, active_route TEXT, \
                routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
                updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (id, name, share_id, host, target, health, routes, enabled, updated_at) \
             VALUES ('id-null','data','s1','node-11','/mnt/data',NULL,'[]',1,100)",
            [],
        )
        .unwrap();

        apply_fragments(&conn).unwrap();

        let health: Option<String> = conn
            .query_row("SELECT health FROM mounts WHERE id='id-null'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(health.as_deref(), Some("missing"));
    }

    #[test]
    fn apply_fragments_mints_ids_for_null_id_mount_rows() {
        let conn = Connection::open_in_memory().unwrap();
        crate::register_sql_functions(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE mounts (\
                id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
                target TEXT NOT NULL, remount_policy TEXT, health TEXT NOT NULL DEFAULT 'missing', \
                active_route TEXT, routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
                updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (id, name, share_id, host, target, routes, enabled, updated_at) \
             VALUES (NULL,'data','s1','node-13','/mnt/data','[]',1,100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO mounts (id, name, share_id, host, target, routes, enabled, updated_at) \
             VALUES ('','backups','s2','node-16','/mnt/backups','[]',1,100)",
            [],
        )
        .unwrap();
        assert_eq!(
            2i64,
            conn.query_row(
                "SELECT COUNT(*) FROM mounts WHERE id IS NULL OR id=''",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
        );

        apply_fragments(&conn).unwrap();

        let bad: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mounts WHERE id IS NULL OR id=''",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad, 0, "every mount row has a minted id");
        let distinct: i64 = conn
            .query_row("SELECT COUNT(DISTINCT id) FROM mounts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(distinct, 2, "minted ids are distinct per row");
    }

    fn create_shares_with_stranded_sources(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE shares (\
                name TEXT PRIMARY KEY, id TEXT, backend TEXT, fstype TEXT, options TEXT, \
                options_rendered TEXT, credential TEXT, sources TEXT NOT NULL, \
                routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
                created_at TEXT, updated_at INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
    }

    fn assert_sources_retired_and_routes_replicate(conn: &Connection) {
        let after = cols(conn, "shares");
        assert!(
            !after.contains(&"sources".to_owned()),
            "legacy sources retired"
        );
        assert!(after.contains(&"routes".to_owned()));
        conn.execute(
            "INSERT INTO shares (name, id, backend, fstype, routes, enabled, updated_at) \
             VALUES ('data','s1','nfs','nfs4','[{\"kind\":\"lan_v4\",\"value\":\"10.0.0.10\"}]',1,200)",
            [],
        )
        .unwrap();
        let routes: String = conn
            .query_row("SELECT routes FROM shares WHERE name='data'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(routes.contains("10.0.0.10"), "authored routes replicated");
    }

    #[test]
    fn legacy_shares_sources_column_is_retired_so_merge_insert_lands() {
        let conn = Connection::open_in_memory().unwrap();
        create_shares_with_stranded_sources(&conn);
        rename_column_if_present(&conn, "shares", "sources", "routes").unwrap();
        drop_column_if_present(&conn, "shares", "sources").unwrap();
        assert_sources_retired_and_routes_replicate(&conn);
    }

    #[test]
    fn legacy_shares_sources_only_is_renamed_to_routes_preserving_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE shares (name TEXT PRIMARY KEY, sources TEXT NOT NULL);")
            .unwrap();
        rename_column_if_present(&conn, "shares", "sources", "routes").unwrap();
        drop_column_if_present(&conn, "shares", "sources").unwrap();
        let after = cols(&conn, "shares");
        assert!(after.contains(&"routes".to_owned()));
        assert!(!after.contains(&"sources".to_owned()));
    }

    #[test]
    fn apply_fragments_retires_shares_sources_even_when_fragment_not_iterated() {
        let conn = Connection::open_in_memory().unwrap();
        create_shares_with_stranded_sources(&conn);
        assert!(cols(&conn, "shares").contains(&"sources".to_owned()));

        apply_fragments(&conn).unwrap();

        assert_sources_retired_and_routes_replicate(&conn);
    }

    #[test]
    fn legacy_shares_missing_model_columns_are_backfilled_for_export() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE shares (\
                name TEXT PRIMARY KEY, backend TEXT, \
                routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
                created_at TEXT, updated_at INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO shares (name, backend, routes, enabled, updated_at) \
             VALUES ('data','nfs','[]',1,100)",
            [],
        )
        .unwrap();

        apply_fragments(&conn).unwrap();

        let after = cols(&conn, "shares");
        for c in ["id", "fstype", "options", "credential"] {
            assert!(after.contains(&c.to_owned()), "missing model column {c}");
        }

        let (fstype, options): (String, String) = conn
            .query_row(
                "SELECT name, id, backend, fstype, options, \
                 credential, routes, enabled, created_at, updated_at FROM shares",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>("fstype")?,
                        r.get::<_, String>("options")?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(fstype, "");
        assert_eq!(options, "");

        apply_fragments(&conn).unwrap();
    }

    #[test]
    fn shares_options_rendered_is_folded_then_dropped() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE shares (name TEXT PRIMARY KEY, options TEXT, options_rendered TEXT);\
             INSERT INTO shares VALUES ('json', '{\"x\":1}', 'vers=3.1.1,nosharesock');\
             INSERT INTO shares VALUES ('empty', '', 'vers=4.2');\
             INSERT INTO shares VALUES ('diverged', 'vers=3.0', 'vers=3.0,nosharesock');\
             INSERT INTO shares VALUES ('unrendered', 'vers=3.0', '');",
        )
        .unwrap();
        retire_shares_options_rendered(&conn).unwrap();
        assert!(!cols(&conn, "shares").contains(&"options_rendered".to_owned()));
        let opt = |n: &str| -> String {
            conn.query_row("SELECT options FROM shares WHERE name = ?1", [n], |r| {
                r.get(0)
            })
            .unwrap()
        };
        assert_eq!(opt("json"), "vers=3.1.1,nosharesock");
        assert_eq!(opt("empty"), "vers=4.2");
        assert_eq!(opt("diverged"), "vers=3.0,nosharesock");
        assert_eq!(opt("unrendered"), "vers=3.0");
        retire_shares_options_rendered(&conn).unwrap();
    }

    #[test]
    fn ensure_column_adds_missing_column_then_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE managed_mounts (name TEXT PRIMARY KEY, updated_at INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO managed_mounts (name,updated_at) VALUES ('data',1)",
            [],
        )
        .unwrap();
        assert!(!cols(&conn, "managed_mounts").contains(&"failover_sources".to_owned()));

        ensure_column(&conn, "managed_mounts", "failover_sources", "TEXT").unwrap();
        assert!(cols(&conn, "managed_mounts").contains(&"failover_sources".to_owned()));

        ensure_column(&conn, "managed_mounts", "failover_sources", "TEXT").unwrap();
        assert_eq!(
            cols(&conn, "managed_mounts")
                .iter()
                .filter(|c| *c == "failover_sources")
                .count(),
            1
        );
    }

    #[test]
    fn legacy_credentials_rewrite_or_stay() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE managed_mounts (name TEXT PRIMARY KEY, credential TEXT);
             INSERT INTO managed_mounts VALUES
               ('a','secret:smb.data.cred'),('b','github_token'),('c','plain'),
               ('d','op://v/i'),('e',NULL);
             CREATE TABLE shares (name TEXT PRIMARY KEY, credential TEXT, updated_at INTEGER);
             INSERT INTO shares VALUES ('s','secret:a.b',5),('t','a.b',5);",
        )
        .unwrap();
        reconcile_legacy_credentials(&conn, "managed_mounts").unwrap();
        reconcile_legacy_credentials(&conn, "shares").unwrap();
        let get = |n: &str| -> Option<String> {
            conn.query_row(
                "SELECT credential FROM managed_mounts WHERE name=?1",
                [n],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(get("a").as_deref(), Some("smb.data.cred"));
        assert_eq!(get("b").as_deref(), Some("orca.github_token"));
        assert_eq!(get("c").as_deref(), Some("plain"));
        assert_eq!(get("d").as_deref(), Some("op://v/i"));
        assert_eq!(get("e"), None);
        let share = |n: &str| -> (String, i64) {
            conn.query_row(
                "SELECT credential, updated_at FROM shares WHERE name=?1",
                [n],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        let (cred, clock) = share("s");
        assert_eq!(cred, "a.b");
        assert!(clock > 5);
        assert_eq!(share("t").1, 5);
    }
}
