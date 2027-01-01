use rusqlite::Connection;

use crate::testing::test_conn;

const COPY_DOWN: &str =
    include_str!("../migrations/20261231000000__plugin_credentials_to_secrets.down.sql");
const COPY_UP: &str =
    include_str!("../migrations/20261231000000__plugin_credentials_to_secrets.up.sql");

fn copied(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT s.name, v.value FROM secrets s JOIN settings v ON v.key = 'secrets.' || s.name \
             WHERE s.backend = 'inline' ORDER BY s.name",
        )
        .unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn plugin_credentials_are_copied_into_secrets_and_the_down_removes_only_the_copies() {
    let conn = test_conn().unwrap();
    conn.execute_batch(COPY_DOWN).unwrap();
    conn.execute_batch(
        "INSERT INTO plugin_credentials (plugin_id, key, value) VALUES
           ('ha', 'TOKEN', 't1'), ('ha', 'URL', 'u1'), ('mcp', 'TOKEN', 't2');
         INSERT INTO secrets (name, backend, description, id) VALUES ('mcp.TOKEN', 'inline', 'mine', uuidv7());
         INSERT INTO settings (key, value) VALUES ('secrets.mcp.TOKEN', 'kept');",
    )
    .unwrap();
    conn.execute_batch(COPY_UP).unwrap();
    assert_eq!(
        copied(&conn),
        [
            ("ha.TOKEN".to_owned(), "t1".to_owned()),
            ("ha.URL".to_owned(), "u1".to_owned()),
            ("mcp.TOKEN".to_owned(), "kept".to_owned()),
        ]
    );
    conn.execute_batch(COPY_UP).unwrap();
    assert_eq!(copied(&conn).len(), 3);
    conn.execute_batch(COPY_DOWN).unwrap();
    assert_eq!(copied(&conn), [("mcp.TOKEN".to_owned(), "kept".to_owned())]);
    let kept: i64 = conn
        .query_row("SELECT COUNT(*) FROM plugin_credentials", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 3);
}
