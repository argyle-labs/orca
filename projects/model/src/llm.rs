use anyhow::Result;
use db::table::Table;

#[orca::object(
    table = "llm_providers",
    index(name = "idx_llm_providers_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "llm_providers_uuidv7_autofill",
        sql = "CREATE TRIGGER llm_providers_uuidv7_autofill AFTER INSERT ON llm_providers WHEN NEW.uuidv7 IS NULL BEGIN UPDATE llm_providers SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct Provider {
    #[orca(key)]
    pub name: String,
    pub url: String,
    #[orca(default = "lmstudio")]
    pub kind: String,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
    pub uuidv7: Option<String>,
}

pub fn enabled() -> Result<Vec<Provider>> {
    let mut rows: Vec<Provider> = Table::<Provider>::all()?
        .into_iter()
        .filter(|p| p.enabled)
        .collect();
    rows.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(rows)
}
