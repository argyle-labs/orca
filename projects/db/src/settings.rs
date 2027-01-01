use anyhow::Result;
use rusqlite::Connection;

pub fn get(conn: &Connection, key: &str) -> Result<Option<String>> {
    let result = conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        rusqlite::params![key],
        |row| row.get::<_, String>(0),
    );
    match result {
        Ok(v) => Ok(Some(v)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value, updated_at)
         VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
         ON CONFLICT(key) DO UPDATE SET
             value      = excluded.value,
             updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

pub fn delete(conn: &Connection, key: &str) -> Result<bool> {
    let n = conn.execute(
        "DELETE FROM settings WHERE key = ?1",
        rusqlite::params![key],
    )?;
    Ok(n > 0)
}

pub fn list_prefix(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>> {
    let mut stmt =
        conn.prepare("SELECT key, value FROM settings WHERE key LIKE ?1 ORDER BY key")?;
    let pattern = format!("{prefix}%");
    let rows = stmt.query_map(rusqlite::params![pattern], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn get_legacy(conn: &Connection, key: &str) -> Result<Option<String>> {
    let val = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .ok();
    Ok(val)
}

pub fn set_legacy(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value,
             updated_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')",
        rusqlite::params![key, value],
    )?;
    Ok(())
}

pub fn list_all(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT key, value FROM settings ORDER BY key")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

const SECRET_PREFIX: &str = "secrets.";

pub fn secret_get(conn: &Connection, name: &str) -> Result<Option<String>> {
    get(conn, &format!("{SECRET_PREFIX}{name}"))
}

pub fn secret_set(conn: &Connection, name: &str, value: &str) -> Result<()> {
    set(conn, &format!("{SECRET_PREFIX}{name}"), value)
}

pub fn secret_delete(conn: &Connection, name: &str) -> Result<bool> {
    delete(conn, &format!("{SECRET_PREFIX}{name}"))
}

pub fn secret_previous_get(conn: &Connection, name: &str) -> Result<Option<String>> {
    get(conn, &format!("{SECRET_PREFIX}{name}#previous"))
}

pub fn secret_previous_set(conn: &Connection, name: &str, value: &str) -> Result<()> {
    set(conn, &format!("{SECRET_PREFIX}{name}#previous"), value)
}

pub fn secret_previous_delete(conn: &Connection, name: &str) -> Result<bool> {
    delete(conn, &format!("{SECRET_PREFIX}{name}#previous"))
}

pub fn secret_restore_marker_get(conn: &Connection, name: &str) -> Result<Option<String>> {
    get(conn, &format!("{SECRET_PREFIX}{name}#restore"))
}

pub fn secret_restore_marker_set(conn: &Connection, name: &str, marker: &str) -> Result<()> {
    set(conn, &format!("{SECRET_PREFIX}{name}#restore"), marker)
}

pub fn secret_restore_marker_delete(conn: &Connection, name: &str) -> Result<bool> {
    delete(conn, &format!("{SECRET_PREFIX}{name}#restore"))
}

#[must_use]
pub fn mask_key(key: &str) -> String {
    let count = key.chars().count();
    if count > 12 {
        let prefix: String = key.chars().take(8).collect();
        let suffix: String = key.chars().skip(count - 4).collect();
        format!("{prefix}…{suffix}")
    } else {
        "****".to_owned()
    }
}

#[must_use]
pub fn looks_like_anthropic_key(key: &str) -> bool {
    key.starts_with("sk-ant-")
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn get_set_delete() {
        let conn = test_conn().unwrap();
        assert!(get(&conn, "my.flag").unwrap().is_none());

        set(&conn, "my.flag", "enabled").unwrap();
        assert_eq!(get(&conn, "my.flag").unwrap().as_deref(), Some("enabled"));

        set(&conn, "my.flag", "disabled").unwrap();
        assert_eq!(get(&conn, "my.flag").unwrap().as_deref(), Some("disabled"));

        assert!(delete(&conn, "my.flag").unwrap());
        assert!(get(&conn, "my.flag").unwrap().is_none());
        assert!(!delete(&conn, "my.flag").unwrap());
    }

    #[test]
    fn list_prefix_filters() {
        let conn = test_conn().unwrap();
        set(&conn, "foo.a", "1").unwrap();
        set(&conn, "foo.b", "2").unwrap();
        set(&conn, "bar.c", "3").unwrap();

        let foo = list_prefix(&conn, "foo.").unwrap();
        assert_eq!(foo.len(), 2);
        assert!(foo.iter().all(|(k, _)| k.starts_with("foo.")));
    }

    #[test]
    fn secret_uses_settings_prefix() {
        let conn = test_conn().unwrap();
        secret_set(&conn, "ANTHROPIC_KEY", "sk-ant-test").unwrap();
        let all = list_prefix(&conn, "secrets.").unwrap();
        assert!(all.iter().any(|(k, _)| k == "secrets.ANTHROPIC_KEY"));
        assert_eq!(
            secret_get(&conn, "ANTHROPIC_KEY").unwrap().as_deref(),
            Some("sk-ant-test")
        );
        assert!(secret_delete(&conn, "ANTHROPIC_KEY").unwrap());
        assert!(secret_get(&conn, "ANTHROPIC_KEY").unwrap().is_none());
    }

    #[test]
    fn secret_previous_and_marker_live_under_the_secret_prefix() {
        let conn = test_conn().unwrap();
        secret_previous_set(&conn, "k", "old").unwrap();
        secret_restore_marker_set(&conn, "k", "m").unwrap();
        let all = list_prefix(&conn, "secrets.").unwrap();
        assert!(all.iter().any(|(k, _)| k == "secrets.k#previous"));
        assert!(all.iter().any(|(k, _)| k == "secrets.k#restore"));
        assert_eq!(secret_get(&conn, "k").unwrap(), None);
        assert!(secret_previous_delete(&conn, "k").unwrap());
        assert!(secret_restore_marker_delete(&conn, "k").unwrap());
        assert_eq!(secret_previous_get(&conn, "k").unwrap(), None);
        assert_eq!(secret_restore_marker_get(&conn, "k").unwrap(), None);
    }

    #[test]
    fn legacy_and_canonical_both_work() {
        let conn = test_conn().unwrap();
        set_legacy(&conn, "x", "42").unwrap();
        assert_eq!(get_legacy(&conn, "x").unwrap().as_deref(), Some("42"));
        assert_eq!(get(&conn, "x").unwrap().as_deref(), Some("42"));
    }

    #[test]
    fn mask_key_long_key_shows_first_and_last() {
        let key = "sk-ant-api03-abcdefghijklmnopqrstuvwxyz";
        let masked = mask_key(key);
        assert!(masked.starts_with("sk-ant-a"), "prefix wrong: {masked}");
        assert!(masked.ends_with("wxyz"), "suffix wrong: {masked}");
        assert!(masked.contains('…'), "no ellipsis: {masked}");
    }

    #[test]
    fn mask_key_short_returns_stars() {
        assert_eq!(mask_key("short"), "****");
    }

    #[test]
    fn mask_key_exactly_12_returns_stars() {
        assert_eq!(mask_key("abcdefghijkl"), "****");
    }

    #[test]
    fn mask_key_13_chars_masks() {
        let key = "abcdefghijklm";
        let masked = mask_key(key);
        assert!(masked.starts_with("abcdefgh"), "got: {masked}");
        assert!(masked.ends_with("jklm"), "got: {masked}");
    }

    #[test]
    fn mask_key_empty_returns_stars() {
        assert_eq!(mask_key(""), "****");
    }

    #[test]
    fn looks_like_anthropic_accepts_real_format() {
        assert!(looks_like_anthropic_key("sk-ant-api03-xyz"));
        assert!(!looks_like_anthropic_key("sk-1234"));
        assert!(!looks_like_anthropic_key(""));
    }
}
