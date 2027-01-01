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

type SettingsTable = Table<SettingRow>;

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
    Ok(SettingsTable::get(&key)?.map(|row| row.value))
}

pub fn set(key: &str, value: &str) -> Result<()> {
    SettingsTable::writing(|tx| set_in(tx, key, value))
}

pub fn delete(key: &str) -> Result<bool> {
    SettingsTable::delete(&key)
}

pub fn list_prefix(prefix: &str) -> Result<Vec<(String, String)>> {
    db::table::reading(|tx| list_prefix_in(tx, prefix))
}

pub fn list_prefix_in(tx: Tx<'_>, prefix: &str) -> Result<Vec<(String, String)>> {
    let mut found: Vec<(String, String)> = tx
        .matching::<SettingRow>(&[])?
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

pub const LOCAL_SYSTEM_ID: &str = "host.system_id";

fn local_system_id(tx: Tx<'_>) -> Option<String> {
    get_in(tx, LOCAL_SYSTEM_ID).ok().flatten()
}

inventory::submit! { db::LocalSystemId(local_system_id) }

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
            let conn = db::open_default().unwrap();
            assert_eq!(db::local_system_id(&conn), "");
            set(LOCAL_SYSTEM_ID, "me").unwrap();
            assert_eq!(db::local_system_id(&conn), "me");
        });
    }

    #[test]
    fn a_setting_written_inside_an_open_transaction_commits_without_deadlock_or_busy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            db::with_thread_db_path(&path, || {
                drop(db::open_default().unwrap());
                let written = db::table::in_transaction(|tx| {
                    set_in(tx, "tx.one", "1")?;
                    set_in(tx, "tx.two", "2")?;
                    assert_eq!(get_in(tx, "tx.one")?.as_deref(), Some("1"));
                    Ok(())
                })
                .map(|()| list_prefix("tx.").unwrap());
                done.send(written.map_err(|e| e.to_string())).unwrap();
            });
        });
        let written = finished
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a settings write inside a transaction must not deadlock")
            .expect("a settings write inside a transaction must not hit busy");
        assert_eq!(
            written,
            [
                ("tx.one".to_owned(), "1".to_owned()),
                ("tx.two".to_owned(), "2".to_owned())
            ]
        );
    }
}
