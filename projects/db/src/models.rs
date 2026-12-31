use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

#[derive(Debug, Clone)]
pub struct Model {
    pub uuid: String,
    pub id: String,
    pub provider: String,
    pub endpoint: Option<String>,
    pub model_name: String,
    pub is_default: bool,
    pub enabled: bool,
    pub created_at: String,
}

const SELECT_MODEL: &str =
    "SELECT uuid, id, provider, endpoint, model_name, is_default, enabled, created_at FROM models";

fn model_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Model> {
    Ok(Model {
        uuid: row.get(0)?,
        id: row.get(1)?,
        provider: row.get(2)?,
        endpoint: row.get(3)?,
        model_name: row.get(4)?,
        is_default: row.get(5)?,
        enabled: row.get(6)?,
        created_at: row.get(7)?,
    })
}

pub fn list(conn: &Connection) -> Result<Vec<Model>> {
    let mut stmt = conn.prepare(&format!("{SELECT_MODEL} ORDER BY created_at"))?;
    let rows = stmt.query_map([], model_from_row)?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

pub fn get(conn: &Connection, id: &str) -> Result<Option<Model>> {
    conn.query_row(
        &format!("{SELECT_MODEL} WHERE id = ?1"),
        rusqlite::params![id],
        model_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn exists(conn: &Connection, id: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM models WHERE id = ?1",
        rusqlite::params![id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub fn default(conn: &Connection) -> Result<Option<Model>> {
    conn.query_row(
        &format!("{SELECT_MODEL} WHERE is_default = 1 LIMIT 1"),
        [],
        model_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn insert(conn: &Connection, m: &Model) -> Result<()> {
    if m.is_default {
        conn.execute("UPDATE models SET is_default = 0 WHERE is_default = 1", [])?;
    }
    conn.execute(
        "INSERT INTO models (uuid, id, provider, endpoint, model_name, is_default, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![
            m.uuid,
            m.id,
            m.provider,
            m.endpoint,
            m.model_name,
            m.is_default,
            m.enabled
        ],
    )?;
    Ok(())
}

pub fn update(conn: &Connection, m: &Model) -> Result<()> {
    if m.is_default {
        conn.execute(
            "UPDATE models SET is_default = 0 WHERE is_default = 1 AND id != ?1",
            rusqlite::params![m.id],
        )?;
    }
    let n = conn.execute(
        "UPDATE models
            SET provider   = ?2,
                endpoint   = ?3,
                model_name = ?4,
                is_default = ?5,
                enabled    = ?6
          WHERE id = ?1",
        rusqlite::params![
            m.id,
            m.provider,
            m.endpoint,
            m.model_name,
            m.is_default,
            m.enabled
        ],
    )?;
    if n == 0 {
        anyhow::bail!("model '{}' not found", m.id);
    }
    Ok(())
}

pub fn remove(conn: &Connection, id: &str) -> Result<bool> {
    let n = conn.execute("DELETE FROM models WHERE id = ?1", rusqlite::params![id])?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::test_conn;

    fn row(id: &str, is_default: bool) -> Model {
        Model {
            uuid: utils::id::new(),
            id: id.into(),
            provider: "lmstudio".into(),
            endpoint: Some("http://localhost:1234".into()),
            model_name: "llama3".into(),
            is_default,
            enabled: true,
            created_at: String::new(),
        }
    }

    #[test]
    fn model_crud() {
        let conn = test_conn().unwrap();
        assert!(list(&conn).unwrap().is_empty());

        insert(&conn, &row("a", false)).unwrap();
        assert!(exists(&conn, "a").unwrap());
        assert!(insert(&conn, &row("a", false)).is_err());

        insert(&conn, &row("b", true)).unwrap();
        let d = default(&conn).unwrap().unwrap();
        assert_eq!(d.id, "b");

        let mut a = row("a", true);
        a.model_name = "llama3:70b".into();
        update(&conn, &a).unwrap();
        let d2 = default(&conn).unwrap().unwrap();
        assert_eq!(d2.id, "a");
        assert_eq!(d2.model_name, "llama3:70b");
        assert!(!get(&conn, "b").unwrap().unwrap().is_default);

        assert!(remove(&conn, "a").unwrap());
        assert!(!exists(&conn, "a").unwrap());
        assert!(update(&conn, &row("a", false)).is_err());
    }
}
