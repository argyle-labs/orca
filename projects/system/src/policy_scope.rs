use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Fleet,
    Class(String),
    Member(String),
}

impl Scope {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let s = s.trim();
        if s == "fleet" {
            return Ok(Self::Fleet);
        }
        match s.split_once(':') {
            Some(("class", c)) if !c.trim().is_empty() => Ok(Self::Class(c.trim().to_owned())),
            Some(("member", m)) if !m.trim().is_empty() => Ok(Self::Member(m.trim().to_owned())),
            _ => Err(contract::OrcaError::invalid_field(
                "scope",
                format!("scope `{s}` must be `fleet`, `class:<name>` or `member:<id>`"),
            )),
        }
    }

    #[must_use]
    pub fn token(&self) -> String {
        match self {
            Self::Fleet => "fleet".to_owned(),
            Self::Class(c) => format!("class:{c}"),
            Self::Member(m) => format!("member:{m}"),
        }
    }
}

pub fn trusted_by_name(
    rows: Vec<db::config_store::ConfigRow>,
    local: &str,
    is_admin: impl Fn(&str) -> bool,
) -> (HashMap<String, String>, Vec<String>) {
    let mut best: HashMap<String, db::config_store::ConfigRow> = HashMap::new();
    let mut ignored = Vec::new();
    for r in rows {
        let trusted = !r.is_replica
            && r.host_owner == local
            && match Scope::parse(&r.name) {
                Ok(Scope::Member(id)) => id == r.host_owner,
                Ok(Scope::Fleet | Scope::Class(_)) => is_admin(&r.updated_by),
                Err(_) => false,
            };
        if !trusted {
            ignored.push(format!("{}@{}", r.name, r.host_owner));
            continue;
        }
        let newer = best
            .get(&r.name)
            .is_none_or(|b| (&r.updated_at, &r.id) > (&b.updated_at, &b.id));
        if newer {
            best.insert(r.name.clone(), r);
        }
    }
    ignored.sort();
    (
        best.into_iter().map(|(k, r)| (k, r.json)).collect(),
        ignored,
    )
}

#[must_use]
pub fn writer_is_admin(updated_by: &str) -> bool {
    updated_by == LOCAL_WRITER
        || db::pool::Db::process()
            .read(|c| identities::users::find_by_id(c, updated_by))
            .ok()
            .flatten()
            .is_some_and(|u| {
                dispatch::tool_roles::satisfies(&u.role, contract::roles::RoleName::Admin.as_str())
            })
}

#[derive(Clone, Copy, Debug)]
pub struct MemberClassProbe(pub fn(Option<&Path>) -> Option<&'static str>);

inventory::collect!(MemberClassProbe);

pub fn member_classes(orca_home: Option<&Path>) -> Vec<String> {
    let mut classes: Vec<String> = inventory::iter::<MemberClassProbe>
        .into_iter()
        .filter_map(|probe| (probe.0)(orca_home))
        .map(str::to_owned)
        .collect();
    classes.sort_unstable();
    classes
}

pub const LOCAL_WRITER: &str = "cli";

#[derive(Debug)]
pub struct ScopeWrite {
    pub local: String,
    pub scope: Scope,
    pub warning: Option<String>,
}

impl ScopeWrite {
    pub fn resolve(raw: Option<&str>) -> anyhow::Result<Self> {
        let local = crate::host_identity::machine_id().to_owned();
        let scope = match raw {
            Some(s) => Scope::parse(s)?,
            None => Scope::Member(local.clone()),
        };
        let warning = scope_write_check(&scope, &local)?;
        Ok(Self {
            local,
            scope,
            warning,
        })
    }

    pub fn store(&self, noun: &str, json: &str, ctx: &contract::ToolCtx) -> anyhow::Result<bool> {
        let updated_by = ctx
            .verified_caller()
            .map_or_else(|| LOCAL_WRITER.to_owned(), |c| c.user_id.clone());
        db::pool::Db::process().write(|conn| {
            db::config_store::set(
                conn,
                &self.local,
                db::config_store::RowKey {
                    host_owner: &self.local,
                    noun,
                    name: &self.scope.token(),
                },
                json,
                &updated_by,
            )
        })
    }
}

pub fn scope_write_check(scope: &Scope, local: &str) -> anyhow::Result<Option<String>> {
    match scope {
        Scope::Member(id) if id != local => {
            anyhow::bail!("scope `member:{id}` must name this member (`member:{local}`)")
        }
        Scope::Member(_) => Ok(None),
        Scope::Fleet | Scope::Class(_) => Ok(Some(format!(
            "scope `{}` applies only on this member until fleet replication lands (#1249)",
            scope.token()
        ))),
    }
}

fn scope_preference(local: &str, classes: &[String]) -> Vec<String> {
    std::iter::once(Scope::Member(local.to_owned()).token())
        .chain(classes.iter().map(|c| Scope::Class(c.clone()).token()))
        .chain(std::iter::once(Scope::Fleet.token()))
        .collect()
}

fn pick<T: serde::de::DeserializeOwned + Default>(
    noun: &str,
    by_name: &HashMap<String, String>,
    preference: &[String],
) -> T {
    preference
        .iter()
        .find_map(|name| by_name.get(name))
        .and_then(|json| {
            wire::stored::decode(noun, json)
                .map_err(|e| tracing::warn!("{noun} config row is unreadable: {e}"))
                .ok()
        })
        .unwrap_or_default()
}

#[must_use]
pub fn load_most_specific<T: serde::de::DeserializeOwned + Default>(noun: &str) -> T {
    let local = crate::host_identity::machine_id().to_owned();
    let classes = member_classes(files::ops::orca_home().as_deref());
    let stored = db::pool::Db::process()
        .read(|conn| db::config_store::list(conn, Some(noun), None))
        .map(|rows| trusted_by_name(rows, &local, writer_is_admin).0);
    match stored {
        Ok(by_name) => pick(noun, &by_name, &scope_preference(&local, &classes)),
        Err(e) => {
            tracing::warn!("{noun} config read failed, using defaults: {e:#}");
            T::default()
        }
    }
}

#[cfg(test)]
mod most_specific_tests {
    use super::*;

    #[orca::object(eq, default)]
    struct Knob {
        idle_days: Option<u64>,
    }

    #[test]
    fn the_member_row_wins_over_class_and_fleet() {
        let pref = scope_preference("m1", &["ci-runner".to_owned()]);
        assert_eq!(pref, ["member:m1", "class:ci-runner", "fleet"]);
        let mut rows = HashMap::new();
        rows.insert("fleet".to_owned(), r#"{"idleDays":30}"#.to_owned());
        rows.insert("class:ci-runner".to_owned(), r#"{"idleDays":3}"#.to_owned());
        assert_eq!(pick::<Knob>("t", &rows, &pref).idle_days, Some(3));
        rows.insert("member:m1".to_owned(), r#"{"idleDays":1}"#.to_owned());
        assert_eq!(pick::<Knob>("t", &rows, &pref).idle_days, Some(1));
    }

    #[test]
    fn a_stored_row_with_a_removed_field_still_applies() {
        let pref = scope_preference("m1", &[]);
        let mut rows = HashMap::new();
        rows.insert(
            "member:m1".to_owned(),
            r#"{"idleDays":4,"retiredKnob":true}"#.to_owned(),
        );
        assert_eq!(pick::<Knob>("t", &rows, &pref).idle_days, Some(4));
    }
}
