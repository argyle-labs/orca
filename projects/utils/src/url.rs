#[must_use]
pub fn encode(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

pub fn decode(s: &str) -> Result<String, std::string::FromUtf8Error> {
    urlencoding::decode(s).map(std::borrow::Cow::into_owned)
}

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

#[derive(Clone, PartialEq, Eq, Debug, Hash)]
pub struct WebUrl(String);

#[derive(Debug, Clone)]
pub struct InvalidUrl(String);

impl std::fmt::Display for InvalidUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}` is not an http or https URL with a host", self.0)
    }
}

impl std::error::Error for InvalidUrl {}

impl WebUrl {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::str::FromStr for WebUrl {
    type Err = InvalidUrl;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let host = s
            .strip_prefix("https://")
            .or_else(|| s.strip_prefix("http://"))
            .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default());
        match host {
            Some(h) if !h.is_empty() && !s.chars().any(char::is_whitespace) => {
                Ok(Self(s.to_owned()))
            }
            _ => Err(InvalidUrl(s.to_owned())),
        }
    }
}

impl std::fmt::Display for WebUrl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for WebUrl {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for WebUrl {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <String as serde::Deserialize>::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for WebUrl {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "WebUrl".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "string",
            "format": "uri",
            "description": "An http or https URL.",
        })
    }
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

#[cfg(test)]
mod web_url_tests {
    use super::WebUrl;

    #[test]
    fn only_http_urls_with_a_host_parse() {
        assert!("https://example.invalid/docs".parse::<WebUrl>().is_ok());
        assert!("http://10.0.0.1:8080".parse::<WebUrl>().is_ok());
        assert!("ftp://x".parse::<WebUrl>().is_err());
        assert!("https://".parse::<WebUrl>().is_err());
        assert!("https://a b".parse::<WebUrl>().is_err());
    }
}
