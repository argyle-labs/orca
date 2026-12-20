// This module's whole job is coercing arbitrary JSON into a bool, so it reads
// the untyped `serde_json::Value` deliberately — the same stance as the openapi
// codegen's raw-spec handling.
#![allow(clippy::disallowed_types)]

use serde::{Deserialize, Deserializer, de::Error as _};

pub fn bool_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    ::utils::json_wire::bool_ish(&v)
        .ok_or_else(|| D::Error::custom(format!("expected a boolean-ish value, got {v}")))
}

pub fn opt_bool_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    if v.is_null() {
        return Ok(None);
    }
    ::utils::json_wire::bool_ish(&v)
        .map(Some)
        .ok_or_else(|| D::Error::custom(format!("expected a boolean-ish value, got {v}")))
}

/// Deserialize an `f64` that may arrive as a JSON number or a numeric string.
/// Errors only when the value can't be read as a number at all.
pub fn f64_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    ::utils::json_wire::number_ish(&v)
        .ok_or_else(|| D::Error::custom(format!("expected a number-ish value, got {v}")))
}

pub fn opt_f64_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    if v.is_null() {
        return Ok(None);
    }
    ::utils::json_wire::number_ish(&v)
        .map(Some)
        .ok_or_else(|| D::Error::custom(format!("expected a number-ish value, got {v}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct HasBool {
        #[serde(deserialize_with = "bool_lenient")]
        flag: bool,
    }

    #[derive(Deserialize)]
    struct HasOptBool {
        #[serde(default, deserialize_with = "opt_bool_lenient")]
        flag: Option<bool>,
    }

    fn flag(json: &str) -> bool {
        serde_json::from_str::<HasBool>(json).unwrap().flag
    }
    fn opt(json: &str) -> Option<bool> {
        serde_json::from_str::<HasOptBool>(json).unwrap().flag
    }

    #[test]
    fn accepts_integer_booleans() {
        assert!(flag(r#"{"flag":1}"#));
        assert!(!flag(r#"{"flag":0}"#));
    }

    #[test]
    fn accepts_real_and_string_booleans() {
        assert!(flag(r#"{"flag":true}"#));
        assert!(!flag(r#"{"flag":false}"#));
        assert!(flag(r#"{"flag":"yes"}"#));
        assert!(!flag(r#"{"flag":"off"}"#));
    }

    #[test]
    fn rejects_non_boolean() {
        assert!(serde_json::from_str::<HasBool>(r#"{"flag":"maybe"}"#).is_err());
        assert!(serde_json::from_str::<HasBool>(r#"{"flag":[]}"#).is_err());
    }

    #[test]
    fn option_handles_null_absent_and_int() {
        assert_eq!(opt(r#"{"flag":null}"#), None);
        assert_eq!(opt(r"{}"), None);
        assert_eq!(opt(r#"{"flag":1}"#), Some(true));
        assert_eq!(opt(r#"{"flag":0}"#), Some(false));
    }

    #[derive(Deserialize)]
    struct HasNum {
        #[serde(deserialize_with = "f64_lenient")]
        n: f64,
    }
    #[derive(Deserialize)]
    struct HasOptNum {
        #[serde(default, deserialize_with = "opt_f64_lenient")]
        n: Option<f64>,
    }

    #[test]
    fn accepts_number_and_numeric_string() {
        // The Proxmox PSI case: documented number, wire sends "0.00".
        let parses_to = |json: &str, want: f64| {
            (serde_json::from_str::<HasNum>(json).unwrap().n - want).abs() < f64::EPSILON
        };
        assert!(parses_to(r#"{"n":"0.00"}"#, 0.0));
        assert!(parses_to(r#"{"n":3.5}"#, 3.5));
        assert!(parses_to(r#"{"n":"42"}"#, 42.0));
    }

    #[test]
    fn rejects_non_number() {
        assert!(serde_json::from_str::<HasNum>(r#"{"n":"nope"}"#).is_err());
        assert!(serde_json::from_str::<HasNum>(r#"{"n":[]}"#).is_err());
    }

    #[test]
    fn opt_number_handles_null_absent_and_string() {
        assert_eq!(
            serde_json::from_str::<HasOptNum>(r#"{"n":null}"#)
                .unwrap()
                .n,
            None
        );
        assert_eq!(serde_json::from_str::<HasOptNum>(r"{}").unwrap().n, None);
        assert_eq!(
            serde_json::from_str::<HasOptNum>(r#"{"n":"1.5"}"#)
                .unwrap()
                .n,
            Some(1.5)
        );
    }
}
