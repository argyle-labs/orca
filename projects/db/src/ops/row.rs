use super::{DbError, FromValue, value::borrowed};

#[derive(Debug, Clone, Copy)]
pub struct SqlRow<'r> {
    inner: &'r rusqlite::Row<'r>,
}

impl<'r> SqlRow<'r> {
    pub(crate) const fn new(inner: &'r rusqlite::Row<'r>) -> Self {
        Self { inner }
    }

    pub fn get<T: FromValue>(&self, index: usize) -> Result<T, DbError> {
        let raw = self.inner.get_ref(index).map_err(|e| DbError::of(&e))?;
        T::from_value(borrowed(raw)?).map_err(|reason| DbError::Decode {
            column: self
                .inner
                .as_ref()
                .column_name(index)
                .map_or_else(|_| index.to_string(), str::to_owned),
            reason,
        })
    }

    pub fn get_named<T: FromValue>(&self, name: &str) -> Result<T, DbError> {
        let index = self
            .inner
            .as_ref()
            .column_index(name)
            .map_err(|_| DbError::NoSuchColumn(name.to_owned()))?;
        self.get(index)
    }
}

pub trait FromRow: Sized {
    fn from_row(row: &SqlRow<'_>) -> Result<Self, DbError>;
}

macro_rules! tuple_rows {
    ($(($($t:ident $i:tt),+)),+) => {$(
        impl<$($t: FromValue),+> FromRow for ($($t,)+) {
            fn from_row(row: &SqlRow<'_>) -> Result<Self, DbError> {
                Ok(($(row.get::<$t>($i)?,)+))
            }
        }
    )+};
}
tuple_rows!(
    (A 0),
    (A 0, B 1),
    (A 0, B 1, C 2),
    (A 0, B 1, C 2, D 3),
    (A 0, B 1, C 2, D 3, E 4),
    (A 0, B 1, C 2, D 3, E 4, F 5)
);
