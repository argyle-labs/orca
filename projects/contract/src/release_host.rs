use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;
use crate::paging::{Page, PageParams};

#[orca_macros::object(
    eq,
    description = "One release on a forge, named by its repo URL and tag."
)]
pub struct ForgeRelease {
    #[orca(description = "Web URL of the repository, e.g. `https://gitea.example/org/repo`.")]
    pub repo_url: String,
    #[orca(description = "Release tag, e.g. `v0.3.1`.")]
    pub tag: String,
}

#[orca_macros::object(eq, description = "Releases of one repository, newest first.")]
pub struct ReleaseQuery {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(copy, eq, ord, rename_all = "snake_case")]
pub enum ReleaseStage {
    Draft,
    Prerelease,
    Stable,
}

#[orca_macros::object(eq, description = "Moves a release forward one or more stages.")]
pub struct ReleasePromotion {
    #[orca(flatten)]
    pub release: ForgeRelease,
    pub to: ReleaseStage,
    #[orca(
        default,
        description = "Id of the approved approval request that authorises publishing. Required to reach `stable`."
    )]
    pub approval_id: Option<String>,
}

#[orca_macros::object(eq)]
pub struct ReleaseState {
    #[orca(flatten)]
    pub release: ForgeRelease,
    pub prerelease: bool,
    pub draft: bool,
    #[orca(description = "Number of assets attached to the release.")]
    pub assets: u32,
}

impl ReleaseState {
    #[must_use]
    pub const fn stage(&self) -> ReleaseStage {
        match (self.draft, self.prerelease) {
            (true, _) => ReleaseStage::Draft,
            (false, true) => ReleaseStage::Prerelease,
            (false, false) => ReleaseStage::Stable,
        }
    }
}

fn promotion_refusal(current: ReleaseStage, promotion: &ReleasePromotion) -> Option<String> {
    if promotion.to <= current {
        return Some(format!(
            "release {} is already {current:?}; promotion only moves forward",
            promotion.release.tag
        ));
    }
    (promotion.to == ReleaseStage::Stable && promotion.approval_id.is_none()).then(|| {
        format!(
            "publishing release {} as stable needs an approval",
            promotion.release.tag
        )
    })
}

#[orca_macros::seam(
    description = "Reads a repository's releases, lists those awaiting promotion, and promotes one from draft to prerelease to stable.",
    domain = "release_host",
    register = register_host,
    deregister = deregister_host,
)]
pub trait ReleaseHost: Send + Sync {
    fn name(&self) -> &str;

    fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>>;

    fn list_pending(&self, query: ReleaseQuery) -> BoxFuture<'_, Result<Page<ReleaseState>>>;

    fn promote(&self, promotion: ReleasePromotion) -> BoxFuture<'_, Result<ReleaseState>>;
}

impl crate::host_registry::Named for dyn ReleaseHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ReleaseHost> =
    crate::host_registry::HostRegistry::new(
        "release host",
        "no release host registered; install a forge plugin that provides one",
    );

pub fn register_host(host: Arc<dyn ReleaseHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn ReleaseHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ReleaseHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn ReleaseHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ReleaseHostSeam::RELEASE => encode_reply(
            &host
                .release(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ReleaseHostSeam::LIST_PENDING => encode_reply(
            &host
                .list_pending(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ReleaseHostSeam::PROMOTE => {
            let promotion: ReleasePromotion = decode_args(op, args)?;
            let current = host
                .release(promotion.release.clone())
                .await
                .map_err(op_failed)?;
            if let Some(refusal) = promotion_refusal(current.stage(), &promotion) {
                return Err(op_error(refusal));
            }
            encode_reply(&host.promote(promotion).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown release_host op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    fn state(release: ForgeRelease, stage: ReleaseStage) -> ReleaseState {
        ReleaseState {
            release,
            prerelease: stage == ReleaseStage::Prerelease,
            draft: stage == ReleaseStage::Draft,
            assets: 2,
        }
    }

    impl ReleaseHost for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move { Ok(state(release, ReleaseStage::Prerelease)) })
        }

        fn list_pending(&self, query: ReleaseQuery) -> BoxFuture<'_, Result<Page<ReleaseState>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn promote(&self, promotion: ReleasePromotion) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move { Ok(state(promotion.release, promotion.to)) })
        }
    }

    #[tokio::test]
    async fn stable_promotion_needs_an_approval_and_only_moves_forward() {
        let host = Fixed("rh-promote");
        let promote = |to: &str, approval: Option<&str>| serde_json::json!({ "repoUrl": "https://g/o/r", "tag": "v1.2.3", "to": to, "approvalId": approval });
        assert!(
            dispatch_op(&host, ReleaseHostSeam::PROMOTE, promote("stable", None))
                .await
                .is_err()
        );
        assert!(
            dispatch_op(&host, ReleaseHostSeam::PROMOTE, promote("draft", Some("a")))
                .await
                .is_err()
        );
        let reply = dispatch_op(
            &host,
            ReleaseHostSeam::PROMOTE,
            promote("stable", Some("a")),
        )
        .await
        .unwrap();
        let promoted: ReleaseState = serde_json::from_value(reply).unwrap();
        assert_eq!(promoted.stage(), ReleaseStage::Stable);
        assert!(
            dispatch_op(&host, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_lone_host_is_selected_and_a_named_one_must_exist() {
        register_host(Arc::new(Fixed("rh-select")));
        assert_eq!(select_host(Some("rh-select")).unwrap().name(), "rh-select");
        assert!(select_host(Some("rh-missing")).is_err());
        assert!(deregister_host("rh-select"));
        assert!(!deregister_host("rh-select"));
    }
}
