use std::collections::BTreeMap;

use super::{ColumnKind, Constraint};

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedColumn {
    pub name: String,
    #[orca(rename = "type")]
    pub kind: ColumnKind,
    pub nullable: bool,
    pub constraint: Option<Constraint>,
    pub references: Option<String>,
    pub default: Option<String>,
    pub check: Option<String>,
}

impl LockedColumn {
    #[must_use]
    pub const fn is_key(&self) -> bool {
        matches!(self.constraint, Some(Constraint::Key | Constraint::Auto))
    }
}

#[orca::object(no_schema, eq, verbatim)]
pub struct LockedIndex {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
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
    #[orca(default)]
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
