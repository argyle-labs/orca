use std::collections::BTreeMap;

use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OptionalExtension, ToSql, params_from_iter};

use crate::table::{SqlRow, TableRow, delete_sql, insert_sql, select_sql, upsert_sql, value};

pub trait ConsistentRow: TableRow {
    const SCHEMA: &'static str;
    const MUTABLE: &'static [&'static str];
}

#[orca::object(no_schema, verbatim, eq)]
pub enum Cell {
    Null,
    Integer(i64),
    Real(u64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<Value> for Cell {
    fn from(value: Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Integer(i) => Self::Integer(i),
            Value::Real(f) => Self::Real(f.to_bits()),
            Value::Text(t) => Self::Text(t),
            Value::Blob(b) => Self::Blob(b),
        }
    }
}

impl From<Cell> for Value {
    fn from(cell: Cell) -> Self {
        match cell {
            Cell::Null => Self::Null,
            Cell::Integer(i) => Self::Integer(i),
            Cell::Real(bits) => Self::Real(f64::from_bits(bits)),
            Cell::Text(t) => Self::Text(t),
            Cell::Blob(b) => Self::Blob(b),
        }
    }
}

#[orca::object(no_schema, verbatim, eq)]
pub enum RowOp {
    Upsert {
        row: Vec<Cell>,
    },
    InsertUnique {
        row: Vec<Cell>,
    },
    Update {
        key: Cell,
        set: BTreeMap<String, Cell>,
    },
    CompareDelete {
        key: Cell,
        expected: Vec<Cell>,
    },
    Delete {
        key: Cell,
    },
}

#[orca::object(no_schema, verbatim, eq)]
pub struct TableOp {
    pub table: String,
    pub op: RowOp,
}

#[orca::object(no_schema, verbatim, eq)]
pub struct RowKey {
    pub table: String,
    pub key: Cell,
}

#[orca::object(no_schema, verbatim, copy, eq)]
pub enum Outcome {
    Applied,
    Conflict,
    Missing,
    Rejected,
}

fn cells<R: TableRow>(row: &R) -> rusqlite::Result<Vec<Cell>> {
    Ok(row.written()?.into_iter().map(Cell::from).collect())
}

fn op<R: TableRow>(op: RowOp) -> TableOp {
    TableOp {
        table: R::TABLE.to_owned(),
        op,
    }
}

impl TableOp {
    pub fn upsert<R: ConsistentRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::Upsert { row: cells(row)? }))
    }

    pub fn insert_unique<R: ConsistentRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::InsertUnique { row: cells(row)? }))
    }

    pub fn update<R: ConsistentRow>(row: &R) -> rusqlite::Result<Self> {
        let set = R::WRITTEN
            .iter()
            .zip(cells(row)?)
            .filter(|(column, _)| R::MUTABLE.contains(column))
            .map(|(column, cell)| ((*column).to_owned(), cell))
            .collect();
        Ok(op::<R>(RowOp::Update {
            key: row.key()?.into(),
            set,
        }))
    }

    pub fn compare_delete<R: ConsistentRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::CompareDelete {
            key: row.key()?.into(),
            expected: cells(row)?,
        }))
    }

    pub fn delete<R: ConsistentRow, K: ToSql>(key: &K) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::Delete {
            key: value(key)?.into(),
        }))
    }
}

impl RowKey {
    pub fn of<R: ConsistentRow, K: ToSql>(key: &K) -> rusqlite::Result<Self> {
        Ok(Self {
            table: R::TABLE.to_owned(),
            key: value(key)?.into(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct TableSpec {
    key: &'static str,
    written: &'static [&'static str],
    mutable: &'static [&'static str],
    schema: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct ConsistentTables {
    specs: BTreeMap<&'static str, TableSpec>,
}

fn values(cells: &[Cell]) -> Vec<Value> {
    cells.iter().cloned().map(Value::from).collect()
}

fn changed(rows: rusqlite::Result<usize>) -> rusqlite::Result<Outcome> {
    match rows {
        Ok(0) => Ok(Outcome::Missing),
        Ok(_) => Ok(Outcome::Applied),
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::ConstraintViolation => {
            Ok(Outcome::Conflict)
        }
        Err(e) => Err(e),
    }
}

impl TableSpec {
    fn run(conn: &Connection, sql: &str, values: Vec<Value>) -> rusqlite::Result<Outcome> {
        changed(
            conn.prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute(params_from_iter(values))),
        )
    }

    fn exists(&self, conn: &Connection, table: &str, key: &Cell) -> rusqlite::Result<bool> {
        conn.prepare_cached(&format!("SELECT 1 FROM {table} WHERE {} = ?1", self.key))?
            .query_row([Value::from(key.clone())], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
    }

    fn apply(&self, conn: &Connection, table: &str, op: &RowOp) -> rusqlite::Result<Outcome> {
        let arity = self.written.len();
        match op {
            RowOp::Upsert { row } if row.len() == arity => Self::run(
                conn,
                &upsert_sql(table, self.key, self.written),
                values(row),
            ),
            RowOp::InsertUnique { row } if row.len() == arity => {
                Self::run(conn, &insert_sql(table, self.written), values(row))
            }
            RowOp::Update { key, set }
                if !set.is_empty()
                    && set
                        .keys()
                        .all(|column| self.mutable.contains(&column.as_str())) =>
            {
                let sets = set
                    .keys()
                    .enumerate()
                    .map(|(i, column)| format!("{column} = ?{}", i + 1))
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "UPDATE {table} SET {sets} WHERE {} = ?{}",
                    self.key,
                    set.len() + 1
                );
                let mut bound: Vec<Value> = set.values().cloned().map(Value::from).collect();
                bound.push(key.clone().into());
                Self::run(conn, &sql, bound)
            }
            RowOp::CompareDelete { key, expected } if expected.len() == arity => {
                let matches = self
                    .written
                    .iter()
                    .enumerate()
                    .map(|(i, column)| format!("{column} IS ?{}", i + 2))
                    .collect::<Vec<_>>()
                    .join(" AND ");
                let sql = format!("{} AND {matches}", delete_sql(table, self.key));
                let mut bound = vec![Value::from(key.clone())];
                bound.extend(values(expected));
                match Self::run(conn, &sql, bound)? {
                    Outcome::Missing if self.exists(conn, table, key)? => Ok(Outcome::Conflict),
                    outcome @ (Outcome::Applied
                    | Outcome::Conflict
                    | Outcome::Missing
                    | Outcome::Rejected) => Ok(outcome),
                }
            }
            RowOp::Delete { key } => {
                Self::run(conn, &delete_sql(table, self.key), vec![key.clone().into()])
            }
            RowOp::Upsert { .. }
            | RowOp::InsertUnique { .. }
            | RowOp::Update { .. }
            | RowOp::CompareDelete { .. } => Ok(Outcome::Rejected),
        }
    }
}

impl ConsistentTables {
    #[must_use]
    pub fn with<R: ConsistentRow>(mut self) -> Self {
        self.specs.insert(
            R::TABLE,
            TableSpec {
                key: R::KEY,
                written: R::WRITTEN,
                mutable: R::MUTABLE,
                schema: R::SCHEMA,
            },
        );
        self
    }

    pub fn create(&self, conn: &Connection) -> rusqlite::Result<()> {
        self.specs
            .values()
            .try_for_each(|spec| conn.execute_batch(spec.schema))
    }

    pub fn apply(&self, conn: &Connection, op: &TableOp) -> rusqlite::Result<Outcome> {
        match self.specs.get_key_value(op.table.as_str()) {
            Some((table, spec)) => spec.apply(conn, table, &op.op),
            None => Ok(Outcome::Rejected),
        }
    }

    pub fn read(&self, conn: &Connection, key: &RowKey) -> anyhow::Result<Option<Vec<Cell>>> {
        let (table, spec) = self
            .specs
            .get_key_value(key.table.as_str())
            .ok_or_else(|| anyhow::anyhow!("`{}` is not a consistent table", key.table))?;
        let sql = format!(
            "{} WHERE {} = ?1",
            select_sql(table, spec.written),
            spec.key
        );
        let row = conn
            .prepare_cached(&sql)?
            .query_row([Value::from(key.key.clone())], |row| {
                (0..spec.written.len())
                    .map(|i| row.get::<_, Value>(i).map(Cell::from))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .optional()?;
        Ok(row)
    }

    pub fn get<R: ConsistentRow>(conn: &Connection, key: &RowKey) -> anyhow::Result<Option<R>> {
        anyhow::ensure!(
            key.table == R::TABLE,
            "`{}` is not the {} table",
            key.table,
            R::TABLE
        );
        let sql = format!("{} WHERE {} = ?1", select_sql(R::TABLE, R::COLUMNS), R::KEY);
        let row = conn
            .prepare_cached(&sql)?
            .query_row([Value::from(key.key.clone())], |row: &SqlRow<'_>| {
                R::read(row)
            })
            .optional()?;
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Credential {
        id: String,
        owner: String,
        label: String,
    }

    impl TableRow for Credential {
        const TABLE: &'static str = "credentials";
        const KEY: &'static str = "id";
        const COLUMNS: &'static [&'static str] = &["id", "owner", "label"];
        const WRITTEN: &'static [&'static str] = &["id", "owner", "label"];

        fn key(&self) -> rusqlite::Result<Value> {
            value(&self.id)
        }

        fn written(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![
                value(&self.id)?,
                value(&self.owner)?,
                value(&self.label)?,
            ])
        }

        fn read(row: &SqlRow<'_>) -> rusqlite::Result<Self> {
            Ok(Self {
                id: row.get("id")?,
                owner: row.get("owner")?,
                label: row.get("label")?,
            })
        }
    }

    impl ConsistentRow for Credential {
        const SCHEMA: &'static str = "CREATE TABLE IF NOT EXISTS credentials (
            id TEXT PRIMARY KEY, owner TEXT NOT NULL, label TEXT NOT NULL)";
        const MUTABLE: &'static [&'static str] = &["label"];
    }

    fn credential(owner: &str, label: &str) -> Credential {
        Credential {
            id: "cred".to_owned(),
            owner: owner.to_owned(),
            label: label.to_owned(),
        }
    }

    #[test]
    fn typed_ops_apply_with_their_conditions() -> anyhow::Result<()> {
        let conn = Connection::open_in_memory()?;
        let tables = ConsistentTables::default().with::<Credential>();
        tables.create(&conn)?;
        let apply = |op: TableOp| tables.apply(&conn, &op);
        let first = credential("ann", "laptop");
        assert_eq!(apply(TableOp::insert_unique(&first)?)?, Outcome::Applied);
        assert_eq!(
            apply(TableOp::insert_unique(&credential("bob", "phone"))?)?,
            Outcome::Conflict
        );
        let relabeled = credential("mallory", "work");
        let update = TableOp::update(&relabeled)?;
        assert!(matches!(&update.op, RowOp::Update { set, .. } if set.len() == 1));
        assert_eq!(apply(update)?, Outcome::Applied);
        let key = RowKey::of::<Credential, _>(&"cred")?;
        assert_eq!(
            ConsistentTables::get::<Credential>(&conn, &key)?,
            Some(credential("ann", "work"))
        );
        let immutable = op::<Credential>(RowOp::Update {
            key: Cell::Text("cred".to_owned()),
            set: BTreeMap::from([("owner".to_owned(), Cell::Text("bob".to_owned()))]),
        });
        assert_eq!(apply(immutable)?, Outcome::Rejected);
        assert_eq!(apply(TableOp::compare_delete(&first)?)?, Outcome::Conflict);
        assert_eq!(
            apply(TableOp::compare_delete(&credential("ann", "work"))?)?,
            Outcome::Applied
        );
        assert_eq!(
            apply(TableOp::delete::<Credential, _>(&"cred")?)?,
            Outcome::Missing
        );
        assert_eq!(tables.read(&conn, &key)?, None);
        let unknown = TableOp {
            table: "absent".to_owned(),
            op: RowOp::Delete { key: Cell::Null },
        };
        assert_eq!(apply(unknown)?, Outcome::Rejected);
        Ok(())
    }
}
