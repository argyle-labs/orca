//! Boolean environment flags: set and not `""`, `"0"`, or `"false"`.

use std::ffi::OsStr;

pub fn is_set(name: &str) -> bool {
    is_truthy(std::env::var_os(name).as_deref())
}

pub fn is_truthy(value: Option<&OsStr>) -> bool {
    value
        .and_then(OsStr::to_str)
        .is_some_and(|v| !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_values_are_truthy() {
        for v in ["1", "true", "yes"] {
            assert!(is_truthy(Some(OsStr::new(v))), "{v:?}");
        }
    }

    #[test]
    fn off_values_and_absence_are_not() {
        for v in ["", "0", "false", "FALSE"] {
            assert!(!is_truthy(Some(OsStr::new(v))), "{v:?}");
        }
        assert!(!is_truthy(None));
    }
}
