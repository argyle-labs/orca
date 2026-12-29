use super::{DbError, Exec, FromRow, Param, Sql, Value};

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
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    IsNull,
    IsNotNull,
}

impl Op {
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
    op: Op,
    value: Value<'a>,
}

pub trait Column: Copy {
    fn name(self) -> &'static str;

    fn eq<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Eq, value.value())
    }

    fn ne<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Ne, value.value())
    }

    fn lt<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Lt, value.value())
    }

    fn le<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Le, value.value())
    }

    fn gt<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Gt, value.value())
    }

    fn ge<P: Param + ?Sized>(self, value: &P) -> Cond<'_> {
        cond(self.name(), Op::Ge, value.value())
    }

    fn is_null(self) -> Cond<'static> {
        cond(self.name(), Op::IsNull, Value::Null)
    }

    fn is_not_null(self) -> Cond<'static> {
        cond(self.name(), Op::IsNotNull, Value::Null)
    }
}

const fn cond<'a>(column: &'static str, op: Op, value: Value<'a>) -> Cond<'a> {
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

    fn find<P: Param + ?Sized>(ex: &impl Exec, pk: &P) -> Result<Option<Self>, DbError> {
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

    fn delete<P: Param + ?Sized>(ex: &impl Exec, pk: &P) -> Result<u64, DbError> {
        ex.write(Self::DELETE, &[pk.value()])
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
}

#[doc(hidden)]
#[must_use]
pub fn in_list_sql(select: &str, column: &str, n: usize) -> String {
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
