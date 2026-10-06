//! `SystemId` — the typed argument for every tool field that names a system.
//!
//! A system's id is the UUID persisted to `<app_dir>/machine_id`. Hostnames,
//! display names and addresses are rejected at parse time, on every surface
//! (clap for the CLI, serde for REST/MCP), so no verb ever resolves a name where
//! an id was asked for. When the rejected text names exactly one known system,
//! the error says which id the caller meant.

use utils::id::Id;

#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(transparent)]
pub struct SystemId(Id);

impl SystemId {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// A non-UUID passed where a system id was required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidSystemId {
    input: String,
    hint: Option<Hint>,
}

/// What the rejected text names among the known systems.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Hint {
    One { kind: &'static str, id: String },
    Several(Vec<Candidate>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    id: String,
    last_seen_at: Option<i64>,
}

impl std::fmt::Display for Candidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self
            .last_seen_at
            .and_then(utils::time::Timestamp::from_unix_seconds)
        {
            Some(t) => write!(f, "{} (last seen {})", self.id, t.to_rfc3339()),
            None => write!(f, "{} (this system)", self.id),
        }
    }
}

impl std::fmt::Display for InvalidSystemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.hint {
            Some(Hint::One { kind, id }) => write!(
                f,
                "expected a system id (UUID); `{}` is {kind} — its id is {id}",
                self.input
            ),
            Some(Hint::Several(candidates)) => {
                write!(
                    f,
                    "expected a system id (UUID); `{}` names {} systems — pass one of: ",
                    self.input,
                    candidates.len()
                )?;
                for (i, c) in candidates.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{c}")?;
                }
                Ok(())
            }
            None => write!(
                f,
                "expected a system id (UUID), got `{}` — `orca system list` shows each system's id",
                self.input
            ),
        }
    }
}

impl std::error::Error for InvalidSystemId {}

/// A system as far as name matching is concerned.
struct KnownSystem {
    id: String,
    names: Vec<String>,
    addrs: Vec<String>,
    /// `None` for this system.
    last_seen_at: Option<i64>,
}

/// Every system this host knows of: itself plus its non-departed mesh peers.
/// Only consulted on the error path, so a roster that cannot be read just
/// means no hint. Rows whose id is not a UUID are skipped: naming one in a
/// hint would point at an id the caller cannot pass.
fn known_systems() -> Vec<KnownSystem> {
    let db = db::pool::Db::process();
    let mut known = Vec::new();
    if let Some(id) = crate::host_identity::try_machine_id() {
        let mut names = vec![crate::host_identity::hostname().to_string()];
        if let Ok(Some(display)) = db.read(|c| db::settings::get(c, "host.display_name")) {
            names.push(display.trim().to_string());
        }
        known.push(KnownSystem {
            id: id.to_string(),
            names,
            addrs: Vec::new(),
            last_seen_at: None,
        });
    }
    let peers = db.read(|c| {
        let mut out = Vec::new();
        for p in db::mesh::list_peers(c)? {
            if p.departed_at.is_some() {
                continue;
            }
            let mut addrs: Vec<String> = db::host_addressing::list_peer_addresses(c, &p.peer_id)?
                .iter()
                .map(|r| r.value.clone())
                .collect();
            addrs.push(p.peer_addr);
            out.push(KnownSystem {
                id: p.peer_id,
                names: vec![p.peer_hostname],
                addrs,
                last_seen_at: Some(p.last_seen_at),
            });
        }
        Ok(out)
    });
    if let Ok(peers) = peers {
        known.extend(peers);
    }
    known.retain(|s| s.id.parse::<Id>().is_ok());
    known
}

/// The system(s) `input` names by hostname, display name or address. Several
/// rows for one system (same id) count as one.
fn name_match(input: &str, known: &[KnownSystem]) -> Option<Hint> {
    let matches_any = |values: &[String]| {
        values
            .iter()
            .any(|v| !v.is_empty() && v.eq_ignore_ascii_case(input))
    };
    let mut matches: Vec<(&'static str, &KnownSystem)> = known
        .iter()
        .filter_map(|s| {
            if matches_any(&s.names) {
                Some(("a hostname", s))
            } else if matches_any(&s.addrs) {
                Some(("an address", s))
            } else {
                None
            }
        })
        .collect();
    matches.sort_by(|a, b| {
        a.1.id
            .to_ascii_lowercase()
            .cmp(&b.1.id.to_ascii_lowercase())
            .then(b.1.last_seen_at.cmp(&a.1.last_seen_at))
    });
    matches.dedup_by(|a, b| a.1.id.eq_ignore_ascii_case(&b.1.id));
    match matches.as_slice() {
        [] => None,
        [(kind, s)] => Some(Hint::One {
            kind,
            id: s.id.clone(),
        }),
        several => Some(Hint::Several(
            several
                .iter()
                .map(|(_, s)| Candidate {
                    id: s.id.clone(),
                    last_seen_at: s.last_seen_at,
                })
                .collect(),
        )),
    }
}

impl std::str::FromStr for SystemId {
    type Err = InvalidSystemId;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse::<Id>().map(Self).map_err(|_| InvalidSystemId {
            input: s.to_string(),
            hint: name_match(s.trim(), &known_systems()),
        })
    }
}

impl std::ops::Deref for SystemId {
    type Target = str;

    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Display for SystemId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<Id> for SystemId {
    fn from(id: Id) -> Self {
        Self(id)
    }
}

impl From<SystemId> for String {
    fn from(id: SystemId) -> Self {
        id.0.into_string()
    }
}

impl<'de> serde::Deserialize<'de> for SystemId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

/// `deserialize_with` for an optional system id: a blank string is `None`,
/// since MCP clients send `""` for a field they leave empty.
pub fn deserialize_optional<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<SystemId>, D::Error> {
    use serde::Deserialize;
    match Option::<String>::deserialize(d)? {
        Some(s) if !s.trim().is_empty() => s.parse().map(Some).map_err(serde::de::Error::custom),
        _ => Ok(None),
    }
}

impl schemars::JsonSchema for SystemId {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "SystemId".into()
    }

    fn json_schema(_g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        utils::id::uuid_schema()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINT: &str = "019f9f7b-1176-7e40-9e30-4987d8d12dcb";
    const FREYR: &str = "019f9f7b-2222-7e40-9e30-4987d8d12dcb";

    fn system(id: &str, names: &[&str], addrs: &[&str], last_seen_at: Option<i64>) -> KnownSystem {
        KnownSystem {
            id: id.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
            addrs: addrs.iter().map(|a| a.to_string()).collect(),
            last_seen_at,
        }
    }

    fn known() -> Vec<KnownSystem> {
        vec![
            system(MINT, &["mint", "Mint Studio"], &[], None),
            system(FREYR, &["freyr"], &["10.0.0.15", "100.64.0.15"], Some(10)),
            // A second row for the same system (re-keyed / multi-homed) is
            // still one system.
            system(FREYR, &["freyr"], &["10.0.0.16"], Some(20)),
        ]
    }

    fn one(input: &str, known: &[KnownSystem]) -> (&'static str, String) {
        match name_match(input, known) {
            Some(Hint::One { kind, id }) => (kind, id),
            other => panic!("expected one match for {input}, got {other:?}"),
        }
    }

    #[test]
    fn uuid_parses() {
        let id: SystemId = MINT.parse().unwrap();
        assert_eq!(id.as_str(), MINT);
    }

    #[test]
    fn hostname_names_its_id() {
        let err = InvalidSystemId {
            input: "MINT".into(),
            hint: name_match("MINT", &known()),
        };
        assert_eq!(
            err.to_string(),
            format!("expected a system id (UUID); `MINT` is a hostname — its id is {MINT}")
        );
    }

    #[test]
    fn display_name_names_its_id() {
        assert_eq!(one("mint studio", &known()), ("a hostname", MINT.into()));
    }

    #[test]
    fn duplicate_rows_for_one_system_still_hint() {
        assert_eq!(one("freyr", &known()).1, FREYR);
    }

    #[test]
    fn any_known_address_names_its_id() {
        for addr in ["10.0.0.15", "10.0.0.16", "100.64.0.15"] {
            assert_eq!(one(addr, &known()), ("an address", FREYR.into()));
        }
    }

    #[test]
    fn shared_hostname_lists_each_candidate_with_last_seen() {
        let other = "019f9f7b-3333-7e40-9e30-4987d8d12dcb";
        let mut systems = known();
        systems.push(system(other, &["freyr"], &[], Some(1_790_000_000)));
        let err = InvalidSystemId {
            input: "freyr".into(),
            hint: name_match("freyr", &systems),
        };
        assert_eq!(
            err.to_string(),
            format!(
                "expected a system id (UUID); `freyr` names 2 systems — pass one of: \
                 {FREYR} (last seen 1970-01-01T00:00:20Z), \
                 {other} (last seen 2026-09-21T14:13:20Z)"
            )
        );
    }

    #[test]
    fn unknown_name_has_no_hint() {
        assert!(name_match("nope", &known()).is_none());
        assert!(name_match("", &[system(MINT, &[""], &[""], None)]).is_none());
        let err = InvalidSystemId {
            input: "nope".into(),
            hint: None,
        };
        assert!(
            err.to_string()
                .starts_with("expected a system id (UUID), got `nope`")
        );
    }

    #[derive(serde::Deserialize, Debug)]
    struct Args {
        #[serde(default, deserialize_with = "deserialize_optional")]
        id: Option<SystemId>,
    }

    #[test]
    fn blank_optional_id_is_none() {
        for json in [r#"{}"#, r#"{"id":null}"#, r#"{"id":""}"#, r#"{"id":"  "}"#] {
            let args: Args = serde_json::from_str(json).unwrap();
            assert!(args.id.is_none(), "{json}");
        }
        let args: Args = serde_json::from_str(&format!(r#"{{"id":"{MINT}"}}"#)).unwrap();
        assert_eq!(args.id.unwrap().as_str(), MINT);
    }

    #[test]
    fn schema_is_a_uuid_string() {
        let schema = schemars::schema_for!(Option<SystemId>);
        assert_eq!(schema.get("format").and_then(|f| f.as_str()), Some("uuid"));
    }
}
