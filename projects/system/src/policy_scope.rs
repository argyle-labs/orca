//! Policy rows layered fleet → class → member: the most specific scope wins.

use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Fleet,
    Class(String),
    Member(String),
}

impl Scope {
    pub(crate) fn parse(s: &str) -> anyhow::Result<Self> {
        let s = s.trim();
        if s == "fleet" {
            return Ok(Self::Fleet);
        }
        match s.split_once(':') {
            Some(("class", c)) if !c.trim().is_empty() => Ok(Self::Class(c.trim().to_owned())),
            Some(("member", m)) if !m.trim().is_empty() => Ok(Self::Member(m.trim().to_owned())),
            _ => anyhow::bail!("scope `{s}` must be `fleet`, `class:<name>` or `member:<id>`"),
        }
    }

    pub(crate) fn token(&self) -> String {
        match self {
            Self::Fleet => "fleet".to_owned(),
            Self::Class(c) => format!("class:{c}"),
            Self::Member(m) => format!("member:{m}"),
        }
    }
}

/// Only rows this member wrote through the admin-gated upsert count: replicas carry a
/// sender-asserted `updated_by` that cannot be verified here. `member:<id>` must be
/// owned by `<id>`; `fleet`/`class:*` must name an admin writer.
pub(crate) fn trusted_by_name(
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

pub(crate) fn writer_is_admin(conn: &rusqlite::Connection, updated_by: &str) -> bool {
    updated_by == LOCAL_WRITER
        || identities::users::find_by_id(conn, updated_by)
            .ok()
            .flatten()
            .is_some_and(|u| dispatch::tool_roles::satisfies(&u.role, "admin"))
}

pub struct MemberClassProbe(pub fn(Option<&Path>) -> Option<&'static str>);

inventory::collect!(MemberClassProbe);

pub(crate) fn member_classes(orca_home: Option<&Path>) -> Vec<String> {
    let mut classes: Vec<String> = inventory::iter::<MemberClassProbe>
        .into_iter()
        .filter_map(|probe| (probe.0)(orca_home))
        .map(str::to_owned)
        .collect();
    classes.sort_unstable();
    classes
}

pub(crate) const LOCAL_WRITER: &str = "cli";

/// Rows are read only by the member that wrote them until #1249 replicates
/// them, so another member's layer would be stored and never applied.
pub(crate) fn scope_write_check(scope: &Scope, local: &str) -> anyhow::Result<Option<String>> {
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
