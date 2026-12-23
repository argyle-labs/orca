use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use macro_runtime::tool_registry;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::search_roots::{RootLocation, SearchRoot, SearchRoots, contain};

pub const DEFAULT_TIMEOUT_SECS: u32 = 30;
pub const MAX_TIMEOUT_SECS: u32 = 600;
pub const WORKERS_PER_TOOL: usize = 4;
const BLOCKING_GRACE: Duration = Duration::from_secs(2);
const PEER_MARGIN: Duration = Duration::from_secs(5);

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
    #[orca(description = "Wall-clock budget per root in seconds (1-600, default 30).")]
    pub timeout_secs: Option<u32>,
}

impl RootSelection {
    #[must_use]
    pub fn only(&self, root: &str) -> Self {
        Self {
            root: vec![root.to_owned()],
            network: true,
            timeout_secs: self.timeout_secs,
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

impl<H> ScanResults<H> {
    fn absorb(&mut self, root: &str, scan: Option<RootScan<H>>) {
        match scan {
            Some(scan) => {
                self.roots.push(scan.report(root));
                self.truncated |= scan.truncated;
                self.results.extend(scan.items);
            }
            None => self
                .roots
                .push(RootReport::new(root, RootStatus::TimedOut, None)),
        }
    }

    fn absorb_peer(&mut self, root: &str, reply: Result<Option<Self>>) {
        match reply {
            Ok(Some(peer)) => {
                self.truncated |= peer.truncated;
                self.results.extend(peer.results);
                self.roots.extend(peer.roots);
            }
            Ok(None) => self
                .roots
                .push(RootReport::new(root, RootStatus::TimedOut, None)),
            Err(e) => self.roots.push(RootReport::new(
                root,
                RootStatus::Unavailable,
                Some(format!("{e:#}")),
            )),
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

fn workers(tool: &'static str) -> Arc<Semaphore> {
    static POOLS: LazyLock<Mutex<HashMap<&'static str, Arc<Semaphore>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let mut pools = POOLS.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(
        pools
            .entry(tool)
            .or_insert_with(|| Arc::new(Semaphore::new(WORKERS_PER_TOOL))),
    )
}

pub fn claim_worker(tool: &'static str) -> Result<OwnedSemaphorePermit> {
    match workers(tool).try_acquire_owned() {
        Ok(permit) => Ok(permit),
        Err(_) => bail!(
            "{tool} is busy: {WORKERS_PER_TOOL} scans are still running; retry when they finish"
        ),
    }
}

pub async fn scan_roots<T: RootTool>(
    job: &T,
    cap: usize,
    ctx: &contract::ToolCtx,
) -> Result<ScanResults<T::Hit>> {
    let selection = job.selection();
    let policy = RootPolicy::new(selection.network, selection.timeout_secs)?;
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
        let planned = plan(root, policy, ctx).await;
        run_plan(job, planned, ScanSlot { remaining, policy }, ctx, &mut out).await?;
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanSlot {
    pub remaining: usize,
    pub policy: RootPolicy,
}

pub async fn run_plan<T: RootTool>(
    job: &T,
    planned: RootPlan,
    slot: ScanSlot,
    ctx: &contract::ToolCtx,
    out: &mut ScanResults<T::Hit>,
) -> Result<()> {
    let ScanSlot { remaining, policy } = slot;
    match planned {
        RootPlan::Done(report) => out.roots.push(report),
        RootPlan::Local {
            name,
            path,
            deadline,
        } => {
            let permit = claim_worker(T::TOOL)?;
            let local = job.clone();
            let local_name = name.clone();
            let scan = run_local(deadline, move || {
                let _permit = permit;
                local.scan(&local_name, &path, remaining, deadline)
            })
            .await?;
            out.absorb(&name, scan);
        }
        RootPlan::Peer { name, host } => {
            let args = job.peer_args(&name, remaining);
            let reply = on_peer(ctx, &host, T::TOOL, &args, policy.peer_wait()).await;
            out.absorb_peer(&name, reply);
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootPolicy {
    pub include_network: bool,
    pub budget: Duration,
}

impl RootPolicy {
    pub fn new(include_network: bool, timeout_secs: Option<u32>) -> Result<Self> {
        let secs = timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        ensure!(
            (1..=MAX_TIMEOUT_SECS).contains(&secs),
            "timeoutSecs must be between 1 and {MAX_TIMEOUT_SECS}, got {secs}"
        );
        Ok(Self {
            include_network,
            budget: Duration::from_secs(u64::from(secs)),
        })
    }

    #[must_use]
    pub fn deadline(self) -> Option<Instant> {
        Instant::now().checked_add(self.budget)
    }

    #[must_use]
    pub const fn peer_wait(self) -> Duration {
        self.budget
            .saturating_add(BLOCKING_GRACE)
            .saturating_add(PEER_MARGIN)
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HostRef {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MountPlacement {
    pub host: HostRef,
    pub target: PathBuf,
    pub health: storage::MountHealth,
    pub enabled: bool,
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

fn local_plan(name: String, path: &Path, policy: RootPolicy) -> RootPlan {
    match contain(path) {
        Ok(path) => RootPlan::Local {
            name,
            path,
            deadline: policy.deadline(),
        },
        Err(detail) => unavailable(&name, detail),
    }
}

pub async fn plan(root: &SearchRoot, policy: RootPolicy, ctx: &contract::ToolCtx) -> RootPlan {
    let name = root.name.clone();
    match &root.location {
        RootLocation::Local(path) => local_plan(name, path, policy),
        RootLocation::Mount { by_default, .. } if !by_default && !policy.include_network => {
            RootPlan::Done(RootReport::new(
                &name,
                RootStatus::Skipped,
                Some("network root; pass network=true to search it".to_owned()),
            ))
        }
        RootLocation::Mount { id, .. } => {
            let placement = match mount_placement(id, ctx).await {
                Ok(p) => p,
                Err(e) => return unavailable(&name, format!("{e:#}")),
            };
            let local =
                db::pool::with_pooled_or_open(|conn| Ok(db::config_store::local_system_id(conn)));
            match local {
                Ok(local) => place(
                    name,
                    id,
                    &placement,
                    &Here {
                        system_id: &local,
                        relayed: ctx.relayed(),
                    },
                    policy,
                ),
                Err(e) => unavailable(&name, format!("{e:#}")),
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Here<'a> {
    pub system_id: &'a str,
    pub relayed: bool,
}

#[must_use]
pub fn place(
    name: String,
    id: &str,
    placement: &MountPlacement,
    here: &Here<'_>,
    policy: RootPolicy,
) -> RootPlan {
    if !placement.enabled {
        return unavailable(&name, format!("mount `{id}` is disabled"));
    }
    if !usable(placement.health) {
        return unavailable(&name, format!("mount `{id}` is {:?}", placement.health));
    }
    if here.system_id.is_empty() {
        return unavailable(&name, "this host's system id is not stamped yet".to_owned());
    }
    if placement.host.id == here.system_id {
        return local_plan(name, &placement.target, policy);
    }
    if here.relayed {
        return unavailable(&name, format!("mount `{id}` is mounted on another member"));
    }
    RootPlan::Peer {
        name,
        host: placement.host.id.clone(),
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
    wait: Duration,
) -> Result<Option<O>> {
    let exec = ctx.service::<Arc<dyn contract::RemoteExec>>()?;
    let origin = contract::RemoteCallOrigin {
        caller: ctx.relay_caller(),
        correlation_id: ctx.correlation_id().map(str::to_owned),
    };
    let call = exec.exec(host, tool, serde_json::to_value(args)?, origin);
    match tokio::time::timeout(wait, call).await {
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
    use utils::json::JsonRpcValue;

    fn ctx() -> Result<(tempfile::TempDir, contract::ToolCtx)> {
        let dir = tempfile::tempdir()?;
        let config = contract::config::Config::under(dir.path());
        Ok((dir, contract::ToolCtx::new(Arc::new(config))))
    }

    fn placement(host: &str, health: storage::MountHealth, target: &Path) -> MountPlacement {
        MountPlacement {
            host: HostRef {
                id: host.to_owned(),
            },
            target: target.to_path_buf(),
            health,
            enabled: true,
        }
    }

    #[tokio::test]
    async fn every_local_root_gets_a_deadline_and_missing_ones_are_reported() -> Result<()> {
        let (dir, ctx) = ctx()?;
        let policy = RootPolicy::new(false, None)?;
        let ok = plan(&SearchRoot::local("a", dir.path()), policy, &ctx).await;
        assert!(matches!(
            ok,
            RootPlan::Local {
                deadline: Some(_),
                ..
            }
        ));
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
        let skipped = plan(&mount, RootPolicy::new(false, None)?, &ctx).await;
        assert!(matches!(
            skipped,
            RootPlan::Done(RootReport {
                status: RootStatus::Skipped,
                ..
            })
        ));
        let asked = plan(&mount, RootPolicy::new(true, None)?, &ctx).await;
        assert!(matches!(
            asked,
            RootPlan::Done(RootReport {
                status: RootStatus::Unavailable,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn a_mount_is_searched_where_it_is_mounted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let policy = RootPolicy::new(true, None)?;
        let here = Here {
            system_id: "sys-a",
            relayed: false,
        };
        let ok = storage::MountHealth::Ok;
        let local = place(
            "nas".into(),
            "m1",
            &placement("sys-a", ok, dir.path()),
            &here,
            policy,
        );
        assert!(matches!(local, RootPlan::Local { .. }));
        let remote = place(
            "nas".into(),
            "m1",
            &placement("sys-b", ok, dir.path()),
            &here,
            policy,
        );
        assert_eq!(
            remote,
            RootPlan::Peer {
                name: "nas".into(),
                host: "sys-b".into()
            }
        );
        let relayed = Here {
            relayed: true,
            ..here
        };
        let again = place(
            "nas".into(),
            "m1",
            &placement("sys-b", ok, dir.path()),
            &relayed,
            policy,
        );
        assert!(matches!(again, RootPlan::Done(_)));
        let stale = place(
            "nas".into(),
            "m1",
            &placement("sys-a", storage::MountHealth::Stale, dir.path()),
            &here,
            policy,
        );
        assert!(matches!(
            stale,
            RootPlan::Done(RootReport {
                status: RootStatus::Unavailable,
                ..
            })
        ));
        Ok(())
    }

    #[derive(Debug, Clone)]
    struct Probe {
        selection: RootSelection,
    }

    impl RootTool for Probe {
        type Hit = String;
        type PeerArgs = RootSelection;
        const TOOL: &'static str = "test.probe";

        fn selection(&self) -> &RootSelection {
            &self.selection
        }

        fn peer_args(&self, root: &str, _remaining: usize) -> RootSelection {
            self.selection.only(root)
        }

        fn scan(
            &self,
            root: &str,
            _path: &Path,
            _cap: usize,
            _deadline: Option<Instant>,
        ) -> Result<RootScan<String>> {
            Ok(RootScan {
                items: vec![format!("{root}:local")],
                truncated: false,
                timed_out: false,
            })
        }
    }

    struct Peer;

    #[async_trait::async_trait]
    impl contract::RemoteExec for Peer {
        async fn exec(
            &self,
            peer: &str,
            tool: &str,
            args: JsonRpcValue,
            _origin: contract::RemoteCallOrigin,
        ) -> Result<JsonRpcValue> {
            let selection: RootSelection = serde_json::from_value(args)?;
            ensure!(
                tool == "test.probe" && selection.network,
                "unexpected forward"
            );
            let root = selection.root.first().cloned().unwrap_or_default();
            Ok(serde_json::to_value(ScanResults {
                results: vec![format!("{root}@{peer}")],
                truncated: false,
                roots: vec![RootReport::new(&root, RootStatus::Searched, None)],
            })?)
        }
    }

    #[tokio::test]
    async fn a_forwarded_root_merges_the_peer_results() -> Result<()> {
        let (_dir, mut ctx) = ctx()?;
        let exec: Arc<dyn contract::RemoteExec> = Arc::new(Peer);
        ctx.register_service(exec);
        let job = Probe {
            selection: RootSelection::default(),
        };
        let policy = RootPolicy::new(true, None)?;
        let mut out = ScanResults::default();
        let forward = RootPlan::Peer {
            name: "nas".into(),
            host: "sys-b".into(),
        };
        let slot = ScanSlot {
            remaining: 10,
            policy,
        };
        run_plan(&job, forward, slot, &ctx, &mut out).await?;
        assert_eq!(out.results, vec!["nas@sys-b".to_owned()]);
        assert_eq!(
            out.roots,
            vec![RootReport::new("nas", RootStatus::Searched, None)]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_hung_local_walk_times_out_instead_of_blocking() -> Result<()> {
        let deadline = Some(Instant::now());
        let (sender, waiter) = std::sync::mpsc::channel::<()>();
        let out = run_local(deadline, move || {
            let _sender = sender;
            let wait = BLOCKING_GRACE.saturating_add(Duration::from_secs(1));
            ensure!(waiter.recv_timeout(wait).is_err());
            Ok(())
        })
        .await?;
        assert!(out.is_none());
        Ok(())
    }

    #[test]
    fn a_saturated_tool_reports_busy_instead_of_queueing() -> Result<()> {
        let held: Vec<_> = (0..WORKERS_PER_TOOL)
            .map(|_| claim_worker("test.busy"))
            .collect::<Result<_>>()?;
        let err = claim_worker("test.busy").err().map(|e| e.to_string());
        assert!(err.is_some_and(|e| e.contains("busy")));
        drop(held);
        assert!(claim_worker("test.busy").is_ok());
        Ok(())
    }

    #[test]
    fn budgets_are_bounded_and_peers_wait_longer_than_the_budget() -> Result<()> {
        assert!(RootPolicy::new(true, Some(0)).is_err());
        assert!(RootPolicy::new(true, Some(MAX_TIMEOUT_SECS + 1)).is_err());
        let policy = RootPolicy::new(true, None)?;
        assert_eq!(policy.budget, Duration::from_secs(30));
        assert!(policy.peer_wait() > policy.budget.saturating_add(BLOCKING_GRACE));
        Ok(())
    }
}
