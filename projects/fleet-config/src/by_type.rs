use std::fmt;
use std::marker::PhantomData;

use utils::serde::Deserializer;
use utils::serde::de::{self, MapAccess, Unexpected, Visitor};

pub(crate) trait ByTomlType: Sized {
    const EXPECTING: &'static str;

    fn from_bool<E: de::Error>(value: bool) -> Result<Self, E> {
        Err(E::invalid_type(Unexpected::Bool(value), &Self::EXPECTING))
    }

    fn from_integer<E: de::Error>(value: i64) -> Result<Self, E> {
        Err(E::invalid_type(Unexpected::Signed(value), &Self::EXPECTING))
    }

    fn from_text<E: de::Error>(value: &str) -> Result<Self, E> {
        Err(E::invalid_type(Unexpected::Str(value), &Self::EXPECTING))
    }

    fn from_table<'de, A: MapAccess<'de>>(_table: A) -> Result<Self, A::Error> {
        Err(de::Error::invalid_type(Unexpected::Map, &Self::EXPECTING))
    }
}

struct ByType<T>(PhantomData<T>);

impl<'de, T: ByTomlType> Visitor<'de> for ByType<T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(T::EXPECTING)
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<T, E> {
        T::from_bool(value)
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<T, E> {
        T::from_integer(value)
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<T, E> {
        i64::try_from(value)
            .map_err(|_| E::invalid_value(Unexpected::Unsigned(value), &T::EXPECTING))
            .and_then(T::from_integer)
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<T, E> {
        T::from_text(value)
    }

    fn visit_map<A: MapAccess<'de>>(self, table: A) -> Result<T, A::Error> {
        T::from_table(table)
    }
}

pub(crate) fn deserialize<'de, D: Deserializer<'de>, T: ByTomlType>(
    deserializer: D,
) -> Result<T, D::Error> {
    deserializer.deserialize_any(ByType(PhantomData))
}

macro_rules! deserialize_by_toml_type {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl<'de> utils::serde::Deserialize<'de> for $ty {
                fn deserialize<D: utils::serde::Deserializer<'de>>(
                    deserializer: D,
                ) -> Result<Self, D::Error> {
                    crate::by_type::deserialize(deserializer)
                }
            }
        )+
    };
}

pub(crate) use deserialize_by_toml_type;
