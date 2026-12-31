use anyhow::Result;

use crate::table::{SqlValue, Table};

#[derive(Debug, Clone, derive::SqlRow)]
#[sql(table = "models", key = "id")]
pub struct Model {
    pub uuid: String,
    pub id: String,
    pub provider: String,
    pub endpoint: Option<String>,
    pub model_name: String,
    pub is_default: bool,
    pub enabled: bool,
    #[sql(read_only)]
    pub created_at: String,
}

type Models = Table<Model>;

pub fn list() -> Result<Vec<Model>> {
    let mut all = Models::all()?;
    all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(all)
}

pub fn get(id: &str) -> Result<Option<Model>> {
    Models::get(&id)
}

pub fn exists(id: &str) -> Result<bool> {
    Ok(get(id)?.is_some())
}

pub fn default() -> Result<Option<Model>> {
    Ok(Models::matching(&[("is_default", SqlValue::Integer(1))])?
        .into_iter()
        .next())
}

fn clear_default() -> Result<()> {
    Models::set(
        &[("is_default", SqlValue::Integer(0))],
        &[("is_default", SqlValue::Integer(1))],
    )?;
    Ok(())
}

pub fn insert(m: &Model) -> Result<()> {
    if m.is_default {
        clear_default()?;
    }
    Models::insert(m)
}

pub fn update(m: &Model) -> Result<()> {
    if !exists(&m.id)? {
        anyhow::bail!("model '{}' not found", m.id);
    }
    if m.is_default {
        clear_default()?;
    }
    Models::update(m)?;
    Ok(())
}

pub fn remove(id: &str) -> Result<bool> {
    Models::delete(&id)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let dir = tempfile::tempdir().unwrap();
        crate::with_thread_db_path(&dir.path().join("orca.db"), model_crud_in);
    }

    fn model_crud_in() {
        drop(crate::open_default().unwrap());
        assert!(list().unwrap().is_empty());

        insert(&row("a", false)).unwrap();
        assert!(exists("a").unwrap());
        assert!(insert(&row("a", false)).is_err());

        insert(&row("b", true)).unwrap();
        let d = default().unwrap().unwrap();
        assert_eq!(d.id, "b");

        let mut a = row("a", true);
        a.model_name = "llama3:70b".into();
        update(&a).unwrap();
        let d2 = default().unwrap().unwrap();
        assert_eq!(d2.id, "a");
        assert_eq!(d2.model_name, "llama3:70b");
        assert!(!get("b").unwrap().unwrap().is_default);

        assert!(remove("a").unwrap());
        assert!(!exists("a").unwrap());
        assert!(update(&row("a", false)).is_err());
    }
}
