use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;
use serde::Serialize;

use crate::BoxFuture;

#[derive::orca_struct(
    eq,
    description = "A pushed branch to propose for merging into a base branch on a forge."
)]
pub struct ChangeProposal {
    #[orca(description = "Web URL of the repository, e.g. `https://gitea.example/org/repo`.")]
    pub repo_url: String,
    #[orca(description = "The pushed branch carrying the change.")]
    pub head: String,
    #[orca(description = "The branch the change merges into.")]
    pub base: String,
    pub title: String,
    pub body: String,
}

#[derive::orca_struct(eq, description = "One change request on a forge.")]
pub struct ChangeRef {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(description = "The number the forge gave the change request.")]
    pub number: u64,
}

#[derive::orca_struct(copy, eq)]
#[orca(rename_all = "snake_case")]
pub enum ChangeStatus {
    Open,
    Merged,
    Closed,
}

#[derive::orca_struct(eq)]
pub struct ChangeRequest {
    #[orca(flatten)]
    pub change: ChangeRef,
    #[orca(description = "Web page of the change request, for a person to review and merge.")]
    pub url: String,
    pub status: ChangeStatus,
}

pub trait ChangeHost: Send + Sync {
    fn name(&self) -> &str;

    fn open(&self, proposal: ChangeProposal) -> BoxFuture<'_, Result<ChangeRequest>>;

    fn status(&self, change: ChangeRef) -> BoxFuture<'_, Result<ChangeRequest>>;
}

impl crate::host_registry::Named for dyn ChangeHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ChangeHost> =
    crate::host_registry::HostRegistry::new(
        "change host",
        "no change host registered; install a forge plugin that opens change requests",
    );

pub fn register_host(host: Arc<dyn ChangeHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn ChangeHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ChangeHost>> {
    GLOBAL.select(name)
}

pub const OPEN_OP: &str = "open";
pub const STATUS_OP: &str = "status";

pub async fn dispatch_op(
    host: &dyn ChangeHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        OPEN_OP => {
            let req: ChangeProposal = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.open(req).await.map_err(op_failed)?)
        }
        STATUS_OP => {
            let req: ChangeRef = serde_json::from_value(args)
                .map_err(|e| op_error(format!("decode {op} args: {e}")))?;
            encode_reply(&host.status(req).await.map_err(op_failed)?)
        }
        other => Err(op_error(format!("unknown change_host op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: InvokeThunk) -> Result<()> {
    register_host(Arc::new(ChangeHostProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct ChangeHostProxy {
    name: String,
    invoke: InvokeThunk,
}

#[cfg(feature = "in-process")]
impl ChangeHostProxy {
    fn call<A: Serialize, R: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        op: &'static str,
        args: &A,
    ) -> BoxFuture<'static, Result<R>> {
        crate::backend_thunk::call_backend(
            &self.invoke,
            "change_host",
            &self.name,
            op,
            serde_json::to_value(args),
        )
    }
}

#[cfg(feature = "in-process")]
impl ChangeHost for ChangeHostProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn open(&self, proposal: ChangeProposal) -> BoxFuture<'_, Result<ChangeRequest>> {
        self.call(OPEN_OP, &proposal)
    }

    fn status(&self, change: ChangeRef) -> BoxFuture<'_, Result<ChangeRequest>> {
        self.call(STATUS_OP, &change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    impl ChangeHost for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn open(&self, proposal: ChangeProposal) -> BoxFuture<'_, Result<ChangeRequest>> {
            Box::pin(async move {
                Ok(ChangeRequest {
                    url: format!("{}/pulls/7", proposal.repo_url),
                    change: ChangeRef {
                        repo_url: proposal.repo_url,
                        number: 7,
                    },
                    status: ChangeStatus::Open,
                })
            })
        }

        fn status(&self, change: ChangeRef) -> BoxFuture<'_, Result<ChangeRequest>> {
            Box::pin(async move {
                Ok(ChangeRequest {
                    url: format!("{}/pulls/{}", change.repo_url, change.number),
                    change,
                    status: ChangeStatus::Merged,
                })
            })
        }
    }

    #[tokio::test]
    async fn open_and_status_round_trip_through_the_op_wire() {
        let opened = dispatch_op(
            &Fixed("ch-wire"),
            OPEN_OP,
            serde_json::json!({ "repoUrl": "https://g/o/r", "head": "orca/x", "base": "main", "title": "t", "body": "b" }),
        )
        .await
        .unwrap();
        let opened: ChangeRequest = serde_json::from_value(opened).unwrap();
        assert_eq!(opened.url, "https://g/o/r/pulls/7");
        assert_eq!(opened.status, ChangeStatus::Open);
        let status = dispatch_op(
            &Fixed("ch-wire"),
            STATUS_OP,
            serde_json::json!({ "repoUrl": "https://g/o/r", "number": 7 }),
        )
        .await
        .unwrap();
        let status: ChangeRequest = serde_json::from_value(status).unwrap();
        assert_eq!(status.status, ChangeStatus::Merged);
        assert!(
            dispatch_op(&Fixed("ch-wire"), "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_lone_host_is_selected_and_a_named_one_must_exist() {
        register_host(Arc::new(Fixed("ch-select")));
        assert_eq!(select_host(Some("ch-select")).unwrap().name(), "ch-select");
        assert!(select_host(Some("ch-missing")).is_err());
        assert!(deregister_host("ch-select"));
        assert!(!deregister_host("ch-select"));
    }
}
