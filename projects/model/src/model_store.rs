use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

static MIGRATIONS: include_dir::Dir<'_> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/migrations");

inventory::submit! {
    db::MigrationSet { owner: "model", dir: &MIGRATIONS }
}

const MODELS_TABLE: &str = "models";

const MODELS_SQL: &str = "CREATE TABLE IF NOT EXISTS models (
    id         TEXT PRIMARY KEY,
    provider   TEXT NOT NULL,
    endpoint   TEXT,
    model_name TEXT NOT NULL,
    is_default INTEGER NOT NULL DEFAULT 0,
    enabled    INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS models_one_default
    ON models(is_default) WHERE is_default = 1";

inventory::submit! {
    macro_runtime::SchemaFragment { name: MODELS_TABLE, sql: MODELS_SQL }
}

#[derive(Debug, Clone)]
pub struct Model {
    pub id: String,
    pub provider: String,
    pub endpoint: Option<String>,
    pub model_name: String,
    pub is_default: bool,
    pub enabled: bool,
    pub created_at: String,
}

const SELECT_MODEL: &str =
    "SELECT id, provider, endpoint, model_name, is_default, enabled, created_at FROM models";

fn model_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Model> {
    Ok(Model {
        id: row.get(0)?,
        provider: row.get(1)?,
        endpoint: row.get(2)?,
        model_name: row.get(3)?,
        is_default: row.get(4)?,
        enabled: row.get(5)?,
        created_at: row.get(6)?,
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

pub fn insert(conn: &mut Connection, m: &Model) -> Result<()> {
    let tx = conn.transaction()?;
    if m.is_default {
        tx.execute("UPDATE models SET is_default = 0 WHERE is_default = 1", [])?;
    }
    tx.execute(
        "INSERT INTO models (id, provider, endpoint, model_name, is_default, enabled)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            m.id,
            m.provider,
            m.endpoint,
            m.model_name,
            m.is_default,
            m.enabled
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn update(conn: &mut Connection, m: &Model) -> Result<()> {
    let tx = conn.transaction()?;
    if m.is_default {
        tx.execute(
            "UPDATE models SET is_default = 0 WHERE is_default = 1 AND id != ?1",
            rusqlite::params![m.id],
        )?;
    }
    let n = tx.execute(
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
    tx.commit()?;
    Ok(())
}

pub fn remove(conn: &Connection, id: &str) -> Result<bool> {
    let n = conn.execute("DELETE FROM models WHERE id = ?1", rusqlite::params![id])?;
    Ok(n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use db::testing::test_conn;

    fn row(id: &str, is_default: bool) -> Model {
        Model {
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
        let mut conn = test_conn().unwrap();
        assert!(list(&conn).unwrap().is_empty());

        insert(&mut conn, &row("a", false)).unwrap();
        assert!(exists(&conn, "a").unwrap());
        assert!(insert(&mut conn, &row("a", false)).is_err());

        insert(&mut conn, &row("b", true)).unwrap();
        let d = default(&conn).unwrap().unwrap();
        assert_eq!(d.id, "b");

        let mut a = row("a", true);
        a.model_name = "llama3:70b".into();
        update(&mut conn, &a).unwrap();
        let d2 = default(&conn).unwrap().unwrap();
        assert_eq!(d2.id, "a");
        assert_eq!(d2.model_name, "llama3:70b");
        assert!(!get(&conn, "b").unwrap().unwrap().is_default);

        assert!(remove(&conn, "a").unwrap());
        assert!(!exists(&conn, "a").unwrap());
        assert!(update(&mut conn, &row("a", false)).is_err());
    }
}
