use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use anyhow::Result;
use rusqlite::params_from_iter;
use rusqlite::types::Value;

use super::{
    ColumnName, Columns, Statement, Table, TableKey, TableRow, Tx, cached, checked, reading,
    where_of,
};
use crate::schema::{RegisteredTable, inventory};

pub trait References<P: TableRow>: TableRow {
    const COLUMN: &'static str;
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    child: &'static str,
    cascade: bool,
}

fn edges() -> &'static HashMap<&'static str, Vec<Edge>> {
    static EDGES: OnceLock<HashMap<&'static str, Vec<Edge>>> = OnceLock::new();
    EDGES.get_or_init(|| {
        let mut edges: HashMap<&'static str, Vec<Edge>> = HashMap::new();
        for RegisteredTable(schema) in inventory::iter::<RegisteredTable> {
            for column in schema.columns {
                if let Some(parent) = column.references {
                    edges.entry(parent.name).or_default().push(Edge {
                        child: schema.name,
                        cascade: column.cascade,
                    });
                }
            }
        }
        edges
    })
}

fn children_of(table: &str) -> &'static [Edge] {
    edges().get(table).map_or(&[], Vec::as_slice)
}

#[must_use]
pub fn delete_order(tables: &[&'static str]) -> Vec<&'static str> {
    let mut touched: HashSet<&'static str> = HashSet::new();
    let mut pending = tables.to_vec();
    while let Some(table) = pending.pop() {
        if touched.insert(table) {
            pending.extend(
                children_of(table)
                    .iter()
                    .filter(|edge| edge.cascade)
                    .map(|edge| edge.child),
            );
        }
    }
    let mut ordered = Vec::with_capacity(touched.len());
    let mut visited = HashSet::new();
    for table in tables {
        children_first(table, &touched, &mut visited, &mut ordered);
    }
    ordered
}

fn children_first(
    table: &'static str,
    touched: &HashSet<&'static str>,
    visited: &mut HashSet<&'static str>,
    ordered: &mut Vec<&'static str>,
) {
    if !touched.contains(table) || !visited.insert(table) {
        return;
    }
    for edge in children_of(table) {
        children_first(edge.child, touched, visited, ordered);
    }
    ordered.push(table);
}

#[orca::object(serialize_only, no_schema, eq, hash, verbatim)]
#[orca(untagged)]
enum KeyToken {
    Null,
    Integer(i64),
    Text(String),
}

fn token(value: &Value) -> Result<KeyToken> {
    Ok(match value {
        Value::Null => KeyToken::Null,
        Value::Integer(i) => KeyToken::Integer(*i),
        Value::Text(t) => KeyToken::Text(t.clone()),
        Value::Real(_) | Value::Blob(_) => {
            anyhow::bail!("a relation joins on text or integer keys")
        }
    })
}

fn parent_key<P: TableRow>(parent: &P) -> Result<Value> {
    let mut key = parent.key()?;
    anyhow::ensure!(
        key.len() == 1,
        "{} relates by a single-column key",
        P::TABLE
    );
    Ok(key.remove(0))
}

pub(crate) fn children_sql<P: TableRow, C: References<P>>() -> &'static str {
    cached::<C>(Statement::With, vec![P::TABLE, C::COLUMN], |_| {
        format!(
            "SELECT {}, {fk} FROM {} WHERE {fk} IN (SELECT value FROM json_each(?1))",
            C::COLUMNS.join(", "),
            C::TABLE,
            fk = C::COLUMN
        )
    })
}

pub(crate) fn join_sql<A: Columns, B: Columns>(
    on: (A::Column, B::Column),
    filter: Vec<&'static str>,
) -> &'static str {
    let (left, right) = (on.0.name(), on.1.name());
    let mut shape = vec![B::TABLE, left, right];
    shape.extend(filter);
    cached::<A>(Statement::Join, shape, |c| {
        let columns = A::COLUMNS
            .iter()
            .map(|col| format!("a.{col}"))
            .chain(B::COLUMNS.iter().map(|col| format!("b.{col}")))
            .collect::<Vec<_>>()
            .join(", ");
        let filter: Vec<String> = c.iter().skip(3).map(|col| format!("a.{col}")).collect();
        let filter: Vec<&str> = filter.iter().map(String::as_str).collect();
        format!(
            "SELECT {columns} FROM {} AS a JOIN {} AS b ON a.{left} = b.{right}{}",
            A::TABLE,
            B::TABLE,
            where_of(&filter, 1)
        )
    })
}

impl Tx<'_> {
    pub fn children<P: TableRow, C: References<P>, K: TableKey + ?Sized>(
        &self,
        key: &K,
    ) -> Result<Vec<C>> {
        let mut key = key.values()?;
        anyhow::ensure!(
            key.len() == 1,
            "{} relates by a single-column key",
            P::TABLE
        );
        self.matching::<C>(&[(C::COLUMN, key.remove(0))])
    }

    pub fn with<P: TableRow, C: References<P>>(&self, parents: Vec<P>) -> Result<Vec<(P, Vec<C>)>> {
        let mut at = HashMap::with_capacity(parents.len());
        let mut keys = Vec::with_capacity(parents.len());
        for (i, parent) in parents.iter().enumerate() {
            let key = token(&parent_key(parent)?)?;
            at.insert(key.clone(), i);
            keys.push(key);
        }
        let mut grouped: Vec<(P, Vec<C>)> = parents.into_iter().map(|p| (p, Vec::new())).collect();
        if keys.is_empty() {
            return Ok(grouped);
        }
        let mut stmt = self.conn().prepare_cached(children_sql::<P, C>())?;
        let mut rows = stmt.query([serde_json::to_string(&keys)?])?;
        while let Some(row) = rows.next()? {
            let fk: Value = row.get(C::COLUMNS.len())?;
            if let Some((_, children)) = at.get(&token(&fk)?).and_then(|&i| grouped.get_mut(i)) {
                children.push(C::read(row)?);
            }
        }
        Ok(grouped)
    }

    pub fn join_matching<A: Columns, B: Columns>(
        &self,
        on: (A::Column, B::Column),
        columns: &[(&str, Value)],
    ) -> Result<Vec<(A, B)>> {
        let mut filter = Vec::with_capacity(columns.len());
        let mut values = Vec::with_capacity(columns.len());
        for (column, wanted) in columns {
            filter.push(checked::<A>(column)?);
            values.push(wanted.clone());
        }
        let mut stmt = self.conn().prepare_cached(join_sql::<A, B>(on, filter))?;
        let rows = stmt.query_map(params_from_iter(values), |r| {
            Ok((A::read_at(r, 0)?, B::read_at(r, A::COLUMNS.len())?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

impl<P: TableRow> Table<P> {
    pub fn children<C: References<P>, K: TableKey + ?Sized>(key: &K) -> Result<Vec<C>> {
        reading(|tx| tx.children::<P, C, K>(key))
    }

    pub fn with<C: References<P>>(parents: Vec<P>) -> Result<Vec<(P, Vec<C>)>> {
        reading(|tx| tx.with::<P, C>(parents))
    }
}

impl<A: Columns> Table<A> {
    pub fn join<B: Columns>(on: (A::Column, B::Column)) -> Result<Vec<(A, B)>> {
        Self::join_matching::<B>(on, &[])
    }

    pub fn join_matching<B: Columns>(
        on: (A::Column, B::Column),
        columns: &[(&str, Value)],
    ) -> Result<Vec<(A, B)>> {
        reading(|tx| tx.join_matching::<A, B>(on, columns))
    }
}
