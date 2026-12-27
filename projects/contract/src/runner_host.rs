use std::sync::{Arc, LazyLock, PoisonError, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;
#[cfg(feature = "in-process")]
use anyhow::anyhow;

use crate::BoxFuture;

#[derive::orca_struct(eq, description = "Which runner to ask a forge about.")]
pub struct RunnerStatusRequest {
    #[orca(
        description = "Forge endpoint the runner is registered with, as the forge plugin names it."
    )]
    pub endpoint: String,
    #[orca(description = "Id the forge assigned the runner at registration.")]
    pub runner_id: i64,
    #[orca(
        description = "Forge address the runner registered against. The forge plugin refuses when the endpoint does not serve it."
    )]
    pub address: String,
}

#[derive::orca_struct(
    copy,
    eq,
    description = "What the forge says a runner is doing right now."
)]
#[orca(rename_all = "snake_case")]
pub enum RunnerActivity {
    #[orca(description = "Polling for work and running none.")]
    Idle,
    #[orca(description = "Running a job.")]
    Active,
    #[orca(description = "Not polling; the forge has not heard from it recently.")]
    Offline,
}

#[derive::orca_struct(copy, eq)]
pub struct RunnerStatus {
    pub runner_id: i64,
    pub activity: RunnerActivity,
}

pub trait RunnerHost: Send + Sync {
    fn name(&self) -> &str;

    fn runner_status(&self, request: RunnerStatusRequest) -> BoxFuture<'_, Result<RunnerStatus>>;
}

static RUNNER_HOSTS: LazyLock<RwLock<Vec<Arc<dyn RunnerHost>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_runner_host(host: Arc<dyn RunnerHost>) {
    let mut g = RUNNER_HOSTS.write().unwrap_or_else(PoisonError::into_inner);
    g.retain(|h| h.name() != host.name());
    g.push(host);
}

pub fn deregister_runner_host(name: &str) -> bool {
    let mut g = RUNNER_HOSTS.write().unwrap_or_else(PoisonError::into_inner);
    let before = g.len();
    g.retain(|h| h.name() != name);
    before != g.len()
}

pub fn pick_runner_host(name: Option<&str>) -> Result<Arc<dyn RunnerHost>> {
    let all = RUNNER_HOSTS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let names = || all.iter().map(|h| h.name()).collect::<Vec<_>>().join(", ");
    match (name, all.as_slice()) {
        (Some(n), _) => all.iter().find(|h| h.name() == n).cloned().ok_or_else(|| {
            crate::OrcaError::not_found(format!("no runner host named '{n}'")).into()
        }),
        (None, [only]) => Ok(Arc::clone(only)),
        (None, []) => Err(crate::OrcaError::not_found(
            "no runner host registered; install a forge plugin that reports runner status",
        )
        .into()),
        (None, _) => Err(crate::OrcaError::invalid(format!(
            "several runner hosts are registered ({}); pick one with `forge`",
            names()
        ))
        .into()),
    }
}

pub const RUNNER_STATUS_OP: &str = "runner_status";

pub async fn dispatch_op(
    host: &dyn RunnerHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    if op != RUNNER_STATUS_OP {
        return Err(op_error(format!("unknown runner_host op: {op}")));
    }
    let req: RunnerStatusRequest =
        serde_json::from_value(args).map_err(|e| op_error(format!("decode {op} args: {e}")))?;
    encode_reply(&host.runner_status(req).await.map_err(op_failed)?)
}

#[cfg(feature = "in-process")]
pub fn register_from_def(name: String, invoke: crate::backend_thunk::InvokeThunk) -> Result<()> {
    register_runner_host(Arc::new(RunnerHostProxy { name, invoke }));
    Ok(())
}

#[cfg(feature = "in-process")]
struct RunnerHostProxy {
    name: String,
    invoke: crate::backend_thunk::InvokeThunk,
}

#[cfg(feature = "in-process")]
impl RunnerHost for RunnerHostProxy {
    fn name(&self) -> &str {
        &self.name
    }

    fn runner_status(&self, request: RunnerStatusRequest) -> BoxFuture<'_, Result<RunnerStatus>> {
        let invoke = Arc::clone(&self.invoke);
        let host = self.name.clone();
        Box::pin(async move {
            let args = serde_json::to_value(&request)?;
            let scope = crate::invocation_scope::capture("runner_host", &host);
            let reply = tokio::task::spawn_blocking(move || invoke(RUNNER_STATUS_OP, args, scope))
                .await
                .map_err(|e| anyhow!("runner host '{host}' status task panicked: {e}"))?
                .map_err(|e| {
                    anyhow!(
                        "runner host '{host}' could not report runner {}: {}",
                        request.runner_id,
                        crate::render_invoke_error(&e)
                    )
                })?;
            serde_json::from_value(reply)
                .map_err(|e| anyhow!("runner host '{host}' sent an unreadable status: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Busy(&'static str);

    impl RunnerHost for Busy {
        fn name(&self) -> &str {
            self.0
        }

        fn runner_status(
            &self,
            request: RunnerStatusRequest,
        ) -> BoxFuture<'_, Result<RunnerStatus>> {
            Box::pin(async move {
                Ok(RunnerStatus {
                    runner_id: request.runner_id,
                    activity: RunnerActivity::Active,
                })
            })
        }
    }

    #[tokio::test]
    async fn runner_status_round_trips_through_the_op_wire() {
        let reply = dispatch_op(
            &Busy("rh-status-wire"),
            RUNNER_STATUS_OP,
            serde_json::json!({ "endpoint": "forge", "runnerId": 7, "address": "https://forge.example" }),
        )
        .await
        .unwrap();
        let status: RunnerStatus = serde_json::from_value(reply).unwrap();
        assert_eq!(status.runner_id, 7);
        assert_eq!(status.activity, RunnerActivity::Active);
        assert!(
            dispatch_op(&Busy("rh-status-wire"), "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_named_runner_host_must_be_registered() {
        register_runner_host(Arc::new(Busy("rh-status-pick")));
        assert_eq!(
            pick_runner_host(Some("rh-status-pick")).unwrap().name(),
            "rh-status-pick"
        );
        assert!(pick_runner_host(Some("rh-status-absent")).is_err());
        assert!(deregister_runner_host("rh-status-pick"));
        assert!(!deregister_runner_host("rh-status-pick"));
    }
}
