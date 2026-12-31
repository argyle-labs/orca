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
pub struct LockedIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    #[orca(rename = "where")]
    pub filter: Option<String>,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedTrigger {
    pub name: String,
    pub sql: String,
}

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedTable {
    pub columns: Vec<LockedColumn>,
    #[orca(default)]
    pub indexes: Vec<LockedIndex>,
    #[orca(default)]
    pub triggers: Vec<LockedTrigger>,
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
