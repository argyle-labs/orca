use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};
use utils::time::Timestamp;

use anyhow::Result;

use crate::BoxFuture;
use crate::paging::{Page, PageParams};
use crate::task::{TaskRef, TaskState};

#[orca_macros::object(eq, description = "Recurring jobs one provider runs itself.")]
pub struct ScheduleQuery {
    #[orca(
        default,
        description = "Matched server-side against job kind and target."
    )]
    pub search: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct ScheduleRef {
    #[orca(description = "Id the provider gave the recurring job.")]
    pub schedule_id: String,
}

#[orca_macros::object(
    eq,
    description = "A recurring job. `cron` uses the core scheduler's syntax (5 or 6 fields, or `@hourly`-style), so core and provider schedules read the same."
)]
pub struct ProviderSchedule {
    #[orca(flatten)]
    pub schedule: ScheduleRef,
    #[orca(description = "Provider-defined job kind, e.g. `sync`, `verify`, `prune`.")]
    pub kind: String,
    #[orca(
        default,
        description = "What the job acts on, e.g. a datastore or remote."
    )]
    pub target: Option<String>,
    pub cron: String,
    pub enabled: bool,
    #[orca(default)]
    pub last_run_at: Option<Timestamp>,
    #[orca(default)]
    pub last_state: Option<TaskState>,
}

#[orca_macros::object(
    eq,
    description = "A recurring job to create, or to replace when `scheduleId` is set."
)]
pub struct ScheduleDraft {
    #[orca(default)]
    pub schedule_id: Option<String>,
    pub kind: String,
    #[orca(default)]
    pub target: Option<String>,
    pub cron: String,
    #[orca(default = true)]
    pub enabled: bool,
}

#[orca_macros::seam(
    description = "Lists, edits and runs a provider's own recurring jobs.",
    domain = "schedule",
    register = register_host,
    deregister = deregister_host,
)]
pub trait ScheduleHost: Send + Sync {
    fn name(&self) -> &str;

    fn list_schedules(&self, query: ScheduleQuery)
    -> BoxFuture<'_, Result<Page<ProviderSchedule>>>;

    fn set_schedule(&self, draft: ScheduleDraft) -> BoxFuture<'_, Result<ProviderSchedule>>;

    fn delete_schedule(&self, schedule: ScheduleRef) -> BoxFuture<'_, Result<()>>;

    fn run_schedule(&self, schedule: ScheduleRef) -> BoxFuture<'_, Result<TaskRef>>;
}

impl crate::host_registry::Named for dyn ScheduleHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ScheduleHost> =
    crate::host_registry::HostRegistry::new("schedule", "no schedule provider registered");

pub fn register_host(host: Arc<dyn ScheduleHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn ScheduleHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ScheduleHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn ScheduleHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ScheduleHostSeam::LIST_SCHEDULES => encode_reply(
            &host
                .list_schedules(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ScheduleHostSeam::SET_SCHEDULE => encode_reply(
            &host
                .set_schedule(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ScheduleHostSeam::DELETE_SCHEDULE => encode_reply(
            &host
                .delete_schedule(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ScheduleHostSeam::RUN_SCHEDULE => encode_reply(
            &host
                .run_schedule(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown schedule op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl ScheduleHost for Echo {
        fn name(&self) -> &'static str {
            "schedule-wire"
        }

        fn list_schedules(
            &self,
            query: ScheduleQuery,
        ) -> BoxFuture<'_, Result<Page<ProviderSchedule>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn set_schedule(&self, draft: ScheduleDraft) -> BoxFuture<'_, Result<ProviderSchedule>> {
            Box::pin(async move {
                Ok(ProviderSchedule {
                    schedule: ScheduleRef {
                        schedule_id: draft.schedule_id.unwrap_or_else(|| "new".to_owned()),
                    },
                    kind: draft.kind,
                    target: draft.target,
                    cron: draft.cron,
                    enabled: draft.enabled,
                    last_run_at: None,
                    last_state: None,
                })
            })
        }

        fn delete_schedule(&self, _schedule: ScheduleRef) -> BoxFuture<'_, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn run_schedule(&self, schedule: ScheduleRef) -> BoxFuture<'_, Result<TaskRef>> {
            Box::pin(async move {
                Ok(TaskRef {
                    task_id: format!("run-{}", schedule.schedule_id),
                })
            })
        }
    }

    #[tokio::test]
    async fn a_new_draft_defaults_to_enabled_and_a_run_returns_its_task() {
        let created = dispatch_op(
            &Echo,
            ScheduleHostSeam::SET_SCHEDULE,
            serde_json::json!({ "kind": "verify", "cron": "@daily" }),
        )
        .await
        .unwrap();
        let created: ProviderSchedule = serde_json::from_value(created).unwrap();
        assert!(created.enabled);
        assert_eq!(created.schedule.schedule_id, "new");
        let task = dispatch_op(
            &Echo,
            ScheduleHostSeam::RUN_SCHEDULE,
            serde_json::json!({ "scheduleId": "new" }),
        )
        .await
        .unwrap();
        let task: TaskRef = serde_json::from_value(task).unwrap();
        assert_eq!(task.task_id, "run-new");
    }
}
