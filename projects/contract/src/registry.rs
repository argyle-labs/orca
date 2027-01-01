use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;
use crate::paging::{Page, PageParams};

#[orca_macros::object(
    eq,
    description = "Repositories in one container or artifact registry."
)]
pub struct RepositoryQuery {
    #[orca(description = "Origin of the registry, e.g. `https://registry.example`.")]
    pub registry_url: String,
    #[orca(default, description = "Matched server-side against repository names.")]
    pub search: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct RegistryRepository {
    #[orca(description = "Repository path, e.g. `org/app`.")]
    pub name: String,
    pub tag_count: u64,
}

#[orca_macros::object(eq, description = "Tags of one repository.")]
pub struct TagQuery {
    pub registry_url: String,
    pub repository: String,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct TagRef {
    pub registry_url: String,
    pub repository: String,
    pub tag: String,
}

#[orca_macros::object(eq)]
pub struct RegistryTag {
    pub tag: String,
    #[orca(description = "Content digest the tag points at, e.g. `sha256:…`.")]
    pub digest: String,
    #[orca(default)]
    pub size_bytes: Option<u64>,
}

#[orca_macros::object(eq, description = "Reclaim blobs no tag references.")]
pub struct GcRequest {
    pub registry_url: String,
    #[orca(
        default,
        description = "Report what would be reclaimed without deleting."
    )]
    pub dry_run: bool,
}

#[orca_macros::object(copy, eq)]
pub struct GcReport {
    pub removed_blobs: u64,
    pub reclaimed_bytes: u64,
    pub dry_run: bool,
}

#[orca_macros::seam(
    description = "Lists a container or artifact registry's repositories and tags, deletes tags and collects garbage.",
    domain = "registry",
    register = register_host,
    deregister = deregister_host,
)]
pub trait RegistryHost: Send + Sync {
    fn name(&self) -> &str;

    fn list_repositories(
        &self,
        query: RepositoryQuery,
    ) -> BoxFuture<'_, Result<Page<RegistryRepository>>>;

    fn list_tags(&self, query: TagQuery) -> BoxFuture<'_, Result<Page<RegistryTag>>>;

    fn delete_tag(&self, tag: TagRef) -> BoxFuture<'_, Result<()>>;

    fn gc(&self, request: GcRequest) -> BoxFuture<'_, Result<GcReport>>;
}

impl crate::host_registry::Named for dyn RegistryHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn RegistryHost> =
    crate::host_registry::HostRegistry::new("registry", "no registry provider registered");

pub fn register_host(host: Arc<dyn RegistryHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn RegistryHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn RegistryHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn RegistryHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        RegistryHostSeam::LIST_REPOSITORIES => encode_reply(
            &host
                .list_repositories(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RegistryHostSeam::LIST_TAGS => encode_reply(
            &host
                .list_tags(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RegistryHostSeam::DELETE_TAG => encode_reply(
            &host
                .delete_tag(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RegistryHostSeam::GC => {
            encode_reply(&host.gc(decode_args(op, args)?).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown registry op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneRepo;

    impl RegistryHost for OneRepo {
        fn name(&self) -> &'static str {
            "registry-wire"
        }

        fn list_repositories(
            &self,
            query: RepositoryQuery,
        ) -> BoxFuture<'_, Result<Page<RegistryRepository>>> {
            Box::pin(async move {
                let repo = RegistryRepository {
                    name: "org/app".to_owned(),
                    tag_count: 1,
                };
                Ok(Page::from_slice(vec![repo], &query.page))
            })
        }

        fn list_tags(&self, query: TagQuery) -> BoxFuture<'_, Result<Page<RegistryTag>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn delete_tag(&self, _tag: TagRef) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn gc(&self, request: GcRequest) -> BoxFuture<'_, Result<GcReport>> {
            Box::pin(async move {
                Ok(GcReport {
                    removed_blobs: 0,
                    reclaimed_bytes: 0,
                    dry_run: request.dry_run,
                })
            })
        }
    }

    #[tokio::test]
    async fn registry_ops_round_trip_through_the_op_wire() {
        let page = dispatch_op(
            &OneRepo,
            RegistryHostSeam::LIST_REPOSITORIES,
            serde_json::json!({ "registryUrl": "https://r" }),
        )
        .await
        .unwrap();
        let page: Page<RegistryRepository> = serde_json::from_value(page).unwrap();
        assert_eq!(page.items[0].name, "org/app");
        let report = dispatch_op(
            &OneRepo,
            RegistryHostSeam::GC,
            serde_json::json!({ "registryUrl": "https://r", "dryRun": true }),
        )
        .await
        .unwrap();
        let report: GcReport = serde_json::from_value(report).unwrap();
        assert!(report.dry_run);
    }
}
