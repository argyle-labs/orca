use super::{DbError, Exec, FromRow, Sql, ToValue, Value};
use std::collections::HashMap;
use std::hash::Hash;

const MAX_VARIABLES: usize = 32_766;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

impl Order {
    const fn keyword(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CondOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    IsNull,
    IsNotNull,
}

impl CondOp {
    const fn sql(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "!=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
        }
    }

    const fn binds(self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cond<'a> {
    column: &'static str,
    op: CondOp,
    value: Value<'a>,
}

pub trait Column: Copy + crate::__private::Sealed {
    fn name(self) -> &'static str;

    fn eq<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Eq, value.value())
    }

    fn ne<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Ne, value.value())
    }

    fn lt<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Lt, value.value())
    }

    fn le<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Le, value.value())
    }

    fn gt<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Gt, value.value())
    }

    fn ge<P: ToValue + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), CondOp::Ge, value.value())
    }

    fn is_null(self) -> Cond<'static> {
        cond(self.name(), CondOp::IsNull, Value::Null)
    }

    fn is_not_null(self) -> Cond<'static> {
        cond(self.name(), CondOp::IsNotNull, Value::Null)
    }
}

const fn cond<'a>(column: &'static str, op: CondOp, value: Value<'a>) -> Cond<'a> {
    Cond { column, op, value }
}

pub trait Entity: FromRow + Sized {
    type Col: Column;
    const TABLE: &'static str;
    const PK: &'static str;
    const COLUMNS: &'static [&'static str];
    const SELECT: Sql;
    const FIND: Sql;
    const INSERT: Sql;
    const UPSERT: Sql;
    const UPDATE: Sql;
    const DELETE: Sql;

    fn with_values<R>(&self, f: impl FnOnce(&[Value<'_>]) -> R) -> R;

    fn with_pk<R>(&self, f: impl FnOnce(Value<'_>) -> R) -> R;

    fn find<P: ToValue + ?Sized>(ex: &impl Exec, pk: &P) -> Result<Option<Self>, DbError> {
        ex.query_opt(Self::FIND, &[pk.value()])
    }

    fn all(ex: &impl Exec) -> Result<Vec<Self>, DbError> {
        ex.query(Self::SELECT, &[])
    }

    #[must_use]
    fn filter(cond: Cond<'_>) -> Select<'_, Self> {
        Select::new().filter(cond)
    }

    #[must_use]
    fn select<'a>() -> Select<'a, Self> {
        Select::new()
    }

    fn insert(&self, ex: &impl Exec) -> Result<u64, DbError> {
        self.with_values(|values| ex.write(Self::INSERT, values))
    }

    fn upsert(&self, ex: &impl Exec) -> Result<u64, DbError> {
        self.with_values(|values| ex.write(Self::UPSERT, values))
    }

    fn update(&self, ex: &impl Exec) -> Result<u64, DbError> {
        self.with_values(|values| ex.write(Self::UPDATE, values))
    }

    fn delete<P: ToValue + ?Sized>(ex: &impl Exec, pk: &P) -> Result<u64, DbError> {
        ex.write(Self::DELETE, &[pk.value()])
    }

    fn explain_in(
        ex: &impl Exec,
        column: Self::Col,
        keys: &[Value<'_>],
    ) -> Result<String, DbError> {
        ex.explain_text(
            &in_list_sql(Self::SELECT.as_str(), column.name(), keys.len()),
            keys,
        )
    }
}

#[derive(Debug)]
pub struct Select<'a, E> {
    conds: Vec<Cond<'a>>,
    order: Vec<(&'static str, Order)>,
    limit: Option<u64>,
    entity: std::marker::PhantomData<fn() -> E>,
}

impl<'a, E: Entity> Select<'a, E> {
    fn new() -> Self {
        Self {
            conds: Vec::new(),
            order: Vec::new(),
            limit: None,
            entity: std::marker::PhantomData,
        }
    }

    #[must_use]
    pub fn filter(mut self, cond: Cond<'a>) -> Self {
        self.conds.push(cond);
        self
    }

    #[must_use]
    pub fn order(mut self, column: E::Col, order: Order) -> Self {
        self.order.push((column.name(), order));
        self
    }

    #[must_use]
    pub const fn limit(mut self, limit: u64) -> Self {
        self.limit = Some(limit);
        self
    }

    fn sql(&self, limit: Option<u64>) -> String {
        let mut sql = String::from(E::SELECT.as_str());
        let mut bound = 0usize;
        for (i, c) in self.conds.iter().enumerate() {
            sql.push_str(if i == 0 { " WHERE " } else { " AND " });
            sql.push_str(c.column);
            sql.push(' ');
            sql.push_str(c.op.sql());
            if c.op.binds() {
                bound += 1;
                sql.push_str(" ?");
                sql.push_str(&bound.to_string());
            }
        }
        for (i, (column, order)) in self.order.iter().enumerate() {
            sql.push_str(if i == 0 { " ORDER BY " } else { ", " });
            sql.push_str(column);
            sql.push(' ');
            sql.push_str(order.keyword());
        }
        if let Some(n) = limit {
            sql.push_str(" LIMIT ");
            sql.push_str(&n.to_string());
        }
        sql
    }

    fn values(&self) -> Vec<Value<'a>> {
        self.conds
            .iter()
            .filter(|c| c.op.binds())
            .map(|c| c.value)
            .collect()
    }

    pub fn all(&self, ex: &impl Exec) -> Result<Vec<E>, DbError> {
        ex.query_text(&self.sql(self.limit), &self.values())
    }

    pub fn opt(&self, ex: &impl Exec) -> Result<Option<E>, DbError> {
        ex.query_opt_text(&self.sql(Some(1)), &self.values())
    }

    pub fn one(&self, ex: &impl Exec) -> Result<E, DbError> {
        self.opt(ex)?.ok_or(DbError::NotFound)
    }

    pub fn explain(&self, ex: &impl Exec) -> Result<String, DbError> {
        ex.explain_text(&self.sql(self.limit), &self.values())
    }
}

pub(crate) fn in_list_sql(select: &str, column: &str, n: usize) -> String {
    let mut sql = format!("{select} WHERE {column} IN (");
    for i in 1..=n {
        if i > 1 {
            sql.push_str(", ");
        }
        sql.push('?');
        sql.push_str(&i.to_string());
    }
    sql.push(')');
    sql
}

pub fn load_has_many<P, C, K>(
    ex: &impl Exec,
    parents: &[P],
    fk: &'static str,
    parent_key: fn(&P) -> &K,
    child_fk: fn(&C) -> &K,
) -> Result<Vec<Vec<C>>, DbError>
where
    C: Entity,
    K: ToValue + Eq + Hash,
{
    let mut grouped: Vec<Vec<C>> = parents.iter().map(|_| Vec::new()).collect();
    let position: HashMap<&K, usize> = parents
        .iter()
        .enumerate()
        .map(|(i, p)| (parent_key(p), i))
        .collect();
    for chunk in parents.chunks(MAX_VARIABLES) {
        let keys: Vec<Value<'_>> = chunk.iter().map(|p| parent_key(p).value()).collect();
        let sql = in_list_sql(C::SELECT.as_str(), fk, keys.len());
        for child in ex.query_text::<C>(&sql, &keys)? {
            if let Some(slot) = position
                .get(child_fk(&child))
                .copied()
                .and_then(|i| grouped.get_mut(i))
            {
                slot.push(child);
            }
        }
    }
    Ok(grouped)
}

pub fn load_belongs_to<C, P, K>(
    ex: &impl Exec,
    children: &[C],
    parent_key_column: &'static str,
    child_fk: fn(&C) -> &K,
    parent_key: fn(&P) -> &K,
) -> Result<Vec<Option<P>>, DbError>
where
    P: Entity + Clone,
    K: ToValue + Eq + Hash + Clone,
{
    let mut parents: HashMap<K, P> = HashMap::new();
    for chunk in children.chunks(MAX_VARIABLES) {
        let keys: Vec<Value<'_>> = chunk.iter().map(|c| child_fk(c).value()).collect();
        let sql = in_list_sql(P::SELECT.as_str(), parent_key_column, keys.len());
        for parent in ex.query_text::<P>(&sql, &keys)? {
            parents.insert(parent_key(&parent).clone(), parent);
        }
    }
    Ok(children
        .iter()
        .map(|c| parents.get(child_fk(c)).cloned())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{MAX_VARIABLES, in_list_sql};

    #[test]
    fn an_in_list_binds_one_numbered_variable_per_key() {
        assert_eq!(
            in_list_sql("SELECT a FROM t", "k", 2),
            "SELECT a FROM t WHERE k IN (?1, ?2)"
        );
        assert!(in_list_sql("S", "k", MAX_VARIABLES).ends_with(&format!("?{MAX_VARIABLES})")));
    }
}
