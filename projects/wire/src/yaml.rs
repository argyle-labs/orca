use anyhow::{Context, Result};
use serde::de::DeserializeOwned;

pub fn from_str<T: DeserializeOwned>(raw: &str) -> Result<T> {
    serde_yaml::from_str(raw).context("parse YAML")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_into_typed_value() {
        #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone)]
        #[derive(PartialEq)]
        struct Doc {
            name: String,
            count: u32,
        }
        let doc: Doc = from_str("name: orca\ncount: 3\n").unwrap();
        assert_eq!(
            doc,
            Doc {
                name: "orca".into(),
                count: 3
            }
        );
    }

    #[test]
    fn parses_sequences() {
        #[derive::orca_struct(deserialize_only, no_schema, verbatim, no_clone, no_debug)]
        struct Doc {
            a: Vec<u32>,
        }
        let doc: Doc = from_str("a: [1, 2]\n").unwrap();
        assert_eq!(doc.a, vec![1, 2]);
    }

    #[test]
    fn invalid_yaml_errors() {
        let r: Result<std::collections::BTreeMap<String, Vec<u32>>> = from_str("a: [unterminated");
        assert!(r.is_err());
    }
}
