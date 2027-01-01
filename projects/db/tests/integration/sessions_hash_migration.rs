use rusqlite::Connection;

const UP: &str = include_str!("../../migrations/20270101060300__sessions_sealed_hashed.up.sql");

fn run_tolerating_existing_columns(conn: &Connection) -> rusqlite::Result<()> {
    for statement in UP
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match conn.execute_batch(statement) {
            Err(e) if e.to_string().contains("duplicate column name") => {}
            other => other?,
        }
    }
    Ok(())
}

fn ids(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare("SELECT id, id_hashed FROM sessions ORDER BY user_id")?;
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

#[test]
fn every_session_id_is_hashed_exactly_once_across_reruns() {
    let conn = Connection::open_in_memory().unwrap();
    conn.create_scalar_function(
        "sha256_hex",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| Ok(utils::hash::sha256_hex(ctx.get::<String>(0)?.as_bytes())),
    )
    .unwrap();
    conn.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, user_id TEXT NOT NULL);")
        .unwrap();
    let raw_hex_shaped = "a".repeat(64);
    let raw = [
        "0190f0aa-0000-7000-8000-000000000001",
        raw_hex_shaped.as_str(),
    ];
    for (user, id) in raw.iter().enumerate() {
        conn.execute(
            "INSERT INTO sessions (id, user_id) VALUES (?1, ?2)",
            rusqlite::params![id, user.to_string()],
        )
        .unwrap();
    }
    let expected: Vec<(String, i64)> = raw
        .iter()
        .map(|id| (utils::hash::sha256_hex(id.as_bytes()), 1))
        .collect();
    run_tolerating_existing_columns(&conn).unwrap();
    assert_eq!(ids(&conn).unwrap(), expected);
    run_tolerating_existing_columns(&conn).unwrap();
    assert_eq!(
        ids(&conn).unwrap(),
        expected,
        "a rerun hashes nothing twice"
    );
}
