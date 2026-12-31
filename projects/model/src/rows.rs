use anyhow::Result;
use db::table::{SqlValue, Table, Tx};

#[orca::object(table = "models")]
#[derive(Debug, Clone)]
pub struct ModelRow {
    #[orca(key)]
    pub id: String,
    #[orca(optional, unique)]
    pub uuid: String,
    pub uuidv7: Option<String>,
    pub provider: String,
    pub endpoint: Option<String>,
    pub model_name: String,
    #[orca(default = false)]
    pub is_default: bool,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
}

#[orca::object(table = "model_secrets")]
#[derive(Debug, Clone)]
pub struct ModelSecretRow {
    #[orca(key, references = ModelRow)]
    pub model: String,
    pub secret: String,
}

pub fn all() -> Result<Vec<ModelRow>> {
    let mut all = Table::<ModelRow>::all()?;
    all.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(all)
}

pub fn named(name: &str) -> Result<Option<ModelRow>> {
    Table::<ModelRow>::get(&name)
}

pub fn default() -> Result<Option<ModelRow>> {
    Ok(
        Table::<ModelRow>::matching(&[("is_default", SqlValue::Integer(1))])?
            .into_iter()
            .next(),
    )
}

pub fn clear_default(tx: &Tx<'_>) -> Result<()> {
    tx.set::<ModelRow>(
        &[("is_default", SqlValue::Integer(0))],
        &[("is_default", SqlValue::Integer(1))],
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}
