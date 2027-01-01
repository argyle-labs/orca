use std::marker::PhantomData;
use std::sync::Arc;

use parking_lot::RwLock;
use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};

use super::{StoreError, StoreResult};

pub trait Sealer: Send + Sync + std::fmt::Debug {
    fn seal(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>>;
    fn open(&self, sealed: &[u8]) -> anyhow::Result<Vec<u8>>;
}

pub trait RevealAudit: Send + Sync + std::fmt::Debug {
    fn revealed(&self, what: &'static str, why: &str);
}

#[derive(Debug)]
struct Logged;

impl RevealAudit for Logged {
    fn revealed(&self, what: &'static str, why: &str) {
        tracing::info!(target: "orca::secret", what, why, "secret revealed");
    }
}

#[derive(Debug, Default)]
struct Keys {
    sealer: Option<Arc<dyn Sealer>>,
    audit: Option<Arc<dyn RevealAudit>>,
}

static KEYS: RwLock<Keys> = RwLock::new(Keys {
    sealer: None,
    audit: None,
});

pub fn install(sealer: Arc<dyn Sealer>) {
    KEYS.write().sealer = Some(sealer);
}

pub fn audit_with(audit: Arc<dyn RevealAudit>) {
    KEYS.write().audit = Some(audit);
}

fn sealer() -> StoreResult<Arc<dyn Sealer>> {
    KEYS.read()
        .sealer
        .clone()
        .ok_or_else(|| StoreError::Unavailable("no secret sealer is installed".to_owned()))
}

pub struct Secret<T> {
    sealed: Vec<u8>,
    of: PhantomData<fn() -> T>,
}

impl<T> Clone for Secret<T> {
    fn clone(&self) -> Self {
        Self {
            sealed: self.sealed.clone(),
            of: PhantomData,
        }
    }
}

impl<T> PartialEq for Secret<T> {
    fn eq(&self, other: &Self) -> bool {
        self.sealed == other.sealed
    }
}

impl<T> Eq for Secret<T> {}

impl<T> std::fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<sealed>)")
    }
}

impl<T: serde::Serialize> Secret<T> {
    pub fn seal(value: &T) -> StoreResult<Self> {
        let plain = serde_json::to_vec(value).map_err(|e| StoreError::Failed(e.into()))?;
        Ok(Self {
            sealed: sealer()?.seal(&plain)?,
            of: PhantomData,
        })
    }
}

impl<T: serde::de::DeserializeOwned> Secret<T> {
    pub fn reveal(&self, why: &str) -> StoreResult<T> {
        let plain = sealer()?.open(&self.sealed)?;
        let audit = KEYS.read().audit.clone();
        let what = std::any::type_name::<T>();
        match audit {
            Some(audit) => audit.revealed(what, why),
            None => Logged.revealed(what, why),
        }
        serde_json::from_slice(&plain).map_err(|e| StoreError::Failed(e.into()))
    }
}

impl<T> serde::Serialize for Secret<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str("<sealed>")
    }
}

impl<'de, T: serde::Serialize + serde::Deserialize<'de>> serde::Deserialize<'de> for Secret<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let plain = T::deserialize(deserializer)?;
        Self::seal(&plain).map_err(serde::de::Error::custom)
    }
}

impl<T: schemars::JsonSchema> schemars::JsonSchema for Secret<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        T::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = T::json_schema(generator);
        schema.insert("writeOnly".to_owned(), serde_json::Value::Bool(true));
        schema
    }
}

impl<T> crate::schema::Column for Secret<T> {
    const KIND: crate::schema::ColumnKind = crate::schema::ColumnKind::Blob;
}

impl<T> ToSql for Secret<T> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.sealed.as_slice()))
    }
}

impl<T> FromSql for Secret<T> {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(Self {
            sealed: value.as_blob()?.to_vec(),
            of: PhantomData,
        })
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Arc;

    #[derive(Debug)]
    struct Flip;

    impl super::Sealer for Flip {
        fn seal(&self, plain: &[u8]) -> anyhow::Result<Vec<u8>> {
            Ok(plain.iter().map(|b| b ^ 0x5a).collect())
        }

        fn open(&self, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
            self.seal(sealed)
        }
    }

    pub(crate) fn sealing() {
        super::install(Arc::new(Flip));
    }
}
