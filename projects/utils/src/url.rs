//! URL percent-encoding — the one place in the workspace that knows how orca
//! escapes a string for use in a URL path segment or query value. **Every
//! callsite that used to inline `urlencoding::…` should call through here.**
//! The backing library is hidden: no caller names it. This is an abstraction,
//! not a re-export.

/// Percent-encode `s` for safe inclusion in a URL path segment or query value
/// (spaces → `%20`, `/` → `%2F`, etc.). Returns an owned `String`.
#[must_use]
pub fn encode(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// Reverse [`encode`] — decode percent-escapes back to their bytes as a UTF-8
/// string. Errors if the result is not valid UTF-8.
pub fn decode(s: &str) -> Result<String, std::string::FromUtf8Error> {
    urlencoding::decode(s).map(std::borrow::Cow::into_owned)
}

/// Join a base URL with a path, collapsing the boundary to exactly one `/`.
/// `base`'s trailing slashes and `path`'s leading slashes are trimmed, so
/// `join("http://h:1/", "/v1/models")` and `join("http://h:1", "v1/models")`
/// both yield `http://h:1/v1/models`. This is the one place that knows how orca
/// concatenates a base and a path — every `base.trim_end_matches('/')` +
/// `format!` site should call through here.
#[must_use]
pub fn join(base: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

#[must_use]
pub fn query_string(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_reserved_characters() {
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }

    #[test]
    fn round_trips() {
        let raw = "name=value & more/stuff";
        assert_eq!(decode(&encode(raw)).unwrap(), raw);
    }

    #[test]
    fn join_collapses_boundary_to_single_slash() {
        assert_eq!(join("http://h:1", "v1/models"), "http://h:1/v1/models");
        assert_eq!(join("http://h:1/", "/v1/models"), "http://h:1/v1/models");
        assert_eq!(join("http://h:1///", "///v1"), "http://h:1/v1");
    }

    #[test]
    fn join_preserves_absolute_path_shape() {
        // A spec path like "/pets/{id}" joins without doubling the slash.
        assert_eq!(
            join("https://api.example.com", "/pets/42"),
            "https://api.example.com/pets/42"
        );
    }

    #[test]
    fn query_string_encodes_pairs() {
        let pairs = vec![
            ("a b".to_owned(), "x/y".to_owned()),
            ("k".into(), "1".into()),
        ];
        assert_eq!(query_string(&pairs), "a%20b=x%2Fy&k=1");
        assert_eq!(query_string(&[]), "");
    }
}
