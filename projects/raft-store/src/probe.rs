use db::consistent::{ConsistentTable, DeletePolicy};
use db::table::{SqlRow, SqlValue, TableRow, value};

pub const SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS probe_entries (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS probe_secrets (key TEXT PRIMARY KEY, value TEXT NOT NULL);";

pub const PROBE: ConsistentTable = ConsistentTable {
    table: "probe_entries",
    key: &["key"],
    columns: &["key", "value"],
    mutable: &["value"],
    unique: &[],
    local: None,
    on_apply: None,
    verify: None,
    admit: None,
    delete: DeletePolicy::Verified,
    expires: None,
    node_only_read: false,
};

pub const SECRET_PROBE: ConsistentTable = ConsistentTable {
    table: "probe_secrets",
    node_only_read: true,
    ..PROBE
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeEntry {
    pub key: String,
    pub value: String,
}

impl ProbeEntry {
    #[must_use]
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

impl TableRow for ProbeEntry {
    const TABLE: &'static str = "probe_entries";
    const KEY: &'static [&'static str] = &["key"];
    const COLUMNS: &'static [&'static str] = &["key", "value"];
    const WRITTEN: &'static [&'static str] = &["key", "value"];

    fn key(&self) -> db::table::sqlite::Result<Vec<SqlValue>> {
        Ok(vec![value(&self.key)?])
    }

    fn written(&self) -> db::table::sqlite::Result<Vec<SqlValue>> {
        Ok(vec![value(&self.key)?, value(&self.value)?])
    }

    fn read(row: &SqlRow<'_>) -> db::table::sqlite::Result<Self> {
        Ok(Self {
            key: row.get("key")?,
            value: row.get("value")?,
        })
    }
}
