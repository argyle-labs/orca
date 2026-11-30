use anyhow::{Result, bail};

/// Accepts only `^[A-Za-z0-9_-]{1,64}$`, so the name is safe as one dotted secret-scope segment.
pub fn endpoint_name(name: &str) -> Result<&str> {
    let ok = (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !ok {
        bail!("invalid endpoint name '{name}': must match ^[A-Za-z0-9_-]{{1,64}}$");
    }
    Ok(name)
}

/// Accepts only non-empty `[A-Za-z0-9_-]`, so the id is safe as one URL path segment.
pub fn alnum_id<'a>(what: &str, id: &'a str) -> Result<&'a str> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("invalid {what} id {id:?}");
    }
    Ok(id)
}

pub fn non_empty(o: &Option<String>) -> Option<&str> {
    o.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub fn require<'a>(field: &str, o: &'a Option<String>) -> Result<&'a str> {
    match non_empty(o) {
        Some(v) => Ok(v),
        None => bail!("{field} is required"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_name_accepts_the_allowed_set() {
        assert_eq!(endpoint_name("home-lab_1").unwrap(), "home-lab_1");
        assert!(endpoint_name(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn endpoint_name_rejects_scope_breakers_and_bad_lengths() {
        for bad in ["", "a.b", "a b", "a/b", "caf\u{e9}"] {
            assert!(endpoint_name(bad).is_err(), "{bad:?}");
        }
        let err = endpoint_name(&"a".repeat(65)).unwrap_err().to_string();
        assert!(err.contains("must match ^[A-Za-z0-9_-]{1,64}$"), "{err}");
    }

    #[test]
    fn alnum_id_accepts_alnum_dash_underscore() {
        assert_eq!(alnum_id("komga", "0ABC123").unwrap(), "0ABC123");
        assert_eq!(alnum_id("audiobookshelf", "li_a-1").unwrap(), "li_a-1");
    }

    #[test]
    fn alnum_id_rejects_path_reshaping_input() {
        for bad in ["", "a/b", "..", "a?b=c", "a b", "a%2f", "\u{e9}"] {
            assert!(alnum_id("garage", bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            alnum_id("lazylibrarian", "a/b").unwrap_err().to_string(),
            "invalid lazylibrarian id \"a/b\""
        );
    }

    #[test]
    fn non_empty_treats_empty_as_absent() {
        assert_eq!(non_empty(&Some("x".into())), Some("x"));
        assert_eq!(non_empty(&Some(String::new())), None);
        assert_eq!(non_empty(&None), None);
        assert_eq!(non_empty(&Some(" \t\n".into())), None);
        assert_eq!(non_empty(&Some("  x y ".into())), Some("x y"));
    }

    #[test]
    fn require_names_the_missing_field() {
        assert_eq!(require("host", &Some("h".into())).unwrap(), "h");
        assert_eq!(
            require("host", &None).unwrap_err().to_string(),
            "host is required"
        );
        assert!(require("host", &Some(String::new())).is_err());
        assert!(require("host", &Some("   ".into())).is_err());
        assert_eq!(require("host", &Some(" h ".into())).unwrap(), "h");
    }
}
