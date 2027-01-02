use std::sync::{Arc, LazyLock, RwLock};
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};
use utils::sync::RwLockExt;

use anyhow::Result;

use crate::BoxFuture;
use crate::diagnostics::Finding;

#[orca_macros::object(eq, description = "Which runner to ask a forge about.")]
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

#[orca_macros::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "What the forge says a runner is doing right now."
)]
pub enum RunnerActivity {
    #[orca(description = "Polling for work and running none.")]
    Idle,
    #[orca(description = "Running a job.")]
    Active,
    #[orca(description = "Not polling; the forge has not heard from it recently.")]
    Offline,
}

#[orca_macros::object(copy, eq)]
pub struct RunnerStatus {
    pub runner_id: i64,
    pub activity: RunnerActivity,
}

#[orca_macros::object(
    eq,
    description = "A CI runner, addressed as a `runner`-kind workload registered with one forge."
)]
pub struct RunnerWorkload {
    #[orca(description = "Id of the `runner` workload.")]
    pub workload_id: String,
    #[orca(description = "Web origin of the forge, e.g. `https://gitea.example`.")]
    pub forge_url: String,
}

#[orca_macros::object(eq, description = "A new runner to register and start on a system.")]
pub struct RunnerInstall {
    #[orca(flatten)]
    pub runner: RunnerWorkload,
    #[orca(description = "Id of the system the runner runs on.")]
    pub system_id: String,
    pub name: String,
    #[orca(default)]
    pub labels: Vec<String>,
    pub version: String,
}

#[orca_macros::object(eq)]
pub struct RunnerUpgrade {
    #[orca(flatten)]
    pub runner: RunnerWorkload,
    pub version: String,
}

#[orca_macros::object(
    eq,
    description = "What orca and the forge know about one runner workload."
)]
pub struct RunnerState {
    #[orca(flatten)]
    pub runner: RunnerWorkload,
    #[orca(
        default,
        description = "Id the forge assigned at registration; absent once removed."
    )]
    pub runner_id: Option<i64>,
    pub version: String,
    pub activity: RunnerActivity,
    #[orca(description = "Accepting no new jobs.")]
    pub draining: bool,
}

#[orca_macros::seam(
    description = "Reports what a forge says a CI runner is doing, and installs, upgrades, drains, removes and health-checks runner workloads.",
    domain = "runner_host",
    register = register_runner_host,
    deregister = deregister_runner_host,
)]
pub trait RunnerHost: Send + Sync {
    fn name(&self) -> &str;

    #[orca(map_err = status_unreported)]
    fn runner_status(&self, request: RunnerStatusRequest) -> BoxFuture<'_, Result<RunnerStatus>>;

    fn install(&self, install: RunnerInstall) -> BoxFuture<'_, Result<RunnerState>>;

    fn upgrade(&self, upgrade: RunnerUpgrade) -> BoxFuture<'_, Result<RunnerState>>;

    #[orca(description = "Stops the runner taking new jobs; running jobs finish.")]
    fn drain(&self, runner: RunnerWorkload) -> BoxFuture<'_, Result<RunnerState>>;

    #[orca(description = "Deregisters the runner from the forge and removes its workload.")]
    fn remove(&self, runner: RunnerWorkload) -> BoxFuture<'_, Result<RunnerState>>;

    fn health(&self, runner: RunnerWorkload) -> BoxFuture<'_, Result<Vec<Finding>>>;
}

#[cfg(feature = "in-process")]
fn status_unreported(
    err: crate::seam::SeamCallError,
    request: &RunnerStatusRequest,
) -> anyhow::Error {
    use crate::seam::SeamCallError;
    match err {
        SeamCallError::Reply { target, raw } => anyhow::anyhow!(
            "runner host '{}' could not report runner {}: {}",
            target.name,
            request.runner_id,
            crate::render_invoke_error(&raw)
        ),
        SeamCallError::Decode { target, source, .. } => anyhow::anyhow!(
            "runner host '{}' sent an unreadable status: {source}",
            target.name
        ),
        other @ (SeamCallError::Encode { .. }
        | SeamCallError::Rejected { .. }
        | SeamCallError::Transport { .. }) => anyhow::Error::new(other),
    }
}

static RUNNER_HOSTS: LazyLock<RwLock<Vec<Arc<dyn RunnerHost>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

pub fn register_runner_host(host: Arc<dyn RunnerHost>) {
    let mut g = RUNNER_HOSTS.write_now();
    g.retain(|h| h.name() != host.name());
    g.push(host);
}

pub fn deregister_runner_host(name: &str) -> bool {
    let mut g = RUNNER_HOSTS.write_now();
    let before = g.len();
    g.retain(|h| h.name() != name);
    before != g.len()
}

pub fn pick_runner_host(name: Option<&str>) -> Result<Arc<dyn RunnerHost>> {
    let all = RUNNER_HOSTS.read_now().clone();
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
        .with_field("forge")
        .into()),
    }
}

pub async fn dispatch_op(
    host: &dyn RunnerHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        RunnerHostSeam::RUNNER_STATUS => encode_reply(
            &host
                .runner_status(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RunnerHostSeam::INSTALL => encode_reply(
            &host
                .install(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RunnerHostSeam::UPGRADE => encode_reply(
            &host
                .upgrade(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RunnerHostSeam::DRAIN => encode_reply(
            &host
                .drain(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RunnerHostSeam::REMOVE => encode_reply(
            &host
                .remove(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        RunnerHostSeam::HEALTH => encode_reply(
            &host
                .health(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown runner_host op: {other}"))),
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
        fn install(&self, install: RunnerInstall) -> BoxFuture<'_, Result<RunnerState>> {
            Box::pin(async move { Ok(state(install.runner, false)) })
        }

        fn upgrade(&self, upgrade: RunnerUpgrade) -> BoxFuture<'_, Result<RunnerState>> {
            Box::pin(async move {
                Ok(RunnerState {
                    version: upgrade.version,
                    ..state(upgrade.runner, false)
                })
            })
        }

        fn drain(&self, runner: RunnerWorkload) -> BoxFuture<'_, Result<RunnerState>> {
            Box::pin(async move { Ok(state(runner, true)) })
        }

        fn remove(&self, runner: RunnerWorkload) -> BoxFuture<'_, Result<RunnerState>> {
            Box::pin(async move {
                Ok(RunnerState {
                    runner_id: None,
                    ..state(runner, true)
                })
            })
        }

        fn health(&self, _runner: RunnerWorkload) -> BoxFuture<'_, Result<Vec<Finding>>> {
            Box::pin(async move { Ok(Vec::new()) })
        }
    }

    fn state(runner: RunnerWorkload, draining: bool) -> RunnerState {
        RunnerState {
            runner,
            runner_id: Some(7),
            version: "1.0.0".to_owned(),
            activity: RunnerActivity::Idle,
            draining,
        }
    }

    #[tokio::test]
    async fn runner_lifecycle_round_trips_through_the_op_wire() {
        let host = Busy("rh-lifecycle");
        let runner = serde_json::json!({ "workloadId": "w1", "forgeUrl": "https://forge.example" });
        let reply = dispatch_op(&host, RunnerHostSeam::UPGRADE, serde_json::json!({ "workloadId": "w1", "forgeUrl": "https://forge.example", "version": "2.0.0" }))
            .await
            .unwrap();
        let upgraded: RunnerState = serde_json::from_value(reply).unwrap();
        assert_eq!(upgraded.version, "2.0.0");
        let drained: RunnerState = serde_json::from_value(
            dispatch_op(&host, RunnerHostSeam::DRAIN, runner.clone())
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(drained.draining);
        let removed: RunnerState = serde_json::from_value(
            dispatch_op(&host, RunnerHostSeam::REMOVE, runner.clone())
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(removed.runner_id, None);
        let findings: Vec<Finding> = serde_json::from_value(
            dispatch_op(&host, RunnerHostSeam::HEALTH, runner)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(findings.is_empty());
    }

    #[tokio::test]
    async fn runner_status_round_trips_through_the_op_wire() {
        let reply = dispatch_op(
            &Busy("rh-status-wire"),
            RunnerHostSeam::RUNNER_STATUS,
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
