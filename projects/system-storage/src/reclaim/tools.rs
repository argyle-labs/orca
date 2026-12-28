use std::sync::Arc;

use contract::host_reclaim::{HostInventory, HostReclaimProvider, HostUsage};
use derive_tool::orca_tool;
use system::policy_scope::ScopeWrite;

use super::monitor::{self, MonitorReport};
use super::policy::{self, CONFIG_NOUN, ReclaimPolicy};
use super::{ProviderReclaim, run, targets};

#[derive::orca_struct(args, default, description = "Which host reclaim providers to ask.")]
pub struct ProviderArgs {
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "Ask only this provider. Omit to ask every provider on this host."
    )]
    pub provider: Option<String>,
}

#[derive::orca_struct(eq, description = "A provider that could not answer.")]
pub struct ProviderError {
    pub provider: String,
    pub error: String,
}

#[derive::orca_struct(no_clone)]
pub struct HostInventoryOutput {
    pub inventories: Vec<HostInventory>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub errors: Vec<ProviderError>,
}

#[derive::orca_struct(no_clone)]
pub struct HostUsageOutput {
    pub usage: Vec<HostUsage>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub errors: Vec<ProviderError>,
}

#[derive::orca_struct(no_clone)]
pub struct ReclaimOutput {
    pub policy: ReclaimPolicy,
    pub providers: Vec<ProviderReclaim>,
}

type Ask<T> = fn(Arc<dyn HostReclaimProvider>) -> contract::BoxFuture<'static, anyhow::Result<T>>;

async fn gather<T>(
    provider: Option<&str>,
    ask: Ask<T>,
) -> anyhow::Result<(Vec<T>, Vec<ProviderError>)> {
    let mut ok = Vec::new();
    let mut errors = Vec::new();
    for p in targets(provider)? {
        let name = p.name().to_owned();
        match ask(p).await {
            Ok(v) => ok.push(v),
            Err(e) => errors.push(ProviderError {
                provider: name,
                error: format!("{e:#}"),
            }),
        }
    }
    Ok((ok, errors))
}

#[orca_tool(
    id = "01a2bdc8-d66b-71da-964f-27bd42acc9e6",
    domain = "host",
    verb = "inventory",
    description = "Every container, image, volume, network and build cache record on this host's engines: state (including never started), age, unique and shared size, owner, what uses it, and why a provider protects it."
)]
async fn read_host_inventory(
    args: ProviderArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<HostInventoryOutput> {
    let (inventories, errors) = gather(args.provider.as_deref(), |p| {
        Box::pin(async move { p.inventory().await })
    })
    .await?;
    Ok(HostInventoryOutput {
        inventories,
        errors,
    })
}

#[orca_tool(
    id = "01a2bdc8-d66c-7f7f-9b92-b18bfb17bb36",
    domain = "host",
    verb = "usage",
    description = "Filesystem capacity and per-kind engine totals (count, active, size, reclaimable) for this host's engines."
)]
async fn read_host_usage(
    args: ProviderArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<HostUsageOutput> {
    let (usage, errors) = gather(args.provider.as_deref(), |p| {
        Box::pin(async move { p.usage().await })
    })
    .await?;
    Ok(HostUsageOutput { usage, errors })
}

#[orca_tool(
    id = "01a2bdc8-d66d-7b9b-b293-a5b6825b88f6",
    domain = "reclaim",
    verb = "plan",
    description = "Classify every resource on this host against the reclaim policy: what it would remove under which rule, what it keeps and why, and the bytes it expects to free. Resources a removed container frees are reconsidered when the policy is applied."
)]
async fn reclaim_plan(
    args: ProviderArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ReclaimOutput> {
    let policy = policy::load();
    let providers = run(&policy, args.provider.as_deref(), true).await?;
    Ok(ReclaimOutput { policy, providers })
}

#[orca_tool(
    id = "01a2bdc8-d66e-713a-b90f-19a03d14d23a",
    domain = "reclaim",
    verb = "apply",
    role = "admin",
    description = "Apply the reclaim policy on this host. Each kind is re-inventoried and re-classified right before removal, so nothing removed was decided from a stale list; then the build cache is shrunk to its cap. Reports what was removed, what the engine refused, and the bytes measured freed. With dryRun it returns the plan and removes nothing."
)]
async fn reclaim_apply(
    args: ProviderArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ReclaimOutput> {
    let policy = policy::load();
    let providers = run(&policy, args.provider.as_deref(), ctx.dry_run()).await?;
    Ok(ReclaimOutput { policy, providers })
}

#[orca_tool(
    id = "01a2bdc8-d66f-76f3-8f50-6e4163367ec7",
    domain = "reclaim",
    verb = "monitor",
    description = "Findings for this host: filesystems below the free-space thresholds and engines holding more reclaimable space than the policy allows, each with the reclaim that fixes it, plus whether and when the policy runs on its own."
)]
async fn reclaim_monitor(
    args: ProviderArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MonitorReport> {
    monitor::report(&policy::load(), args.provider.as_deref()).await
}

#[orca_tool(
    id = "01a2bdc8-d670-7fa5-9134-a7a175e97ac4",
    domain = "reclaim.policy",
    verb = "show",
    description = "The reclaim policy in effect on this host: the most specific stored scope's policy, absent fields taking their defaults."
)]
fn reclaim_policy_show(
    _args: tool_registry::NoArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<ReclaimPolicy> {
    Ok(policy::load())
}

#[derive::orca_struct(args, default)]
pub struct ReclaimPolicyUpsertArgs {
    #[arg(long)]
    #[orca(
        skip_if_none,
        description = "`fleet`, `class:<name>` or `member:<id>`; the most specific scope's policy applies whole. Defaults to this member."
    )]
    pub scope: Option<String>,
    #[command(flatten)]
    #[orca(flatten)]
    pub policy: ReclaimPolicy,
}

#[derive::orca_struct(no_clone)]
pub struct ReclaimPolicyUpsertOutput {
    pub scope: String,
    pub policy: ReclaimPolicy,
    #[orca(skip_if_none)]
    pub warning: Option<String>,
}

#[orca_tool(
    id = "01a2bdc8-d671-79ed-bbdb-e51bc31e50ad",
    domain = "reclaim.policy",
    verb = "upsert",
    role = "admin",
    description = "Replace the reclaim policy at one scope. Setting `scheduleHours` opts this host into reclaiming on its own on that interval."
)]
fn reclaim_policy_upsert(
    args: ReclaimPolicyUpsertArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<ReclaimPolicyUpsertOutput> {
    let write = ScopeWrite::resolve(args.scope.as_deref())?;
    args.policy.validate()?;
    if !ctx.dry_run() {
        let json = serde_json::to_string(&args.policy)?;
        db::pool::with_pooled_or_open(|conn| write.store(conn, CONFIG_NOUN, &json, ctx).map(drop))?;
    }
    Ok(ReclaimPolicyUpsertOutput {
        scope: write.scope.token(),
        policy: args.policy,
        warning: write.warning,
    })
}
