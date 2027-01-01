pub trait Apply<Spec> {
    fn apply(self, spec: &mut Spec);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleared<T> {
    Clear,
    Set(T),
}

impl<T> Cleared<T> {
    pub fn into_option(self) -> Option<T> {
        match self {
            Self::Clear => None,
            Self::Set(value) => Some(value),
        }
    }
}

impl<T: serde::Serialize> serde::Serialize for Cleared<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Clear => serializer.serialize_none(),
            Self::Set(value) => value.serialize(serializer),
        }
    }
}

impl<T: schemars::JsonSchema> schemars::JsonSchema for Cleared<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <Option<T> as schemars::JsonSchema>::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <Option<T> as schemars::JsonSchema>::json_schema(generator)
    }
}

impl<T: std::str::FromStr> std::str::FromStr for Cleared<T> {
    type Err = T::Err;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty() {
            return Ok(Self::Clear);
        }
        text.parse().map(Self::Set)
    }
}

pub fn present<'de, D, T>(value: D) -> Result<Option<Cleared<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    let value = <Option<T> as serde::Deserialize>::deserialize(value)?;
    Ok(Some(value.map_or(Cleared::Clear, Cleared::Set)))
}

pub trait Blank {
    #[must_use]
    fn is_blank(&self) -> bool;
}

pub trait Trim {
    #[must_use]
    fn trimmed(self) -> Self;
}

impl Blank for String {
    fn is_blank(&self) -> bool {
        self.trim().is_empty()
    }
}

impl Blank for u16 {
    fn is_blank(&self) -> bool {
        *self == 0
    }
}

impl Trim for String {
    fn trimmed(self) -> Self {
        self.trim().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_means_whitespace_or_zero_and_trim_strips_whitespace() {
        assert!(" ".to_owned().is_blank());
        assert!(0_u16.is_blank());
        assert!(!7_u16.is_blank());
        assert_eq!(" a ".to_owned().trimmed(), "a");
    }

    #[orca_macros::object(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
    struct Note {
        #[orca(default, deserialize_with = "present")]
        note: Option<Cleared<u16>>,
    }

    #[test]
    fn present_tells_a_null_from_an_absent_field() {
        let null: Note = serde_json::from_str(r#"{"note":null}"#).unwrap();
        let absent: Note = serde_json::from_str("{}").unwrap();
        let set: Note = serde_json::from_str(r#"{"note":7}"#).unwrap();
        assert_eq!(null.note, Some(Cleared::Clear));
        assert_eq!(absent.note, None);
        assert_eq!(set.note, Some(Cleared::Set(7)));
        assert_eq!("".parse::<Cleared<u16>>().unwrap(), Cleared::Clear);
        assert_eq!("7".parse::<Cleared<u16>>().unwrap(), Cleared::Set(7));
    }
}
