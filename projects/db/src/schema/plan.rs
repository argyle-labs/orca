use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Result, bail};

use super::{
    ColumnSchema, Constraint, IndexSchema, Lock, LockedColumn, LockedIndex, LockedTable,
    LockedTrigger, TableSchema, TriggerSchema,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDeclaration {
    pub name: String,
    pub table: LockedTable,
    pub renamed: Vec<(String, String)>,
    pub dropped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPlan {
    pub up: String,
    pub down: String,
    pub lock: Lock,
}

impl MigrationPlan {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.up.is_empty()
    }
}

fn reference(target: &TableSchema, cascade: bool) -> String {
    let keys: Vec<&str> = target
        .columns
        .iter()
        .filter(|c| matches!(c.constraint, Some(Constraint::Key | Constraint::Auto)))
        .map(|c| c.name)
        .collect();
    let on_delete = if cascade { " ON DELETE CASCADE" } else { "" };
    format!("{}({}){on_delete}", target.name, keys.join(", "))
}

fn locked(column: &ColumnSchema) -> LockedColumn {
    LockedColumn {
        name: column.name.to_owned(),
        kind: column.kind,
        nullable: column.nullable,
        constraint: column.constraint,
        references: column
            .references
            .map(|target| reference(target, column.cascade)),
        default: column.default.map(str::to_owned),
        check: column.check.map(|check| check.sql(column.name)),
    }
}

fn locked_index(index: &IndexSchema) -> LockedIndex {
    LockedIndex {
        name: index.name.to_owned(),
        columns: index.columns.iter().map(|c| (*c).to_owned()).collect(),
        unique: index.unique,
        filter: index.filter.map(str::to_owned),
    }
}

fn locked_trigger(trigger: &TriggerSchema) -> LockedTrigger {
    LockedTrigger {
        name: trigger.name.to_owned(),
        sql: trigger.sql.to_owned(),
    }
}

impl From<&TableSchema> for TableDeclaration {
    fn from(schema: &TableSchema) -> Self {
        Self {
            name: schema.name.to_owned(),
            table: LockedTable {
                columns: schema.columns.iter().map(locked).collect(),
                indexes: schema.indexes.iter().map(locked_index).collect(),
                triggers: schema.triggers.iter().map(locked_trigger).collect(),
            },
            renamed: schema
                .columns
                .iter()
                .filter_map(|c| c.was.map(|was| (c.name.to_owned(), was.to_owned())))
                .collect(),
            dropped: schema.dropped.iter().map(|d| (*d).to_owned()).collect(),
        }
    }
}

const IRREVERSIBLE: &str = "-- irreversible";
pub const BACKED_UP_FIRST: &str = "orca:irreversible";

pub fn plan(declared: &[TableDeclaration], lock: &Lock) -> Result<MigrationPlan> {
    let mut up = Vec::new();
    let mut down = Vec::new();
    let mut irreversible = Vec::new();
    let mut next = BTreeMap::new();
    for declaration in declared {
        let step = match lock.table.get(&declaration.name) {
            None => MigrationStep::created(&declaration.name, &declaration.table),
            Some(old) => MigrationStep::changed(declaration, old)?,
        };
        if step.rebuilt {
            irreversible.push(declaration.name.clone());
        }
        up.push(step.up);
        down.push(step.down);
        next.insert(declaration.name.clone(), declaration.table.clone());
    }
    for (name, old) in &lock.table {
        if !next.contains_key(name) {
            up.push(format!("DROP TABLE {name};\n"));
            down.push(create_table(name, old));
        }
    }
    down.reverse();
    if !irreversible.is_empty() {
        up.insert(0, format!("-- {BACKED_UP_FIRST}\n"));
    }
    let down = if irreversible.is_empty() {
        down.concat()
    } else {
        format!(
            "{IRREVERSIBLE} rebuild of {}\nSELECT 1;\n",
            irreversible.join(", ")
        )
    };
    Ok(MigrationPlan {
        up: up.concat(),
        down: if up.iter().all(String::is_empty) {
            String::new()
        } else {
            down
        },
        lock: Lock { table: next },
    })
}

struct MigrationStep {
    up: String,
    down: String,
    rebuilt: bool,
}

struct Pair<'a> {
    old: Option<&'a LockedColumn>,
    new: &'a LockedColumn,
}

impl Pair<'_> {
    fn renamed(&self) -> Option<&str> {
        self.old
            .map(|old| old.name.as_str())
            .filter(|old| *old != self.new.name)
    }

    fn reshaped(&self) -> bool {
        self.old.is_some_and(|old| {
            old.kind != self.new.kind
                || old.nullable != self.new.nullable
                || (old.is_key() != self.new.is_key())
                || old.references != self.new.references
                || old.default != self.new.default
                || old.check != self.new.check
        })
    }

    fn added_in_place(&self) -> bool {
        self.old.is_none()
            && !self.new.is_key()
            && !self
                .new
                .default
                .as_deref()
                .is_some_and(|d| d.starts_with('('))
    }
}

impl MigrationStep {
    fn created(name: &str, table: &LockedTable) -> Self {
        Self {
            up: create_table(name, table),
            down: format!("DROP TABLE {name};\n"),
            rebuilt: false,
        }
    }

    fn changed(declaration: &TableDeclaration, old: &LockedTable) -> Result<Self> {
        let name = &declaration.name;
        let pairs = pair(declaration, old)?;
        let dropped: Vec<&LockedColumn> = old
            .columns
            .iter()
            .filter(|o| !pairs.iter().any(|p| p.old == Some(*o)))
            .collect();
        let rebuild = pairs.iter().any(Pair::reshaped)
            || pairs.iter().any(|p| p.old.is_none() && !p.added_in_place())
            || dropped.iter().any(|d| d.is_key() || d.references.is_some());
        if rebuild {
            return Ok(Self {
                up: rebuild_table(name, &declaration.table, &pairs),
                down: String::new(),
                rebuilt: true,
            });
        }
        let old_extras = extras(name, old);
        let new_extras = extras(name, &declaration.table);
        let mut up = String::new();
        let mut down = String::new();
        for extra in old_extras.iter().filter(|e| !new_extras.contains(e)) {
            writeln!(up, "{}", extra.drop)?;
        }
        for extra in new_extras.iter().filter(|e| !old_extras.contains(e)) {
            writeln!(down, "{}", extra.drop)?;
        }
        for p in &pairs {
            if let Some(was) = p.renamed() {
                writeln!(
                    up,
                    "ALTER TABLE {name} RENAME COLUMN {was} TO {};",
                    p.new.name
                )?;
                writeln!(
                    down,
                    "ALTER TABLE {name} RENAME COLUMN {} TO {was};",
                    p.new.name
                )?;
            }
        }
        for column in &dropped {
            writeln!(up, "ALTER TABLE {name} DROP COLUMN {};", column.name)?;
            writeln!(
                down,
                "ALTER TABLE {name} ADD COLUMN {};",
                column_sql(column)
            )?;
        }
        for p in pairs.iter().filter(|p| p.old.is_none()) {
            writeln!(up, "ALTER TABLE {name} ADD COLUMN {};", column_sql(p.new))?;
            writeln!(down, "ALTER TABLE {name} DROP COLUMN {};", p.new.name)?;
        }
        for extra in new_extras.iter().filter(|e| !old_extras.contains(e)) {
            writeln!(up, "{}", extra.create)?;
        }
        for extra in old_extras.iter().filter(|e| !new_extras.contains(e)) {
            writeln!(down, "{}", extra.create)?;
        }
        Ok(Self {
            up,
            down,
            rebuilt: false,
        })
    }
}

fn pair<'a>(declaration: &'a TableDeclaration, old: &'a LockedTable) -> Result<Vec<Pair<'a>>> {
    let name = &declaration.name;
    let find = |column: &str| old.columns.iter().find(|o| o.name == column);
    let pairs: Vec<Pair<'a>> = declaration
        .table
        .columns
        .iter()
        .map(|new| {
            let was = declaration
                .renamed
                .iter()
                .find(|(to, _)| *to == new.name)
                .and_then(|(_, from)| find(from));
            Pair {
                old: find(&new.name).or(was),
                new,
            }
        })
        .collect();
    for column in &old.columns {
        let kept = pairs.iter().any(|p| p.old == Some(column));
        if !kept && !declaration.dropped.contains(&column.name) {
            bail!(
                "column `{name}.{0}` is in schema.lock but no longer declared: mark the field `drop` to remove it, or add `was = \"{0}\"` to the field it was renamed to",
                column.name
            );
        }
    }
    for p in pairs.iter().filter(|p| p.old.is_none()) {
        if !p.new.nullable && !p.new.is_key() && p.new.default.is_none() {
            bail!(
                "new column `{name}.{}` is required: give it a `default`, or make it optional",
                p.new.name
            );
        }
    }
    Ok(pairs)
}

fn column_sql(column: &LockedColumn) -> String {
    column_def(column, false)
}

fn column_def(column: &LockedColumn, inline_key: bool) -> String {
    let mut sql = format!("{} {}", column.name, column.kind.sql());
    if inline_key {
        sql.push_str(" PRIMARY KEY");
        if column.constraint == Some(Constraint::Auto) {
            sql.push_str(" AUTOINCREMENT");
        }
    }
    if !column.nullable && !column.is_key() {
        sql.push_str(" NOT NULL");
    }
    if let Some(default) = &column.default {
        sql.push_str(" DEFAULT ");
        sql.push_str(default);
    }
    if let Some(references) = &column.references {
        sql.push_str(" REFERENCES ");
        sql.push_str(references);
    }
    if let Some(check) = &column.check {
        sql.push_str(" CHECK (");
        sql.push_str(check);
        sql.push(')');
    }
    sql
}

#[derive(PartialEq, Eq)]
struct Extra {
    create: String,
    drop: String,
}

fn index(table: &str, name: &str, columns: &str, unique: bool, filter: Option<&str>) -> Extra {
    let unique = if unique { "UNIQUE " } else { "" };
    let filter = filter.map(|f| format!(" WHERE {f}")).unwrap_or_default();
    Extra {
        create: format!("CREATE {unique}INDEX {name} ON {table}({columns}){filter};"),
        drop: format!("DROP INDEX {name};"),
    }
}

fn extras(name: &str, table: &LockedTable) -> Vec<Extra> {
    let columns = table
        .columns
        .iter()
        .filter(|c| matches!(c.constraint, Some(Constraint::Unique | Constraint::Index)))
        .map(|c| {
            index(
                name,
                &format!("{name}_{}", c.name),
                &c.name,
                c.constraint == Some(Constraint::Unique),
                None,
            )
        });
    let named = table.indexes.iter().map(|i| {
        index(
            name,
            &i.name,
            &i.columns.join(", "),
            i.unique,
            i.filter.as_deref(),
        )
    });
    let triggers = table.triggers.iter().map(|t| Extra {
        create: format!("{};", t.sql),
        drop: format!("DROP TRIGGER {};", t.name),
    });
    columns.chain(named).chain(triggers).collect()
}

fn create_table_only(name: &str, columns: &[LockedColumn]) -> String {
    let keys: Vec<&str> = columns
        .iter()
        .filter(|c| c.is_key())
        .map(|c| c.name.as_str())
        .collect();
    let mut lines: Vec<String> = columns
        .iter()
        .map(|c| column_def(c, c.is_key() && keys.len() == 1))
        .collect();
    if keys.len() > 1 {
        lines.push(format!("PRIMARY KEY ({})", keys.join(", ")));
    }
    format!("CREATE TABLE {name} (\n    {}\n);\n", lines.join(",\n    "))
}

pub(crate) fn create_sql(schema: &TableSchema) -> String {
    create_table(schema.name, &TableDeclaration::from(schema).table)
}

fn create_table(name: &str, table: &LockedTable) -> String {
    with_extras(create_table_only(name, &table.columns), name, table)
}

fn with_extras(mut sql: String, name: &str, table: &LockedTable) -> String {
    for extra in extras(name, table) {
        sql.push_str(&extra.create);
        sql.push('\n');
    }
    sql
}

fn rebuild_table(name: &str, table: &LockedTable, pairs: &[Pair<'_>]) -> String {
    let copied: Vec<&Pair<'_>> = pairs.iter().filter(|p| p.old.is_some()).collect();
    let into: Vec<&str> = copied.iter().map(|p| p.new.name.as_str()).collect();
    let from: Vec<&str> = copied
        .iter()
        .filter_map(|p| p.old.map(|o| o.name.as_str()))
        .collect();
    let sql = format!(
        "{}INSERT INTO {name}__rebuild ({}) SELECT {} FROM {name};\nDROP TABLE {name};\nALTER TABLE {name}__rebuild RENAME TO {name};\n",
        create_table_only(&format!("{name}__rebuild"), &table.columns),
        into.join(", "),
        from.join(", ")
    );
    with_extras(sql, name, table)
}
