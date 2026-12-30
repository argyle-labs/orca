use std::cmp::Ordering;
use std::sync::{PoisonError, RwLock};

use anyhow::Result;
use contract::ToolCtx;
use contract::api::{Finding, Health, HealthState, Mutation, SortDir};
use contract::network::{ProviderSeam, ProviderWire, SharedSeam};
use contract::paging::{ListQuery, Page};
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::provider_registry::ProviderRegistry;
use contract::remediation::ManualSteps;
use contract::resource::{Query, Resource};
use utils::BoxFuture;

pub(crate) struct ProvidedCache<T>(RwLock<Option<Vec<T>>>);

impl<T: Clone> ProvidedCache<T> {
    pub(crate) const fn empty() -> Self {
        Self(RwLock::new(None))
    }

    fn get(&self) -> Option<Vec<T>> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set(&self, items: Option<Vec<T>>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = items;
    }

    #[cfg(test)]
    pub(crate) fn forget(&self) {
        self.set(None);
    }
}

pub(crate) trait Provided: Resource<Item = Self> + Clone {
    type Spec: ProviderWire + PartialEq;
    type Write: ProviderWire;

    fn registry()
    -> &'static ProviderRegistry<dyn ProviderSeam<Item = Self::Spec, Write = Self::Write>>;

    fn cache() -> &'static ProvidedCache<Self::Spec>;

    fn name(spec: &Self::Spec) -> &str;

    fn build(spec: Self::Spec, health: Health) -> Self;

    fn validate(spec: &Self::Spec) -> Result<()>;

    fn resolve(spec: &Self::Spec) -> BoxFuture<'_, Result<Self::Write>>;
}

pub(crate) async fn specs<P: Provided>() -> Vec<P::Spec> {
    match P::cache().get() {
        Some(specs) => specs,
        None => refreshed::<P>().await,
    }
}

async fn refreshed<P: Provided>() -> Vec<P::Spec> {
    let mut merged: Vec<P::Spec> = Vec::new();
    for seam in P::registry().providers() {
        match seam.list().await {
            Ok(specs) => {
                for spec in specs {
                    if !merged.iter().any(|m| P::name(m) == P::name(&spec)) {
                        merged.push(spec);
                    }
                }
            }
            Err(error) => tracing::warn!(
                resource = P::NAME,
                provider = seam.provider(),
                %error,
                "a provider could not list its items"
            ),
        }
    }
    P::cache().set(Some(merged.clone()));
    merged
}

pub(crate) async fn items<P: Provided>() -> Vec<P> {
    let health = health::<P>(Vec::new());
    specs::<P>()
        .await
        .into_iter()
        .map(|spec| P::build(spec, health.clone()))
        .collect()
}

pub(crate) async fn item<P: Provided>(name: &str) -> Result<P> {
    specs::<P>()
        .await
        .into_iter()
        .find(|spec| P::name(spec) == name)
        .map(|spec| P::build(spec, health::<P>(Vec::new())))
        .ok_or_else(|| not_found::<P>(name))
}

pub(crate) async fn create<P: Provided>(
    spec: P::Spec,
    args: serde_json::Value,
    ctx: &ToolCtx,
) -> Result<Mutation<P>> {
    let name = P::name(&spec).to_owned();
    write::<P>(&name, P::TOOLS.create.name, args, ctx, |current| {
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
    name: &str,
    args: serde_json::Value,
    ctx: &ToolCtx,
    change: impl FnOnce(P::Spec) -> P::Spec,
) -> Result<Mutation<P>> {
    write::<P>(name, P::TOOLS.patch.name, args, ctx, |current| {
        current
            .map(|spec| Some(change(spec)))
            .ok_or_else(|| not_found::<P>(name))
    })
    .await
}

pub(crate) async fn delete<P: Provided>(
    name: &str,
    args: serde_json::Value,
    ctx: &ToolCtx,
) -> Result<Mutation<P>> {
    write::<P>(name, P::TOOLS.delete.name, args, ctx, |current| {
        current.map(|_| None).ok_or_else(|| not_found::<P>(name))
    })
    .await
}

async fn write<P: Provided>(
    name: &str,
    tool: &'static str,
    args: serde_json::Value,
    ctx: &ToolCtx,
    change: impl FnOnce(Option<P::Spec>) -> Result<Option<P::Spec>>,
) -> Result<Mutation<P>> {
    let current = specs::<P>()
        .await
        .into_iter()
        .find(|spec| P::name(spec) == name);
    let next = change(current.clone())?;
    let write = match &next {
        Some(spec) => {
            P::validate(spec)?;
            Some(P::resolve(spec).await?)
        }
        None => None,
    };
    let seams = P::registry().providers();
    if ctx.dry_run() {
        let plan = ExecutionPlan::generic(tool, args.into()).detailed(
            format!("{} `{name}` would change as listed", P::NAME),
            planned::<P>(name, write.is_some(), &seams),
        );
        return Ok(Mutation::Plan {
            plan: Box::new(plan),
        });
    }
    let mut failures = Vec::new();
    for seam in &seams {
        let result = match &write {
            Some(write) => seam.upsert(write).await,
            None => seam.remove(name).await,
        };
        if let Err(error) = result {
            failures.push(refused::<P>(seam.provider(), name, &error));
        }
    }
    stored::<P>(name, next.clone());
    let shown = next.or(current).ok_or_else(|| not_found::<P>(name))?;
    Ok(Mutation::Applied {
        value: P::build(shown, health::<P>(failures)),
    })
}

fn stored<P: Provided>(name: &str, next: Option<P::Spec>) {
    let mut all = P::cache().get().unwrap_or_default();
    match (all.iter().position(|spec| P::name(spec) == name), next) {
        (Some(at), Some(spec)) => all[at] = spec,
        (Some(at), None) => {
            all.remove(at);
        }
        (None, next) => all.extend(next),
    }
    P::cache().set(Some(all));
}

fn planned<P: Provided>(
    name: &str,
    upsert: bool,
    seams: &[SharedSeam<P::Spec, P::Write>],
) -> Vec<PlannedChange> {
    let action = if upsert { "upsert" } else { "remove" };
    let target = format!("{}.{name}", P::NAME);
    if seams.is_empty() {
        return vec![PlannedChange::new(target, action).with_detail("no provider is registered")];
    }
    seams
        .iter()
        .map(|seam| {
            PlannedChange::new(target.clone(), action)
                .with_detail(format!("via {}", seam.provider()))
        })
        .collect()
}

fn health<P: Provided>(failures: Vec<Finding>) -> Health {
    let unrealized = P::registry().providers().is_empty().then(|| Finding {
        id: format!("{}.unrealized", P::NAME),
        cause: format!(
            "No plugin provides {}s, so this one is not applied anywhere.",
            P::NAME
        ),
        remediation: vec![
            ManualSteps::new(format!("No installed plugin realizes {}s", P::NAME))
                .step(
                    "Install a provider",
                    format!(
                        "Install a plugin that provides {}s, such as a router or firewall plugin.",
                        P::NAME
                    ),
                )
                .into(),
        ],
        dismissed: false,
    });
    health_of(unrealized.into_iter().chain(failures).collect())
}

fn refused<P: Provided>(provider: &str, name: &str, error: &anyhow::Error) -> Finding {
    Finding {
        id: format!("{}.refused.{provider}", P::NAME),
        cause: format!("`{provider}` could not apply {} `{name}`: {error}", P::NAME),
        remediation: vec![
            ManualSteps::new("The provider refused the change")
                .step(
                    "Plan the change again",
                    format!("orca {} patch --id {name} --dry-run", P::NAME),
                )
                .into(),
        ],
        dismissed: false,
    }
}

pub(crate) fn health_of(findings: Vec<Finding>) -> Health {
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

fn not_found<P: Provided>(name: &str) -> anyhow::Error {
    contract::OrcaError::not_found(format!("no {} named `{name}`", P::NAME))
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

pub(crate) fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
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
