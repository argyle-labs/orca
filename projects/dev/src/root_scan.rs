use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use macro_runtime::tool_registry;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::search_roots::{RootLocation, SearchRoot, SearchRoots, contain};

pub const DEFAULT_NETWORK_TIMEOUT_SECS: u32 = 30;
pub const MAX_NETWORK_TIMEOUT_SECS: u32 = 600;
const BLOCKING_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RootStatus {
    Searched,
    Truncated,
    TimedOut,
    Skipped,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RootReport {
    pub root: String,
    pub status: RootStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl RootReport {
    #[must_use]
    pub fn new(root: &str, status: RootStatus, detail: Option<String>) -> Self {
        Self {
            root: root.to_owned(),
            status,
            detail,
        }
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug, Clone)]
pub struct RootSelection {
    #[arg(long)]
    #[orca(description = "Search roots, by name. Default: every configured root.")]
    pub root: Vec<String>,
    #[arg(long)]
    #[orca(description = "Also search network (mount) roots that are not searched by default.")]
    pub network: bool,
    #[arg(long)]
    #[orca(description = "Wall-clock budget per network root in seconds (1-600, default 30).")]
    pub network_timeout_secs: Option<u32>,
}

impl RootSelection {
    #[must_use]
    pub fn only(&self, root: &str) -> Self {
        Self {
            root: vec![root.to_owned()],
            network: true,
            network_timeout_secs: self.network_timeout_secs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ScanResults<H> {
    pub results: Vec<H>,
    #[schemars(description = "True when the result cap stopped the scan early.")]
    pub truncated: bool,
    #[schemars(description = "What happened to each selected root.")]
    pub roots: Vec<RootReport>,
}

impl<H> Default for ScanResults<H> {
    fn default() -> Self {
        Self {
            results: Vec::new(),
            truncated: false,
            roots: Vec::new(),
        }
    }
}

pub trait RootTool: Clone + Send + Sync + 'static {
    type Hit: Serialize + DeserializeOwned + Send + 'static;
    type PeerArgs: Serialize + Sync;
    const TOOL: &'static str;

    fn selection(&self) -> &RootSelection;

    fn peer_args(&self, root: &str, remaining: usize) -> Self::PeerArgs;

    fn scan(
        &self,
        root: &str,
        path: &Path,
        cap: usize,
        deadline: Option<Instant>,
    ) -> Result<RootScan<Self::Hit>>;
}

pub async fn scan_roots<T: RootTool>(
    job: &T,
    cap: usize,
    ctx: &contract::ToolCtx,
) -> Result<ScanResults<T::Hit>> {
    let selection = job.selection();
    let policy = NetworkPolicy::new(selection.network, selection.network_timeout_secs)?;
    let roots = tokio::task::spawn_blocking(SearchRoots::load)
        .await
        .context("load search roots")??;
    let selected: Vec<_> = roots
        .select(&selection.root)?
        .into_iter()
        .cloned()
        .collect();
    let mut out = ScanResults::default();
    for root in &selected {
        let remaining = cap.saturating_sub(out.results.len());
        if remaining == 0 {
            out.truncated = true;
            out.roots.push(RootReport::new(
                &root.name,
                RootStatus::Skipped,
                Some("result cap reached".to_owned()),
            ));
            continue;
        }
        match plan(root, policy, ctx).await {
            RootPlan::Done(report) => out.roots.push(report),
            RootPlan::Local {
                name,
                path,
                deadline,
            } => {
                let local = job.clone();
                let local_name = name.clone();
                let scan = run_local(deadline, move || {
                    local.scan(&local_name, &path, remaining, deadline)
                })
                .await?;
                match scan {
                    Some(scan) => {
                        out.roots.push(scan.report(&name));
                        out.truncated |= scan.truncated;
                        out.results.extend(scan.items);
                    }
                    None => out
                        .roots
                        .push(RootReport::new(&name, RootStatus::TimedOut, None)),
                }
            }
            RootPlan::Peer { name, host } => {
                let args = job.peer_args(&name, remaining);
                match on_peer::<_, ScanResults<T::Hit>>(ctx, &host, T::TOOL, &args, policy.budget)
                    .await
                {
                    Ok(Some(peer)) => {
                        out.truncated |= peer.truncated;
                        out.results.extend(peer.results);
                        out.roots.extend(peer.roots);
                    }
                    Ok(None) => out
                        .roots
                        .push(RootReport::new(&name, RootStatus::TimedOut, None)),
                    Err(e) => out.roots.push(RootReport::new(
                        &name,
                        RootStatus::Unavailable,
                        Some(format!("{e:#}")),
                    )),
                }
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkPolicy {
    pub include: bool,
    pub budget: Duration,
}

impl NetworkPolicy {
    pub fn new(include: bool, timeout_secs: Option<u32>) -> Result<Self> {
        let secs = timeout_secs.unwrap_or(DEFAULT_NETWORK_TIMEOUT_SECS);
        ensure!(
            (1..=MAX_NETWORK_TIMEOUT_SECS).contains(&secs),
            "networkTimeoutSecs must be between 1 and {MAX_NETWORK_TIMEOUT_SECS}, got {secs}"
        );
        Ok(Self {
            include,
            budget: Duration::from_secs(u64::from(secs)),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootPlan {
    Local {
        name: String,
        path: PathBuf,
        deadline: Option<Instant>,
    },
    Peer {
        name: String,
        host: String,
    },
    Done(RootReport),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootScan<T> {
    pub items: Vec<T>,
    pub truncated: bool,
    pub timed_out: bool,
}

impl<T> RootScan<T> {
    #[must_use]
    pub fn report(&self, root: &str) -> RootReport {
        let status = if self.timed_out {
            RootStatus::TimedOut
        } else if self.truncated {
            RootStatus::Truncated
        } else {
            RootStatus::Searched
        };
        RootReport::new(root, status, None)
    }
}

#[derive(Debug, Serialize)]
struct MountDetailRequest<'a> {
    id: &'a str,
}

#[derive(Debug, Deserialize)]
struct HostRef {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MountPlacement {
    host: HostRef,
    target: PathBuf,
    health: storage::MountHealth,
    enabled: bool,
}

async fn mount_placement(id: &str, ctx: &contract::ToolCtx) -> Result<MountPlacement> {
    let args = contract::JsonAny(serde_json::to_value(MountDetailRequest { id })?);
    let out = (tool_registry::INVENTORY_DISPATCHER.dispatch)("storage.mount.detail", args, ctx)
        .await
        .with_context(|| format!("resolve mount `{id}`"))?;
    serde_json::from_value(out.0).with_context(|| format!("mount `{id}` has an unexpected shape"))
}

const fn usable(health: storage::MountHealth) -> bool {
    matches!(
        health,
        storage::MountHealth::Ok | storage::MountHealth::WriteDenied
    )
}

fn unavailable(name: &str, detail: String) -> RootPlan {
    RootPlan::Done(RootReport::new(name, RootStatus::Unavailable, Some(detail)))
}

pub async fn plan(root: &SearchRoot, policy: NetworkPolicy, ctx: &contract::ToolCtx) -> RootPlan {
    let name = root.name.clone();
    match &root.location {
        RootLocation::Local(path) => match contain(path) {
            Ok(path) => RootPlan::Local {
                name,
                path,
                deadline: None,
            },
            Err(detail) => unavailable(&name, detail),
        },
        RootLocation::Mount { by_default, .. } if !by_default && !policy.include => {
            RootPlan::Done(RootReport::new(
                &name,
                RootStatus::Skipped,
                Some("network root; pass network=true to search it".to_owned()),
            ))
        }
        RootLocation::Mount { id, .. } => plan_mount(name, id, policy, ctx).await,
    }
}

async fn plan_mount(
    name: String,
    id: &str,
    policy: NetworkPolicy,
    ctx: &contract::ToolCtx,
) -> RootPlan {
    let placement = match mount_placement(id, ctx).await {
        Ok(p) => p,
        Err(e) => return unavailable(&name, format!("{e:#}")),
    };
    if !placement.enabled {
        return unavailable(&name, format!("mount `{id}` is disabled"));
    }
    if !usable(placement.health) {
        return unavailable(&name, format!("mount `{id}` is {:?}", placement.health));
    }
    let local = match db::pool::with_pooled_or_open(|conn| {
        Ok(db::config_store::local_system_id(conn))
    }) {
        Ok(id) if !id.is_empty() => id,
        Ok(_) => return unavailable(&name, "this host's system id is not stamped yet".to_owned()),
        Err(e) => return unavailable(&name, format!("{e:#}")),
    };
    if placement.host.id == local {
        return match contain(&placement.target) {
            Ok(path) => RootPlan::Local {
                name,
                path,
                deadline: Instant::now().checked_add(policy.budget),
            },
            Err(detail) => unavailable(&name, detail),
        };
    }
    if ctx.relayed() {
        return unavailable(&name, format!("mount `{id}` is mounted on another member"));
    }
    RootPlan::Peer {
        name,
        host: placement.host.id,
    }
}

pub async fn run_local<T: Send + 'static>(
    deadline: Option<Instant>,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<Option<T>> {
    let task = tokio::task::spawn_blocking(work);
    let Some(deadline) = deadline else {
        return task.await.context("search worker failed")?.map(Some);
    };
    let budget = deadline
        .saturating_duration_since(Instant::now())
        .saturating_add(BLOCKING_GRACE);
    match tokio::time::timeout(budget, task).await {
        Ok(joined) => joined.context("search worker failed")?.map(Some),
        Err(_) => Ok(None),
    }
}

pub async fn on_peer<A: Serialize + Sync, O: DeserializeOwned>(
    ctx: &contract::ToolCtx,
    host: &str,
    tool: &str,
    args: &A,
    budget: Duration,
) -> Result<Option<O>> {
    let exec = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    let origin = contract::RemoteCallOrigin {
        caller: ctx.relay_caller(),
        correlation_id: ctx.correlation_id().map(str::to_owned),
    };
    let call = exec.exec(host, tool, serde_json::to_value(args)?, origin);
    match tokio::time::timeout(budget, call).await {
        Ok(reply) => {
            let value = reply.with_context(|| format!("{tool} on {host}"))?;
            Ok(Some(serde_json::from_value(value).with_context(|| {
                format!("{tool} on {host} returned an unexpected shape")
            })?))
        }
        Err(_) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Result<(tempfile::TempDir, contract::ToolCtx)> {
        let dir = tempfile::tempdir()?;
        let config = contract::config::Config::under(dir.path());
        Ok((dir, contract::ToolCtx::new(Arc::new(config))))
    }

    #[tokio::test]
    async fn local_roots_are_contained_and_missing_ones_reported() -> Result<()> {
        let (dir, ctx) = ctx()?;
        let policy = NetworkPolicy::new(false, None)?;
        let ok = plan(&SearchRoot::local("a", dir.path()), policy, &ctx).await;
        assert!(matches!(ok, RootPlan::Local { deadline: None, .. }));
        let missing = plan(
            &SearchRoot::local("b", &dir.path().join("nope")),
            policy,
            &ctx,
        )
        .await;
        assert!(matches!(
            missing,
            RootPlan::Done(RootReport {
                status: RootStatus::Unavailable,
                ..
            })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn network_roots_are_opt_in_and_unresolvable_mounts_are_unavailable() -> Result<()> {
        let (_dir, ctx) = ctx()?;
        let mount = SearchRoot {
            name: "nas".into(),
            location: RootLocation::Mount {
                id: "0190-missing".into(),
                by_default: false,
            },
        };
        let skipped = plan(&mount, NetworkPolicy::new(false, None)?, &ctx).await;
        assert!(matches!(
            skipped,
            RootPlan::Done(RootReport {
                status: RootStatus::Skipped,
                ..
            })
        ));
        let asked = plan(&mount, NetworkPolicy::new(true, None)?, &ctx).await;
        assert!(matches!(
            asked,
            RootPlan::Done(RootReport {
                status: RootStatus::Unavailable,
                ..
            })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_hung_local_walk_times_out_instead_of_blocking() -> Result<()> {
        let deadline = Some(Instant::now());
        let (sender, waiter) = std::sync::mpsc::channel::<()>();
        let out = run_local(deadline, move || {
            let _sender = sender;
            let wait = BLOCKING_GRACE.saturating_add(Duration::from_secs(1));
            anyhow::ensure!(waiter.recv_timeout(wait).is_err());
            Ok(())
        })
        .await?;
        assert!(out.is_none());
        Ok(())
    }

    #[test]
    fn network_budgets_are_bounded() {
        assert!(NetworkPolicy::new(true, Some(0)).is_err());
        assert!(NetworkPolicy::new(true, Some(MAX_NETWORK_TIMEOUT_SECS + 1)).is_err());
        assert_eq!(
            NetworkPolicy::new(true, None).ok().map(|p| p.budget),
            Some(Duration::from_secs(30))
        );
    }
}
