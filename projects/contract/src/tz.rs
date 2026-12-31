include!(concat!(env!("OUT_DIR"), "/tz.rs"));

impl Tz {
    #[must_use]
    pub fn name(self) -> &'static str {
        ZONES
            .iter()
            .find_map(|&(tz, name)| (tz == self).then_some(name))
            .unwrap_or_default()
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        ZONES
            .iter()
            .find_map(|&(tz, name)| name.eq_ignore_ascii_case(raw).then_some(tz))
    }
}

impl std::fmt::Display for Tz {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for Tz {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| format!("`{s}` is not an IANA timezone"))
    }
}

impl serde::Serialize for Tz {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.name())
    }
}

impl<'de> serde::Deserialize<'de> for Tz {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

impl schemars::JsonSchema for Tz {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Tz".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let names: Vec<&str> = ZONES.iter().map(|&(_, name)| name).collect();
        schemars::json_schema!({
            "type": "string",
            "description": "An IANA timezone.",
            "enum": names,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iana_names_round_trip() {
        let chicago = Tz::parse("America/Chicago").unwrap();
        assert_eq!(chicago, Tz::AmericaChicago);
        assert_eq!(
            serde_json::to_string(&chicago).unwrap(),
            "\"America/Chicago\""
        );
        assert_eq!(Tz::parse("Etc/GMT+5"), Some(Tz::EtcGmtPlus5));
        assert_eq!(Tz::parse("UTC").map(Tz::name), Some("UTC"));
        assert_eq!(Tz::parse("america/chicago"), Some(Tz::AmericaChicago));
        assert!(Tz::parse("Mars/Olympus").is_none());
        assert!(Tz::parse("").is_none());
    }
}
