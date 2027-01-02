use std::cell::RefCell;
use std::collections::HashSet;
use std::marker::PhantomData;
use std::sync::OnceLock;

use contract::api::SortDir;
use contract::paging::Page;
use contract::resource::{ChangeFeed, ColumnMatch, ColumnValue, Query, Resource, SortColumn};
use parking_lot::Mutex;
use rusqlite::types::Value;
use rusqlite::{Connection, ErrorCode, ToSql};

use crate::consistent::{self, Batch, WriteOutcome};
use crate::schema::DeclaredTable;
use crate::table::{Changeable, ColumnName, Columns, Listing, TableKey, TableRow, Tx, reading};

pub use crate::table::relations::References;

pub mod blob;
mod cache;
mod mixed;
pub mod quota;
mod record;
pub mod secret;

pub use blob::{BlobRef, Blobs};
pub use mixed::{Mixed, atomically, replay_outbox, use_outbox};
pub use quota::{Pressure, Quota, QuotaUsage, pressure, set_budget, usage};
pub use record::StoredRecord;
pub use secret::Sealed;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("not found")]
    NotFound,
    #[error("conflicts with a stored row")]
    Conflict,
    #[error("rejected: {0}")]
    Rejected(String),
    #[error("the store is unavailable: {0}")]
    Unavailable(String),
    #[error(transparent)]
    Failed(anyhow::Error),
}

pub type StoreResult<T> = Result<T, StoreError>;

impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self {
        if let Some(unavailable) = e.downcast_ref::<consistent::Unavailable>() {
            return Self::Unavailable(unavailable.reason.clone());
        }
        if let Some(rusqlite::Error::SqliteFailure(failure, _)) =
            e.downcast_ref::<rusqlite::Error>()
            && failure.code == ErrorCode::ConstraintViolation
        {
            return Self::Conflict;
        }
        Self::Failed(e)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreKind {
    Persistent,
    Ephemeral,
    Cache,
    Replicated,
}

pub trait Tier: 'static {
    const KIND: StoreKind;

    #[doc(hidden)]
    fn reading<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X>;

    #[doc(hidden)]
    fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X>;
}

#[derive(Debug, Clone, Copy)]
pub enum Persistent {}

#[derive(Debug, Clone, Copy)]
pub enum Ephemeral {}

#[derive(Debug, Clone, Copy)]
pub enum Replicated {}

#[derive(Debug, Clone, Copy)]
pub enum Cache {}

pub trait Stored: TableRow + Columns + Changeable + DeclaredTable {
    type Tier: Tier;
    const TABLES: &'static [&'static str];
    const SEARCH: &'static [&'static str] = &[];
    const CAP: usize = 0;
    const QUOTA: Quota = Quota::rows(Self::CAP);
    const CACHED: bool = false;

    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

fn valid<U: Stored>(row: &U) -> StoreResult<()> {
    row.validate().map_err(StoreError::Rejected)
}

pub trait Invariants: Stored {
    fn admit(&self, _view: &View<'_>) -> Result<(), String> {
        Ok(())
    }

    #[must_use]
    fn verify(_view: &View<'_>, _before: Option<&Self>, _after: Option<&Self>) -> bool {
        true
    }

    fn on_apply(_view: &View<'_>) {}
}

fn carried<X>(slot: &RefCell<Option<StoreError>>, result: StoreResult<X>) -> anyhow::Result<X> {
    result.map_err(|e| {
        let message = anyhow::anyhow!("{e}");
        *slot.borrow_mut() = Some(e);
        message
    })
}

fn returned<X>(slot: RefCell<Option<StoreError>>, result: anyhow::Result<X>) -> StoreResult<X> {
    result.map_err(|e| slot.into_inner().unwrap_or_else(|| e.into()))
}

fn announce(touched: &RefCell<Vec<&'static str>>) {
    let mut touched = touched.take();
    touched.sort_unstable();
    touched.dedup();
    for table in touched {
        crate::changes::announce(table);
    }
}

impl Tier for Persistent {
    const KIND: StoreKind = StoreKind::Persistent;

    fn reading<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        let slot = RefCell::new(None);
        let result = reading(|tx| carried(&slot, f(&StoreScope::new(tx, WriteMode::Local))));
        returned(slot, result)
    }

    fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        let slot = RefCell::new(None);
        let touched = RefCell::new(Vec::new());
        let result = crate::table::in_transaction(|tx| {
            let scope = StoreScope::new(tx, WriteMode::Local);
            let out = carried(&slot, f(&scope))?;
            touched.replace(scope.touched.take());
            Ok(out)
        });
        let out = returned(slot, result)?;
        announce(&touched);
        Ok(out)
    }
}

#[derive(Debug)]
struct Memory {
    conn: Connection,
    created: HashSet<&'static str>,
}

fn memory() -> StoreResult<&'static Mutex<Memory>> {
    static MEMORY: OnceLock<Mutex<Memory>> = OnceLock::new();
    if let Some(memory) = MEMORY.get() {
        return Ok(memory);
    }
    let conn = Connection::open_in_memory()?;
    Ok(MEMORY.get_or_init(|| {
        Mutex::new(Memory {
            conn,
            created: HashSet::new(),
        })
    }))
}

fn on_memory<X>(atomic: bool, f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
    in_memory(&mut memory()?.lock(), atomic, f)
}

fn in_memory<X>(
    memory: &mut Memory,
    atomic: bool,
    f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>,
) -> StoreResult<X> {
    let Memory { conn, created } = memory;
    quota::evict_in_memory(conn, quota::due());
    let scope = StoreScope::new(Tx::on(conn), WriteMode::Ephemeral(RefCell::new(created)));
    if !atomic {
        return f(&scope);
    }
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match f(&scope) {
        Ok(out) => {
            conn.execute_batch("COMMIT")?;
            announce(&scope.touched);
            let charges = scope.charges.take();
            drop(scope);
            quota::settle(conn, charges);
            Ok(out)
        }
        Err(e) => {
            conn.execute_batch("ROLLBACK")?;
            Err(e)
        }
    }
}

impl Tier for Cache {
    const KIND: StoreKind = StoreKind::Cache;

    fn reading<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        on_memory(false, f)
    }

    fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        on_memory(true, f)
    }
}

impl Tier for Ephemeral {
    const KIND: StoreKind = StoreKind::Ephemeral;

    fn reading<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        on_memory(false, f)
    }

    fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        on_memory(true, f)
    }
}

fn settled(outcomes: &[WriteOutcome]) -> StoreResult<()> {
    for outcome in outcomes {
        match outcome {
            WriteOutcome::Applied => {}
            WriteOutcome::Conflict => return Err(StoreError::Conflict),
            WriteOutcome::Missing => return Err(StoreError::NotFound),
            WriteOutcome::Rejected => {
                return Err(StoreError::Rejected(
                    "the replicated table refused this write".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

impl Replicated {
    fn within<X>(
        staged: &RefCell<Batch>,
        f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>,
    ) -> StoreResult<X> {
        let slot = RefCell::new(None);
        let result = reading(|tx| {
            carried(
                &slot,
                f(&StoreScope::new(tx, WriteMode::Replicated(staged))),
            )
        });
        returned(slot, result)
    }
}

impl Tier for Replicated {
    const KIND: StoreKind = StoreKind::Replicated;

    fn reading<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        Self::within(&RefCell::new(Batch::default()), f)
    }

    fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        let staged = RefCell::new(Batch::default());
        let out = Self::within(&staged, f)?;
        let staged = staged.into_inner();
        settled(&consistent::transaction(|batch| {
            *batch = staged;
            Ok(())
        })?)?;
        Ok(out)
    }
}

enum WriteMode<'a> {
    Local,
    Ephemeral(RefCell<&'a mut HashSet<&'static str>>),
    Replicated(&'a RefCell<Batch>),
}

pub struct StoreScope<'a> {
    tx: Tx<'a>,
    mode: WriteMode<'a>,
    touched: RefCell<Vec<&'static str>>,
    charges: RefCell<Vec<quota::Charge>>,
}

impl std::fmt::Debug for StoreScope<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreScope").finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct KeyValues(Vec<Value>);

impl TableKey for KeyValues {
    fn values(&self) -> rusqlite::Result<Vec<Value>> {
        Ok(self.0.clone())
    }
}

fn merged<U: Stored>(tx: Tx<'_>, row: &U, changes: &U::Changes) -> StoreResult<U> {
    let assigned = U::changed(changes)?;
    let mut values = row.written()?;
    for (column, value) in assigned {
        let at = U::WRITTEN
            .iter()
            .position(|written| *written == column)
            .ok_or_else(|| StoreError::Rejected(format!("`{column}` is not written")))?;
        if let Some(slot) = values.get_mut(at) {
            *slot = value;
        }
    }
    Ok(consistent::row_of::<U>(tx.conn(), &values)?)
}

impl<'a> StoreScope<'a> {
    const fn new(tx: Tx<'a>, mode: WriteMode<'a>) -> Self {
        Self {
            tx,
            mode,
            touched: RefCell::new(Vec::new()),
            charges: RefCell::new(Vec::new()),
        }
    }

    fn holds<U: Stored>(&self) -> StoreResult<()> {
        let kind = match &self.mode {
            WriteMode::Local => StoreKind::Persistent,
            WriteMode::Ephemeral(created) => {
                let mut created = created.borrow_mut();
                if !created.contains(U::TABLE) {
                    self.tx
                        .conn()
                        .execute_batch(&crate::schema::create_sql(&U::SCHEMA))?;
                    created.insert(U::TABLE);
                }
                if U::Tier::KIND == StoreKind::Cache {
                    StoreKind::Cache
                } else {
                    StoreKind::Ephemeral
                }
            }
            WriteMode::Replicated(_) => StoreKind::Replicated,
        };
        if kind == U::Tier::KIND {
            Ok(())
        } else {
            Err(StoreError::Rejected(format!(
                "`{}` is stored {:?}, not {kind:?}",
                U::TABLE,
                U::Tier::KIND
            )))
        }
    }

    const fn in_memory(&self) -> bool {
        matches!(self.mode, WriteMode::Ephemeral(_))
    }

    fn wrote<U: Stored>(&self, row: &U) -> StoreResult<()> {
        if self.in_memory() {
            self.charges
                .borrow_mut()
                .push(quota::Charge::kept::<U>(row)?);
        }
        self.touched.borrow_mut().push(U::TABLE);
        Ok(())
    }

    fn forgot<U: Stored>(&self, key: Vec<Value>) {
        if self.in_memory() {
            self.charges
                .borrow_mut()
                .push(quota::Charge::dropped::<U>(key));
        }
        self.touched.borrow_mut().push(U::TABLE);
    }

    fn staged(&self) -> Option<std::cell::RefMut<'_, Batch>> {
        match &self.mode {
            WriteMode::Replicated(batch) => Some(batch.borrow_mut()),
            WriteMode::Local | WriteMode::Ephemeral(_) => None,
        }
    }

    pub fn get<U: Stored, K: TableKey + ?Sized>(&self, key: &K) -> StoreResult<Option<U>> {
        self.holds::<U>()?;
        let row = self.tx.get::<U, K>(key)?;
        if self.in_memory() && row.is_some() {
            quota::touch(quota::Space::Memory, U::TABLE, &key.values()?);
        }
        Ok(row)
    }

    pub fn find<U: Stored>(&self, filter: &StoreFilter<U>) -> StoreResult<Vec<U>> {
        self.holds::<U>()?;
        let (clause, values) = filter.clause()?;
        let sql = format!("SELECT {} FROM {}{clause}", U::COLUMNS.join(", "), U::TABLE);
        Ok(self.tx.rows::<U>(&sql, values)?)
    }

    pub fn count<U: Stored>(&self, filter: &StoreFilter<U>) -> StoreResult<usize> {
        self.holds::<U>()?;
        let (clause, values) = filter.clause()?;
        let count: i64 = self
            .tx
            .conn()
            .prepare_cached(&format!("SELECT COUNT(*) FROM {}{clause}", U::TABLE))?
            .query_row(rusqlite::params_from_iter(values), |r| r.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    pub fn list<U: Stored>(&self, list: &List<U>) -> StoreResult<Page<U>> {
        self.holds::<U>()?;
        let (listing, prefixes) = list.listing()?;
        Ok(self.tx.page::<U>(&listing, &prefixes)?)
    }

    pub fn query<U: Stored, Q: Resource<Item = U>>(
        &self,
        query: &Query<Q>,
    ) -> StoreResult<Page<U>> {
        self.holds::<U>()?;
        match Listing::of::<Q>(query) {
            Some(listing) => Ok(self.tx.page::<U>(&listing, &[])?),
            None => Ok(contract::paging::paged::<Q>(self.tx.all::<U>()?, query)?),
        }
    }

    pub fn create<U: Stored>(&self, row: &U) -> StoreResult<()> {
        self.holds::<U>()?;
        valid(row)?;
        if let Some(mut batch) = self.staged() {
            return Ok(batch.insert(row)?);
        }
        if !self.tx.insert_new(row)? {
            return Err(StoreError::Conflict);
        }
        self.wrote(row)
    }

    pub fn save<U: Stored>(&self, row: &U) -> StoreResult<()> {
        self.holds::<U>()?;
        valid(row)?;
        if let Some(mut batch) = self.staged() {
            return Ok(batch.upsert(row)?);
        }
        self.tx.upsert(row)?;
        self.wrote(row)
    }

    pub fn update<U: Stored, K: TableKey + ?Sized>(
        &self,
        key: &K,
        changes: &U::Changes,
    ) -> StoreResult<U> {
        self.holds::<U>()?;
        if let Some(mut batch) = self.staged() {
            let row = self.tx.get::<U, K>(key)?.ok_or(StoreError::NotFound)?;
            let row = merged(self.tx, &row, changes)?;
            valid(&row)?;
            batch.upsert(&row)?;
            return Ok(row);
        }
        let row = self
            .tx
            .update_returning::<U, K>(key, changes)?
            .ok_or(StoreError::NotFound)?;
        valid(&row)?;
        self.wrote(&row)?;
        Ok(row)
    }

    pub fn delete<U: Stored, K: TableKey + ?Sized>(&self, key: &K) -> StoreResult<bool> {
        self.holds::<U>()?;
        if let Some(mut batch) = self.staged() {
            if self.tx.get::<U, K>(key)?.is_none() {
                return Ok(false);
            }
            batch.delete::<U, K>(key)?;
            return Ok(true);
        }
        let deleted = self.tx.delete::<U, K>(key)?;
        if deleted {
            self.forgot::<U>(key.values()?);
        }
        Ok(deleted)
    }

    pub fn delete_where<U: Stored>(&self, filter: &StoreFilter<U>) -> StoreResult<usize> {
        self.holds::<U>()?;
        if self.staged().is_some() {
            let rows = self.find(filter)?;
            let mut batch = self.staged().ok_or(StoreError::NotFound)?;
            for row in &rows {
                batch.delete::<U, KeyValues>(&KeyValues(row.key()?))?;
            }
            return Ok(rows.len());
        }
        let doomed = if self.in_memory() {
            self.find(filter)?
        } else {
            Vec::new()
        };
        let (clause, values) = filter.clause()?;
        let deleted = self
            .tx
            .conn()
            .prepare_cached(&format!("DELETE FROM {}{clause}", U::TABLE))?
            .execute(rusqlite::params_from_iter(values))?;
        for row in &doomed {
            self.forgot::<U>(row.key()?);
        }
        self.touched.borrow_mut().push(U::TABLE);
        Ok(deleted)
    }

    pub fn related<P: Stored, C: Stored + References<P>, K: TableKey + ?Sized>(
        &self,
        key: &K,
    ) -> StoreResult<Vec<C>> {
        self.holds::<P>()?;
        self.holds::<C>()?;
        Ok(self.tx.children::<P, C, K>(key)?)
    }

    pub fn with<P: Stored, C: Stored + References<P>>(
        &self,
        parents: Vec<P>,
    ) -> StoreResult<Vec<(P, Vec<C>)>> {
        self.holds::<P>()?;
        self.holds::<C>()?;
        Ok(self.tx.with::<P, C>(parents)?)
    }
}

#[derive(Debug, Clone)]
enum StoreCond {
    Is(Value),
    Null(bool),
    Prefix(String),
}

#[derive(Debug, Clone)]
pub struct StoreFilter<T> {
    conds: Vec<(&'static str, StoreCond)>,
    invalid: Option<String>,
    of: PhantomData<fn() -> T>,
}

impl<T: Columns> Default for StoreFilter<T> {
    fn default() -> Self {
        Self::all()
    }
}

impl<T: Columns> StoreFilter<T> {
    #[must_use]
    pub const fn all() -> Self {
        Self {
            conds: Vec::new(),
            invalid: None,
            of: PhantomData,
        }
    }

    #[must_use]
    pub fn eq<V: ToSql + ?Sized>(mut self, column: T::Column, wanted: &V) -> Self {
        match crate::table::value(wanted) {
            Ok(value) => self.conds.push((column.name(), StoreCond::Is(value))),
            Err(e) => self.invalid = Some(format!("`{}`: {e}", column.name())),
        }
        self
    }

    #[must_use]
    pub fn missing(mut self, column: T::Column) -> Self {
        self.conds.push((column.name(), StoreCond::Null(true)));
        self
    }

    #[must_use]
    pub fn present(mut self, column: T::Column) -> Self {
        self.conds.push((column.name(), StoreCond::Null(false)));
        self
    }

    #[must_use]
    pub fn starts_with(mut self, column: T::Column, prefix: &str) -> Self {
        self.conds
            .push((column.name(), StoreCond::Prefix(prefix.to_owned())));
        self
    }

    fn valid(&self) -> StoreResult<()> {
        self.invalid
            .as_ref()
            .map_or(Ok(()), |reason| Err(StoreError::Rejected(reason.clone())))
    }

    fn clause(&self) -> StoreResult<(String, Vec<Value>)> {
        self.valid()?;
        let mut values = Vec::new();
        let clauses: Vec<String> = self
            .conds
            .iter()
            .map(|(column, cond)| match cond {
                StoreCond::Is(value) => {
                    values.push(value.clone());
                    format!("{column} IS ?{}", values.len())
                }
                StoreCond::Null(true) => format!("{column} IS NULL"),
                StoreCond::Null(false) => format!("{column} IS NOT NULL"),
                StoreCond::Prefix(prefix) => {
                    values.push(Value::Text(crate::table::glob_prefix(prefix)));
                    format!("{column} GLOB ?{}", values.len())
                }
            })
            .collect();
        let clause = if clauses.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", clauses.join(" AND "))
        };
        Ok((clause, values))
    }
}

const DEFAULT_LIMIT: usize = 100;

type Prefixes = Vec<(&'static str, String)>;

#[derive(Debug, Clone)]
pub struct List<T> {
    filter: StoreFilter<T>,
    search: Option<String>,
    order: Option<(&'static str, SortDir)>,
    cursor: Option<String>,
    limit: usize,
}

impl<T: Stored> List<T> {
    #[must_use]
    pub const fn of(filter: StoreFilter<T>) -> Self {
        Self {
            filter,
            search: None,
            order: None,
            cursor: None,
            limit: DEFAULT_LIMIT,
        }
    }

    #[must_use]
    pub fn search(mut self, needle: &str) -> Self {
        let needle = needle.trim();
        self.search = (!needle.is_empty()).then(|| needle.to_owned());
        self
    }

    #[must_use]
    pub fn sort(mut self, column: T::Column, dir: SortDir) -> Self {
        self.order = Some((column.name(), dir));
        self
    }

    #[must_use]
    pub fn after(mut self, cursor: Option<String>) -> Self {
        self.cursor = cursor;
        self
    }

    #[must_use]
    pub const fn limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    fn listing(&self) -> StoreResult<(Listing, Prefixes)> {
        self.filter.valid()?;
        let mut columns = Vec::new();
        let mut prefixes = Vec::new();
        for (column, cond) in &self.filter.conds {
            match cond {
                StoreCond::Is(value) => {
                    columns.push((*column, ColumnMatch::Equals(matched(value)?)));
                }
                StoreCond::Null(missing) => columns.push((*column, ColumnMatch::Present(!missing))),
                StoreCond::Prefix(prefix) => prefixes.push((*column, prefix.clone())),
            }
        }
        let search = match &self.search {
            Some(_) if T::SEARCH.is_empty() => {
                return Err(StoreError::Rejected(format!(
                    "`{}` declares no searchable field",
                    T::TABLE
                )));
            }
            Some(needle) => Some((T::SEARCH, needle.clone())),
            None => None,
        };
        let (order, dir) = self.order.map_or((None, SortDir::Asc), |(name, dir)| {
            (
                Some(SortColumn {
                    name,
                    folded: false,
                }),
                dir,
            )
        });
        Ok((
            Listing {
                columns,
                search,
                key: order.map(|order| order.name.to_owned()),
                order,
                dir,
                cursor: self.cursor.clone(),
                limit: self.limit,
            },
            prefixes,
        ))
    }
}

fn matched(value: &Value) -> StoreResult<ColumnValue> {
    Ok(match value {
        Value::Null => ColumnValue::Null,
        Value::Integer(i) => ColumnValue::Integer(*i),
        Value::Real(f) => ColumnValue::Real(*f),
        Value::Text(t) => ColumnValue::Text(t.clone()),
        Value::Blob(_) => {
            return Err(StoreError::Rejected(
                "a blob field cannot filter a list".to_owned(),
            ));
        }
    })
}

#[derive(Debug)]
pub struct Store<T>(PhantomData<T>);

impl<T: Stored> Store<T> {
    pub fn atomically<X>(f: impl FnOnce(&StoreScope<'_>) -> StoreResult<X>) -> StoreResult<X> {
        T::Tier::atomically(f)
    }

    pub fn get<K: TableKey + ?Sized>(key: &K) -> StoreResult<Option<T>> {
        if T::CACHED {
            return cache::read_through::<T>(&key.values()?, || Self::fetch(key));
        }
        Self::fetch(key)
    }

    fn fetch<K: TableKey + ?Sized>(key: &K) -> StoreResult<Option<T>> {
        if T::Tier::KIND == StoreKind::Replicated {
            return Ok(consistent::Consistent::<T>::get(key)?);
        }
        T::Tier::reading(|s| s.get::<T, K>(key))
    }

    pub fn require<K: TableKey + ?Sized>(key: &K) -> StoreResult<T> {
        Self::get(key)?.ok_or(StoreError::NotFound)
    }

    pub fn find(filter: &StoreFilter<T>) -> StoreResult<Vec<T>> {
        T::Tier::reading(|s| s.find(filter))
    }

    pub fn all() -> StoreResult<Vec<T>> {
        Self::find(&StoreFilter::all())
    }

    pub fn count(filter: &StoreFilter<T>) -> StoreResult<usize> {
        T::Tier::reading(|s| s.count(filter))
    }

    pub fn list(list: &List<T>) -> StoreResult<Page<T>> {
        T::Tier::reading(|s| s.list(list))
    }

    pub fn query<Q: Resource<Item = T>>(query: &Query<Q>) -> StoreResult<Page<T>> {
        T::Tier::reading(|s| s.query::<T, Q>(query))
    }

    pub fn insert(row: &T) -> StoreResult<()> {
        T::Tier::atomically(|s| s.create(row))
    }

    pub fn put(row: &T) -> StoreResult<()> {
        T::Tier::atomically(|s| s.save(row))
    }

    pub fn update<K: TableKey + ?Sized>(key: &K, changes: &T::Changes) -> StoreResult<T> {
        T::Tier::atomically(|s| s.update::<T, K>(key, changes))
    }

    pub fn delete<K: TableKey + ?Sized>(key: &K) -> StoreResult<bool> {
        T::Tier::atomically(|s| s.delete::<T, K>(key))
    }

    pub fn delete_where(filter: &StoreFilter<T>) -> StoreResult<usize> {
        T::Tier::atomically(|s| s.delete_where(filter))
    }

    pub fn related<C: Stored + References<T>, K: TableKey + ?Sized>(
        key: &K,
    ) -> StoreResult<Vec<C>> {
        T::Tier::reading(|s| s.related::<T, C, K>(key))
    }

    pub fn with<C: Stored + References<T>>(parents: Vec<T>) -> StoreResult<Vec<(T, Vec<C>)>> {
        T::Tier::reading(|s| s.with::<T, C>(parents))
    }

    #[must_use]
    pub fn watch() -> Box<dyn ChangeFeed> {
        crate::changes::changes(T::TABLES)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct View<'a>(Tx<'a>);

impl View<'_> {
    pub fn get<U: Stored, K: TableKey + ?Sized>(&self, key: &K) -> StoreResult<Option<U>> {
        Ok(self.0.get::<U, K>(key)?)
    }

    pub fn find<U: Stored>(&self, filter: &StoreFilter<U>) -> StoreResult<Vec<U>> {
        StoreScope::new(self.0, WriteMode::Local).find(filter)
    }

    pub fn count<U: Stored>(&self, filter: &StoreFilter<U>) -> StoreResult<usize> {
        StoreScope::new(self.0, WriteMode::Local).count(filter)
    }
}

#[doc(hidden)]
pub fn valid_hook<T: Stored>(conn: &Connection, row: &[Value]) -> Result<(), String> {
    consistent::row_of::<T>(conn, row)
        .map_err(|e| format!("the row does not decode: {e}"))?
        .validate()
}

#[doc(hidden)]
pub fn admit_hook<T: Invariants>(conn: &Connection, row: &[Value]) -> Result<(), String> {
    let row =
        consistent::row_of::<T>(conn, row).map_err(|e| format!("the row does not decode: {e}"))?;
    row.validate()?;
    row.admit(&View(Tx::on(conn)))
}

#[doc(hidden)]
pub fn verify_hook<T: Invariants>(
    conn: &Connection,
    before: Option<&[Value]>,
    after: Option<&[Value]>,
) -> bool {
    let read = |row: Option<&[Value]>| {
        row.map(|row| consistent::row_of::<T>(conn, row))
            .transpose()
    };
    match (read(before), read(after)) {
        (Ok(before), Ok(after)) => T::verify(&View(Tx::on(conn)), before.as_ref(), after.as_ref()),
        (Err(_), _) | (_, Err(_)) => false,
    }
}

#[doc(hidden)]
pub fn apply_hook<T: Invariants>(conn: &Connection) {
    T::on_apply(&View(Tx::on(conn)));
}

#[cfg(test)]
mod tests;
