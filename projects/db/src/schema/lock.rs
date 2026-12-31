use std::collections::BTreeMap;

use super::ColumnKind;

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedColumn {
    pub name: String,
    #[orca(rename = "type")]
    pub kind: ColumnKind,
    pub nullable: bool,
    pub key: bool,
    pub unique: bool,
    pub index: bool,
    pub references: Option<String>,
    pub default: Option<String>,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedTable {
    pub columns: Vec<LockedColumn>,
}

#[orca::object(no_schema, eq, verbatim, default)]
pub struct Lock {
    pub table: BTreeMap<String, LockedTable>,
}

impl Lock {
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }

    pub fn render(&self) -> anyhow::Result<String> {
        Ok(toml::to_string(self)?)
    }
}
