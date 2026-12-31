#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownVariant {
    kind: &'static str,
    value: String,
}

impl UnknownVariant {
    #[must_use]
    pub fn new(kind: &'static str, value: &str) -> Self {
        Self {
            kind,
            value: value.to_owned(),
        }
    }
}

impl std::fmt::Display for UnknownVariant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown {} `{}`", self.kind, self.value)
    }
}

impl std::error::Error for UnknownVariant {}

#[cfg(feature = "sqlite")]
#[doc(hidden)]
pub use rusqlite;

#[cfg(feature = "sqlite")]
#[macro_export]
macro_rules! sql_text_enum {
    ($ty:ident) => {
        impl $crate::enum_str::rusqlite::ToSql for $ty {
            fn to_sql(
                &self,
            ) -> $crate::enum_str::rusqlite::Result<
                $crate::enum_str::rusqlite::types::ToSqlOutput<'_>,
            > {
                Ok($crate::enum_str::rusqlite::types::ToSqlOutput::from(
                    self.as_str(),
                ))
            }
        }

        impl $crate::enum_str::rusqlite::types::FromSql for $ty {
            fn column_result(
                value: $crate::enum_str::rusqlite::types::ValueRef<'_>,
            ) -> $crate::enum_str::rusqlite::types::FromSqlResult<Self> {
                Self::parse(value.as_str()?).map_err(|e| {
                    $crate::enum_str::rusqlite::types::FromSqlError::Other(::std::boxed::Box::new(
                        e,
                    ))
                })
            }
        }
    };
}

#[cfg(not(feature = "sqlite"))]
#[macro_export]
macro_rules! sql_text_enum {
    ($ty:ident) => {};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_kind_and_the_value() {
        assert_eq!(
            UnknownVariant::new("severity", "loud").to_string(),
            "unknown severity `loud`"
        );
    }
}
