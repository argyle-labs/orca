use rusqlite::{Connection, params};

const MIGRATION: &str = include_str!("../migrations/20270101063000__users_legacy_ids.up.sql");

fn add_user(conn: &Connection, id: &str, username: &str) {
    conn.execute(
        "INSERT INTO users (id, username, username_lower, password_hash, role, created_at, password_updated_at)
         VALUES (?1, ?2, lower(?2), 'h', 'admin', 't0', 't0')",
        params![id, username],
    )
    .unwrap();
}

fn user_ids(conn: &Connection) -> Vec<String> {
    let mut stmt = conn
        .prepare("SELECT id FROM users ORDER BY username")
        .unwrap();
    stmt.query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn resolve(conn: &Connection) {
    conn.execute_batch(&format!("BEGIN; {MIGRATION} COMMIT;"))
        .unwrap();
}

#[test]
fn a_legacy_user_moves_to_its_derived_id_with_everything_it_owns() {
    let dir = tempfile::tempdir().unwrap();
    let conn = crate::open(&dir.path().join("orca.db")).unwrap();
    let keeper = utils::id::new();
    add_user(&conn, &keeper, "alice");
    add_user(&conn, "legacy-1", "bob");
    conn.execute(
        "INSERT INTO schedule_owners (name, user_id, role, row_sha256) VALUES ('nightly', 'legacy-1', 'admin', 'x')",
        [],
    )
    .unwrap();

    resolve(&conn);

    let moved = crate::stable_ids::derived("users", "legacy-1")
        .unwrap()
        .to_string();
    assert_eq!(user_ids(&conn), [keeper.clone(), moved.clone()]);
    let owner: String = conn
        .query_row(
            "SELECT user_id FROM schedule_owners WHERE name = 'nightly'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(owner, moved);

    resolve(&conn);
    assert_eq!(user_ids(&conn), [keeper, moved]);
}

#[test]
fn every_member_derives_the_same_id_for_a_legacy_user() {
    let a = crate::stable_ids::derived("users", "legacy-1").unwrap();
    let b = crate::stable_ids::derived("users", "legacy-1").unwrap();
    assert_eq!(a, b);
    assert!(a.as_str().parse::<utils::id::Id>().is_ok());
}
