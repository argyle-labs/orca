use anyhow::Result;
use db::table::{Table, Where};

#[orca::object(
    table = "doc_roots",
    index(name = "idx_doc_roots_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "doc_roots_uuidv7_autofill",
        sql = "CREATE TRIGGER doc_roots_uuidv7_autofill AFTER INSERT ON doc_roots WHEN NEW.uuidv7 IS NULL BEGIN UPDATE doc_roots SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct RootRow {
    #[orca(key)]
    pub name: String,
    pub path: String,
    pub description: Option<String>,
    #[orca(default = true)]
    pub enabled: bool,
    #[orca(default = now)]
    pub created_at: String,
    pub uuidv7: Option<String>,
}

#[orca::object(
    table = "doc_ignore_patterns",
    index(name = "idx_doc_ignore_patterns_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "doc_ignore_patterns_uuidv7_autofill",
        sql = "CREATE TRIGGER doc_ignore_patterns_uuidv7_autofill AFTER INSERT ON doc_ignore_patterns WHEN NEW.uuidv7 IS NULL BEGIN UPDATE doc_ignore_patterns SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct IgnorePatternRow {
    #[orca(key)]
    pub pattern: String,
    #[orca(default = now)]
    pub created_at: String,
    pub uuidv7: Option<String>,
}

pub fn enabled_roots() -> Result<Vec<RootRow>> {
    let mut roots =
        Table::<RootRow>::matching(&Where::<RootRow>::new().is(RootRowColumn::Enabled, &true)?)?;
    roots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(roots)
}

pub fn ignore_patterns() -> Result<Vec<String>> {
    Ok(Table::<IgnorePatternRow>::all()?
        .into_iter()
        .map(|row| row.pattern)
        .collect())
}

pub fn upsert_root(root: &RootRow) -> Result<()> {
    Table::<RootRow>::upsert(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_db_has_no_roots_and_seeded_ignore_patterns() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            assert!(enabled_roots().unwrap().is_empty());
            let patterns = ignore_patterns().unwrap();
            for seeded in ["node_modules", ".git", "target"] {
                assert!(patterns.iter().any(|p| p == seeded));
            }
            upsert_root(&RootRow {
                name: "myproject".into(),
                path: "/home/user/myproject".into(),
                description: None,
                enabled: true,
                created_at: String::new(),
                uuidv7: None,
            })
            .unwrap();
            assert!(
                enabled_roots()
                    .unwrap()
                    .iter()
                    .any(|r| r.name == "myproject")
            );
        });
    }
}
