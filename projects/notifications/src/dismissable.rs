use anyhow::Result;
use contract::unit::UnitId;
use db::table::{SqlValue, Table};
use utils::id::Id;
use utils::time::Timestamp;
use utils::url::WebUrl;

#[derive::orca_struct(
    args,
    copy,
    eq,
    ord,
    rename_all = "lowercase",
    description = "Severity ladder. Ordered so `>= Error` is meaningful for audience routing."
)]
#[schemars(rename = "NotificationSeverity")]
pub enum Severity {
    Info,
    Warn,
    Error,
    Critical,
}

impl Severity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Critical => "critical",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "info" => Self::Info,
            "warn" | "warning" => Self::Warn,
            "error" => Self::Error,
            "critical" | "crit" | "alert" => Self::Critical,
            other => anyhow::bail!("unknown severity `{other}`"),
        })
    }
}

#[derive::orca_struct(
    args,
    copy,
    eq,
    rename_all = "lowercase",
    description = "Who an alert is for."
)]
#[schemars(rename = "NotificationAudience")]
pub enum Audience {
    User,
    System,
}

impl Audience {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::System => "system",
        }
    }
}

#[derive::orca_struct(
    args,
    copy,
    eq,
    rename_all = "lowercase",
    description = "Lifecycle state."
)]
#[schemars(rename = "NotificationState")]
pub enum State {
    #[orca(description = "Live and (if user-audience) shown to the user.")]
    Active,
    #[orca(description = "User dismissed it. A later re-raise reactivates it.")]
    Dismissed,
    #[orca(description = "\"Ignore permanently\" — a later re-raise is a no-op.")]
    Suppressed,
}

#[derive::orca_struct(
    omit_empty,
    eq,
    default,
    description = "How to fix an alert: a URL to follow, a diagnostics repair, or an action on a unit."
)]
pub struct Fix {
    #[orca(optional)]
    pub url: Option<WebUrl>,
    #[orca(
        optional,
        description = "The diagnostics provider that owns the repair."
    )]
    pub provider: Option<String>,
    #[orca(optional, description = "The provider's repair to run.")]
    pub repair_id: Option<String>,
    #[orca(optional, description = "The unit the action runs on.")]
    pub unit: Option<UnitId>,
    #[orca(optional, description = "The unit action to run.")]
    pub action: Option<String>,
}

db::text_column!(Severity);
db::text_column!(Audience);
db::text_column!(State);
db::json_column!(Fix);

#[derive(derive::SqlRow)]
#[sql(table = "dismissable_notifications", key = "key", resource)]
#[derive::orca_struct(
    description = "An alert: something orca or an external source raised, until it is dismissed or suppressed.",
    filter(name = AlertFilter, description = "Which alerts a list returns."),
    sort(name = AlertSortKey, description = "What an alert list is ordered by.")
)]
pub struct Notification {
    pub id: Id,
    #[orca(
        filter,
        search,
        description = "Stable dedup id, e.g. `unraid:<host>:<src_id>` or `diag:<provider>:<id>`."
    )]
    pub key: String,
    #[orca(
        filter,
        search,
        description = "Where it came from, e.g. `unraid@<host>`."
    )]
    pub source: String,
    #[orca(
        optional,
        description = "The source's own id, used to dismiss it at the source."
    )]
    pub source_ref: Option<String>,
    #[orca(filter, sort)]
    pub severity: Severity,
    #[orca(filter, description = "The user can act on it.")]
    pub actionable: bool,
    #[orca(optional)]
    pub fix: Option<Fix>,
    #[orca(search)]
    pub title: String,
    #[orca(optional)]
    pub body: Option<String>,
    #[orca(
        filter,
        description = "`user` when it is actionable or at least `error`."
    )]
    pub audience: Audience,
    #[orca(filter)]
    pub state: State,
    #[orca(optional, filter(ty = Id), description = "The user it is aimed at.")]
    pub user_id: Option<Id>,
    #[orca(sort)]
    pub created_at: Timestamp,
    #[orca(sort(default))]
    pub updated_at: Timestamp,
}

#[derive::orca_struct(args, no_default, description = "Address an alert by id.")]
pub struct AlertKey {
    #[arg(long)]
    pub id: Id,
}

#[derive::orca_struct(
    args,
    no_default,
    description = "Raise an alert. Raising a key again updates it and reactivates a dismissed one; a suppressed key stays suppressed."
)]
pub struct RaiseInput {
    #[arg(long)]
    pub key: String,
    #[arg(long)]
    pub source: String,
    #[arg(long)]
    #[orca(optional)]
    pub source_ref: Option<String>,
    #[arg(long)]
    pub severity: Severity,
    #[arg(long)]
    #[orca(default)]
    pub actionable: bool,
    #[arg(long, value_parser = contract::api::parse_json::<Fix>)]
    #[orca(optional)]
    pub fix: Option<Fix>,
    #[arg(long)]
    pub title: String,
    #[arg(long)]
    #[orca(optional)]
    pub body: Option<String>,
    #[arg(long)]
    #[orca(optional)]
    pub user_id: Option<Id>,
}

#[derive::orca_struct(
    args,
    copy,
    default,
    description = "Dismiss, suppress or reactivate an alert."
)]
pub struct AlertChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "`dismissed` acknowledges it and dismisses it at its source when the source can; `suppressed` ignores it for good."
    )]
    pub state: Option<State>,
}

type AlertRows = Table<Notification>;

#[must_use]
pub fn derive_audience(severity: Severity, actionable: bool) -> Audience {
    if actionable || severity >= Severity::Error {
        Audience::User
    } else {
        Audience::System
    }
}

pub fn raise(input: &RaiseInput) -> Result<Notification> {
    let existing = get(&input.key)?;
    if let Some(found) = existing.as_ref().filter(|n| n.state == State::Suppressed) {
        return Ok(found.clone());
    }
    let now = utils::time::now();
    let row = Notification {
        id: existing.as_ref().map_or_else(Id::mint, |n| n.id.clone()),
        key: input.key.clone(),
        source: input.source.clone(),
        source_ref: input.source_ref.clone(),
        severity: input.severity,
        actionable: input.actionable,
        fix: input.fix.clone().filter(|f| *f != Fix::default()),
        title: input.title.clone(),
        body: input.body.clone(),
        audience: derive_audience(input.severity, input.actionable),
        state: State::Active,
        user_id: input.user_id.clone(),
        created_at: existing.as_ref().map_or(now, |n| n.created_at),
        updated_at: now,
    };
    AlertRows::upsert(&row)?;
    get(&input.key)?.ok_or_else(|| anyhow::anyhow!("alert `{}` vanished after raise", input.key))
}

pub fn set_state(key: &str, state: State) -> Result<Option<Notification>> {
    AlertRows::set(
        &[
            ("state", db::table::value(&state)?),
            ("updated_at", db::table::value(&utils::time::now())?),
        ],
        &[("key", SqlValue::Text(key.to_owned()))],
    )?;
    get(key)
}

pub fn dismiss(key: &str) -> Result<Option<Notification>> {
    set_state(key, State::Dismissed)
}

pub fn suppress(key: &str) -> Result<Option<Notification>> {
    set_state(key, State::Suppressed)
}

pub fn get(key: &str) -> Result<Option<Notification>> {
    AlertRows::get(&key)
}

pub fn list(filter: &AlertFilter) -> Result<Vec<Notification>> {
    use contract::resource::Filterable;
    Ok(AlertRows::all()?
        .into_iter()
        .filter(|n| filter.matches(n))
        .collect())
}

pub const AUDIT_SOURCE: &str = "diagnostics:";

#[derive(Debug, Default)]
pub struct OpenAudits(Vec<Notification>);

impl OpenAudits {
    pub fn load(providers: &[&str]) -> Result<Self> {
        let active = db::table::value(&State::Active)?;
        let mut open = Vec::new();
        for provider in providers {
            open.extend(AlertRows::matching(&[
                (
                    "source",
                    SqlValue::Text(format!("{AUDIT_SOURCE}{provider}")),
                ),
                ("state", active.clone()),
            ])?);
        }
        Ok(Self(open))
    }

    #[must_use]
    pub fn health(
        &self,
        mut health: contract::api::Health,
        keyed: impl Fn(&str, &str) -> bool,
    ) -> contract::api::Health {
        let found: Vec<contract::api::Finding> = self
            .0
            .iter()
            .filter(|n| {
                let provider = n.source.strip_prefix(AUDIT_SOURCE).unwrap_or_default();
                n.source_ref.as_deref().is_some_and(|id| keyed(provider, id))
            })
            .map(|n| contract::api::Finding {
                id: n.key.clone(),
                cause: n
                    .body
                    .as_ref()
                    .map_or_else(|| n.title.clone(), |body| format!("{}: {body}", n.title)),
                remediation: vec![
                    contract::ManualSteps::new(n.title.clone())
                        .step(
                            "Resolve it",
                            format!(
                                "Fix the cause; the alert clears on the next audit. Run `orca alerts patch --id {} --state dismissed` to acknowledge it.",
                                n.id
                            ),
                        )
                        .into(),
                ],
                dismissed: false,
            })
            .collect();
        if !found.is_empty() && health.state == contract::api::HealthState::Ok {
            health.state = contract::api::HealthState::Degraded;
        }
        health.findings.extend(found);
        health
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(key: &str, sev: Severity, actionable: bool) -> RaiseInput {
        RaiseInput {
            key: key.into(),
            source: "test".into(),
            source_ref: None,
            severity: sev,
            actionable,
            fix: None,
            title: "t".into(),
            body: None,
            user_id: None,
        }
    }

    fn in_db(f: fn()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("orca.db"), || {
            drop(db::open_default().unwrap());
            f();
        });
    }

    #[test]
    fn open_audit_alerts_degrade_only_the_items_they_name() {
        in_db(|| {
            let mut open = input("diag:p:share-a", Severity::Warn, false);
            open.source = format!("{AUDIT_SOURCE}p");
            open.source_ref = Some("share-a".into());
            raise(&open).unwrap();
            let mut cleared = open;
            cleared.key = "diag:p:share-b".into();
            cleared.source_ref = Some("share-b".into());
            raise(&cleared).unwrap();
            dismiss("diag:p:share-b").unwrap();
            let audits = OpenAudits::load(&["p"]).unwrap();
            let ok = contract::api::Health {
                state: contract::api::HealthState::Ok,
                findings: Vec::new(),
            };
            let a = audits.health(ok.clone(), |_, id| id == "share-a");
            assert_eq!(a.state, contract::api::HealthState::Degraded);
            assert_eq!(a.findings[0].id, "diag:p:share-a");
            let b = audits.health(ok, |_, id| id == "share-b");
            assert!(b.findings.is_empty());
        });
    }

    #[test]
    fn audience_policy_user_on_error_or_actionable() {
        assert_eq!(derive_audience(Severity::Info, false), Audience::System);
        assert_eq!(derive_audience(Severity::Warn, false), Audience::System);
        assert_eq!(derive_audience(Severity::Warn, true), Audience::User);
        assert_eq!(derive_audience(Severity::Error, false), Audience::User);
        assert_eq!(derive_audience(Severity::Critical, false), Audience::User);
    }

    #[test]
    fn raise_is_an_upsert_that_keeps_id_and_created_at() {
        in_db(|| {
            let first = raise(&input("k", Severity::Info, false)).unwrap();
            let mut second = input("k", Severity::Error, false);
            second.title = "updated".into();
            let n = raise(&second).unwrap();
            assert_eq!(n.id, first.id);
            assert_eq!(n.created_at, first.created_at);
            assert_eq!(n.title, "updated");
            assert_eq!(n.audience, Audience::User);
            assert_eq!(get("k").unwrap().unwrap().title, "updated");
            assert_eq!(list(&AlertFilter::default()).unwrap().len(), 1);
        });
    }

    #[test]
    fn a_dismissed_alert_reactivates_and_a_suppressed_one_stays() {
        in_db(|| {
            raise(&input("d", Severity::Error, false)).unwrap();
            assert_eq!(dismiss("d").unwrap().unwrap().state, State::Dismissed);
            assert_eq!(
                raise(&input("d", Severity::Error, false)).unwrap().state,
                State::Active
            );
            raise(&input("s", Severity::Error, false)).unwrap();
            suppress("s").unwrap();
            let mut louder = input("s", Severity::Critical, true);
            louder.title = "ignored".into();
            let n = raise(&louder).unwrap();
            assert_eq!(n.state, State::Suppressed);
            assert_eq!(n.title, "t");
        });
    }

    #[test]
    fn fix_round_trips_and_an_empty_fix_is_dropped() {
        in_db(|| {
            let mut with_fix = input("f", Severity::Error, true);
            with_fix.fix = Some(Fix {
                provider: Some("proxmox".into()),
                repair_id: Some("install-qemu-guest-agent".into()),
                url: Some("https://example.invalid/docs".parse().unwrap()),
                ..Fix::default()
            });
            raise(&with_fix).unwrap();
            let fix = get("f").unwrap().unwrap().fix.unwrap();
            assert_eq!(fix.repair_id.as_deref(), Some("install-qemu-guest-agent"));
            let mut empty = input("e", Severity::Info, false);
            empty.fix = Some(Fix::default());
            raise(&empty).unwrap();
            assert!(get("e").unwrap().unwrap().fix.is_none());
        });
    }

    #[test]
    fn the_generated_filter_selects_by_state_and_audience() {
        in_db(|| {
            raise(&input("sys", Severity::Info, false)).unwrap();
            raise(&input("usr", Severity::Error, false)).unwrap();
            dismiss("usr").unwrap();
            let active = list(&AlertFilter {
                state: Some(State::Active),
                ..AlertFilter::default()
            })
            .unwrap();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].key, "sys");
            let user = list(&AlertFilter {
                audience: Some(Audience::User),
                ..AlertFilter::default()
            })
            .unwrap();
            assert_eq!(user[0].key, "usr");
        });
    }

    #[test]
    fn dismissing_a_missing_key_is_none() {
        in_db(|| assert!(dismiss("nope").unwrap().is_none()));
    }
}
