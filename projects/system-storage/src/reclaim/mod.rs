pub mod monitor;
pub mod policy;
pub mod tools;

use std::sync::Arc;

use contract::host_reclaim::{
    self, BuildCachePruneRequest, BuildCachePruneResult, HostReclaimProvider, HostUsage,
    RemovalResult, RemoveOutcome, RemoveRequest, ResourceKind,
};

use policy::{Classified, ReclaimPolicy};

const REMOVAL_ORDER: [ResourceKind; 4] = [
    ResourceKind::Container,
    ResourceKind::Image,
    ResourceKind::Volume,
    ResourceKind::Network,
];

#[derive::orca_struct(eq, description = "The build cache step of a reclaim.")]
pub struct BuildCacheStep {
    pub keep_bytes: u64,
    #[orca(
        optional,
        description = "Cache size the engine reports before the step."
    )]
    pub current_bytes: Option<u64>,
    #[orca(optional, description = "Upper bound a dry run expects to free.")]
    pub would_free_bytes: Option<u64>,
    #[orca(
        optional,
        description = "Measured result of the prune; absent on a dry run."
    )]
    pub result: Option<BuildCachePruneResult>,
    #[orca(optional)]
    pub error: Option<String>,
}

#[derive::orca_struct(no_clone, description = "One provider's reclaim, planned or applied.")]
pub struct ProviderReclaim {
    pub provider: String,
    pub dry_run: bool,
    #[orca(
        description = "Resources the policy reclaims: planned on a dry run, removed otherwise."
    )]
    pub reclaimed: Vec<Classified>,
    #[orca(description = "Resources the policy keeps, each with its reason.")]
    pub kept: Vec<Classified>,
    #[orca(
        default,
        description = "Reclaimable resources the engine refused or failed to remove."
    )]
    pub skipped: Vec<RemovalResult>,
    #[orca(optional)]
    pub build_cache: Option<BuildCacheStep>,
    #[orca(description = "Measured bytes freed (applied) or reclaimable (planned).")]
    pub bytes: u64,
    #[orca(description = "Reclaimed resources whose size the provider could not measure.")]
    pub unmeasured: u64,
    #[orca(
        optional,
        description = "Free space the provider's filesystems gained across the apply."
    )]
    pub filesystem_freed_bytes: Option<u64>,
    #[orca(default)]
    pub warnings: Vec<String>,
    #[orca(optional)]
    pub error: Option<String>,
}

impl ProviderReclaim {
    pub(crate) fn new(provider: &str, dry_run: bool) -> Self {
        Self {
            provider: provider.to_owned(),
            dry_run,
            reclaimed: Vec::new(),
            kept: Vec::new(),
            skipped: Vec::new(),
            build_cache: None,
            bytes: 0,
            unmeasured: 0,
            filesystem_freed_bytes: None,
            warnings: Vec::new(),
            error: None,
        }
    }

    fn count(&mut self, item: Classified) {
        match item.bytes {
            Some(b) => self.bytes = self.bytes.saturating_add(b),
            None => self.unmeasured += 1,
        }
        self.reclaimed.push(item);
    }
}

pub fn targets(provider: Option<&str>) -> anyhow::Result<Vec<Arc<dyn HostReclaimProvider>>> {
    Ok(match provider {
        Some(name) => vec![host_reclaim::select_provider(Some(name))?],
        None => host_reclaim::providers(),
    })
}

fn now() -> i64 {
    utils::time::now().unix_seconds()
}

fn reclaimable(classified: Vec<Classified>) -> (Vec<Classified>, Vec<Classified>) {
    classified.into_iter().partition(|c| c.rule.is_some())
}

fn filesystem_gain(before: &HostUsage, after: &HostUsage) -> u64 {
    after
        .filesystems
        .iter()
        .filter_map(|a| {
            before
                .filesystems
                .iter()
                .find(|b| b.path == a.path)
                .map(|b| a.available_bytes.saturating_sub(b.available_bytes))
        })
        .sum()
}

fn cache_size(usage: Option<&HostUsage>) -> Option<u64> {
    usage?
        .engine
        .iter()
        .find(|e| e.kind == ResourceKind::BuildCache)
        .map(|e| e.total_bytes)
}

impl BuildCacheStep {
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.result
            .as_ref()
            .map(|r| r.bytes_freed)
            .or(self.would_free_bytes)
            .unwrap_or(0)
    }
}

pub(crate) async fn build_cache_step(
    provider: &dyn HostReclaimProvider,
    keep_bytes: u64,
    usage: Option<&HostUsage>,
    dry_run: bool,
) -> BuildCacheStep {
    let current_bytes = cache_size(usage);
    let mut step = BuildCacheStep {
        keep_bytes,
        current_bytes,
        would_free_bytes: None,
        result: None,
        error: None,
    };
    if dry_run {
        step.would_free_bytes = current_bytes.map(|c| c.saturating_sub(keep_bytes));
        return step;
    }
    match provider
        .prune_build_cache(BuildCachePruneRequest { keep_bytes })
        .await
    {
        Ok(r) => step.result = Some(r),
        Err(e) => step.error = Some(format!("{e:#}")),
    }
    step
}

async fn remove_stage(
    provider: &dyn HostReclaimProvider,
    out: &mut ProviderReclaim,
    candidates: Vec<Classified>,
) -> anyhow::Result<()> {
    if candidates.is_empty() {
        return Ok(());
    }
    let request = RemoveRequest {
        resources: candidates.iter().map(Classified::target).collect(),
    };
    let results = provider.remove(request).await?;
    for mut item in candidates {
        let Some(result) = results
            .iter()
            .find(|r| r.kind == item.kind && r.id == item.id)
        else {
            out.warnings
                .push(format!("{} gave no result for {}", out.provider, item.id));
            continue;
        };
        match result.outcome {
            RemoveOutcome::Removed => {
                item.bytes = result.bytes_freed;
                out.count(item);
            }
            RemoveOutcome::Gone => {
                item.bytes = Some(0);
                out.count(item);
            }
            RemoveOutcome::Refused | RemoveOutcome::Failed => out.skipped.push(result.clone()),
        }
    }
    Ok(())
}

pub(crate) async fn reclaim_resources(
    provider: &dyn HostReclaimProvider,
    policy: &ReclaimPolicy,
    dry_run: bool,
    out: &mut ProviderReclaim,
) -> anyhow::Result<()> {
    for (stage, kind) in REMOVAL_ORDER.into_iter().enumerate() {
        let inventory = provider.inventory().await?;
        if stage == 0 {
            out.warnings.extend(inventory.warnings);
        }
        let (candidates, kept) = reclaimable(policy::classify(policy, &inventory.resources, now()));
        out.kept = kept;
        if dry_run {
            candidates.into_iter().for_each(|c| out.count(c));
            return Ok(());
        }
        let stage_items = candidates.into_iter().filter(|c| c.kind == kind).collect();
        remove_stage(provider, out, stage_items).await?;
    }
    Ok(())
}

async fn reclaim_one(
    provider: &dyn HostReclaimProvider,
    policy: &ReclaimPolicy,
    dry_run: bool,
    out: &mut ProviderReclaim,
) -> anyhow::Result<()> {
    let before = provider.usage().await.ok();
    reclaim_resources(provider, policy, dry_run, out).await?;
    let step = build_cache_step(
        provider,
        policy.build_cache_keep(),
        before.as_ref(),
        dry_run,
    )
    .await;
    out.bytes = out.bytes.saturating_add(step.bytes());
    out.build_cache = Some(step);
    if !dry_run
        && let Some(b) = &before
        && let Ok(a) = provider.usage().await
    {
        out.filesystem_freed_bytes = Some(filesystem_gain(b, &a));
    }
    Ok(())
}

pub async fn run(
    policy: &ReclaimPolicy,
    provider: Option<&str>,
    dry_run: bool,
) -> anyhow::Result<Vec<ProviderReclaim>> {
    let mut reports = Vec::new();
    for p in targets(provider)? {
        let mut out = ProviderReclaim::new(p.name(), dry_run);
        if let Err(e) = reclaim_one(p.as_ref(), policy, dry_run, &mut out).await {
            out.error = Some(format!("{e:#}"));
        }
        reports.push(out);
    }
    Ok(reports)
}

#[cfg(test)]
pub(crate) mod fake {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use contract::BoxFuture;
    use contract::host_reclaim::{
        BuildCachePruneRequest, BuildCachePruneResult, EngineUsage, HostFilesystem, HostInventory,
        HostReclaimProvider, HostUsage, OwnerKind, ReclaimResource, RemovalResult, RemoveOutcome,
        RemoveRequest, ResourceKind, ResourceState,
    };

    pub(crate) struct Fake {
        pub name: &'static str,
        pub resources: Mutex<Vec<ReclaimResource>>,
        pub refuse: Vec<String>,
        pub unmeasured: bool,
    }

    pub(crate) fn resource(kind: ResourceKind, id: &str, state: ResourceState) -> ReclaimResource {
        ReclaimResource {
            kind,
            id: id.to_owned(),
            name: None,
            tags: Vec::new(),
            state,
            created_at: Some(0),
            last_used_at: None,
            unique_bytes: Some(100),
            shared_bytes: None,
            owner: OwnerKind::Unowned,
            owner_name: None,
            in_use_by: Vec::new(),
            labels: BTreeMap::new(),
            protected_reason: None,
        }
    }

    impl Fake {
        fn free(&self) -> u64 {
            let held: u64 = self
                .resources
                .lock()
                .unwrap()
                .iter()
                .filter_map(|r| r.unique_bytes)
                .sum();
            10_000 - held
        }
    }

    impl HostReclaimProvider for Fake {
        fn name(&self) -> &str {
            self.name
        }

        fn inventory(&self) -> BoxFuture<'_, anyhow::Result<HostInventory>> {
            Box::pin(async move {
                Ok(HostInventory {
                    provider: self.name.to_owned(),
                    resources: self.resources.lock().unwrap().clone(),
                    warnings: Vec::new(),
                })
            })
        }

        fn usage(&self) -> BoxFuture<'_, anyhow::Result<HostUsage>> {
            Box::pin(async move {
                Ok(HostUsage {
                    provider: self.name.to_owned(),
                    filesystems: vec![HostFilesystem {
                        path: "/data".to_owned(),
                        total_bytes: 10_000,
                        used_bytes: 10_000 - self.free(),
                        available_bytes: self.free(),
                    }],
                    engine: vec![EngineUsage {
                        kind: ResourceKind::BuildCache,
                        count: 1,
                        active: 0,
                        total_bytes: 3_000,
                        reclaimable_bytes: 3_000,
                    }],
                })
            })
        }

        fn remove(
            &self,
            request: RemoveRequest,
        ) -> BoxFuture<'_, anyhow::Result<Vec<RemovalResult>>> {
            Box::pin(async move {
                let mut held = self.resources.lock().unwrap();
                Ok(request
                    .resources
                    .into_iter()
                    .map(|r| {
                        let refused = self.refuse.contains(&r.id);
                        let bytes = held
                            .iter()
                            .find(|x| x.id == r.id)
                            .and_then(|x| x.unique_bytes)
                            .unwrap_or(0);
                        if !refused {
                            held.retain(|x| x.id != r.id);
                            for other in held.iter_mut() {
                                other.in_use_by.retain(|u| *u != r.id);
                            }
                        }
                        RemovalResult {
                            kind: r.kind,
                            id: r.id,
                            outcome: if refused {
                                RemoveOutcome::Refused
                            } else {
                                RemoveOutcome::Removed
                            },
                            bytes_freed: (!refused && !self.unmeasured).then_some(bytes),
                            message: None,
                        }
                    })
                    .collect())
            })
        }

        fn prune_build_cache(
            &self,
            request: BuildCachePruneRequest,
        ) -> BoxFuture<'_, anyhow::Result<BuildCachePruneResult>> {
            Box::pin(async move {
                Ok(BuildCachePruneResult {
                    before_bytes: 3_000,
                    after_bytes: request.keep_bytes.min(3_000),
                    bytes_freed: 3_000 - request.keep_bytes.min(3_000),
                    held_bytes: 0,
                    message: None,
                })
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use contract::host_reclaim::{ResourceKind, ResourceState};

    use super::fake::{Fake, resource};
    use super::*;

    fn provider(refuse: &[&str]) -> Fake {
        let mut image = resource(ResourceKind::Image, "img", ResourceState::Tagged);
        image.tags = vec!["app:old".to_owned()];
        image.in_use_by = vec!["ctr".to_owned()];
        let mut newer = resource(ResourceKind::Image, "img-new", ResourceState::Tagged);
        newer.tags = vec!["app:new".to_owned()];
        newer.created_at = Some(10);
        let mut newest = resource(ResourceKind::Image, "img-newest", ResourceState::Tagged);
        newest.tags = vec!["app:newest".to_owned()];
        newest.created_at = Some(20);
        Fake {
            name: "fake",
            resources: Mutex::new(vec![
                resource(ResourceKind::Container, "ctr", ResourceState::NeverStarted),
                image,
                newer,
                newest,
                resource(ResourceKind::Image, "dangling", ResourceState::Dangling),
            ]),
            refuse: refuse.iter().map(|s| (*s).to_owned()).collect(),
            unmeasured: false,
        }
    }

    fn policy() -> ReclaimPolicy {
        ReclaimPolicy {
            keep_tags_per_repo: Some(2),
            build_cache_keep_bytes: Some(1_000),
            ..ReclaimPolicy::default()
        }
    }

    #[tokio::test]
    async fn apply_reclassifies_after_each_stage_and_measures_what_it_freed() {
        let p = provider(&[]);
        let mut out = ProviderReclaim::new("fake", false);
        reclaim_one(&p, &policy(), false, &mut out).await.unwrap();
        let ids: Vec<&str> = out.reclaimed.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["ctr", "img", "dangling"]);
        assert_eq!(out.bytes, 300 + 2_000);
        assert_eq!(out.filesystem_freed_bytes, Some(300));
        assert!(out.skipped.is_empty());
    }

    #[tokio::test]
    async fn a_dry_run_reports_the_same_classification_without_removing() {
        let p = provider(&[]);
        let mut out = ProviderReclaim::new("fake", true);
        reclaim_one(&p, &policy(), true, &mut out).await.unwrap();
        let ids: Vec<&str> = out.reclaimed.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["ctr", "dangling"]);
        assert!(out.kept.iter().any(|k| k.id == "img"));
        assert_eq!(p.resources.lock().unwrap().len(), 5);
        assert_eq!(
            out.build_cache.and_then(|s| s.would_free_bytes),
            Some(2_000)
        );
    }

    #[tokio::test]
    async fn an_engine_refusal_is_reported_as_skipped() {
        let p = provider(&["dangling"]);
        let mut out = ProviderReclaim::new("fake", false);
        reclaim_one(&p, &policy(), false, &mut out).await.unwrap();
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].id, "dangling");
    }

    #[tokio::test]
    async fn an_unmeasured_removal_is_counted_as_unmeasured_not_as_zero() {
        let mut p = provider(&[]);
        p.unmeasured = true;
        let mut out = ProviderReclaim::new("fake", false);
        reclaim_resources(&p, &policy(), false, &mut out)
            .await
            .unwrap();
        assert_eq!(out.bytes, 0);
        assert_eq!(out.unmeasured, 3);
    }
}
