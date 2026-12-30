use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as Atomic};
use std::sync::{Once, RwLock};
use std::time::Duration;
use utils::sync::RwLockExt;

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Finding, Health, HealthState, Mutation, SortDir};
use contract::network::{ProviderSeam, ProviderWire, SharedSeam};
use contract::paging::{ListQuery, Page};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::provider_registry::{ProviderChange, ProviderRegistry};
use contract::remediation::ManualSteps;
use contract::resource::{Method, Query, Resource};
use rusqlite::params;
use tokio::sync::MutexGuard;
use utils::BoxFuture;
use utils::id::Id;
use utils::json::JsonRpcValue;

const REFRESH_EVERY: Duration = Duration::from_mins(1);

const DESIRED_SQL: &str = "CREATE TABLE IF NOT EXISTS provided_desired (
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    spec_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (kind, name)
)";

const IDS_SQL: &str = "CREATE TABLE IF NOT EXISTS provided_ids (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (kind, id),
    UNIQUE (kind, name)
)";

inventory::submit! {
    macro_runtime::SchemaFragment { name: "provided_desired", sql: DESIRED_SQL }
}

inventory::submit! {
    macro_runtime::SchemaFragment { name: "provided_ids", sql: IDS_SQL }
}

pub(crate) struct ProvidedCache<T> {
    observed: RwLock<Option<ProviderSnapshot<T>>>,
    generation: AtomicU64,
    refreshing: AtomicBool,
    writes: tokio::sync::Mutex<()>,
    subscribed: Once,
    started: Once,
}

#[derive(Clone)]
struct ProviderSnapshot<T> {
    held: Vec<ProviderHolding<T>>,
    findings: Vec<Finding>,
}

#[derive(Clone)]
struct ProviderHolding<T> {
    spec: T,
    listed_by: Vec<String>,
    drifted: bool,
}

struct ServedSpec<T> {
    spec: T,
    listed_by: Vec<String>,
    findings: Vec<Finding>,
}

impl<T: Clone> ProvidedCache<T> {
    pub(crate) const fn empty() -> Self {
        Self {
            observed: RwLock::new(None),
            generation: AtomicU64::new(0),
            refreshing: AtomicBool::new(false),
            writes: tokio::sync::Mutex::const_new(()),
            subscribed: Once::new(),
            started: Once::new(),
        }
    }

    fn get(&self) -> Option<ProviderSnapshot<T>> {
        self.observed.read_now().clone()
    }

    fn generation(&self) -> u64 {
        self.generation.load(Atomic::SeqCst)
    }

    fn store(&self, generation: u64, observed: ProviderSnapshot<T>) {
        let mut slot = self.observed.write_now();
        if self.generation() == generation {
            *slot = Some(observed);
        }
    }

    fn update(&self, change: impl FnOnce(&mut ProviderSnapshot<T>)) {
        if let Some(observed) = self.observed.write_now().as_mut() {
            change(observed);
        }
    }

    fn invalidate(&self) {
        let mut slot = self.observed.write_now();
        self.generation.fetch_add(1, Atomic::SeqCst);
        *slot = None;
    }

    #[cfg(test)]
    pub(crate) fn forget(&self) {
        self.invalidate();
    }

    #[cfg(test)]
    pub(crate) fn invalidations(&self) -> u64 {
        self.generation()
    }
}

struct RefreshInFlight(&'static AtomicBool);

impl Drop for RefreshInFlight {
    fn drop(&mut self) {
        self.0.store(false, Atomic::SeqCst);
    }
}

pub(crate) trait Provided: Resource<Item = Self> + Clone {
    type Spec: ProviderWire + PartialEq;
    type Write: ProviderWire;

    fn registry()
    -> &'static ProviderRegistry<dyn ProviderSeam<Item = Self::Spec, Write = Self::Write>>;

    fn cache() -> &'static ProvidedCache<Self::Spec>;

    fn name(spec: &Self::Spec) -> &str;

    fn build(id: Id, spec: Self::Spec, health: Health) -> Self;

    fn validate(spec: &Self::Spec) -> Result<()>;

    fn resolve(spec: &Self::Spec) -> BoxFuture<'_, Result<Self::Write>>;
}

pub(crate) fn started<P: Provided>() {
    P::cache()
        .subscribed
        .call_once(|| P::registry().subscribe(invalidated::<P>));
    if !system::periodic::daemon_ready() || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    P::cache().started.call_once(|| {
        drop(system::periodic::spawn(
            system::periodic::PeriodicSpec {
                name: P::NAME,
                initial_delay: Duration::ZERO,
                interval: REFRESH_EVERY,
                record: system::periodic::Record::Every,
            },
            system::periodic::boxed(|| async {
                refresh::<P>().await;
                Ok(())
            }),
        ));
    });
}

fn invalidated<P: Provided>(_change: ProviderChange, _provider: &str) {
    P::cache().invalidate();
    kick::<P>();
}

fn kick<P: Provided>() {
    let refreshing = &P::cache().refreshing;
    if refreshing.swap(true, Atomic::SeqCst) {
        return;
    }
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            let done = RefreshInFlight(refreshing);
            runtime.spawn(async move {
                let _done = done;
                refresh::<P>().await;
            });
        }
        Err(_) => refreshing.store(false, Atomic::SeqCst),
    }
}

pub(crate) async fn refresh<P: Provided>() {
    refresh_holding::<P>(P::cache().writes.lock().await).await;
}

async fn refresh_holding<P: Provided>(_writing: MutexGuard<'static, ()>) {
    observe::<P>().await;
}

async fn observe<P: Provided>() -> ProviderSnapshot<P::Spec> {
    let cache = P::cache();
    let generation = cache.generation();
    let mut observed = ProviderSnapshot {
        held: Vec::new(),
        findings: Vec::new(),
    };
    let (mut unlisted, mut invalid) = (0_usize, 0_usize);
    for seam in P::registry().providers() {
        match seam.list().await {
            Ok(specs) => invalid += hold::<P>(&mut observed, seam.provider(), specs),
            Err(error) => {
                unlisted += 1;
                tracing::warn!(
                    resource = P::NAME,
                    provider = seam.provider(),
                    %error,
                    "a provider could not list its items"
                );
            }
        }
    }
    observed
        .findings
        .extend((unlisted > 0).then(|| unlisted_finding::<P>(unlisted)));
    observed
        .findings
        .extend((invalid > 0).then(|| invalid_finding::<P>(invalid)));
    cache.store(generation, observed.clone());
    observed
}

fn hold<P: Provided>(
    observed: &mut ProviderSnapshot<P::Spec>,
    provider: &str,
    specs: Vec<P::Spec>,
) -> usize {
    let mut invalid = 0;
    for spec in specs {
        if P::validate(&spec).is_err() {
            invalid += 1;
            continue;
        }
        match observed
            .held
            .iter_mut()
            .find(|held| P::name(&held.spec) == P::name(&spec))
        {
            Some(held) => {
                held.drifted |= held.spec != spec;
                held.listed_by.push(provider.to_owned());
            }
            None => observed.held.push(ProviderHolding {
                spec,
                listed_by: vec![provider.to_owned()],
                drifted: false,
            }),
        }
    }
    invalid
}

fn desired<P: Provided>() -> Result<Vec<P::Spec>> {
    db::pool::Db::process().read(|conn| {
        let mut stmt =
            conn.prepare("SELECT spec_json FROM provided_desired WHERE kind = ?1 ORDER BY name")?;
        let rows = stmt
            .query_map([P::NAME], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.iter()
            .map(|json| Ok(serde_json::from_str(json)?))
            .collect()
    })
}

fn record<P: Provided>(name: &str, next: Option<&P::Spec>) -> Result<()> {
    let spec_json = next.map(serde_json::to_string).transpose()?;
    db::pool::Db::process().write(|conn| {
        match spec_json {
            Some(json) => conn.execute(
                "INSERT INTO provided_desired (kind, name, spec_json, updated_at) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(kind, name) DO UPDATE SET \
                 spec_json = excluded.spec_json, updated_at = excluded.updated_at",
                params![P::NAME, name, json, utils::time::now_millis_since_epoch()],
            )?,
            None => conn.execute(
                "DELETE FROM provided_desired WHERE kind = ?1 AND name = ?2",
                params![P::NAME, name],
            )?,
        };
        Ok(())
    })
}

fn known_ids<P: Provided>() -> Result<HashMap<String, Id>> {
    db::pool::Db::process().read(|conn| {
        let mut stmt = conn.prepare("SELECT name, id FROM provided_ids WHERE kind = ?1")?;
        let rows = stmt
            .query_map([P::NAME], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(name, id)| Ok((name, id.parse()?)))
            .collect()
    })
}

fn identified<'a, P: Provided>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<HashMap<String, Id>> {
    let known = known_ids::<P>()?;
    let unseen: Vec<&str> = names
        .into_iter()
        .filter(|name| !known.contains_key(*name))
        .collect();
    if unseen.is_empty() {
        return Ok(known);
    }
    db::pool::Db::process().write(|conn| {
        for name in &unseen {
            conn.execute(
                "INSERT INTO provided_ids (kind, id, name) VALUES (?1, ?2, ?3) \
                 ON CONFLICT(kind, name) DO NOTHING",
                params![P::NAME, Id::mint().as_str(), name],
            )?;
        }
        Ok(())
    })?;
    known_ids::<P>()
}

fn id_for<P: Provided>(name: &str) -> Result<Id> {
    identified::<P>([name])?
        .remove(name)
        .ok_or_else(|| not_found::<P>(name))
}

pub(crate) fn name_of<P: Provided>(id: &Id) -> Result<String> {
    known_ids::<P>()?
        .into_iter()
        .find_map(|(name, known)| (known == *id).then_some(name))
        .ok_or_else(|| not_found::<P>(id))
}

fn renamed<P: Provided>(from: &str, to: &str) -> Result<()> {
    db::pool::Db::process().write(|conn| {
        conn.execute(
            "DELETE FROM provided_ids WHERE kind = ?1 AND name = ?2",
            params![P::NAME, to],
        )?;
        conn.execute(
            "UPDATE provided_ids SET name = ?3 WHERE kind = ?1 AND name = ?2",
            params![P::NAME, from, to],
        )?;
        Ok(())
    })
}

fn forgotten<P: Provided>(name: &str) -> Result<()> {
    db::pool::Db::process().write(|conn| {
        conn.execute(
            "DELETE FROM provided_ids WHERE kind = ?1 AND name = ?2",
            params![P::NAME, name],
        )?;
        Ok(())
    })
}

fn served<P: Provided>(
    observed: Option<&ProviderSnapshot<P::Spec>>,
    desired: Vec<P::Spec>,
) -> Vec<ServedSpec<P::Spec>> {
    let Some(observed) = observed else {
        return desired
            .into_iter()
            .map(|spec| ServedSpec {
                spec,
                listed_by: Vec::new(),
                findings: Vec::new(),
            })
            .collect();
    };
    let mut all: Vec<ServedSpec<P::Spec>> = observed
        .held
        .iter()
        .map(|held| {
            let name = P::name(&held.spec);
            let drifted = held.drifted
                || desired
                    .iter()
                    .any(|wanted| P::name(wanted) == name && *wanted != held.spec);
            ServedSpec {
                spec: held.spec.clone(),
                listed_by: held.listed_by.clone(),
                findings: drifted.then(drift_finding::<P>).into_iter().collect(),
            }
        })
        .collect();
    for spec in desired {
        if !all.iter().any(|s| P::name(&s.spec) == P::name(&spec)) {
            all.push(ServedSpec {
                spec,
                listed_by: Vec::new(),
                findings: vec![unrealized_finding::<P>()],
            });
        }
    }
    all
}

type Current<S> = (Vec<ServedSpec<S>>, Vec<Finding>);

fn current<P: Provided>() -> Result<Current<P::Spec>> {
    started::<P>();
    let observed = P::cache().get();
    if observed.is_none() {
        kick::<P>();
    }
    let findings = observed
        .as_ref()
        .map_or_else(|| vec![refreshing_finding::<P>()], |o| o.findings.clone());
    Ok((served::<P>(observed.as_ref(), desired::<P>()?), findings))
}

fn built<P: Provided>(served: Vec<ServedSpec<P::Spec>>) -> Result<Vec<P>> {
    let mut ids = identified::<P>(served.iter().map(|s| P::name(&s.spec)))?;
    served
        .into_iter()
        .map(|s| {
            let id = ids
                .remove(P::name(&s.spec))
                .ok_or_else(|| not_found::<P>(P::name(&s.spec)))?;
            Ok(P::build(id, s.spec, health_of(s.findings)))
        })
        .collect()
}

pub(crate) fn items<P: Provided>() -> Result<Vec<P>> {
    built::<P>(current::<P>()?.0)
}

pub(crate) fn page<P, const N: usize>(
    query: &Query<P>,
    keep: impl Fn(&P) -> bool,
    order: impl Fn(&P, &P, P::SortKey) -> Ordering,
    fields: impl Fn(&P) -> [&str; N],
) -> Result<Page<P>>
where
    P: Provided,
    P::SortKey: Copy,
{
    let (served, findings) = current::<P>()?;
    let items = built::<P>(served)?.into_iter().filter(keep).collect();
    Ok(paged(items, query, order, fields).with_findings(findings))
}

pub(crate) fn item<P: Provided>(id: &Id) -> Result<P> {
    let name = name_of::<P>(id)?;
    current::<P>()?
        .0
        .into_iter()
        .find(|s| P::name(&s.spec) == name)
        .map(|s| P::build(id.clone(), s.spec, health_of(s.findings)))
        .ok_or_else(|| not_found::<P>(id))
}

pub(crate) async fn create<P: Provided>(
    spec: P::Spec,
    args: JsonRpcValue,
    ctx: &ToolCtx,
) -> Result<Mutation<P>> {
    let name = P::name(&spec).to_owned();
    write::<P>(&name, Method::Create, args, ctx, |current| {
        if current.is_some() {
            return Err(contract::OrcaError::conflict(format!(
                "{} `{name}` already exists; patch it instead",
                P::NAME
            ))
            .into());
        }
        Ok(Some(spec))
    })
    .await
}

pub(crate) async fn patch<P: Provided>(
    id: &Id,
    args: JsonRpcValue,
    ctx: &ToolCtx,
    change: impl FnOnce(P::Spec) -> P::Spec,
) -> Result<Mutation<P>> {
    let name = name_of::<P>(id)?;
    write::<P>(&name, Method::Patch, args, ctx, |current| {
        current
            .map(|spec| Some(change(spec)))
            .ok_or_else(|| not_found::<P>(id))
    })
    .await
}

pub(crate) async fn delete<P: Provided>(
    id: &Id,
    args: JsonRpcValue,
    ctx: &ToolCtx,
) -> Result<Mutation<P>> {
    let name = name_of::<P>(id)?;
    write::<P>(&name, Method::Delete, args, ctx, |current| {
        current.map(|_| None).ok_or_else(|| not_found::<P>(id))
    })
    .await
}

async fn write<P: Provided>(
    name: &str,
    method: Method,
    args: JsonRpcValue,
    ctx: &ToolCtx,
    change: impl FnOnce(Option<P::Spec>) -> Result<Option<P::Spec>>,
) -> Result<Mutation<P>> {
    started::<P>();
    let cache = P::cache();
    let _writing = cache.writes.lock().await;
    let observed = match cache.get() {
        Some(observed) => observed,
        None => observe::<P>().await,
    };
    let all = served::<P>(Some(&observed), desired::<P>()?);
    let current = all
        .iter()
        .find(|s| P::name(&s.spec) == name)
        .map(|s| ServedSpec {
            spec: s.spec.clone(),
            listed_by: s.listed_by.clone(),
            findings: Vec::new(),
        });
    let next = change(current.as_ref().map(|s| s.spec.clone()))?;
    let after = next.as_ref().map_or(name, P::name).to_owned();
    if after != name && all.iter().any(|s| P::name(&s.spec) == after) {
        return Err(
            contract::OrcaError::conflict(format!("{} `{after}` already exists", P::NAME)).into(),
        );
    }
    let write = match &next {
        Some(spec) => {
            P::validate(spec)?;
            Some(P::resolve(spec).await?)
        }
        None => None,
    };
    let seams = targets::<P>(method, current.as_ref());
    if ctx.dry_run() {
        let plan = ExecutionPlan::generic(P::TOOLS.of(method).name, args.into()).detailed(
            format!("{} `{name}` would change as listed", P::NAME),
            vec![planned::<P>(name, write.is_some(), seams.len())],
        );
        return Ok(Mutation::Plan {
            plan: Box::new(plan),
        });
    }
    let id = id_for::<P>(name)?;
    let accepted = applied_by::<P>(&seams, write.as_ref(), name, &after).await;
    let refusals = seams.len() - accepted.len();
    let refused = (refusals > 0).then(|| refused_finding::<P>(method, refusals, seams.len()));
    let attempted = next
        .clone()
        .or_else(|| current.map(|s| s.spec))
        .ok_or_else(|| not_found::<P>(name))?;
    if !seams.is_empty() && accepted.is_empty() {
        if method == Method::Create {
            forgotten::<P>(name)?;
        }
        return Ok(Mutation::Applied {
            value: P::build(id, attempted, health_of(refused.into_iter().collect())),
        });
    }
    if after != name {
        record::<P>(name, None)?;
        renamed::<P>(name, &after)?;
    }
    record::<P>(&after, next.as_ref())?;
    if next.is_none() {
        forgotten::<P>(name)?;
    }
    cache.update(|observed| realized::<P>(observed, name, next, &accepted));
    let findings = served::<P>(cache.get().as_ref(), desired::<P>()?)
        .into_iter()
        .find(|s| P::name(&s.spec) == after)
        .map(|s| s.findings)
        .unwrap_or_default();
    Ok(Mutation::Applied {
        value: P::build(
            id,
            attempted,
            health_of(findings.into_iter().chain(refused).collect()),
        ),
    })
}

async fn applied_by<P: Provided>(
    seams: &[SharedSeam<P::Spec, P::Write>],
    write: Option<&P::Write>,
    name: &str,
    after: &str,
) -> Vec<String> {
    let mut accepted = Vec::new();
    for seam in seams {
        let result = match write {
            Some(write) if after != name => match seam.upsert(write).await {
                Ok(()) => seam.remove(name).await,
                refused @ Err(_) => refused,
            },
            Some(write) => seam.upsert(write).await,
            None => seam.remove(name).await,
        };
        match result {
            Ok(()) => accepted.push(seam.provider().to_owned()),
            Err(error) => tracing::warn!(
                resource = P::NAME,
                provider = seam.provider(),
                %error,
                "a provider refused a change"
            ),
        }
    }
    accepted
}

fn targets<P: Provided>(
    method: Method,
    current: Option<&ServedSpec<P::Spec>>,
) -> Vec<SharedSeam<P::Spec, P::Write>> {
    let seams = P::registry().providers();
    match current {
        Some(served) if method != Method::Create && !served.listed_by.is_empty() => seams
            .into_iter()
            .filter(|seam| served.listed_by.iter().any(|p| p == seam.provider()))
            .collect(),
        Some(_) | None => seams,
    }
}

fn realized<P: Provided>(
    observed: &mut ProviderSnapshot<P::Spec>,
    name: &str,
    next: Option<P::Spec>,
    accepted: &[String],
) {
    let before = observed
        .held
        .iter()
        .position(|held| P::name(&held.spec) == name)
        .map(|at| observed.held.remove(at));
    let listed_by: Vec<String> = match &next {
        Some(_) => accepted.to_vec(),
        None => before.as_ref().map_or_else(Vec::new, |held| {
            held.listed_by
                .iter()
                .filter(|p| !accepted.contains(p))
                .cloned()
                .collect()
        }),
    };
    if let Some(spec) = next.or_else(|| before.map(|held| held.spec))
        && !listed_by.is_empty()
    {
        observed.held.push(ProviderHolding {
            spec,
            listed_by,
            drifted: false,
        });
    }
}

fn planned<P: Provided>(name: &str, upsert: bool, providers: usize) -> PlannedChange {
    let action = if upsert { "upsert" } else { "remove" };
    let detail = match providers {
        0 => "no provider receives this change".to_owned(),
        1 => "via 1 provider".to_owned(),
        n => format!("via {n} providers"),
    };
    PlannedChange::new(format!("{}.{name}", P::NAME), action).with_detail(detail)
}

fn finding(id: String, cause: String, steps: ManualSteps) -> Finding {
    Finding {
        id,
        cause,
        remediation: vec![steps.into()],
        dismissed: false,
    }
}

fn unrealized_finding<P: Provided>() -> Finding {
    let id = format!("{}.unrealized", P::NAME);
    if P::registry().providers().is_empty() {
        return finding(
            id,
            format!(
                "No plugin provides {}s, so this one is not applied anywhere.",
                P::NAME
            ),
            ManualSteps::new(format!("No installed plugin realizes {}s", P::NAME)).step(
                "Install a provider",
                format!(
                    "Install a plugin that provides {}s, such as a router or firewall plugin.",
                    P::NAME
                ),
            ),
        );
    }
    finding(
        id,
        format!(
            "No provider holds this {}, so it is not applied anywhere.",
            P::NAME
        ),
        ManualSteps::new("No provider holds it").step(
            "Patch or retry",
            format!(
                "Patch this {} or retry the write; orca sends it to every provider.",
                P::NAME
            ),
        ),
    )
}

fn refreshing_finding<P: Provided>() -> Finding {
    finding(
        format!("{}.refreshing", P::NAME),
        format!(
            "orca is still reading {}s from their providers; this shows the desired state.",
            P::NAME
        ),
        ManualSteps::new("Providers are read in the background").step(
            "Read it again",
            "List or get it again in a moment to see what the providers hold.",
        ),
    )
}

fn drift_finding<P: Provided>() -> Finding {
    finding(
        format!("{}.drift", P::NAME),
        format!(
            "Providers disagree on this {}, or hold a version other than the desired one.",
            P::NAME
        ),
        ManualSteps::new("The providers have drifted").step(
            "Patch it",
            format!(
                "Patch this {} with the fields you want; orca writes them to every provider that holds it.",
                P::NAME
            ),
        ),
    )
}

fn unlisted_finding<P: Provided>(count: usize) -> Finding {
    finding(
        format!("{}.unlisted", P::NAME),
        format!(
            "{count} provider(s) could not list their {}s, so what they hold is not shown.",
            P::NAME
        ),
        ManualSteps::new("A provider could not be read").step(
            "Check the provider",
            "Check that the provider plugin is running and can reach what it manages.",
        ),
    )
}

fn invalid_finding<P: Provided>(count: usize) -> Finding {
    finding(
        format!("{}.invalid", P::NAME),
        format!(
            "{count} {} item(s) listed by a provider failed validation and are not served.",
            P::NAME
        ),
        ManualSteps::new("A provider holds items orca cannot accept").step(
            "Correct them on the provider",
            format!(
                "Fix or remove the invalid {}s where the provider manages them.",
                P::NAME
            ),
        ),
    )
}

fn refused_finding<P: Provided>(method: Method, refusals: usize, targets: usize) -> Finding {
    let verb = method.verb();
    finding(
        format!("{}.refused", P::NAME),
        format!(
            "{refusals} of {targets} provider(s) could not apply the {} {verb}.",
            P::NAME
        ),
        ManualSteps::new("A provider refused the change").step(
            format!("Retry the {verb}"),
            format!(
                "Run the {} {verb} again once the provider is reachable.",
                P::NAME
            ),
        ),
    )
}

pub(crate) const fn health_of(findings: Vec<Finding>) -> Health {
    Health {
        state: if findings.is_empty() {
            HealthState::Ok
        } else {
            HealthState::Degraded
        },
        findings,
    }
}

pub(crate) fn paged<R, const N: usize>(
    mut items: Vec<R>,
    query: &Query<R>,
    order: impl Fn(&R, &R, R::SortKey) -> Ordering,
    fields: impl Fn(&R) -> [&str; N],
) -> Page<R>
where
    R: Resource<Item = R>,
    R::SortKey: Copy,
{
    if let Some(sort) = &query.sort {
        items.sort_by(|a, b| sort.dir.apply(order(a, b, sort.key)));
    }
    ListQuery {
        search: query.q.clone(),
        page: query.page_params(),
    }
    .apply(items, fields)
}

trait Directed {
    fn apply(self, ordering: Ordering) -> Ordering;
}

impl Directed for SortDir {
    fn apply(self, ordering: Ordering) -> Ordering {
        match self {
            Self::Asc => ordering,
            Self::Desc => ordering.reverse(),
        }
    }
}

fn not_found<P: Provided>(key: &str) -> anyhow::Error {
    contract::OrcaError::not_found(format!("no {} `{key}`", P::NAME))
        .with_code(format!("{}.not_found", P::NAME))
        .into()
}

pub(crate) fn set(current: Option<String>, change: Option<String>) -> Option<String> {
    match change {
        Some(value) if value.trim().is_empty() => None,
        Some(value) => Some(value.trim().to_owned()),
        None => current,
    }
}

pub(crate) fn invalid_field(field: &str, problem: impl Into<String>) -> anyhow::Error {
    contract::OrcaError::invalid(problem)
        .with_code("args.invalid")
        .with_field(field)
        .into()
}

pub(crate) fn json<T: serde::Serialize>(value: &T) -> JsonRpcValue {
    serde_json::to_value(value).unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Arc;

    use contract::ToolCtx;

    pub(crate) fn ctx(dry_run: bool) -> ToolCtx {
        let config = contract::config::Config::under(std::path::Path::new("/tmp"));
        let mut ctx = ToolCtx::new(Arc::new(config));
        ctx.set_dry_run(dry_run);
        ctx
    }

    pub(crate) fn in_db(test: impl AsyncFnOnce()) {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(test());
        });
    }
}
