use db::Conn;

fn open_cipher_db(dir: &tempfile::TempDir) -> Conn {
    db::testing::unmigrated_encrypted_conn(&dir.path().join("orca.db")).expect("open sqlcipher db")
}

fn columns(conn: &Conn, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("table_info");
    stmt.query_map([], |r| r.get::<_, String>(1))
        .expect("columns")
        .collect::<Result<_, _>>()
        .expect("column names")
}

fn declared_columns(fragment: &plugin_toolkit::SchemaFragment) -> Vec<String> {
    let scratch = Conn::open_in_memory().expect("scratch db");
    scratch.execute_batch(fragment.sql).expect("fragment sql");
    columns(&scratch, fragment.name)
}

#[test]
fn pre_mode_replications_table_gains_new_columns_and_keeps_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_cipher_db(&dir);
    conn.execute_batch(
        "CREATE TABLE replications (\
            name TEXT PRIMARY KEY, id TEXT NOT NULL, provider TEXT NOT NULL, folder TEXT NOT NULL, \
            routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), \
            updated_at INTEGER NOT NULL DEFAULT 0);\
         INSERT INTO replications (name, id, provider, folder, updated_at) \
            VALUES ('willow-maple-backups', 'rep-1', 'syncthing', 'backups', 7);",
    )
    .expect("pre-mode shape");

    db::schema_fragments::apply_fragments(&conn).expect("apply fragments");

    let after = columns(&conn, "replications");
    for column in ["mode", "source", "members"] {
        assert!(after.contains(&column.to_owned()), "missing {column}");
    }
    let (id, folder, updated_at, mode): (String, String, i64, Option<String>) = conn
        .query_row(
            "SELECT id, folder, updated_at, mode FROM replications WHERE name = 'willow-maple-backups'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .expect("row kept");
    assert_eq!(
        (id.as_str(), folder.as_str(), updated_at, mode),
        ("rep-1", "backups", 7, None)
    );

    db::schema_fragments::apply_fragments(&conn).expect("repeat apply");
    assert_eq!(columns(&conn, "replications"), after);
}

#[test]
fn legacy_mounts_and_shares_gain_declared_columns_with_defaults() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_cipher_db(&dir);
    conn.execute_batch(
        "CREATE TABLE mounts (\
            id TEXT PRIMARY KEY, name TEXT NOT NULL, share_id TEXT NOT NULL, host TEXT NOT NULL, \
            target TEXT NOT NULL, routes TEXT NOT NULL DEFAULT '[]', enabled INTEGER NOT NULL DEFAULT 1, \
            updated_at INTEGER NOT NULL DEFAULT 0, UNIQUE(host, name));\
         INSERT INTO mounts (id, name, share_id, host, target) \
            VALUES ('m-1', 'data', 's1', 'node-11', '/mnt/data');\
         CREATE TABLE shares (\
            name TEXT PRIMARY KEY, backend TEXT, routes TEXT NOT NULL DEFAULT '[]', \
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at INTEGER NOT NULL DEFAULT 0);\
         INSERT INTO shares (name, backend) VALUES ('data', 'nfs');",
    )
    .expect("legacy shapes");

    db::schema_fragments::apply_fragments(&conn).expect("apply fragments");

    let mounts = columns(&conn, "mounts");
    assert!(!mounts.contains(&"routes".to_owned()));
    let (health, multi_mounted): (String, i64) = conn
        .query_row(
            "SELECT health, multi_mounted FROM mounts WHERE id = 'm-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("mount row");
    assert_eq!((health.as_str(), multi_mounted), ("missing", 0));
    let (fstype, options, sync_targets): (String, String, String) = conn
        .query_row(
            "SELECT fstype, options, sync_targets FROM shares WHERE name = 'data'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("share row");
    assert_eq!(
        (fstype.as_str(), options.as_str(), sync_targets.as_str()),
        ("", "", "[]")
    );
}

#[test]
fn legacy_share_row_reads_every_model_column_as_non_null() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_cipher_db(&dir);
    conn.execute_batch(
        "CREATE TABLE shares (\
            name TEXT PRIMARY KEY, backend TEXT, routes TEXT NOT NULL DEFAULT '[]', \
            enabled INTEGER NOT NULL DEFAULT 1, created_at TEXT, updated_at INTEGER NOT NULL DEFAULT 0);\
         INSERT INTO shares (name, backend, updated_at) VALUES ('data', 'nfs', 100);",
    )
    .expect("legacy shape");

    db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
    db::schema_fragments::apply_fragments(&conn).expect("repeat apply");

    let row: (String, String, String, String, String, i64, i64) = conn
        .query_row(
            "SELECT id, backend, fstype, options, sync_targets, fleet_export, updated_at \
             FROM shares WHERE name = 'data'",
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )
        .expect("legacy share reads with model types");
    assert_eq!(
        row,
        (
            String::new(),
            "nfs".to_owned(),
            String::new(),
            String::new(),
            "[]".to_owned(),
            0,
            100
        )
    );
}

#[test]
fn every_registered_fragment_upgrades_from_a_single_column_table() {
    let dir = tempfile::tempdir().expect("tempdir");
    let conn = open_cipher_db(&dir);
    let fragments: Vec<_> = inventory::iter::<plugin_toolkit::SchemaFragment>
        .into_iter()
        .collect();
    assert!(!fragments.is_empty());
    for fragment in &fragments {
        let declared = declared_columns(fragment);
        let first = declared.first().expect("fragment declares columns");
        conn.execute_batch(&format!("CREATE TABLE {} ({first});", fragment.name))
            .unwrap_or_else(|e| panic!("older `{}` shape: {e}", fragment.name));
    }

    db::schema_fragments::apply_fragments(&conn).expect("apply fragments");
    db::schema_fragments::apply_fragments(&conn).expect("repeat apply");

    for fragment in &fragments {
        let present = columns(&conn, fragment.name);
        for column in declared_columns(fragment) {
            assert!(
                present.contains(&column),
                "`{}` missing `{column}` after upgrade",
                fragment.name
            );
        }
    }
}
