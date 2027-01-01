use std::cell::RefCell;

use serde::{Deserialize, Deserializer};

thread_local! {
    static FLATTENED: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn deserialize_flattened<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    serde_path_to_error::deserialize(deserializer).map_err(|e| {
        let path = join(&e.path().to_string(), take_flattened());
        FLATTENED.with_borrow_mut(|slot| *slot = path);
        e.into_inner()
    })
}

pub fn clear_flattened() {
    FLATTENED.with_borrow_mut(|slot| *slot = None);
}

#[must_use]
pub fn take_flattened() -> Option<String> {
    FLATTENED.with_borrow_mut(Option::take)
}

#[must_use]
pub fn join(outer: &str, inner: Option<String>) -> Option<String> {
    match (outer, inner) {
        (".", inner) => inner,
        (outer, None) => Some(outer.to_owned()),
        (outer, Some(inner)) => Some(format!("{outer}.{inner}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[orca_macros::object(deserialize_only, no_schema, no_debug, no_clone, no_default, verbatim)]
    struct Key {
        #[orca(rename = "id")]
        _id: u32,
    }

    #[orca_macros::object(deserialize_only, no_schema, no_debug, no_clone, no_default, verbatim)]
    struct Changes {
        #[orca(rename = "name")]
        _name: Option<u8>,
    }

    #[orca_macros::object(deserialize_only, no_schema, no_debug, no_clone, no_default, verbatim)]
    struct Args {
        #[orca(flatten, deserialize_with = "deserialize_flattened")]
        _key: Key,
        #[orca(flatten, deserialize_with = "deserialize_flattened")]
        _changes: Changes,
    }

    fn failing_field(args: &str) -> Option<String> {
        clear_flattened();
        let err = serde_path_to_error::deserialize::<_, Args>(
            &mut serde_json::Deserializer::from_str(args),
        )
        .expect_err("invalid");
        join(&err.path().to_string(), take_flattened())
    }

    #[test]
    fn a_flattened_field_keeps_its_name() {
        assert_eq!(
            failing_field(r#"{"id": "x", "name": 1}"#).as_deref(),
            Some("id")
        );
        assert_eq!(
            failing_field(r#"{"id": 1, "name": "y"}"#).as_deref(),
            Some("name")
        );
    }

    #[test]
    fn paths_join_across_flatten_boundaries() {
        assert_eq!(join(".", None), None);
        assert_eq!(join("a", None).as_deref(), Some("a"));
        assert_eq!(join(".", Some("b".into())).as_deref(), Some("b"));
        assert_eq!(join("a", Some("b".into())).as_deref(), Some("a.b"));
    }
}
