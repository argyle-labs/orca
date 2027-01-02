mod lock;
mod plan;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use inventory;
pub use lock::{Lock, LockedColumn, LockedIndex, LockedTable, LockedTrigger};
pub(crate) use plan::create_sql;
pub use plan::{BACKED_UP_FIRST, MigrationPlan, TableDeclaration, plan};

pub const NOW: &str = "(strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))";

#[orca::object(no_schema, copy, eq, no_default, rename_all = "kebab-case")]
pub enum ColumnKind {
    Text,
    Integer,
    Real,
    Blob,
}

#[orca::object(no_schema, copy, eq, no_default, rename_all = "kebab-case")]
pub enum Constraint {
    Key,
    Auto,
    Unique,
    Index,
}

impl ColumnKind {
    #[must_use]
    pub const fn sql(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::Integer => "INTEGER",
            Self::Real => "REAL",
            Self::Blob => "BLOB",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ColumnCheck {
    OneOf(&'static [&'static str]),
    NotEmpty,
}

impl ColumnCheck {
    #[must_use]
    pub fn sql(self, column: &str) -> String {
        match self {
            Self::OneOf(values) => {
                let quoted: Vec<String> = values
                    .iter()
                    .map(|v| format!("'{}'", v.replace('\'', "''")))
                    .collect();
                format!("{column} IN ({})", quoted.join(", "))
            }
            Self::NotEmpty => format!("{column} <> ''"),
        }
    }
}

pub trait Column {
    const KIND: ColumnKind;
    const NULLABLE: bool = false;
    const CHECK: Option<ColumnCheck> = None;
}

impl<T: Column> Column for Option<T> {
    const KIND: ColumnKind = T::KIND;
    const NULLABLE: bool = true;
    const CHECK: Option<ColumnCheck> = T::CHECK;
}

macro_rules! columns {
    ($kind:ident: $($ty:ty),*) => {
        $(impl Column for $ty {
            const KIND: ColumnKind = ColumnKind::$kind;
        })*
    };
}

columns!(Text: String, utils::time::Timestamp);
columns!(Integer: bool, i8, i16, i32, i64, u8, u16, u32, u64);
columns!(Real: f64);
columns!(Blob: Vec<u8>);

impl<R> Column for utils::id::Id<R> {
    const KIND: ColumnKind = ColumnKind::Text;
}

#[derive(Debug, Clone, Copy)]
pub struct ColumnSchema {
    pub name: &'static str,
    pub kind: ColumnKind,
    pub nullable: bool,
    pub constraint: Option<Constraint>,
    pub references: Option<&'static TableSchema>,
    pub cascade: bool,
    pub check: Option<ColumnCheck>,
    pub default: Option<&'static str>,
    pub was: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct IndexSchema {
    pub name: &'static str,
    pub columns: &'static [&'static str],
    pub unique: bool,
    pub filter: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
pub struct TriggerSchema {
    pub name: &'static str,
    pub sql: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct TableSchema {
    pub name: &'static str,
    pub columns: &'static [ColumnSchema],
    pub dropped: &'static [&'static str],
    pub indexes: &'static [IndexSchema],
    pub triggers: &'static [TriggerSchema],
}

pub trait DeclaredTable {
    const SCHEMA: TableSchema;
}

#[derive(Debug, Clone, Copy)]
pub struct RegisteredTable(pub &'static TableSchema);

inventory::collect!(RegisteredTable);

#[must_use]
pub fn declarations() -> Vec<TableDeclaration> {
    let mut all: BTreeMap<&str, TableDeclaration> = BTreeMap::new();
    for RegisteredTable(schema) in inventory::iter::<RegisteredTable> {
        all.insert(schema.name, TableDeclaration::from(*schema));
    }
    all.into_values().collect()
}

pub const LOCK_FILE: &str = "schema.lock";
pub const MIGRATIONS_DIR: &str = "projects/db/migrations";

fn read_lock(root: &Path) -> anyhow::Result<Lock> {
    let path = root.join(LOCK_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => Lock::parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Lock::default()),
        Err(e) => Err(anyhow::anyhow!("read {}: {e}", path.display())),
    }
}

pub fn pending(root: &Path) -> anyhow::Result<MigrationPlan> {
    plan(&declarations(), &read_lock(root)?)
}

pub fn migrate(root: &Path, name: &str) -> anyhow::Result<Option<PathBuf>> {
    anyhow::ensure!(
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
        "--name must be snake_case, such as `models_add_alias`"
    );
    let plan = pending(root)?;
    let written = if plan.is_empty() {
        None
    } else {
        let stamp = utils::time::now().compact().replace('-', "");
        let stem = root.join(MIGRATIONS_DIR).join(format!("{stamp}__{name}"));
        std::fs::write(stem.with_extension("up.sql"), &plan.up)?;
        std::fs::write(stem.with_extension("down.sql"), &plan.down)?;
        Some(stem)
    };
    std::fs::write(root.join(LOCK_FILE), plan.lock.render()?)?;
    Ok(written)
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let lock = read_lock(root)?;
    let plan = plan(&declarations(), &lock)?;
    anyhow::ensure!(
        plan.is_empty() && plan.lock == lock,
        "schema.lock disagrees with the declared tables: run `orca db migrate --name <change>` and commit the migration and schema.lock"
    );
    Ok(())
}

pub fn check_drift(lock: &str) -> anyhow::Result<()> {
    let lock = Lock::parse(lock)?;
    let declared = declarations();
    let stale: Vec<&str> = declared
        .iter()
        .filter(|declared| lock.table.get(&declared.name) != Some(&declared.table))
        .map(|declared| declared.name.as_str())
        .collect();
    anyhow::ensure!(
        stale.is_empty(),
        "schema.lock disagrees with the declared tables {}: run `orca db migrate --name <change>` and commit the migration and schema.lock",
        stale.join(", ")
    );
    Ok(())
}

pub fn check_migrated(conn: &rusqlite::Connection) -> anyhow::Result<()> {
    let declared = declarations();
    let stored = declared.iter().flat_map(|declared| {
        let columns = declared.table.columns.iter().map(|c| c.name.as_str());
        columns.map(|column| (declared.name.as_str(), column))
    });
    let consistent = inventory::iter::<crate::consistent::ConsistentTable>()
        .flat_map(|table| table.columns.iter().map(|column| (table.table, *column)));
    let mut missing = Vec::new();
    for (table, column) in stored.chain(consistent) {
        if !crate::schema_fragments::column_exists(conn, table, column)? {
            missing.push(format!("{table}.{column}"));
        }
    }
    anyhow::ensure!(
        missing.is_empty(),
        "no migration creates {}: drop the table from schema.lock, run `orca db migrate --name <change>` and commit the migration and schema.lock",
        missing.join(", ")
    );
    Ok(())
}

#[cfg(test)]
mod tests;
