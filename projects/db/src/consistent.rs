use std::collections::BTreeMap;

use std::fmt;
use std::marker::PhantomData;
use std::sync::{Arc, OnceLock};

use anyhow::Result;
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params, params_from_iter};

pub type ApplyFn = fn(&Connection);

pub type AdmitFn = fn(&Connection, &[Value]) -> Result<(), String>;

pub type VerifyFn = fn(&Connection, Option<&[Value]>, Option<&[Value]>) -> bool;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeletePolicy {
    Verified,
    AppendOnly,
    SealedTombstone,
}

#[derive(Debug, Clone, Copy)]
pub struct LocalColumns {
    pub table: &'static str,
    pub columns: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct ConsistentTable {
    pub table: &'static str,
    pub key: &'static [&'static str],
    pub columns: &'static [&'static str],
    pub mutable: &'static [&'static str],
    pub unique: &'static [&'static [&'static str]],
    pub local: Option<LocalColumns>,
    pub on_apply: Option<ApplyFn>,
    pub verify: Option<VerifyFn>,
    pub admit: Option<AdmitFn>,
    pub delete: DeletePolicy,
    pub expires: Option<&'static str>,
    pub node_only_read: bool,
}

::inventory::collect!(ConsistentTable);

use crate::pool::Db;
use crate::table::{Table, TableKey, TableRow, insert_sql, select_sql};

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
        key: Vec<Cell>,
        set: BTreeMap<String, Cell>,
    },
    CompareDelete {
        key: Vec<Cell>,
        expected: Vec<Cell>,
    },
    Delete {
        key: Vec<Cell>,
    },
    SealedDelete {
        key: Vec<Cell>,
        seal: DeleteSeal,
    },
    Import {
        rows: Vec<Vec<Cell>>,
    },
    PruneExpired {
        before: i64,
    },
    PruneTombstones {
        before: i64,
    },
}

#[orca::object(no_schema, verbatim, eq)]
pub struct DeleteSeal {
    pub sealed_by: String,
    pub sealed_at: String,
    pub seal: String,
}

pub fn delete_seal_message(
    table: &str,
    key: &Cell,
    sealed_by: &str,
    sealed_at: &str,
) -> Result<Vec<u8>> {
    crate::seal::seal_message(
        table,
        &[("deleted", serde_json::to_value(key)?)],
        sealed_by,
        sealed_at,
    )
}

impl DeleteSeal {
    fn holds(&self, conn: &Connection, table: &str, key: &Cell) -> bool {
        delete_seal_message(table, key, &self.sealed_by, &self.sealed_at).is_ok_and(|message| {
            crate::seal::seal_holds(conn, &self.sealed_by, &message, &self.seal)
        })
    }
}

#[orca::object(no_schema, verbatim, eq)]
pub struct TableOp {
    pub table: String,
    pub op: RowOp,
}

#[orca::object(no_schema, verbatim, eq)]
pub struct RowKey {
    pub table: String,
    pub key: Vec<Cell>,
}

#[orca::object(no_schema, verbatim, copy, eq)]
pub enum WriteOutcome {
    Applied,
    Conflict,
    Missing,
    Rejected,
}

impl WriteOutcome {
    pub fn require(self, what: impl fmt::Display) -> Result<()> {
        match self {
            Self::Applied => Ok(()),
            Self::Conflict | Self::Missing | Self::Rejected => {
                anyhow::bail!("{what} was not written: {self:?}")
            }
        }
    }
}

#[must_use]
pub fn sealed_key(key: &[Cell]) -> Cell {
    match key {
        [sole] => sole.clone(),
        parts => Cell::Text(serde_json::to_string(parts).unwrap_or_default()),
    }
}

fn local_of(table: &str) -> Option<LocalColumns> {
    ::inventory::iter::<ConsistentTable>()
        .find(|registered| registered.table == table)
        .and_then(|registered| registered.local)
}

fn is_local(local: Option<LocalColumns>, column: &str) -> bool {
    local.is_some_and(|local| local.columns.contains(&column))
}

fn cells<R: TableRow>(row: &R) -> rusqlite::Result<Vec<Cell>> {
    let local = local_of(R::TABLE);
    Ok(R::WRITTEN
        .iter()
        .zip(row.written()?)
        .filter(|(column, _)| !is_local(local, column))
        .map(|(_, value)| Cell::from(value))
        .collect())
}

fn key_cells<K: TableKey + ?Sized>(key: &K) -> rusqlite::Result<Vec<Cell>> {
    Ok(key.values()?.into_iter().map(Cell::from).collect())
}

fn row_key<R: TableRow>(row: &R) -> rusqlite::Result<Vec<Cell>> {
    Ok(row.key()?.into_iter().map(Cell::from).collect())
}

fn key_match(key: &[&str], first: usize) -> String {
    key.iter()
        .enumerate()
        .map(|(i, column)| format!("{column} = ?{}", first + i))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn op<R: TableRow>(op: RowOp) -> TableOp {
    TableOp {
        table: R::TABLE.to_owned(),
        op,
    }
}

pub fn registered<R: TableRow>() -> Result<&'static ConsistentTable> {
    let table = ::inventory::iter::<ConsistentTable>()
        .find(|table| table.table == R::TABLE)
        .ok_or_else(|| anyhow::anyhow!("`{}` is not a consistent table", R::TABLE))?;
    anyhow::ensure!(
        table.key == R::KEY
            && R::WRITTEN
                .iter()
                .filter(|column| !is_local(table.local, column))
                .eq(table.columns.iter()),
        "`{}` declares columns that differ from its row",
        R::TABLE
    );
    Ok(table)
}

impl TableOp {
    pub fn upsert<R: TableRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::Upsert { row: cells(row)? }))
    }

    pub fn insert_unique<R: TableRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::InsertUnique { row: cells(row)? }))
    }

    pub fn update<R: TableRow>(row: &R) -> Result<Self> {
        let table = registered::<R>()?;
        let set = table
            .columns
            .iter()
            .zip(cells(row)?)
            .filter(|(column, _)| table.mutable.contains(column))
            .map(|(column, cell)| ((*column).to_owned(), cell))
            .collect();
        Ok(op::<R>(RowOp::Update {
            key: row_key(row)?,
            set,
        }))
    }

    pub fn compare_delete<R: TableRow>(row: &R) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::CompareDelete {
            key: row_key(row)?,
            expected: cells(row)?,
        }))
    }

    pub fn delete<R: TableRow, K: TableKey + ?Sized>(key: &K) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::Delete {
            key: key_cells(key)?,
        }))
    }

    pub fn sealed_delete<R: TableRow, K: TableKey + ?Sized>(
        key: &K,
        seal: DeleteSeal,
    ) -> rusqlite::Result<Self> {
        Ok(op::<R>(RowOp::SealedDelete {
            key: key_cells(key)?,
            seal,
        }))
    }
}

impl RowKey {
    pub fn of<R: TableRow, K: TableKey + ?Sized>(key: &K) -> rusqlite::Result<Self> {
        Ok(Self {
            table: R::TABLE.to_owned(),
            key: key_cells(key)?,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct TableSpec {
    key: &'static [&'static str],
    written: &'static [&'static str],
    mutable: &'static [&'static str],
    unique: &'static [&'static [&'static str]],
    on_apply: Option<fn(&Connection)>,
    verify: Option<VerifyFn>,
    admit: Option<AdmitFn>,
    delete: DeletePolicy,
    expires: Option<&'static str>,
    node_only_read: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ConsistentTables {
    specs: BTreeMap<&'static str, TableSpec>,
}

fn values(cells: &[Cell]) -> Vec<Value> {
    cells.iter().cloned().map(Value::from).collect()
}

fn changed(rows: rusqlite::Result<usize>) -> rusqlite::Result<WriteOutcome> {
    match rows {
        Ok(0) => Ok(WriteOutcome::Missing),
        Ok(_) => Ok(WriteOutcome::Applied),
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::ConstraintViolation => {
            Ok(WriteOutcome::Conflict)
        }
        Err(e) => Err(e),
    }
}

pub const IMPORTED: &str = "CREATE TABLE IF NOT EXISTS raft_imported (name TEXT PRIMARY KEY)";

pub const TOMBSTONES: &str = "CREATE TABLE IF NOT EXISTS raft_tombstones (
    name TEXT NOT NULL,
    key       NOT NULL,
    buried_at INTEGER NOT NULL,
    PRIMARY KEY (name, key)
)";

inventory::submit! {
    orca::SchemaFragment { name: "raft_tombstones", sql: TOMBSTONES }
}

impl TableSpec {
    fn run(conn: &Connection, sql: &str, values: Vec<Value>) -> rusqlite::Result<WriteOutcome> {
        changed(
            conn.prepare_cached(sql)
                .and_then(|mut stmt| stmt.execute(params_from_iter(values))),
        )
    }

    fn at(&self, row: &[Cell], column: &str) -> Option<Cell> {
        let at = self.written.iter().position(|c| *c == column)?;
        row.get(at).cloned()
    }

    fn key_of(&self, row: &[Cell]) -> Option<Vec<Cell>> {
        self.key.iter().map(|column| self.at(row, column)).collect()
    }

    fn where_key(&self) -> String {
        key_match(self.key, 1)
    }

    fn upsert_sql(&self, table: &str) -> String {
        let sets = self
            .written
            .iter()
            .filter(|column| !self.key.contains(column))
            .map(|column| format!("{column} = excluded.{column}"))
            .collect::<Vec<_>>();
        let action = if sets.is_empty() {
            "NOTHING".to_owned()
        } else {
            format!("UPDATE SET {}", sets.join(", "))
        };
        format!(
            "{} ON CONFLICT({}) DO {action}",
            insert_sql(table, self.written),
            self.key.join(", ")
        )
    }

    fn delete_sql(&self, table: &str) -> String {
        format!("DELETE FROM {table} WHERE {}", self.where_key())
    }

    fn current(
        &self,
        conn: &Connection,
        table: &str,
        key: &[Cell],
    ) -> rusqlite::Result<Option<Vec<Cell>>> {
        conn.prepare_cached(&format!(
            "{} WHERE {}",
            select_sql(table, self.written),
            self.where_key()
        ))?
        .query_row(params_from_iter(values(key)), |row| {
            (0..self.written.len())
                .map(|i| row.get::<_, Value>(i).map(Cell::from))
                .collect()
        })
        .optional()
    }

    fn exists(&self, conn: &Connection, table: &str, key: &[Cell]) -> rusqlite::Result<bool> {
        conn.prepare_cached(&format!("SELECT 1 FROM {table} WHERE {}", self.where_key()))?
            .query_row(params_from_iter(values(key)), |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
    }

    fn clashes(&self, conn: &Connection, table: &str, row: &[Cell]) -> rusqlite::Result<bool> {
        let Some(key) = self.key_of(row) else {
            return Ok(false);
        };
        for unique in self.unique {
            let Some(bound) = unique
                .iter()
                .map(|column| self.at(row, column).map(Value::from))
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let sql = format!(
                "SELECT {} FROM {table} WHERE {}",
                self.key.join(", "),
                key_match(unique, 1)
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let holders = stmt.query_map(params_from_iter(bound), |found| {
                (0..self.key.len())
                    .map(|i| found.get::<_, Value>(i).map(Cell::from))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?;
            for holder in holders {
                if holder? != key {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn updated(&self, current: &[Cell], set: &BTreeMap<String, Cell>) -> Vec<Cell> {
        self.written
            .iter()
            .zip(current)
            .map(|(column, cell)| set.get(*column).unwrap_or(cell).clone())
            .collect()
    }

    fn import(
        &self,
        conn: &Connection,
        table: &str,
        rows: &[Vec<Cell>],
    ) -> rusqlite::Result<WriteOutcome> {
        let first = Self::run(
            conn,
            "INSERT INTO raft_imported (name) VALUES (?1) ON CONFLICT(name) DO NOTHING",
            vec![Value::Text(table.to_owned())],
        )?;
        if first != WriteOutcome::Applied {
            return Ok(first);
        }
        let sql = format!(
            "{} ON CONFLICT({}) DO NOTHING",
            insert_sql(table, self.written),
            self.key.join(", ")
        );
        for row in rows
            .iter()
            .filter(|row| row.len() == self.written.len() && self.holds(conn, None, row))
        {
            if Self::run(conn, &sql, values(row))? == WriteOutcome::Conflict {
                return Ok(WriteOutcome::Conflict);
            }
        }
        Ok(WriteOutcome::Applied)
    }

    fn holds(&self, conn: &Connection, before: Option<&[Cell]>, row: &[Cell]) -> bool {
        let fixed = before.is_none_or(|before| {
            self.written
                .iter()
                .zip(before.iter().zip(row))
                .all(|(column, (was, is))| self.mutable.contains(column) || was == is)
        });
        fixed
            && self.verify.is_none_or(|verify| {
                let before = before.map(values);
                verify(conn, before.as_deref(), Some(&values(row)))
            })
    }

    fn apply(&self, conn: &Connection, table: &str, op: &RowOp) -> rusqlite::Result<WriteOutcome> {
        let key = match op {
            RowOp::Upsert { row } | RowOp::InsertUnique { row } => self.key_of(row),
            RowOp::Update { key, .. } => Some(key.clone()),
            RowOp::CompareDelete { key, .. }
            | RowOp::Delete { key }
            | RowOp::SealedDelete { key, .. } => return self.remove(conn, table, op, key),
            RowOp::Import { .. } => None,
            RowOp::PruneExpired { before } | RowOp::PruneTombstones { before } => {
                return self.prune(conn, table, op, *before);
            }
        };
        let before = match &key {
            Some(key) => self.current(conn, table, key)?,
            None => None,
        };
        if before.is_none()
            && let Some(key) = &key
            && self.buried(conn, table, key)?
        {
            return Ok(WriteOutcome::Rejected);
        }
        let after = match op {
            RowOp::Upsert { row } | RowOp::InsertUnique { row } => Some(row.clone()),
            RowOp::Update { set, .. } => before.as_deref().map(|before| self.updated(before, set)),
            RowOp::CompareDelete { .. }
            | RowOp::Delete { .. }
            | RowOp::SealedDelete { .. }
            | RowOp::Import { .. }
            | RowOp::PruneExpired { .. }
            | RowOp::PruneTombstones { .. } => None,
        };
        if let Some(after) = after
            && self.clashes(conn, table, &after)?
        {
            return Ok(WriteOutcome::Conflict);
        }
        let outcome = self.apply_op(conn, table, op)?;
        if outcome == WriteOutcome::Applied
            && let Some(key) = key
            && let Some(row) = self.current(conn, table, &key)?
            && !self.holds(conn, before.as_deref(), &row)
        {
            return Ok(WriteOutcome::Rejected);
        }
        Ok(outcome)
    }

    fn buried(&self, conn: &Connection, table: &str, key: &[Cell]) -> rusqlite::Result<bool> {
        if self.delete != DeletePolicy::SealedTombstone {
            return Ok(false);
        }
        conn.prepare_cached("SELECT 1 FROM raft_tombstones WHERE name = ?1 AND key = ?2")?
            .query_row(params![table, Value::from(sealed_key(key))], |_| Ok(()))
            .optional()
            .map(|found| found.is_some())
    }

    fn prune(
        &self,
        conn: &Connection,
        table: &str,
        op: &RowOp,
        before: i64,
    ) -> rusqlite::Result<WriteOutcome> {
        let (sql, bound) = if matches!(op, RowOp::PruneExpired { .. })
            && let Some(column) = self.expires
        {
            (
                format!(
                    "DELETE FROM {table} WHERE CASE typeof({column}) WHEN 'text' THEN unixepoch({column}) ELSE {column} END < ?1"
                ),
                vec![before.into()],
            )
        } else if matches!(op, RowOp::PruneTombstones { .. })
            && self.delete == DeletePolicy::SealedTombstone
        {
            (
                "DELETE FROM raft_tombstones WHERE name = ?1 AND buried_at < ?2".to_owned(),
                vec![table.to_owned().into(), before.into()],
            )
        } else {
            return Ok(WriteOutcome::Rejected);
        };
        Self::run(conn, &sql, bound).map(|_| WriteOutcome::Applied)
    }

    fn remove(
        &self,
        conn: &Connection,
        table: &str,
        op: &RowOp,
        key: &[Cell],
    ) -> rusqlite::Result<WriteOutcome> {
        let mut buried_at = None;
        let admitted = match self.delete {
            DeletePolicy::AppendOnly => false,
            DeletePolicy::SealedTombstone => {
                if let RowOp::SealedDelete { seal, .. } = op
                    && seal.holds(conn, table, &sealed_key(key))
                {
                    buried_at = utils::time::Timestamp::parse_rfc3339(&seal.sealed_at)
                        .ok()
                        .map(|at| at.unix_seconds());
                }
                buried_at.is_some()
            }
            DeletePolicy::Verified => {
                !matches!(op, RowOp::SealedDelete { .. })
                    && self.current(conn, table, key)?.is_none_or(|before| {
                        self.verify
                            .is_none_or(|verify| verify(conn, Some(&values(&before)), None))
                    })
            }
        };
        if !admitted {
            return Ok(WriteOutcome::Rejected);
        }
        let outcome = self.apply_op(conn, table, op)?;
        if outcome == WriteOutcome::Applied
            && let Some(buried_at) = buried_at
        {
            conn.prepare_cached(
                "INSERT INTO raft_tombstones (name, key, buried_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (name, key) DO UPDATE SET buried_at = excluded.buried_at",
            )?
            .execute(params![table, Value::from(sealed_key(key)), buried_at])?;
        }
        Ok(outcome)
    }

    fn compare_delete(
        &self,
        conn: &Connection,
        table: &str,
        key: &[Cell],
        expected: &[Cell],
    ) -> rusqlite::Result<WriteOutcome> {
        let first = self.key.len() + 1;
        let matches = self
            .written
            .iter()
            .enumerate()
            .map(|(i, column)| format!("{column} IS ?{}", first + i))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!("{} AND {matches}", self.delete_sql(table));
        let mut bound = values(key);
        bound.extend(values(expected));
        match Self::run(conn, &sql, bound)? {
            WriteOutcome::Missing if self.exists(conn, table, key)? => Ok(WriteOutcome::Conflict),
            outcome @ (WriteOutcome::Applied
            | WriteOutcome::Conflict
            | WriteOutcome::Missing
            | WriteOutcome::Rejected) => Ok(outcome),
        }
    }

    fn apply_op(
        &self,
        conn: &Connection,
        table: &str,
        op: &RowOp,
    ) -> rusqlite::Result<WriteOutcome> {
        let arity = self.written.len();
        match op {
            RowOp::Upsert { row } if row.len() == arity => {
                Self::run(conn, &self.upsert_sql(table), values(row))
            }
            RowOp::InsertUnique { row } if row.len() == arity => {
                Self::run(conn, &insert_sql(table, self.written), values(row))
            }
            RowOp::Update { key, set }
                if !set.is_empty()
                    && set
                        .keys()
                        .all(|column| self.mutable.contains(&column.as_str())) =>
            {
                let Some(current) = self.current(conn, table, key)? else {
                    return Ok(WriteOutcome::Missing);
                };
                let set: BTreeMap<&String, &Cell> = set
                    .iter()
                    .filter(|(column, cell)| {
                        self.written
                            .iter()
                            .position(|c| *c == column.as_str())
                            .and_then(|at| current.get(at))
                            != Some(*cell)
                    })
                    .collect();
                if set.is_empty() {
                    return Ok(WriteOutcome::Applied);
                }
                let sets = set
                    .keys()
                    .enumerate()
                    .map(|(i, column)| format!("{column} = ?{}", i + 1))
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "UPDATE {table} SET {sets} WHERE {}",
                    key_match(self.key, set.len() + 1)
                );
                let mut bound: Vec<Value> = set
                    .values()
                    .map(|cell| Value::from((*cell).clone()))
                    .collect();
                bound.extend(values(key));
                Self::run(conn, &sql, bound)
            }
            RowOp::CompareDelete { key, expected } if expected.len() == arity => {
                self.compare_delete(conn, table, key, expected)
            }
            RowOp::Delete { key } | RowOp::SealedDelete { key, .. } => {
                Self::run(conn, &self.delete_sql(table), values(key))
            }
            RowOp::Import { rows } => self.import(conn, table, rows),
            RowOp::PruneExpired { .. }
            | RowOp::PruneTombstones { .. }
            | RowOp::Upsert { .. }
            | RowOp::InsertUnique { .. }
            | RowOp::Update { .. }
            | RowOp::CompareDelete { .. } => Ok(WriteOutcome::Rejected),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Affinity {
    Integer,
    Text,
    Blob,
    Real,
    Numeric,
}

impl Affinity {
    fn of(declared: &str) -> Self {
        let declared = declared.to_ascii_uppercase();
        let names = |names: &[&str]| names.iter().any(|name| declared.contains(name));
        if names(&["INT"]) {
            Self::Integer
        } else if names(&["CHAR", "CLOB", "TEXT"]) {
            Self::Text
        } else if declared.is_empty() || names(&["BLOB"]) {
            Self::Blob
        } else if names(&["REAL", "FLOAT", "DOUBLE"]) {
            Self::Real
        } else {
            Self::Numeric
        }
    }

    const fn admits(self, cell: &Cell) -> bool {
        match cell {
            Cell::Null | Cell::Integer(_) => true,
            Cell::Real(_) => !matches!(self, Self::Integer),
            Cell::Text(_) => matches!(self, Self::Text | Self::Blob | Self::Numeric),
            Cell::Blob(_) => matches!(self, Self::Blob),
        }
    }
}

struct DeclaredColumn {
    name: String,
    affinity: Affinity,
    not_null: bool,
}

impl DeclaredColumn {
    fn of(conn: &Connection, table: &str) -> rusqlite::Result<Vec<Self>> {
        conn.prepare_cached(&format!("PRAGMA table_info({table})"))?
            .query_map([], |row| {
                Ok(Self {
                    name: row.get(1)?,
                    affinity: Affinity::of(&row.get::<_, String>(2)?),
                    not_null: row.get(3)?,
                })
            })?
            .collect()
    }

    fn admit(&self, table: &str, cell: &Cell) -> Result<()> {
        anyhow::ensure!(
            !(self.not_null && *cell == Cell::Null),
            "`{table}.{}` is NOT NULL",
            self.name
        );
        anyhow::ensure!(
            self.affinity.admits(cell),
            "`{table}.{}` does not hold {cell:?}",
            self.name
        );
        Ok(())
    }
}

fn not_ahead_of_the_clock(before: i64) -> Result<()> {
    anyhow::ensure!(
        before <= utils::time::now_secs_since_epoch(),
        "a prune before {before} is ahead of the leader's clock"
    );
    Ok(())
}

impl ConsistentTables {
    pub fn validate(&self, conn: &Connection, op: &TableOp) -> Result<()> {
        let (table, spec) = self
            .specs
            .get_key_value(op.table.as_str())
            .ok_or_else(|| anyhow::anyhow!("`{}` is not a consistent table", op.table))?;
        let declared = DeclaredColumn::of(conn, table)?;
        let column = |name: &str| {
            declared
                .iter()
                .find(|column| column.name == name)
                .ok_or_else(|| anyhow::anyhow!("`{table}` has no column `{name}`"))
        };
        let key = |cells: &[Cell]| -> Result<()> {
            anyhow::ensure!(
                cells.len() == spec.key.len(),
                "`{table}` is keyed by {}",
                spec.key.join(", ")
            );
            spec.key
                .iter()
                .zip(cells)
                .try_for_each(|(name, cell)| column(name)?.admit(table, cell))
        };
        let row = |cells: &[Cell]| -> Result<()> {
            anyhow::ensure!(
                cells.len() == spec.written.len(),
                "`{table}` rows hold {} cells, not {}",
                spec.written.len(),
                cells.len()
            );
            spec.written
                .iter()
                .zip(cells)
                .try_for_each(|(name, cell)| column(name)?.admit(table, cell))?;
            if let Some(admit) = spec.admit
                && let Err(reason) = admit(conn, &values(cells))
            {
                anyhow::bail!("`{table}` refuses row {:?}: {reason}", spec.key_of(cells));
            }
            Ok(())
        };
        match &op.op {
            RowOp::Upsert { row: cells } | RowOp::InsertUnique { row: cells } => row(cells),
            RowOp::Update { key: at, set } => {
                key(at)?;
                anyhow::ensure!(spec.admit.is_none(), "`{table}` rows are written whole");
                anyhow::ensure!(!set.is_empty(), "an update of `{table}` sets nothing");
                set.iter().try_for_each(|(name, cell)| {
                    anyhow::ensure!(
                        spec.mutable.contains(&name.as_str()),
                        "`{table}.{name}` is immutable"
                    );
                    column(name)?.admit(table, cell)
                })
            }
            RowOp::CompareDelete { key: at, expected } => {
                key(at)?;
                row(expected)
            }
            RowOp::Delete { key: at } | RowOp::SealedDelete { key: at, .. } => key(at),
            RowOp::Import { rows } => rows.iter().try_for_each(|cells| row(cells)),
            RowOp::PruneExpired { before } => {
                anyhow::ensure!(spec.expires.is_some(), "`{table}` rows never expire");
                not_ahead_of_the_clock(*before)
            }
            RowOp::PruneTombstones { before } => {
                anyhow::ensure!(
                    spec.delete == DeletePolicy::SealedTombstone,
                    "`{table}` keeps no tombstones"
                );
                not_ahead_of_the_clock(*before)
            }
        }
    }

    #[must_use]
    pub fn registered() -> Self {
        ::inventory::iter::<ConsistentTable>().fold(Self::default(), Self::with)
    }

    #[must_use]
    pub fn with(mut self, table: &'static ConsistentTable) -> Self {
        self.specs.insert(
            table.table,
            TableSpec {
                key: table.key,
                written: table.columns,
                mutable: table.mutable,
                unique: table.unique,
                on_apply: table.on_apply,
                verify: table.verify,
                admit: table.admit,
                delete: table.delete,
                expires: table.expires,
                node_only_read: table.node_only_read,
            },
        );
        self
    }

    #[must_use]
    pub fn node_only_read(&self, table: &str) -> bool {
        self.specs
            .get(table)
            .is_some_and(|spec| spec.node_only_read)
    }

    #[must_use]
    pub fn admits(&self, conn: &Connection, table: &str, row: &[Cell]) -> bool {
        self.specs
            .get(table)
            .is_none_or(|spec| spec.holds(conn, None, row))
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.specs.keys().copied()
    }

    pub fn apply(&self, conn: &Connection, op: &TableOp) -> rusqlite::Result<WriteOutcome> {
        match self.specs.get_key_value(op.table.as_str()) {
            Some((table, spec)) => spec.apply(conn, table, &op.op),
            None => Ok(WriteOutcome::Rejected),
        }
    }

    pub fn transact(
        &self,
        conn: &Connection,
        ops: &[TableOp],
    ) -> rusqlite::Result<Vec<WriteOutcome>> {
        conn.execute_batch("SAVEPOINT consistent")?;
        let outcomes = ops
            .iter()
            .map(|op| self.apply(conn, op))
            .collect::<rusqlite::Result<Vec<_>>>();
        let refused = outcomes.as_ref().map_or(true, |outcomes| {
            outcomes
                .iter()
                .any(|outcome| matches!(outcome, WriteOutcome::Conflict | WriteOutcome::Rejected))
        });
        conn.execute_batch(if refused {
            "ROLLBACK TO consistent; RELEASE consistent"
        } else {
            "RELEASE consistent"
        })?;
        outcomes
    }

    pub fn applied<'a>(&self, conn: &Connection, tables: impl IntoIterator<Item = &'a str>) {
        let mut touched: Vec<&str> = tables.into_iter().collect();
        touched.sort_unstable();
        touched.dedup();
        for hook in touched
            .into_iter()
            .filter_map(|table| self.specs.get(table)?.on_apply)
        {
            hook(conn);
        }
    }

    pub fn snapshot_tables(
        &self,
    ) -> impl Iterator<Item = (&'static str, &'static [&'static str])> + '_ {
        self.specs
            .iter()
            .map(|(table, spec)| (*table, spec.written))
    }

    pub fn import(&self, conn: &Connection) -> Result<Vec<TableOp>> {
        let mut ops = Vec::new();
        for (table, spec) in &self.specs {
            let done = conn
                .prepare_cached("SELECT 1 FROM raft_imported WHERE name = ?1")?
                .query_row([table], |_| Ok(()))
                .optional()?
                .is_some();
            if done {
                continue;
            }
            let rows = conn
                .prepare(&select_sql(table, spec.written))?
                .query_map([], |row| {
                    (0..spec.written.len())
                        .map(|i| row.get::<_, Value>(i).map(Cell::from))
                        .collect::<rusqlite::Result<Vec<_>>>()
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ops.push(TableOp {
                table: (*table).to_owned(),
                op: RowOp::Import { rows },
            });
        }
        Ok(ops)
    }

    pub fn rows(
        &self,
        conn: &Connection,
        table: &str,
        matching: &[(String, Cell)],
    ) -> Result<Vec<Vec<Cell>>> {
        let (table, spec) = self
            .specs
            .get_key_value(table)
            .ok_or_else(|| anyhow::anyhow!("`{table}` is not a consistent table"))?;
        anyhow::ensure!(
            matching
                .iter()
                .all(|(column, _)| spec.written.contains(&column.as_str())),
            "`{table}` has no such column"
        );
        let clause = matching
            .iter()
            .enumerate()
            .map(|(i, (column, _))| format!("{column} = ?{}", i + 1))
            .collect::<Vec<_>>();
        let sql = if clause.is_empty() {
            select_sql(table, spec.written)
        } else {
            format!(
                "{} WHERE {}",
                select_sql(table, spec.written),
                clause.join(" AND ")
            )
        };
        let rows = conn
            .prepare(&sql)?
            .query_map(
                params_from_iter(matching.iter().map(|(_, cell)| Value::from(cell.clone()))),
                |row| {
                    (0..spec.written.len())
                        .map(|i| row.get::<_, Value>(i).map(Cell::from))
                        .collect::<rusqlite::Result<Vec<_>>>()
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn get<R: TableRow>(conn: &Connection, key: &RowKey) -> Result<Option<R>> {
        anyhow::ensure!(
            key.table == R::TABLE,
            "`{}` is not the {} table",
            key.table,
            R::TABLE
        );
        let sql = format!("{} WHERE {}", joined_select::<R>(), key_match(R::KEY, 1));
        let row = conn
            .prepare_cached(&sql)?
            .query_row(params_from_iter(values(&key.key)), |row| R::read(row))
            .optional()?;
        Ok(row)
    }

    pub fn read(&self, conn: &Connection, key: &RowKey) -> Result<Option<Vec<Cell>>> {
        let (table, spec) = self
            .specs
            .get_key_value(key.table.as_str())
            .ok_or_else(|| anyhow::anyhow!("`{}` is not a consistent table", key.table))?;
        let sql = format!(
            "{} WHERE {}",
            select_sql(table, spec.written),
            spec.where_key()
        );
        let row = conn
            .prepare_cached(&sql)?
            .query_row(params_from_iter(values(&key.key)), |row| {
                (0..spec.written.len())
                    .map(|i| row.get::<_, Value>(i).map(Cell::from))
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .optional()?;
        Ok(row)
    }
}

#[orca::object(no_schema, verbatim, eq)]
pub struct Unavailable {
    pub reason: String,
}

impl Unavailable {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "consistent store unavailable: {}", self.reason)
    }
}

impl std::error::Error for Unavailable {}

impl From<Unavailable> for contract::OrcaError {
    fn from(unavailable: Unavailable) -> Self {
        Self::unavailable(unavailable.to_string()).with_remediation(
            contract::ManualSteps::new("a write needs a quorum of raft voters")
                .step(
                    "Bring voters back online",
                    "start orca on enough voter systems to form a majority",
                )
                .step(
                    "Retry the write",
                    "the write was not applied; the store never falls back to last-writer-wins",
                ),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    Local,
    Rows(Vec<Vec<Cell>>),
}

pub trait Consensus: Send + Sync {
    fn write(&self, ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>, Unavailable>;
    fn sync(&self) -> Result<(), Unavailable>;
    fn read(&self, table: &str, matching: &[(String, Cell)]) -> Result<Reading, Unavailable>;
    fn leads(&self) -> bool;
}

static CONSENSUS: OnceLock<Arc<dyn Consensus>> = OnceLock::new();

pub fn install(consensus: Arc<dyn Consensus>) {
    if CONSENSUS.set(consensus).is_err() {
        tracing::warn!("the consistent store is already installed");
    }
}

fn consensus() -> Result<&'static Arc<dyn Consensus>, Unavailable> {
    #[cfg(any(test, feature = "test-util"))]
    if CONSENSUS.get().is_none() {
        testing::solo();
    }
    CONSENSUS
        .get()
        .ok_or_else(|| Unavailable::new("this process does not run the consistent store"))
}

#[must_use]
pub fn leads() -> bool {
    CONSENSUS.get().is_some_and(|consensus| consensus.leads())
}

pub fn prune_expired(before: i64) -> Result<Vec<WriteOutcome>> {
    prune_each(
        |table| table.expires.is_some(),
        &RowOp::PruneExpired { before },
    )
}

pub fn prune_tombstones(before: i64) -> Result<Vec<WriteOutcome>> {
    prune_each(
        |table| table.delete == DeletePolicy::SealedTombstone,
        &RowOp::PruneTombstones { before },
    )
}

fn prune_each(keeps: fn(&ConsistentTable) -> bool, op: &RowOp) -> Result<Vec<WriteOutcome>> {
    let ops: Vec<TableOp> = ::inventory::iter::<ConsistentTable>()
        .filter(|table| keeps(table))
        .map(|table| TableOp {
            table: table.table.to_owned(),
            op: op.clone(),
        })
        .collect();
    if ops.is_empty() {
        return Ok(Vec::new());
    }
    write(ops)
}

fn write(ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>> {
    anyhow::ensure!(
        !crate::pool::transaction_is_open(),
        "a consistent write cannot run inside a local transaction: the store applies it on another connection to the same database"
    );
    Ok(consensus()?.write(ops)?)
}

pub(crate) fn write_one(op: TableOp) -> Result<WriteOutcome> {
    write(vec![op])?
        .pop()
        .ok_or_else(|| anyhow::anyhow!("the consistent store returned no outcome"))
}

#[derive(Debug)]
pub struct Consistent<R>(PhantomData<R>);

pub fn row_of<R: TableRow>(conn: &Connection, row: &[Value]) -> rusqlite::Result<R> {
    let columns = R::WRITTEN
        .iter()
        .enumerate()
        .map(|(i, column)| format!("?{} AS {column}", i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    conn.prepare_cached(&format!("SELECT {columns}"))?
        .query_row(params_from_iter(row), |r| R::read(r))
}

fn joined_select<R: TableRow>() -> String {
    let select = select_sql(R::TABLE, R::COLUMNS);
    match local_of(R::TABLE) {
        None => select,
        Some(local) => format!(
            "{select} LEFT JOIN {} USING ({})",
            local.table,
            R::KEY.join(", ")
        ),
    }
}

fn joined_matching<R: TableRow>(conn: &Connection, columns: &[(&str, Value)]) -> Result<Vec<R>> {
    let clause = columns
        .iter()
        .enumerate()
        .map(|(i, (column, _))| format!("{column} = ?{}", i + 1))
        .collect::<Vec<_>>();
    let sql = if clause.is_empty() {
        joined_select::<R>()
    } else {
        format!("{} WHERE {}", joined_select::<R>(), clause.join(" AND "))
    };
    let rows = conn
        .prepare(&sql)?
        .query_map(
            params_from_iter(columns.iter().map(|(_, value)| value)),
            |row| R::read(row),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn with_local<R: TableRow>(
    conn: &Connection,
    local: LocalColumns,
    row: &[Cell],
) -> Result<Vec<Value>> {
    let replicated: Vec<&str> = R::WRITTEN
        .iter()
        .copied()
        .filter(|column| !local.columns.contains(column))
        .collect();
    let at = |column: &str| {
        replicated
            .iter()
            .position(|c| *c == column)
            .and_then(|at| row.get(at))
            .cloned()
            .map_or(Value::Null, Value::from)
    };
    let key: Vec<Value> = R::KEY.iter().map(|column| at(column)).collect();
    let stored: Option<Vec<Value>> = conn
        .prepare_cached(&format!(
            "{} WHERE {}",
            select_sql(local.table, local.columns),
            key_match(R::KEY, 1)
        ))?
        .query_row(params_from_iter(key), |found| {
            (0..local.columns.len())
                .map(|i| found.get::<_, Value>(i))
                .collect()
        })
        .optional()?;
    Ok(R::WRITTEN
        .iter()
        .map(|column| {
            local.columns.iter().position(|c| c == column).map_or_else(
                || at(column),
                |i| {
                    stored
                        .as_ref()
                        .and_then(|stored| stored.get(i))
                        .cloned()
                        .unwrap_or(Value::Null)
                },
            )
        })
        .collect())
}

fn read<R: TableRow>(columns: &[(&str, Value)]) -> Result<Vec<R>> {
    let matching: Vec<(String, Cell)> = columns
        .iter()
        .map(|(column, value)| ((*column).to_owned(), Cell::from(value.clone())))
        .collect();
    let reading = match CONSENSUS.get() {
        Some(consensus) => consensus.read(R::TABLE, &matching)?,
        None => Reading::Local,
    };
    match (reading, local_of(R::TABLE)) {
        (Reading::Local, None) => Table::<R>::matching(columns),
        (Reading::Local, Some(_)) => Db::process().read(|conn| joined_matching::<R>(conn, columns)),
        (Reading::Rows(rows), None) => {
            let conn = Connection::open_in_memory()?;
            rows.iter()
                .map(|row| Ok(row_of::<R>(&conn, &values(row))?))
                .collect()
        }
        (Reading::Rows(rows), Some(local)) => {
            let conn = Connection::open_in_memory()?;
            Db::process().read(|db| {
                rows.iter()
                    .map(|row| Ok(row_of::<R>(&conn, &with_local::<R>(db, local, row)?)?))
                    .collect()
            })
        }
    }
}

#[derive(Debug)]
struct LocalWrite {
    sql: String,
    values: Vec<Value>,
}

impl LocalWrite {
    fn put<R: TableRow>(row: &R) -> rusqlite::Result<Option<Self>> {
        let Some(local) = local_of(R::TABLE) else {
            return Ok(None);
        };
        let mut columns: Vec<&str> = R::KEY.to_vec();
        let mut bound = row.key()?;
        for (column, value) in R::WRITTEN.iter().zip(row.written()?) {
            if local.columns.contains(column) {
                columns.push(column);
                bound.push(value);
            }
        }
        let sets = columns
            .iter()
            .skip(R::KEY.len())
            .map(|column| format!("{column} = excluded.{column}"))
            .collect::<Vec<_>>()
            .join(", ");
        Ok(Some(Self {
            sql: format!(
                "{} ON CONFLICT({}) DO UPDATE SET {sets}",
                insert_sql(local.table, &columns),
                R::KEY.join(", ")
            ),
            values: bound,
        }))
    }

    fn remove<R: TableRow>(key: Vec<Value>) -> Option<Self> {
        local_of(R::TABLE).map(|local| Self {
            sql: format!("DELETE FROM {} WHERE {}", local.table, key_match(R::KEY, 1)),
            values: key,
        })
    }

    fn run(&self, conn: &Connection) -> rusqlite::Result<usize> {
        conn.prepare_cached(&self.sql)?
            .execute(params_from_iter(&self.values))
    }

    fn store(writes: &[Self]) -> Result<()> {
        if writes.is_empty() {
            return Ok(());
        }
        Db::process().write(|conn| {
            for write in writes {
                write.run(conn)?;
            }
            Ok(())
        })
    }
}

fn write_with_local(op: TableOp, local: &[LocalWrite]) -> Result<WriteOutcome> {
    let outcome = write_one(op)?;
    if outcome == WriteOutcome::Applied {
        LocalWrite::store(local)?;
    }
    Ok(outcome)
}

impl<R: TableRow> Consistent<R> {
    pub fn get<K: TableKey + ?Sized>(key: &K) -> Result<Option<R>> {
        let parts = key.values()?;
        anyhow::ensure!(
            parts.len() == R::KEY.len(),
            "{} is keyed by {}",
            R::TABLE,
            R::KEY.join(", ")
        );
        let columns: Vec<(&str, Value)> = R::KEY.iter().copied().zip(parts).collect();
        Ok(read::<R>(&columns)?.into_iter().next())
    }

    pub fn get_linearizable<K: TableKey + ?Sized>(key: &K) -> Result<Option<R>> {
        consensus()?.sync()?;
        Self::get(key)
    }

    pub fn all() -> Result<Vec<R>> {
        read::<R>(&[])
    }

    pub fn matching(columns: &[(&str, Value)]) -> Result<Vec<R>> {
        read::<R>(columns)
    }

    pub fn insert(row: &R) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_with_local(
            TableOp::insert_unique(row)?,
            LocalWrite::put(row)?.as_slice(),
        )
    }

    pub fn upsert(row: &R) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_with_local(TableOp::upsert(row)?, LocalWrite::put(row)?.as_slice())
    }

    pub fn update(row: &R) -> Result<WriteOutcome> {
        write_with_local(TableOp::update(row)?, LocalWrite::put(row)?.as_slice())
    }

    pub fn compare_delete(row: &R) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_with_local(
            TableOp::compare_delete(row)?,
            LocalWrite::remove::<R>(row.key()?).as_slice(),
        )
    }

    pub fn delete<K: TableKey + ?Sized>(key: &K) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_with_local(
            TableOp::delete::<R, K>(key)?,
            LocalWrite::remove::<R>(key.values()?).as_slice(),
        )
    }

    pub fn prune_expired(before: i64) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_one(op::<R>(RowOp::PruneExpired { before }))
    }

    pub fn sealed_delete<K: TableKey + ?Sized>(key: &K, seal: DeleteSeal) -> Result<WriteOutcome> {
        registered::<R>()?;
        write_with_local(
            TableOp::sealed_delete::<R, K>(key, seal)?,
            LocalWrite::remove::<R>(key.values()?).as_slice(),
        )
    }
}

#[derive(Debug, Default)]
pub struct Batch {
    ops: Vec<TableOp>,
    local: Vec<LocalWrite>,
}

impl Batch {
    pub fn insert<R: TableRow>(&mut self, row: &R) -> Result<()> {
        registered::<R>()?;
        self.ops.push(TableOp::insert_unique(row)?);
        self.local.extend(LocalWrite::put(row)?);
        Ok(())
    }

    pub fn upsert<R: TableRow>(&mut self, row: &R) -> Result<()> {
        registered::<R>()?;
        self.ops.push(TableOp::upsert(row)?);
        self.local.extend(LocalWrite::put(row)?);
        Ok(())
    }

    pub fn update<R: TableRow>(&mut self, row: &R) -> Result<()> {
        self.ops.push(TableOp::update(row)?);
        self.local.extend(LocalWrite::put(row)?);
        Ok(())
    }

    pub fn delete<R: TableRow, K: TableKey + ?Sized>(&mut self, key: &K) -> Result<()> {
        registered::<R>()?;
        self.ops.push(TableOp::delete::<R, K>(key)?);
        self.local.extend(LocalWrite::remove::<R>(key.values()?));
        Ok(())
    }
}

pub fn transaction(build: impl FnOnce(&mut Batch) -> Result<()>) -> Result<Vec<WriteOutcome>> {
    let mut batch = Batch::default();
    build(&mut batch)?;
    if batch.ops.is_empty() {
        return Ok(Vec::new());
    }
    let outcomes = write(batch.ops)?;
    if outcomes
        .iter()
        .all(|outcome| *outcome == WriteOutcome::Applied)
    {
        LocalWrite::store(&batch.local)?;
    }
    Ok(outcomes)
}

#[cfg(any(test, feature = "test-util"))]
pub mod testing {
    use super::{Cell, Consensus, ConsistentTables, Reading, TableOp, Unavailable, WriteOutcome};
    use crate::pool::Db;

    #[derive(Debug)]
    struct Solo(ConsistentTables);

    impl Consensus for Solo {
        fn write(&self, ops: Vec<TableOp>) -> Result<Vec<WriteOutcome>, Unavailable> {
            let applied = Db::process()
                .tx(|conn| {
                    ops.iter().try_for_each(|op| self.0.validate(conn, op))?;
                    Ok(self.0.transact(conn, &ops)?)
                })
                .map_err(|e| Unavailable::new(format!("{e:#}")))?;
            drop(Db::process().read(|conn| {
                self.0.applied(conn, ops.iter().map(|op| op.table.as_str()));
                Ok(())
            }));
            Ok(applied)
        }

        fn sync(&self) -> Result<(), Unavailable> {
            Ok(())
        }

        fn read(&self, _: &str, _: &[(String, Cell)]) -> Result<Reading, Unavailable> {
            Ok(Reading::Local)
        }

        fn leads(&self) -> bool {
            true
        }
    }

    pub fn solo() {
        super::install(std::sync::Arc::new(Solo(ConsistentTables::registered())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{SqlRow, value};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Credential {
        id: String,
        owner: String,
        label: String,
    }

    const CREDENTIALS: ConsistentTable = ConsistentTable {
        table: "credentials",
        key: &["id"],
        columns: &["id", "owner", "label"],
        mutable: &["label"],
        unique: &[],
        local: None,
        on_apply: None,
        verify: None,
        admit: None,
        delete: DeletePolicy::Verified,
        expires: None,
        node_only_read: false,
    };

    inventory::submit! { CREDENTIALS }

    impl TableRow for Credential {
        const TABLE: &'static str = "credentials";
        const KEY: &'static [&'static str] = &["id"];
        const COLUMNS: &'static [&'static str] = &["id", "owner", "label"];
        const WRITTEN: &'static [&'static str] = &["id", "owner", "label"];

        fn key(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![value(&self.id)?])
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

    fn credential(owner: &str, label: &str) -> Credential {
        Credential {
            id: "cred".to_owned(),
            owner: owner.to_owned(),
            label: label.to_owned(),
        }
    }

    #[test]
    fn typed_ops_apply_with_their_conditions() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE credentials (id TEXT PRIMARY KEY, owner TEXT NOT NULL, label TEXT NOT NULL)",
        )?;
        let tables = ConsistentTables::default().with(&CREDENTIALS);
        let apply = |op: TableOp| tables.apply(&conn, &op);
        let first = credential("ann", "laptop");
        assert_eq!(
            apply(TableOp::insert_unique(&first)?)?,
            WriteOutcome::Applied
        );
        assert_eq!(
            apply(TableOp::insert_unique(&credential("bob", "phone"))?)?,
            WriteOutcome::Conflict
        );
        let relabeled = credential("mallory", "work");
        let update = TableOp::update(&relabeled)?;
        assert!(matches!(&update.op, RowOp::Update { set, .. } if set.len() == 1));
        assert_eq!(apply(update)?, WriteOutcome::Applied);
        let key = RowKey::of::<Credential, _>(&"cred")?;
        assert_eq!(
            ConsistentTables::get::<Credential>(&conn, &key)?,
            Some(credential("ann", "work"))
        );
        let immutable = op::<Credential>(RowOp::Update {
            key: vec![Cell::Text("cred".to_owned())],
            set: BTreeMap::from([("owner".to_owned(), Cell::Text("bob".to_owned()))]),
        });
        assert_eq!(apply(immutable)?, WriteOutcome::Rejected);
        assert_eq!(
            apply(TableOp::compare_delete(&first)?)?,
            WriteOutcome::Conflict
        );
        assert_eq!(
            apply(TableOp::compare_delete(&credential("ann", "work"))?)?,
            WriteOutcome::Applied
        );
        assert_eq!(
            apply(TableOp::delete::<Credential, _>(&"cred")?)?,
            WriteOutcome::Missing
        );
        assert_eq!(tables.read(&conn, &key)?, None);
        let unknown = TableOp {
            table: "absent".to_owned(),
            op: RowOp::Delete {
                key: vec![Cell::Null],
            },
        };
        assert_eq!(apply(unknown)?, WriteOutcome::Rejected);
        Ok(())
    }

    #[test]
    fn a_consistent_write_inside_a_local_transaction_is_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::with_thread_db_path(&dir.path().join("orca.db"), || {
            let refused = Db::process()
                .tx(|_| Consistent::<Credential>::insert(&credential("ann", "laptop")).map(drop));
            assert!(refused.is_err_and(|e| e.to_string().contains("inside a local transaction")));
            Ok(())
        })
    }

    fn credentials() -> Result<(Connection, ConsistentTables)> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE credentials (id TEXT PRIMARY KEY, owner TEXT NOT NULL, label TEXT NOT NULL)",
        )?;
        Ok((conn, ConsistentTables::default().with(&CREDENTIALS)))
    }

    const POLICIES: [ConsistentTable; 3] = [
        ConsistentTable {
            verify: Some(kept),
            ..CREDENTIALS
        },
        ConsistentTable {
            delete: DeletePolicy::AppendOnly,
            ..CREDENTIALS
        },
        ConsistentTable {
            delete: DeletePolicy::SealedTombstone,
            ..CREDENTIALS
        },
    ];

    fn kept(_: &Connection, _: Option<&[Value]>, row: Option<&[Value]>) -> bool {
        row.is_some()
    }

    #[test]
    fn each_delete_policy_guards_its_deletes() -> Result<()> {
        let (conn, _) = credentials()?;
        conn.execute_batch(TOMBSTONES)?;
        let cred = credential("ann", "laptop");
        let policies: &'static [ConsistentTable; 3] = &POLICIES;
        for table in policies {
            let delete = table.delete;
            let tables = ConsistentTables::default().with(table);
            conn.execute_batch("DELETE FROM credentials")?;
            tables.apply(&conn, &TableOp::insert_unique(&cred)?)?;
            for op in [
                TableOp::delete::<Credential, _>(&"cred")?,
                TableOp::compare_delete(&cred)?,
            ] {
                assert_eq!(
                    tables.apply(&conn, &op)?,
                    WriteOutcome::Rejected,
                    "{delete:?}"
                );
            }
            let key = RowKey::of::<Credential, _>(&"cred")?;
            assert!(tables.read(&conn, &key)?.is_some());
        }
        Ok(())
    }

    #[test]
    fn a_refused_op_rolls_back_its_whole_transaction() -> Result<()> {
        let (conn, tables) = credentials()?;
        let first = credential("ann", "laptop");
        tables.transact(&conn, &[TableOp::insert_unique(&first)?])?;
        let mut other = credential("bob", "phone");
        other.id = "other".to_owned();
        let outcomes = tables.transact(
            &conn,
            &[
                TableOp::insert_unique(&other)?,
                TableOp::insert_unique(&first)?,
            ],
        )?;
        assert_eq!(outcomes, [WriteOutcome::Applied, WriteOutcome::Conflict]);
        let key = RowKey::of::<Credential, _>(&"other")?;
        assert_eq!(tables.read(&conn, &key)?, None);
        Ok(())
    }

    #[test]
    fn local_rows_import_once_keyed_by_primary_key() -> Result<()> {
        let (conn, tables) = credentials()?;
        conn.execute_batch(IMPORTED)?;
        conn.execute_batch(TOMBSTONES)?;
        conn.execute_batch("INSERT INTO credentials VALUES ('cred', 'ann', 'laptop')")?;
        let import = tables.import(&conn)?;
        assert_eq!(import.len(), 1);
        tables.apply(&conn, &TableOp::update(&credential("ann", "work"))?)?;
        assert_eq!(tables.transact(&conn, &import)?, [WriteOutcome::Applied]);
        assert_eq!(tables.transact(&conn, &import)?, [WriteOutcome::Missing]);
        assert!(tables.import(&conn)?.is_empty());
        let key = RowKey::of::<Credential, _>(&"cred")?;
        assert_eq!(
            ConsistentTables::get::<Credential>(&conn, &key)?,
            Some(credential("ann", "work"))
        );
        Ok(())
    }

    #[test]
    fn an_upsert_never_changes_an_immutable_column() -> Result<()> {
        let (conn, tables) = credentials()?;
        tables.apply(
            &conn,
            &TableOp::insert_unique(&credential("ann", "laptop"))?,
        )?;
        assert_eq!(
            tables.transact(&conn, &[TableOp::upsert(&credential("mallory", "laptop"))?])?,
            [WriteOutcome::Rejected]
        );
        assert_eq!(
            tables.transact(&conn, &[TableOp::upsert(&credential("ann", "work"))?])?,
            [WriteOutcome::Applied]
        );
        let key = RowKey::of::<Credential, _>(&"cred")?;
        assert_eq!(
            ConsistentTables::get::<Credential>(&conn, &key)?,
            Some(credential("ann", "work"))
        );
        Ok(())
    }

    #[test]
    fn validation_refuses_what_the_table_cannot_hold() -> Result<()> {
        let (conn, tables) = credentials()?;
        conn.execute_batch(IMPORTED)?;
        let text = |text: &str| Cell::Text(text.to_owned());
        let owned_by = |owner: Cell| vec![text("cred"), owner, text("laptop")];
        let upsert = |row: Vec<Cell>| op::<Credential>(RowOp::Upsert { row });
        tables.validate(&conn, &upsert(owned_by(text("ann"))))?;
        assert!(
            tables
                .validate(&conn, &upsert(owned_by(Cell::Null)))
                .is_err()
        );
        assert!(
            tables
                .validate(&conn, &upsert(owned_by(Cell::Blob(vec![1]))))
                .is_err()
        );
        assert!(tables.validate(&conn, &upsert(vec![text("cred")])).is_err());
        let import = op::<Credential>(RowOp::Import {
            rows: vec![owned_by(Cell::Null)],
        });
        assert!(tables.validate(&conn, &import).is_err());
        assert_eq!(tables.transact(&conn, &[import])?, [WriteOutcome::Conflict]);
        Ok(())
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Mount {
        host: String,
        name: String,
        path: String,
        mounted: bool,
    }

    const MOUNTS: ConsistentTable = ConsistentTable {
        table: "mounts",
        key: &["host", "name"],
        columns: &["host", "name", "path"],
        mutable: &["path"],
        unique: &[&["host", "path"]],
        local: Some(LocalColumns {
            table: "mount_state",
            columns: &["mounted"],
        }),
        ..CREDENTIALS
    };

    inventory::submit! { MOUNTS }

    impl TableRow for Mount {
        const TABLE: &'static str = "mounts";
        const KEY: &'static [&'static str] = &["host", "name"];
        const COLUMNS: &'static [&'static str] = &["host", "name", "path", "mounted"];
        const WRITTEN: &'static [&'static str] = &["host", "name", "path", "mounted"];

        fn key(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![value(&self.host)?, value(&self.name)?])
        }

        fn written(&self) -> rusqlite::Result<Vec<Value>> {
            Ok(vec![
                value(&self.host)?,
                value(&self.name)?,
                value(&self.path)?,
                value(&self.mounted)?,
            ])
        }

        fn read(row: &SqlRow<'_>) -> rusqlite::Result<Self> {
            Ok(Self {
                host: row.get("host")?,
                name: row.get("name")?,
                path: row.get("path")?,
                mounted: row.get::<_, Option<bool>>("mounted")?.unwrap_or_default(),
            })
        }
    }

    fn mount(host: &str, name: &str, path: &str) -> Mount {
        Mount {
            host: host.to_owned(),
            name: name.to_owned(),
            path: path.to_owned(),
            mounted: false,
        }
    }

    fn mounts() -> Result<(Connection, ConsistentTables)> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE mounts (host TEXT NOT NULL, name TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (host, name));
             CREATE TABLE mount_state (host TEXT NOT NULL, name TEXT NOT NULL, mounted INTEGER NOT NULL, PRIMARY KEY (host, name));",
        )?;
        Ok((conn, ConsistentTables::default().with(&MOUNTS)))
    }

    #[test]
    fn a_composite_key_addresses_one_row_and_unique_columns_conflict() -> Result<()> {
        let (conn, tables) = mounts()?;
        let apply = |op: TableOp| tables.apply(&conn, &op);
        assert_eq!(
            apply(TableOp::insert_unique(&mount("a", "media", "/mnt/media"))?)?,
            WriteOutcome::Applied
        );
        assert_eq!(
            apply(TableOp::insert_unique(&mount("b", "media", "/mnt/media"))?)?,
            WriteOutcome::Applied
        );
        assert_eq!(
            apply(TableOp::insert_unique(&mount("a", "media", "/mnt/other"))?)?,
            WriteOutcome::Conflict
        );
        assert_eq!(
            apply(TableOp::upsert(&mount("a", "backup", "/mnt/media"))?)?,
            WriteOutcome::Conflict
        );
        assert_eq!(
            apply(TableOp::update(&mount("a", "media", "/mnt/moved"))?)?,
            WriteOutcome::Applied
        );
        let key = RowKey::of::<Mount, _>(&("a", "media"))?;
        assert_eq!(key.key.len(), 2);
        assert_eq!(
            ConsistentTables::get::<Mount>(&conn, &key)?,
            Some(mount("a", "media", "/mnt/moved"))
        );
        assert_eq!(
            apply(TableOp::delete::<Mount, _>(&("a", "media"))?)?,
            WriteOutcome::Applied
        );
        assert_eq!(tables.read(&conn, &key)?, None);
        let other = RowKey::of::<Mount, _>(&("b", "media"))?;
        assert!(tables.read(&conn, &other)?.is_some());
        assert!(
            tables
                .validate(&conn, &TableOp::delete::<Mount, _>(&"a")?)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn local_columns_stay_out_of_the_replicated_row_and_join_back_on_read() -> Result<()> {
        let (conn, tables) = mounts()?;
        let mut up = mount("a", "media", "/mnt/media");
        up.mounted = true;
        let insert = TableOp::insert_unique(&up)?;
        assert!(matches!(&insert.op, RowOp::InsertUnique { row } if row.len() == 3));
        registered::<Mount>()?;
        assert_eq!(tables.apply(&conn, &insert)?, WriteOutcome::Applied);
        let key = RowKey::of::<Mount, _>(&("a", "media"))?;
        assert_eq!(
            ConsistentTables::get::<Mount>(&conn, &key)?,
            Some(mount("a", "media", "/mnt/media"))
        );
        let local = LocalWrite::put(&up)?.ok_or_else(|| anyhow::anyhow!("no local write"))?;
        local.run(&conn)?;
        assert_eq!(
            ConsistentTables::get::<Mount>(&conn, &key)?,
            Some(up.clone())
        );
        assert_eq!(
            joined_matching::<Mount>(&conn, &[("mounted", Value::Integer(1))])?,
            [up.clone()]
        );
        let replicated = tables.read(&conn, &key)?.unwrap_or_default();
        let local_columns = MOUNTS
            .local
            .ok_or_else(|| anyhow::anyhow!("mounts keep no local columns"))?;
        let joined = with_local::<Mount>(&conn, local_columns, &replicated)?;
        assert_eq!(row_of::<Mount>(&conn, &joined)?, up);
        let removed = LocalWrite::remove::<Mount>(up.key()?)
            .ok_or_else(|| anyhow::anyhow!("no local delete"))?;
        assert_eq!(removed.run(&conn)?, 1);
        Ok(())
    }
}
