use utils::json::JsonRpcValue;

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

#[must_use]
pub fn wire_string(v: &JsonRpcValue) -> String {
    match v {
        JsonRpcValue::String(s) => s.clone(),
        JsonRpcValue::Bool(b) => b.to_string(),
        JsonRpcValue::Number(n) => n.to_string(),
        JsonRpcValue::Null => String::new(),
        other @ (JsonRpcValue::Array(_) | JsonRpcValue::Object(_)) => other.to_string(),
    }
}

pub fn push_query(out: &mut Vec<(String, String)>, key: &str, v: &JsonRpcValue) {
    match v {
        JsonRpcValue::Array(items) => {
            for it in items {
                out.push((key.to_owned(), wire_string(it)));
            }
        }
        other @ (JsonRpcValue::Null
        | JsonRpcValue::Bool(_)
        | JsonRpcValue::Number(_)
        | JsonRpcValue::String(_)
        | JsonRpcValue::Object(_)) => out.push((key.to_owned(), wire_string(other))),
    }
}

#[must_use]
pub fn bool_ish(v: &JsonRpcValue) -> Option<bool> {
    match v {
        JsonRpcValue::Bool(b) => Some(*b),
        JsonRpcValue::Number(n) => n.as_i64().map(|i| i != 0),
        JsonRpcValue::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        JsonRpcValue::Null | JsonRpcValue::Array(_) | JsonRpcValue::Object(_) => None,
    }
}

/// Whether a loosely typed flag is on: `true`, any non-zero number, or
/// `1`/`true`/`yes`/`on` in any case.
#[must_use]
pub fn truthy(v: &JsonRpcValue) -> bool {
    match v {
        JsonRpcValue::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        other @ (JsonRpcValue::Null
        | JsonRpcValue::Bool(_)
        | JsonRpcValue::String(_)
        | JsonRpcValue::Array(_)
        | JsonRpcValue::Object(_)) => bool_ish(other) == Some(true),
    }
}

#[must_use]
pub fn number_ish(v: &JsonRpcValue) -> Option<f64> {
    match v {
        JsonRpcValue::Number(n) => n.as_f64(),
        JsonRpcValue::String(s) => s.trim().parse::<f64>().ok(),
        JsonRpcValue::Null
        | JsonRpcValue::Bool(_)
        | JsonRpcValue::Array(_)
        | JsonRpcValue::Object(_) => None,
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn truthy_accepts_every_on_spelling() {
        use serde_json::json;
        for v in [
            json!(true),
            json!(1),
            json!(2),
            json!(0.5),
            json!(-1),
            json!("1"),
            json!("TRUE"),
            json!(" Yes "),
            json!("On"),
        ] {
            assert!(truthy(&v), "{v}");
        }
        for v in [
            json!(false),
            json!(0),
            json!(0.0),
            json!("0"),
            json!("off"),
            json!("no"),
            json!("maybe"),
            json!(null),
            json!([1]),
        ] {
            assert!(!truthy(&v), "{v}");
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn wire_string_renders_scalars_and_json_encodes_compounds() {
        assert_eq!(wire_string(&json!("a b")), "a b");
        assert_eq!(wire_string(&json!(true)), "true");
        assert_eq!(wire_string(&json!(3)), "3");
        assert_eq!(wire_string(&JsonRpcValue::Null), "");
        assert_eq!(wire_string(&json!({"k":1})), r#"{"k":1}"#);
    }

    #[test]
    fn push_query_explodes_arrays() {
        let mut out = Vec::new();
        push_query(&mut out, "k", &json!(["a", 2]));
        push_query(&mut out, "x", &json!(false));
        assert_eq!(
            out,
            vec![
                ("k".into(), "a".into()),
                ("k".into(), "2".into()),
                ("x".into(), "false".into())
            ]
        );
    }

    #[test]
    fn bool_ish_accepts_ints_and_words() {
        assert_eq!(bool_ish(&json!(1)), Some(true));
        assert_eq!(bool_ish(&json!(0)), Some(false));
        assert_eq!(bool_ish(&json!(" Off ")), Some(false));
        assert_eq!(bool_ish(&json!("maybe")), None);
        assert_eq!(bool_ish(&JsonRpcValue::Null), None);
    }

    #[test]
    fn number_ish_accepts_quoted_numerics() {
        assert_eq!(number_ish(&json!("0.00")), Some(0.0));
        assert_eq!(number_ish(&json!(" 42 ")), Some(42.0));
        assert_eq!(number_ish(&json!("x")), None);
        assert_eq!(number_ish(&json!(true)), None);
    }
}
