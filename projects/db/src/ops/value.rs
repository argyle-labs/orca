use super::DbError;
use rusqlite::types::{ToSqlOutput, ValueRef};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl rusqlite::ToSql for Value<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(match *self {
            Self::Null => ValueRef::Null,
            Self::Integer(i) => ValueRef::Integer(i),
            Self::Real(r) => ValueRef::Real(r),
            Self::Text(s) => ValueRef::Text(s.as_bytes()),
            Self::Blob(b) => ValueRef::Blob(b),
        }))
    }
}

pub trait ToValue {
    fn value(&self) -> Value<'_>;
}

impl<T: ToValue + ?Sized> ToValue for &T {
    fn value(&self) -> Value<'_> {
        (**self).value()
    }
}

impl ToValue for str {
    fn value(&self) -> Value<'_> {
        Value::Text(self)
    }
}

impl ToValue for String {
    fn value(&self) -> Value<'_> {
        Value::Text(self)
    }
}

impl ToValue for [u8] {
    fn value(&self) -> Value<'_> {
        Value::Blob(self)
    }
}

impl ToValue for Vec<u8> {
    fn value(&self) -> Value<'_> {
        Value::Blob(self)
    }
}

impl ToValue for f64 {
    fn value(&self) -> Value<'_> {
        Value::Real(*self)
    }
}

impl ToValue for bool {
    fn value(&self) -> Value<'_> {
        Value::Integer(i64::from(*self))
    }
}

macro_rules! integer_params {
    ($($t:ty),+) => {$(
        impl ToValue for $t {
            fn value(&self) -> Value<'_> {
                Value::Integer(i64::from(*self))
            }
        }
    )+};
}
integer_params!(i64, i32, u32, u16, u8);

impl<T: ToValue> ToValue for Option<T> {
    fn value(&self) -> Value<'_> {
        self.as_ref().map_or(Value::Null, ToValue::value)
    }
}

impl ToValue for Value<'_> {
    fn value(&self) -> Value<'_> {
        *self
    }
}

pub trait FromValue: Sized {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str>;
}

impl FromValue for i64 {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        match value {
            Value::Integer(i) => Ok(i),
            Value::Null | Value::Real(_) | Value::Text(_) | Value::Blob(_) => {
                Err("expected an integer")
            }
        }
    }
}

macro_rules! narrowed_integers {
    ($($t:ty),+) => {$(
        impl FromValue for $t {
            fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
                <$t>::try_from(i64::from_value(value)?).map_err(|_| "integer out of range")
            }
        }
    )+};
}
narrowed_integers!(i32, u32, u16, u8, u64, usize);

impl FromValue for bool {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        Ok(i64::from_value(value)? != 0)
    }
}

impl FromValue for f64 {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        match value {
            Value::Real(r) => Ok(r),
            Value::Integer(i) => i32::try_from(i)
                .map(Self::from)
                .map_err(|_| "integer too wide for a real"),
            Value::Null | Value::Text(_) | Value::Blob(_) => Err("expected a real"),
        }
    }
}

impl FromValue for String {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        match value {
            Value::Text(s) => Ok(s.to_owned()),
            Value::Null | Value::Integer(_) | Value::Real(_) | Value::Blob(_) => {
                Err("expected text")
            }
        }
    }
}

impl FromValue for Vec<u8> {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        match value {
            Value::Blob(b) => Ok(b.to_vec()),
            Value::Text(s) => Ok(s.as_bytes().to_vec()),
            Value::Null | Value::Integer(_) | Value::Real(_) => Err("expected a blob"),
        }
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: Value<'_>) -> Result<Self, &'static str> {
        match value {
            Value::Null => Ok(None),
            Value::Integer(_) | Value::Real(_) | Value::Text(_) | Value::Blob(_) => {
                T::from_value(value).map(Some)
            }
        }
    }
}

pub(crate) fn borrowed(raw: ValueRef<'_>) -> Result<Value<'_>, DbError> {
    Ok(match raw {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Integer(i),
        ValueRef::Real(r) => Value::Real(r),
        ValueRef::Text(t) => Value::Text(std::str::from_utf8(t).map_err(|_| DbError::Decode {
            column: String::new(),
            reason: "text is not utf-8",
        })?),
        ValueRef::Blob(b) => Value::Blob(b),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OwnedValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(Box<str>),
    Blob(Box<[u8]>),
}

impl OwnedValue {
    pub(crate) fn of(value: Value<'_>) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Integer(i) => Self::Integer(i),
            Value::Real(r) => Self::Real(r),
            Value::Text(s) => Self::Text(s.into()),
            Value::Blob(b) => Self::Blob(b.into()),
        }
    }

    pub(crate) fn borrow(&self) -> Value<'_> {
        match self {
            Self::Null => Value::Null,
            Self::Integer(i) => Value::Integer(*i),
            Self::Real(r) => Value::Real(*r),
            Self::Text(s) => Value::Text(s),
            Self::Blob(b) => Value::Blob(b),
        }
    }
}
