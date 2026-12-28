use std::collections::BTreeMap;
use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;
use serde::Serialize;

use crate::BoxFuture;

#[derive::orca_struct(
    copy,
    eq,
    hash,
    ord,
    rename_all = "snake_case",
    description = "What kind of engine resource a reclaim entry is."
)]
pub enum ResourceKind {
    Container,
    Image,
    Volume,
    Network,
    BuildCache,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "Lifecycle state of a reclaim entry as its provider sees it."
)]
pub enum ResourceState {
    Running,
    Stopped,
    #[orca(description = "Created but never started: the provider has no start time for it.")]
    NeverStarted,
    #[orca(description = "An image with no tag, or an anonymous volume.")]
    Dangling,
    #[orca(description = "An image with at least one tag.")]
    Tagged,
    Present,
}

#[derive::orca_struct(
    copy,
    eq,
    rename_all = "snake_case",
    description = "Who owns a reclaim entry, as far as its provider could resolve."
)]
pub enum OwnerKind {
    #[orca(description = "Nothing claims it.")]
    Unowned,
    #[orca(description = "A stack orca manages.")]
    Stack,
    #[orca(description = "A project the engine knows about that orca does not manage.")]
    Project,
    #[orca(
        description = "The provider could not tell; the entry is protected rather than guessed at."
    )]
    Unknown,
}

#[derive::orca_struct(
    eq,
    description = "One engine resource a host could reclaim space from."
)]
pub struct ReclaimResource {
    pub kind: ResourceKind,
    #[orca(description = "Provider-native id used to remove it.")]
    pub id: String,
    #[orca(optional)]
    pub name: Option<String>,
    #[orca(default, description = "Image references as `repository:tag`.")]
    pub tags: Vec<String>,
    pub state: ResourceState,
    #[orca(optional, description = "Creation time, unix seconds.")]
    pub created_at: Option<i64>,
    #[orca(
        optional,
        description = "Last time the resource was used (started, tagged or pulled, or hit as cache), unix seconds."
    )]
    pub last_used_at: Option<i64>,
    #[orca(
        optional,
        description = "Bytes only this resource holds; removing it frees them. Absent when the provider could not measure."
    )]
    pub unique_bytes: Option<u64>,
    #[orca(
        optional,
        description = "Bytes shared with other resources; removing this one alone frees none of them."
    )]
    pub shared_bytes: Option<u64>,
    pub owner: OwnerKind,
    #[orca(
        optional,
        description = "Stack or project name when `owner` names one."
    )]
    pub owner_name: Option<String>,
    #[orca(
        default,
        description = "Ids or names of the resources that use this one."
    )]
    pub in_use_by: Vec<String>,
    #[orca(default)]
    pub labels: BTreeMap<String, String>,
    #[orca(
        optional,
        description = "Why the provider itself refuses to let this be reclaimed, e.g. its owner could not be read."
    )]
    pub protected_reason: Option<String>,
}

#[derive::orca_struct(
    eq,
    description = "Every reclaimable resource one provider sees on its host."
)]
pub struct HostInventory {
    pub provider: String,
    pub resources: Vec<ReclaimResource>,
    #[orca(
        default,
        description = "Partial failures that did not stop the inventory."
    )]
    pub warnings: Vec<String>,
}

#[derive::orca_struct(
    eq,
    description = "Capacity of one filesystem the provider stores data on."
)]
pub struct HostFilesystem {
    pub path: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
}

#[derive::orca_struct(copy, eq, description = "Engine totals for one resource kind.")]
pub struct EngineUsage {
    pub kind: ResourceKind,
    pub count: u64,
    pub active: u64,
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive::orca_struct(eq, description = "Disk use of a provider's host and engine.")]
pub struct HostUsage {
    pub provider: String,
    pub filesystems: Vec<HostFilesystem>,
    pub engine: Vec<EngineUsage>,
}

#[derive::orca_struct(eq, hash, description = "One resource to remove.")]
pub struct ResourceRef {
    pub kind: ResourceKind,
    pub id: String,
}

#[derive::orca_struct(
    default,
    description = "Resources to remove, each removed independently."
)]
pub struct RemoveRequest {
    pub resources: Vec<ResourceRef>,
}

#[derive::orca_struct(copy, eq, rename_all = "snake_case")]
pub enum RemoveOutcome {
    Removed,
    #[orca(description = "Already gone when removal ran.")]
    Gone,
    #[orca(description = "The engine refused, typically because something now uses it.")]
    Refused,
    Failed,
}

#[derive::orca_struct(eq, description = "What happened to one resource in a remove.")]
pub struct RemovalResult {
    pub kind: ResourceKind,
    pub id: String,
    pub outcome: RemoveOutcome,
    #[orca(
        optional,
        description = "Measured bytes the removal freed; absent when the provider could not measure."
    )]
    pub bytes_freed: Option<u64>,
    #[orca(optional)]
    pub message: Option<String>,
}

#[derive::orca_struct(copy, eq, default, description = "Shrink the build cache to a cap.")]
pub struct BuildCachePruneRequest {
    pub keep_bytes: u64,
}

#[derive::orca_struct(eq, description = "A build cache prune, measured before and after.")]
pub struct BuildCachePruneResult {
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub bytes_freed: u64,
    #[orca(
        description = "Cache bytes a prune cannot free because images or running builds still hold them."
    )]
    pub held_bytes: u64,
    #[orca(optional)]
    pub message: Option<String>,
}

pub trait HostReclaimProvider: Send + Sync {
    fn name(&self) -> &str;

    fn inventory(&self) -> BoxFuture<'_, Result<HostInventory>>;

    fn usage(&self) -> BoxFuture<'_, Result<HostUsage>>;

    fn remove(&self, request: RemoveRequest) -> BoxFuture<'_, Result<Vec<RemovalResult>>>;

    fn prune_build_cache(
        &self,
        request: BuildCachePruneRequest,
    ) -> BoxFuture<'_, Result<BuildCachePruneResult>>;
}

impl crate::host_registry::Named for dyn HostReclaimProvider {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn HostReclaimProvider> =
    crate::host_registry::HostRegistry::new(
        "host reclaim provider",
        "no host reclaim provider registered; install a container engine plugin",
    );

pub fn register_provider(provider: Arc<dyn HostReclaimProvider>) {
    GLOBAL.register(provider);
}

pub fn providers() -> Vec<Arc<dyn HostReclaimProvider>> {
    GLOBAL.all()
}

pub fn deregister_provider(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_provider(name: Option<&str>) -> Result<Arc<dyn HostReclaimProvider>> {
    GLOBAL.select(name)
}

pub const INVENTORY_OP: &str = "inventory";
pub const USAGE_OP: &str = "usage";
pub const REMOVE_OP: &str = "remove";
pub const PRUNE_BUILD_CACHE_OP: &str = "prune_build_cache";

pub async fn dispatch_op(
    provider: &dyn HostReclaimProvider,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        INVENTORY_OP => encode_reply(&provider.inventory().await.map_err(op_failed)?),
        USAGE_OP => encode_reply(&provider.usage().await.map_err(op_failed)?),
        REMOVE_OP => encode_reply(
            &provider
                .remove(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        PRUNE_BUILD_CACHE_OP => encode_reply(
            &provider
                .prune_build_cache(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown host_reclaim op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_provider(Arc::new(HostReclaimProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct HostReclaimProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl HostReclaimProxy {
    fn call<A: Serialize, R: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'static, Result<R>> {
        crate::backend_thunk::call_backend(
            &self.invoke,
            "host_reclaim",
            &self.name,
            op,
            serde_json::to_value(args),
        )
    }
}

#[cfg(feature = "in-process")]
impl HostReclaimProvider for HostReclaimProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn inventory(&self) -> BoxFuture<'_, Result<HostInventory>> {
        self.call(INVENTORY_OP, &())
    }

    fn usage(&self) -> BoxFuture<'_, Result<HostUsage>> {
        self.call(USAGE_OP, &())
    }

    fn remove(&self, request: RemoveRequest) -> BoxFuture<'_, Result<Vec<RemovalResult>>> {
        self.call(REMOVE_OP, &request)
    }

    fn prune_build_cache(
        &self,
        request: BuildCachePruneRequest,
    ) -> BoxFuture<'_, Result<BuildCachePruneResult>> {
        self.call(PRUNE_BUILD_CACHE_OP, &request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Empty(&'static str);

    impl HostReclaimProvider for Empty {
        fn name(&self) -> &str {
            self.0
        }

        fn inventory(&self) -> BoxFuture<'_, Result<HostInventory>> {
            Box::pin(async move {
                Ok(HostInventory {
                    provider: self.0.to_owned(),
                    resources: Vec::new(),
                    warnings: Vec::new(),
                })
            })
        }

        fn usage(&self) -> BoxFuture<'_, Result<HostUsage>> {
            Box::pin(async move {
                Ok(HostUsage {
                    provider: self.0.to_owned(),
                    filesystems: Vec::new(),
                    engine: Vec::new(),
                })
            })
        }

        fn remove(&self, request: RemoveRequest) -> BoxFuture<'_, Result<Vec<RemovalResult>>> {
            Box::pin(async move {
                Ok(request
                    .resources
                    .into_iter()
                    .map(|r| RemovalResult {
                        kind: r.kind,
                        id: r.id,
                        outcome: RemoveOutcome::Removed,
                        bytes_freed: Some(7),
                        message: None,
                    })
                    .collect())
            })
        }

        fn prune_build_cache(
            &self,
            request: BuildCachePruneRequest,
        ) -> BoxFuture<'_, Result<BuildCachePruneResult>> {
            Box::pin(async move {
                Ok(BuildCachePruneResult {
                    before_bytes: 10,
                    after_bytes: request.keep_bytes,
                    bytes_freed: 10 - request.keep_bytes,
                    held_bytes: 0,
                    message: None,
                })
            })
        }
    }

    #[tokio::test]
    async fn every_op_round_trips_the_wire() {
        let p = Empty("hr-wire");
        let removed = dispatch_op(
            &p,
            REMOVE_OP,
            serde_json::json!({ "resources": [{ "kind": "build_cache", "id": "x" }] }),
        )
        .await
        .unwrap();
        let removed: Vec<RemovalResult> = serde_json::from_value(removed).unwrap();
        assert_eq!(removed[0].kind, ResourceKind::BuildCache);
        assert_eq!(removed[0].bytes_freed, Some(7));
        let pruned = dispatch_op(
            &p,
            PRUNE_BUILD_CACHE_OP,
            serde_json::json!({ "keepBytes": 4 }),
        )
        .await
        .unwrap();
        let pruned: BuildCachePruneResult = serde_json::from_value(pruned).unwrap();
        assert_eq!(pruned.bytes_freed, 6);
        assert!(
            dispatch_op(&p, INVENTORY_OP, serde_json::Value::Null)
                .await
                .is_ok()
        );
        assert!(
            dispatch_op(&p, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn providers_register_and_select_by_name() {
        register_provider(Arc::new(Empty("hr-select")));
        assert_eq!(
            select_provider(Some("hr-select")).unwrap().name(),
            "hr-select"
        );
        assert!(select_provider(Some("hr-missing")).is_err());
        assert!(deregister_provider("hr-select"));
    }
}
