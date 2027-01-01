#[must_use]
pub fn new() -> String {
    uuid::Uuid::now_v7().to_string()
}

#[must_use]
pub fn new_short() -> String {
    new().chars().take(8).collect()
}

#[must_use]
pub fn is_valid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok()
}

#[must_use]
pub fn is_uuidv7(s: &str) -> bool {
    s.parse::<Id>().is_ok_and(|id| id.as_str() == s)
}

#[must_use]
pub fn is_v7(u: &uuid::Uuid) -> bool {
    u.get_version_num() == 7 && u.get_variant() == uuid::Variant::RFC4122
}

#[must_use]
pub fn parse_canonical(s: &str, accept: fn(&uuid::Uuid) -> bool) -> Option<String> {
    let trimmed = s.trim();
    let spelled = match trimmed.len() {
        36 => true,
        32 => !trimmed.bytes().any(|b| b.is_ascii_uppercase()),
        _ => false,
    };
    uuid::Uuid::try_parse(trimmed)
        .ok()
        .filter(|u| spelled && accept(u))
        .map(|u| u.hyphenated().to_string())
}

pub trait IdRule {
    const NAME: &'static str;
    const EXPECTED: &'static str;
    const UUID_FORMAT: bool;
    const REF: Option<&'static str>;
    fn spell(s: &str) -> Option<String>;
}

#[derive(Debug, Clone, Copy)]
pub struct UuidV7;

impl IdRule for UuidV7 {
    const NAME: &'static str = "Id";
    const EXPECTED: &'static str = "an id (UUIDv7)";
    const UUID_FORMAT: bool = true;
    const REF: Option<&'static str> = None;
    fn spell(s: &str) -> Option<String> {
        parse_canonical(s, is_v7)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct UuidV7OrStored;

impl IdRule for UuidV7OrStored {
    const NAME: &'static str = "StoredId";
    const EXPECTED: &'static str = "an id (UUIDv7, or an id stored before ids were UUIDv7)";
    const UUID_FORMAT: bool = false;
    const REF: Option<&'static str> = None;
    fn spell(s: &str) -> Option<String> {
        UuidV7::spell(s).or_else(|| (!s.trim().is_empty()).then(|| s.to_owned()))
    }
}

pub type StoredId = Id<UuidV7OrStored>;

pub struct Id<R = UuidV7>(String, std::marker::PhantomData<R>);

impl Id {
    #[must_use]
    pub fn mint() -> Self {
        Self(new(), std::marker::PhantomData)
    }
}

impl StoredId {
    #[must_use]
    pub fn stored(id: String) -> Self {
        Self(UuidV7::spell(&id).unwrap_or(id), std::marker::PhantomData)
    }
}

impl<R> Id<R> {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }
}

impl<R> Clone for Id<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), std::marker::PhantomData)
    }
}

impl<R: IdRule> std::fmt::Debug for Id<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple(R::NAME).field(&self.0).finish()
    }
}

impl<R> PartialEq for Id<R> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<R> Eq for Id<R> {}

impl<R> PartialOrd for Id<R> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<R> Ord for Id<R> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}

impl<R> std::hash::Hash for Id<R> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidId {
    pub input: String,
    pub expected: &'static str,
}

impl std::fmt::Display for InvalidId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "expected {}, got `{}`", self.expected, self.input)
    }
}

impl std::error::Error for InvalidId {}

impl<R: IdRule> std::str::FromStr for Id<R> {
    type Err = InvalidId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        R::spell(s)
            .map(|spelled| Self(spelled, std::marker::PhantomData))
            .ok_or_else(|| InvalidId {
                input: s.to_owned(),
                expected: R::EXPECTED,
            })
    }
}

impl<R> std::ops::Deref for Id<R> {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl<R> AsRef<str> for Id<R> {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<R> std::fmt::Display for Id<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl<R> From<Id<R>> for String {
    fn from(id: Id<R>) -> Self {
        id.0
    }
}

impl<R> serde::Serialize for Id<R> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de, R: IdRule> serde::Deserialize<'de> for Id<R> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[must_use]
pub fn uuid_schema() -> schemars::Schema {
    schemars::json_schema!({
        "type": "string",
        "format": "uuid",
    })
}

impl<R: IdRule> schemars::JsonSchema for Id<R> {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        R::NAME.into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut schema = if R::UUID_FORMAT {
            uuid_schema()
        } else {
            schemars::json_schema!({ "type": "string" })
        };
        if let Some(reference) = R::REF {
            schema.insert(crate::extension::REF_EXTENSION.into(), reference.into());
        }
        schema
    }
}

#[cfg(feature = "sqlite")]
impl<R: IdRule> rusqlite::types::FromSql for Id<R> {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        value
            .as_str()?
            .parse()
            .map_err(|e: InvalidId| rusqlite::types::FromSqlError::Other(Box::new(e)))
    }
}

#[cfg(feature = "sqlite")]
impl<R> rusqlite::ToSql for Id<R> {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        Ok(rusqlite::types::ToSqlOutput::from(self.0.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_is_valid_and_unique() {
        let a = new();
        let b = new();
        assert!(is_valid(&a));
        assert!(is_valid(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn v7_ids_sort_by_creation_order() {
        let first = new();
        let second = new();
        assert!(first != second);
    }

    #[test]
    fn new_short_is_eight_chars() {
        assert_eq!(new_short().len(), 8);
    }

    #[test]
    fn is_uuidv7_accepts_minted_ids_only() {
        assert!(is_uuidv7(&new()));
        assert!(is_valid("dd7a73cda6222ddfaae8fbff692f27f6"));
        assert!(!is_uuidv7("dd7a73cda6222ddfaae8fbff692f27f6"));
        assert!(!is_uuidv7("f47ac10b-58cc-4372-a567-0e02b2c3d479"));
        assert!(!is_uuidv7("c56ccc7c2039"));
        assert!(!is_uuidv7("not-a-uuid"));
        let minted = new();
        for spelling in [
            format!("{{{minted}}}"),
            format!("urn:uuid:{minted}"),
            minted.to_ascii_uppercase(),
            format!(" {minted}"),
        ] {
            assert!(!is_uuidv7(&spelling), "{spelling}");
        }
        assert!(!is_uuidv7(&minted.replace('-', "")));
    }

    #[test]
    fn is_valid_rejects_garbage() {
        assert!(!is_valid("not-an-id"));
        assert!(!is_valid(""));
    }

    #[test]
    fn id_parses_uuids_into_the_hyphenated_spelling() {
        let minted = new();
        assert_eq!(minted.parse::<Id>().unwrap().as_str(), minted);
        assert_eq!(
            format!("  {minted}\n").parse::<Id>().unwrap().as_str(),
            minted
        );
        let bare = minted.replace('-', "");
        assert_eq!(bare.parse::<Id>().unwrap().as_str(), minted);
    }

    #[test]
    fn parse_canonical_spells_every_accepted_form_hyphenated() {
        let minted = new();
        let any = |_: &uuid::Uuid| true;
        for spelling in [
            minted.clone(),
            minted.to_ascii_uppercase(),
            minted.replace('-', ""),
            format!(" {minted}\n"),
        ] {
            assert_eq!(
                parse_canonical(&spelling, any).as_deref(),
                Some(minted.as_str())
            );
        }
        assert_eq!(parse_canonical(&minted, |_| false), None);
        assert_eq!(parse_canonical(&format!("{{{minted}}}"), any), None);
    }

    #[test]
    fn id_lowercases_hyphenated_input() {
        let upper = "019F9F7B-1176-7E40-9E30-4987D8D12DCB";
        assert_eq!(
            upper.parse::<Id>().unwrap().as_str(),
            "019f9f7b-1176-7e40-9e30-4987d8d12dcb"
        );
    }

    #[test]
    fn id_rejects_braced_urn_and_uppercase_bare_forms() {
        for bad in [
            "{019f9f7b-1176-7e40-9e30-4987d8d12dcb}",
            "urn:uuid:019f9f7b-1176-7e40-9e30-4987d8d12dcb",
            "019F9F7B11767E409E304987D8D12DCB",
        ] {
            assert_eq!(
                bad.parse::<Id>().unwrap_err(),
                InvalidId {
                    input: bad.to_owned(),
                    expected: UuidV7::EXPECTED
                }
            );
        }
    }

    #[test]
    fn id_rejects_the_nil_and_max_uuids() {
        for bad in [
            "00000000-0000-0000-0000-000000000000",
            "00000000000000000000000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
            "FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF",
            "ffffffffffffffffffffffffffffffff",
        ] {
            assert_eq!(
                bad.parse::<Id>().unwrap_err(),
                InvalidId {
                    input: bad.to_owned(),
                    expected: UuidV7::EXPECTED
                }
            );
        }
    }

    #[test]
    fn id_rejects_every_non_v7_uuid() {
        for bad in [
            "f47ac10b-58cc-4372-a567-0e02b2c3d479",
            "fa3fdf1c-fcf8-5d02-ad1b-b020e71620ac",
            "6ba7b810-9dad-11d1-80b4-00c04fd430c8",
            "1ef21d2f-1207-6660-8c4f-419efbd44d48",
            "0e4f2ab9-1c3d-8a5b-9f00-112233445566",
            "dd7a73cda6222ddfaae8fbff692f27f6",
        ] {
            assert_eq!(
                bad.parse::<Id>().unwrap_err(),
                InvalidId {
                    input: bad.to_owned(),
                    expected: UuidV7::EXPECTED
                }
            );
        }
    }

    #[test]
    fn mint_is_a_fresh_v7_id() {
        let (a, b) = (Id::mint(), Id::mint());
        assert!(is_uuidv7(a.as_str()));
        assert_ne!(a, b);
    }

    #[test]
    fn id_rejects_names_and_addresses() {
        for bad in ["dev-12", "192.0.2.5", "", "  ", "peer.c56ccc7c2039"] {
            let err = bad.parse::<Id>().unwrap_err();
            assert_eq!(
                err,
                InvalidId {
                    input: bad.to_owned(),
                    expected: UuidV7::EXPECTED
                }
            );
        }
    }

    #[test]
    fn id_serde_is_a_validated_string() {
        let minted = new();
        let quoted = format!("\"{minted}\"");
        let id: Id = serde_json::from_str(&quoted).unwrap();
        assert_eq!(serde_json::to_string(&id).unwrap(), quoted);
        let err = serde_json::from_str::<Id>("\"harlo\"").unwrap_err();
        assert!(err.to_string().contains("`harlo`"), "{err}");
    }

    struct Lower;

    impl IdRule for Lower {
        const NAME: &'static str = "Lower";
        const EXPECTED: &'static str = "a lowercase word";
        const UUID_FORMAT: bool = false;
        const REF: Option<&'static str> = Some("word");
        fn spell(s: &str) -> Option<String> {
            (!s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())).then(|| s.to_owned())
        }
    }

    #[test]
    fn a_ruled_id_keeps_its_spelling_and_names_its_rule() {
        let id: Id<Lower> = "harlo".parse().unwrap();
        assert_eq!(id.as_str(), "harlo");
        assert_eq!(format!("{id:?}"), "Lower(\"harlo\")");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"harlo\"");
        let err = "Harlo".parse::<Id<Lower>>().unwrap_err();
        assert_eq!(err.to_string(), "expected a lowercase word, got `Harlo`");
        let schema = schemars::schema_for!(Id<Lower>);
        assert_eq!(
            schema
                .get(crate::extension::REF_EXTENSION)
                .and_then(|r| r.as_str()),
            Some("word")
        );
        assert!(schema.get("format").is_none());
    }

    #[test]
    fn id_schema_is_an_inline_uuid_string() {
        let schema = schemars::schema_for!(Option<Id>);
        assert_eq!(schema.get("format").and_then(|f| f.as_str()), Some("uuid"));
        assert!(schema.get("$ref").is_none());
    }
}
