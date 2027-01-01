use anyhow::Result;
use db::store::Store;

use crate::SecretRecord;

#[orca::object(
    store = replicated,
    table = "secret_ref_index",
    description = "A secret's name and where its value lives; replicated mesh-wide, never the value."
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRef {
    #[orca(key)]
    pub name: String,
    pub backend: String,
    pub ref_path: String,
    pub description: Option<String>,
}

impl From<&SecretRecord> for SecretRef {
    fn from(record: &SecretRecord) -> Self {
        Self {
            name: record.name.clone(),
            backend: record.backend.clone(),
            ref_path: record.ref_path.clone(),
            description: record.description.clone(),
        }
    }
}

pub fn mirror(record: &SecretRecord) -> Result<()> {
    publish(&SecretRef::from(record))
}

pub fn publish(secret: &SecretRef) -> Result<()> {
    Store::<SecretRef>::put(secret).map_err(|e| {
        contract::OrcaError::unavailable(format!(
            "secret '{}' was not registered: its reference could not be replicated: {e:#}",
            secret.name
        ))
        .into()
    })
}

pub fn restore(name: &str, previous: Option<&SecretRef>) -> Result<()> {
    match previous {
        Some(previous) => publish(previous),
        None => forget(name).map(|_| ()),
    }
}

pub fn forget(name: &str) -> Result<bool> {
    Store::<SecretRef>::delete(name).map_err(|e| {
        contract::OrcaError::unavailable(format!(
            "secret '{name}' was not removed: its reference could not be retracted mesh-wide: {e:#}"
        ))
        .into()
    })
}

pub fn get(name: &str) -> Result<Option<SecretRef>> {
    Ok(Store::<SecretRef>::get(name)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_replicate_and_values_do_not() {
        db::consistent::testing::solo();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orca.db");
        drop(db::open_unencrypted(&path).unwrap());
        db::with_thread_db_path(&path, || {
            let value = "s3cr3t-value";
            db::pool::Db::process()
                .write(|conn| {
                    crate::upsert(conn, "app.token", "inline", "", Some("d"))?;
                    crate::write_inline_value(conn, "app.token", value)
                })
                .unwrap();
            let record = db::pool::Db::process()
                .read(|conn| crate::get(conn, "app.token"))
                .unwrap()
                .unwrap();
            mirror(&record).unwrap();
            let replicated = get("app.token").unwrap().unwrap();
            assert_eq!(replicated.backend, "inline");
            let wire = serde_json::to_string(&replicated).unwrap();
            assert!(!wire.contains(value), "{wire}");
            let shipped = db::pool::Db::process()
                .read(|conn| {
                    Ok(conn.query_row(
                        "SELECT count(*) FROM secret_ref_index WHERE name = 'app.token' AND \
                         (backend LIKE ?1 OR ref_path LIKE ?1 OR coalesce(description, '') LIKE ?1)",
                        [format!("%{value}%")],
                        |r| r.get::<_, i64>(0),
                    )?)
                })
                .unwrap();
            assert_eq!(shipped, 0);
            assert!(forget("app.token").unwrap());
        });
    }
}
