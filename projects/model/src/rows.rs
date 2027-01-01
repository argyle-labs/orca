use anyhow::Result;
use db::schema::{Column, ColumnKind};
use db::table::{SqlValue, Table, Tx};

use crate::models::ModelProvider;

impl Column for ModelProvider {
    const KIND: ColumnKind = ColumnKind::Text;
}

#[orca::object(
    table = "models",
    index(name = "models_one_default", columns = ["is_default"], unique, filter = "is_default = 1"),
    index(name = "idx_models_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "models_uuidv7_autofill",
        sql = "CREATE TRIGGER models_uuidv7_autofill AFTER INSERT ON models WHEN NEW.uuidv7 IS NULL BEGIN UPDATE models SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct ModelRow {
    #[orca(key)]
    pub id: String,
    pub provider: ModelProvider,
    #[orca(clear)]
    pub endpoint: Option<String>,
    pub model_name: String,
    #[orca(default = false)]
    pub is_default: bool,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
    pub uuidv7: Option<String>,
    #[orca(optional, unique)]
    pub uuid: String,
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

const IS_DEFAULT: [(&str, SqlValue); 1] = [("is_default", SqlValue::Integer(1))];

pub fn default() -> Result<Option<ModelRow>> {
    Ok(Table::<ModelRow>::matching(&IS_DEFAULT)?.into_iter().next())
}

pub fn clear_default(tx: Tx<'_>) -> Result<()> {
    for current in tx.matching::<ModelRow>(&IS_DEFAULT)? {
        tx.update::<ModelRow, _>(
            &current.id,
            &ModelRowChanges {
                is_default: Some(false),
                ..ModelRowChanges::default()
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn schema_lock_matches_the_declared_tables() {
        db::schema::check_drift(include_str!("../../../schema.lock")).unwrap();
    }
}
