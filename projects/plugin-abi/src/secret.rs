use std::fmt;

use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroize;

pub struct Secret<T: Zeroize>(T);

impl<T: Zeroize> Secret<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    pub const fn expose_secret(&self) -> &T {
        &self.0
    }

    pub fn into_exposed(mut self) -> T
    where
        T: Default,
    {
        std::mem::take(&mut self.0)
    }

    pub fn serialize_exposed<S: Serializer>(secret: &Self, s: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
    {
        secret.0.serialize(s)
    }
}

pub trait Exposable {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error>;
}

impl<T: Zeroize + Serialize> Exposable for Secret<T> {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<E: Exposable> Exposable for Option<E> {
    fn serialize_revealed<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Some(inner) => inner.serialize_revealed(s),
            None => s.serialize_none(),
        }
    }
}

pub fn serialize_exposed<E: Exposable, S: Serializer>(value: &E, s: S) -> Result<S::Ok, S::Error> {
    value.serialize_revealed(s)
}

impl<T: Zeroize> From<T> for Secret<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T: Zeroize + Clone> Clone for Secret<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: Zeroize> Drop for Secret<T> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

impl<'de, T: Zeroize + Deserialize<'de>> Deserialize<'de> for Secret<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self)
    }
}
