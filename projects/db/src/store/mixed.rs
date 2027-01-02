use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::OnceLock;

use rusqlite::types::Value;

use super::cache::rehydrate;
use super::{
    Batch, KeyValues, Persistent, Store, StoreError, StoreKind, StoreResult, StoreScope, Stored,
    Tier, WriteMode, carried, consistent, returned, settled, valid,
};
use crate::table::{TableKey, Tx, reading};

#[orca::object(no_schema, partial_eq, verbatim)]
enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Bytes(Vec<u8>),
}

impl From<&Value> for Cell {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Integer(i) => Self::Int(*i),
            Value::Real(f) => Self::Real(*f),
            Value::Text(t) => Self::Text(t.clone()),
            Value::Blob(b) => Self::Bytes(b.clone()),
        }
    }
}

impl From<Cell> for Value {
    fn from(cell: Cell) -> Self {
        match cell {
            Cell::Null => Self::Null,
            Cell::Int(i) => Self::Integer(i),
            Cell::Real(f) => Self::Real(f),
            Cell::Text(t) => Self::Text(t),
            Cell::Bytes(b) => Self::Blob(b),
        }
    }
}

fn cells(values: &[Value]) -> Vec<Cell> {
    values.iter().map(Cell::from).collect()
}

fn values(cells: Vec<Cell>) -> Vec<Value> {
    cells.into_iter().map(Value::from).collect()
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

#[orca::object(no_schema, verbatim, no_clone)]
struct Expect {
    table: String,
    key_cols: Vec<String>,
    key: Vec<Cell>,
    columns: Vec<String>,
    row: Option<Vec<Cell>>,
}

#[orca::object(no_schema, verbatim, no_clone)]
enum OutboxOp {
    Save(Vec<Cell>),
    Delete(Vec<Cell>),
}

#[orca::object(no_schema, verbatim, no_clone)]
struct Write {
    table: String,
    key_cols: Vec<String>,
    columns: Vec<String>,
    op: OutboxOp,
}

#[orca::object(no_schema, verbatim, no_clone)]
struct OutboxEntry {
    expects: Vec<Expect>,
    writes: Vec<Write>,
}

type Local = (fn(&StoreScope<'_>, &[Value]) -> StoreResult<()>, Vec<Value>);
type Memory = (fn(&[Value]) -> StoreResult<()>, Vec<Value>);

fn save_local<U: Stored>(scope: &StoreScope<'_>, row: &[Value]) -> StoreResult<()> {
    scope.save(&rehydrate::<U>(row)?)
}

fn delete_local<U: Stored>(scope: &StoreScope<'_>, key: &[Value]) -> StoreResult<()> {
    scope.delete::<U, KeyValues>(&KeyValues(key.to_vec()))?;
    Ok(())
}

fn save_memory<U: Stored>(row: &[Value]) -> StoreResult<()> {
    Store::<U>::put(&rehydrate::<U>(row)?)
}

fn delete_memory<U: Stored>(key: &[Value]) -> StoreResult<()> {
    Store::<U>::delete(&KeyValues(key.to_vec()))?;
    Ok(())
}

pub struct Mixed<'a> {
    tx: Tx<'a>,
    staged: RefCell<Batch>,
    expects: RefCell<Vec<Expect>>,
    writes: RefCell<Vec<Write>>,
    local: RefCell<Vec<Local>>,
    memory: RefCell<Vec<Memory>>,
}

impl std::fmt::Debug for Mixed<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mixed").finish_non_exhaustive()
    }
}

impl Mixed<'_> {
    const fn replicated(&self) -> StoreScope<'_> {
        StoreScope::new(self.tx, WriteMode::Replicated(&self.staged))
    }

    pub fn get<U: Stored, K: TableKey + ?Sized>(&self, key: &K) -> StoreResult<Option<U>> {
        match U::Tier::KIND {
            StoreKind::Replicated => self.replicated().get::<U, K>(key),
            StoreKind::Persistent => StoreScope::new(self.tx, WriteMode::Local).get::<U, K>(key),
            StoreKind::Ephemeral | StoreKind::Cache => Store::<U>::get(key),
        }
    }

    fn expect<U: Stored>(&self, key: &[Value], row: Option<&[Value]>) {
        self.expects.borrow_mut().push(Expect {
            table: U::TABLE.to_owned(),
            key_cols: names(U::KEY),
            key: cells(key),
            columns: names(U::WRITTEN),
            row: row.map(cells),
        });
    }

    fn write<U: Stored>(&self, op: OutboxOp) {
        self.writes.borrow_mut().push(Write {
            table: U::TABLE.to_owned(),
            key_cols: names(U::KEY),
            columns: names(U::WRITTEN),
            op,
        });
    }

    pub fn save<U: Stored>(&self, row: &U) -> StoreResult<()> {
        valid(row)?;
        let written = row.written()?;
        match U::Tier::KIND {
            StoreKind::Replicated => {
                self.replicated().save(row)?;
                self.expect::<U>(&row.key()?, Some(&written));
            }
            StoreKind::Persistent => {
                self.write::<U>(OutboxOp::Save(cells(&written)));
                self.local.borrow_mut().push((save_local::<U>, written));
            }
            StoreKind::Ephemeral | StoreKind::Cache => {
                self.memory.borrow_mut().push((save_memory::<U>, written));
            }
        }
        Ok(())
    }

    pub fn create<U: Stored>(&self, row: &U) -> StoreResult<()> {
        if U::Tier::KIND == StoreKind::Replicated {
            valid(row)?;
            self.replicated().create(row)?;
            self.expect::<U>(&row.key()?, Some(&row.written()?));
            return Ok(());
        }
        if self.get::<U, KeyValues>(&KeyValues(row.key()?))?.is_some() {
            return Err(StoreError::Conflict);
        }
        self.save(row)
    }

    pub fn delete<U: Stored, K: TableKey + ?Sized>(&self, key: &K) -> StoreResult<bool> {
        let key = key.values()?;
        match U::Tier::KIND {
            StoreKind::Replicated => {
                let deleted = self
                    .replicated()
                    .delete::<U, KeyValues>(&KeyValues(key.clone()))?;
                if deleted {
                    self.expect::<U>(&key, None);
                }
                Ok(deleted)
            }
            StoreKind::Persistent => {
                let present = self.get::<U, KeyValues>(&KeyValues(key.clone()))?.is_some();
                self.write::<U>(OutboxOp::Delete(cells(&key)));
                self.local.borrow_mut().push((delete_local::<U>, key));
                Ok(present)
            }
            StoreKind::Ephemeral | StoreKind::Cache => {
                let present = Store::<U>::get(&KeyValues(key.clone()))?.is_some();
                self.memory.borrow_mut().push((delete_memory::<U>, key));
                Ok(present)
            }
        }
    }
}

struct Parts {
    staged: Batch,
    expects: Vec<Expect>,
    writes: Vec<Write>,
    local: Vec<Local>,
    memory: Vec<Memory>,
}

impl Parts {
    fn commit(self) -> StoreResult<()> {
        let Self {
            staged,
            expects,
            writes,
            local,
            memory,
        } = self;
        let replicated = !expects.is_empty();
        let pending = if writes.is_empty() || !replicated {
            None
        } else {
            outbox_write(&OutboxEntry { expects, writes })?
        };
        if replicated {
            let outcome = consistent::transaction(|batch| {
                *batch = staged;
                Ok(())
            })
            .map_err(StoreError::from)
            .and_then(|outcomes| settled(&outcomes));
            if let Err(e) = outcome {
                if let Some(path) = &pending {
                    drop(std::fs::remove_file(path));
                }
                return Err(e);
            }
        }
        if !local.is_empty() {
            Persistent::atomically(|scope| {
                for (apply, row) in &local {
                    apply(scope, row)?;
                }
                Ok(())
            })?;
        }
        if let Some(path) = &pending {
            drop(std::fs::remove_file(path));
        }
        for (apply, row) in &memory {
            apply(row)?;
        }
        Ok(())
    }
}

pub fn atomically<X>(f: impl FnOnce(&Mixed<'_>) -> StoreResult<X>) -> StoreResult<X> {
    let slot = RefCell::new(None);
    let result = reading(|tx| {
        let mixed = Mixed {
            tx,
            staged: RefCell::new(Batch::default()),
            expects: RefCell::new(Vec::new()),
            writes: RefCell::new(Vec::new()),
            local: RefCell::new(Vec::new()),
            memory: RefCell::new(Vec::new()),
        };
        let out = carried(&slot, f(&mixed))?;
        Ok((
            out,
            Parts {
                staged: mixed.staged.into_inner(),
                expects: mixed.expects.into_inner(),
                writes: mixed.writes.into_inner(),
                local: mixed.local.into_inner(),
                memory: mixed.memory.into_inner(),
            },
        ))
    });
    let (out, parts) = returned(slot, result)?;
    parts.commit()?;
    Ok(out)
}

static OUTBOX: OnceLock<PathBuf> = OnceLock::new();

pub fn use_outbox(dir: impl Into<PathBuf>) -> StoreResult<()> {
    let dir = dir.into();
    std::fs::create_dir_all(&dir).map_err(|e| StoreError::Failed(e.into()))?;
    drop(OUTBOX.set(dir));
    Ok(())
}

fn outbox_write(entry: &OutboxEntry) -> StoreResult<Option<PathBuf>> {
    let Some(dir) = OUTBOX.get() else {
        return Ok(None);
    };
    let name = crate::random::hex::<16>()?;
    let temp = dir.join(format!("{name}.tmp"));
    let path = dir.join(format!("{name}.json"));
    let body = serde_json::to_vec(entry).map_err(|e| StoreError::Failed(e.into()))?;
    std::fs::write(&temp, body).map_err(|e| StoreError::Failed(e.into()))?;
    std::fs::rename(&temp, &path).map_err(|e| StoreError::Failed(e.into()))?;
    Ok(Some(path))
}

fn landed(conn: &rusqlite::Connection, expect: &Expect) -> StoreResult<bool> {
    let clause = expect
        .key_cols
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{c} IS ?{}", i + 1))
        .collect::<Vec<_>>()
        .join(" AND ");
    let sql = format!(
        "SELECT {} FROM {} WHERE {clause}",
        expect.columns.join(", "),
        expect.table
    );
    let key = values(expect.key.clone());
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(&key))?;
    let found = match rows.next()? {
        Some(row) => {
            let mut got = Vec::with_capacity(expect.columns.len());
            for i in 0..expect.columns.len() {
                got.push(Cell::from(&row.get::<_, Value>(i)?));
            }
            Some(got)
        }
        None => None,
    };
    Ok(found == expect.row)
}

fn apply(conn: &rusqlite::Connection, write: Write) -> StoreResult<()> {
    let keyed = |offset: usize| {
        write
            .key_cols
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c} IS ?{}", i + 1 + offset))
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    match write.op {
        OutboxOp::Save(row) => {
            let marks = (1..=write.columns.len())
                .map(|i| format!("?{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            let set = write
                .columns
                .iter()
                .filter(|c| !write.key_cols.contains(c))
                .map(|c| format!("{c} = excluded.{c}"))
                .collect::<Vec<_>>();
            let conflict = if set.is_empty() {
                "DO NOTHING".to_owned()
            } else {
                format!("DO UPDATE SET {}", set.join(", "))
            };
            let sql = format!(
                "INSERT INTO {} ({}) VALUES ({marks}) ON CONFLICT ({}) {conflict}",
                write.table,
                write.columns.join(", "),
                write.key_cols.join(", ")
            );
            conn.execute(&sql, rusqlite::params_from_iter(values(row)))?;
        }
        OutboxOp::Delete(key) => {
            let sql = format!("DELETE FROM {} WHERE {}", write.table, keyed(0));
            conn.execute(&sql, rusqlite::params_from_iter(values(key)))?;
        }
    }
    Ok(())
}

pub fn replay_outbox() -> StoreResult<usize> {
    let Some(dir) = OUTBOX.get() else {
        return Ok(0);
    };
    let mut replayed = 0;
    let entries = std::fs::read_dir(dir).map_err(|e| StoreError::Failed(e.into()))?;
    for entry in entries {
        let path = entry.map_err(|e| StoreError::Failed(e.into()))?.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            drop(std::fs::remove_file(&path));
            continue;
        }
        let body = std::fs::read(&path).map_err(|e| StoreError::Failed(e.into()))?;
        let entry: OutboxEntry =
            serde_json::from_slice(&body).map_err(|e| StoreError::Failed(e.into()))?;
        let committed = crate::table::in_transaction(|tx| {
            let conn = tx.conn();
            for expect in &entry.expects {
                if !landed(conn, expect).map_err(|e| anyhow::anyhow!("{e}"))? {
                    return Ok(false);
                }
            }
            for write in entry.writes {
                apply(conn, write).map_err(|e| anyhow::anyhow!("{e}"))?;
            }
            Ok(true)
        })?;
        if committed {
            replayed += 1;
        }
        drop(std::fs::remove_file(&path));
    }
    Ok(replayed)
}
