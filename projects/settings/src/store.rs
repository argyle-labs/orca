use anyhow::Result;
use db::table::{Table, Tx};
use utils::time::Timestamp;

#[orca::object(
    table = "settings",
    index(name = "idx_settings_uuidv7", columns = ["uuidv7"], unique),
    trigger(
        name = "settings_uuidv7_autofill",
        sql = "CREATE TRIGGER settings_uuidv7_autofill AFTER INSERT ON settings WHEN NEW.uuidv7 IS NULL BEGIN UPDATE settings SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid; END"
    )
)]
#[derive(Debug, Clone)]
pub struct SettingRow {
    #[orca(key)]
    pub key: String,
    pub value: String,
    #[orca(default = now)]
    pub updated_at: Timestamp,
    pub uuidv7: Option<String>,
}

type Settings = Table<SettingRow>;

fn row(key: &str, value: &str) -> SettingRow {
    SettingRow {
        key: key.to_owned(),
        value: value.to_owned(),
        updated_at: utils::time::now(),
        uuidv7: None,
    }
}

fn changed(value: &str) -> SettingRowChanges {
    SettingRowChanges {
        value: Some(value.to_owned()),
        updated_at: Some(utils::time::now()),
        ..SettingRowChanges::default()
    }
}

pub fn get(key: &str) -> Result<Option<String>> {
    Ok(Settings::get(&key)?.map(|row| row.value))
}

pub fn set(key: &str, value: &str) -> Result<()> {
    Settings::writing(|tx| set_in(tx, key, value))
}

pub fn delete(key: &str) -> Result<bool> {
    Settings::delete(&key)
}

pub fn list_prefix(prefix: &str) -> Result<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = Settings::all()?
        .into_iter()
        .filter(|row| row.key.starts_with(prefix))
        .map(|row| (row.key, row.value))
        .collect();
    found.sort();
    Ok(found)
}

pub fn get_in(tx: Tx<'_>, key: &str) -> Result<Option<String>> {
    Ok(tx.get::<SettingRow, _>(&key)?.map(|row| row.value))
}

pub fn set_in(tx: Tx<'_>, key: &str, value: &str) -> Result<()> {
    if !tx.update::<SettingRow, _>(&key, &changed(value))? {
        tx.insert(&row(key, value))?;
    }
    Ok(())
}

pub fn delete_in(tx: Tx<'_>, key: &str) -> Result<bool> {
    tx.delete::<SettingRow, _>(&key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_set_replaced_listed_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            assert_eq!(get("a.one").unwrap(), None);
            set("a.one", "1").unwrap();
            set("a.one", "2").unwrap();
            set("a.two", "x").unwrap();
            set("b.one", "y").unwrap();
            assert_eq!(get("a.one").unwrap().as_deref(), Some("2"));
            assert_eq!(
                list_prefix("a.").unwrap(),
                [
                    ("a.one".to_owned(), "2".to_owned()),
                    ("a.two".to_owned(), "x".to_owned())
                ]
            );
            assert!(delete("a.one").unwrap());
            assert!(!delete("a.one").unwrap());
        });
    }
}
