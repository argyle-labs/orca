use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{decode_args, encode_reply, op_error, op_failed};
use utils::time::Timestamp;

use anyhow::Result;

use crate::BoxFuture;
use crate::paging::{Page, PageParams};

#[orca_macros::object(copy, eq, rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl TaskState {
    #[must_use]
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

#[orca_macros::object(eq, description = "Long-running tasks one provider runs.")]
pub struct TaskQuery {
    #[orca(
        default,
        description = "Matched server-side against task kind and target."
    )]
    pub search: Option<String>,
    #[orca(default)]
    pub running_only: bool,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct TaskRef {
    #[orca(description = "Id the provider gave the task.")]
    pub task_id: String,
}

#[orca_macros::object(eq)]
pub struct ProviderTask {
    #[orca(flatten)]
    pub task: TaskRef,
    #[orca(description = "Provider-defined job kind, e.g. `gc`, `verify`, `scan`.")]
    pub kind: String,
    #[orca(
        default,
        description = "What the task acts on, e.g. a datastore or library."
    )]
    pub target: Option<String>,
    pub state: TaskState,
    #[orca(default)]
    pub started_at: Option<Timestamp>,
    #[orca(default)]
    pub finished_at: Option<Timestamp>,
    #[orca(default, description = "Why the task failed.")]
    pub error: Option<String>,
}

#[orca_macros::object(eq, description = "One task's log, oldest line first.")]
pub struct TaskLogQuery {
    #[orca(flatten)]
    pub task: TaskRef,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct TaskLogLine {
    pub line: u64,
    pub text: String,
}

#[orca_macros::seam(
    description = "Lists, follows and cancels a provider's long-running tasks.",
    domain = "task",
    register = register_host,
    deregister = deregister_host,
)]
pub trait TaskHost: Send + Sync {
    fn name(&self) -> &str;

    fn list_tasks(&self, query: TaskQuery) -> BoxFuture<'_, Result<Page<ProviderTask>>>;

    fn task_status(&self, task: TaskRef) -> BoxFuture<'_, Result<ProviderTask>>;

    fn task_log(&self, query: TaskLogQuery) -> BoxFuture<'_, Result<Page<TaskLogLine>>>;

    fn cancel_task(&self, task: TaskRef) -> BoxFuture<'_, Result<ProviderTask>>;
}

impl crate::host_registry::Named for dyn TaskHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn TaskHost> =
    crate::host_registry::HostRegistry::new("task", "no task provider registered");

pub fn register_host(host: Arc<dyn TaskHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn TaskHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn TaskHost>> {
    GLOBAL.select(name)
}

pub async fn dispatch_op(
    host: &dyn TaskHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        TaskHostSeam::LIST_TASKS => encode_reply(
            &host
                .list_tasks(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        TaskHostSeam::TASK_STATUS => encode_reply(
            &host
                .task_status(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        TaskHostSeam::TASK_LOG => encode_reply(
            &host
                .task_log(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        TaskHostSeam::CANCEL_TASK => encode_reply(
            &host
                .cancel_task(decode_args(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown task op: {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneTask;

    fn running(task_id: String) -> ProviderTask {
        ProviderTask {
            task: TaskRef { task_id },
            kind: "gc".to_owned(),
            target: None,
            state: TaskState::Running,
            started_at: None,
            finished_at: None,
            error: None,
        }
    }

    impl TaskHost for OneTask {
        fn name(&self) -> &'static str {
            "task-wire"
        }

        fn list_tasks(&self, query: TaskQuery) -> BoxFuture<'_, Result<Page<ProviderTask>>> {
            Box::pin(async move {
                Ok(Page::from_slice(
                    vec![running("t1".to_owned())],
                    &query.page,
                ))
            })
        }

        fn task_status(&self, task: TaskRef) -> BoxFuture<'_, Result<ProviderTask>> {
            Box::pin(async move { Ok(running(task.task_id)) })
        }

        fn task_log(&self, query: TaskLogQuery) -> BoxFuture<'_, Result<Page<TaskLogLine>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn cancel_task(&self, task: TaskRef) -> BoxFuture<'_, Result<ProviderTask>> {
            Box::pin(async move {
                let mut t = running(task.task_id);
                t.state = TaskState::Cancelled;
                Ok(t)
            })
        }
    }

    #[tokio::test]
    async fn task_ops_round_trip_through_the_op_wire() {
        let page = dispatch_op(&OneTask, TaskHostSeam::LIST_TASKS, serde_json::json!({}))
            .await
            .unwrap();
        let page: Page<ProviderTask> = serde_json::from_value(page).unwrap();
        assert_eq!(page.items[0].task.task_id, "t1");
        let cancelled = dispatch_op(
            &OneTask,
            TaskHostSeam::CANCEL_TASK,
            serde_json::json!({ "taskId": "t1" }),
        )
        .await
        .unwrap();
        let cancelled: ProviderTask = serde_json::from_value(cancelled).unwrap();
        assert!(cancelled.state.is_finished());
        assert!(
            dispatch_op(&OneTask, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }
}
