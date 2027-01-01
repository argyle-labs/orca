use std::sync::Arc;
use utils::json::JsonRpcValue;
use utils::op_wire::{encode_reply, op_error, op_failed};

use anyhow::Result;

use crate::BoxFuture;
use crate::change_host::ChangeRequest;
use crate::paging::{Page, PageParams};
use crate::release_host::ReleaseState;
use crate::runner_host::RunnerActivity;

#[orca_macros::object(eq, description = "Repositories on one forge.")]
pub struct RepoQuery {
    #[orca(description = "Web origin of the forge, e.g. `https://gitea.example`.")]
    pub forge_url: String,
    #[orca(
        default,
        description = "Only repositories this user or organization owns."
    )]
    pub owner: Option<String>,
    #[orca(default, description = "Matched server-side against repository names.")]
    pub search: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(copy, eq, rename_all = "snake_case")]
pub enum RepoVisibility {
    Public,
    Private,
}

#[orca_macros::object(eq)]
pub struct ForgeRepo {
    #[orca(description = "Web URL of the repository, e.g. `https://gitea.example/org/repo`.")]
    pub repo_url: String,
    #[orca(description = "`owner/name`.")]
    pub full_name: String,
    pub default_branch: String,
    pub visibility: RepoVisibility,
    pub archived: bool,
}

#[orca_macros::object(copy, eq, default, rename_all = "snake_case")]
pub enum StateFilter {
    #[default]
    Open,
    Closed,
    All,
}

#[orca_macros::object(
    eq,
    description = "Change requests, such as pull requests, on one repository."
)]
pub struct ChangeQuery {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(default)]
    pub state: StateFilter,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(
    copy,
    eq,
    rename_all = "snake_case",
    description = "Combined state of the checks a forge ran on a commit."
)]
pub enum CiState {
    #[orca(description = "No checks reported.")]
    None,
    Pending,
    Running,
    Success,
    Failure,
    Cancelled,
}

#[orca_macros::object(eq)]
pub struct ChangeSummary {
    #[orca(flatten)]
    pub request: ChangeRequest,
    pub title: String,
    pub head: String,
    pub base: String,
    pub ci: CiState,
}

#[orca_macros::object(eq, description = "Issues on one repository.")]
pub struct IssueQuery {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(default)]
    pub state: StateFilter,
    #[orca(
        default,
        description = "Matched server-side against issue titles and bodies."
    )]
    pub search: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq, description = "One issue on a forge.")]
pub struct IssueRef {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    pub number: u64,
}

#[orca_macros::object(copy, eq, rename_all = "snake_case")]
pub enum IssueState {
    Open,
    Closed,
}

#[orca_macros::object(eq)]
pub struct ForgeIssue {
    #[orca(flatten)]
    pub issue: IssueRef,
    #[orca(description = "Web page of the issue.")]
    pub url: String,
    pub title: String,
    pub state: IssueState,
    #[orca(default)]
    pub labels: Vec<String>,
}

#[orca_macros::object(eq, description = "A new issue to open on a repository.")]
pub struct IssueDraft {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    pub title: String,
    #[orca(default)]
    pub body: String,
}

#[orca_macros::object(eq)]
pub struct IssueStateChange {
    #[orca(flatten)]
    pub issue: IssueRef,
    pub state: IssueState,
}

#[orca_macros::object(eq, description = "Releases of one repository, newest first.")]
pub struct ReleaseQuery {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq, description = "CI runs on one repository, newest first.")]
pub struct RunQuery {
    #[orca(description = "Web URL of the repository.")]
    pub repo_url: String,
    #[orca(default, description = "Only runs for this branch.")]
    pub branch: Option<String>,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct CiRun {
    #[orca(description = "Id the forge gave the run.")]
    pub run_id: i64,
    pub title: String,
    pub branch: String,
    pub head_sha: String,
    pub state: CiState,
    #[orca(description = "Web page of the run.")]
    pub url: String,
}

#[orca_macros::object(eq, description = "CI runners a forge knows about.")]
pub struct RunnerQuery {
    #[orca(description = "Web origin of the forge, e.g. `https://gitea.example`.")]
    pub forge_url: String,
    #[orca(flatten)]
    pub page: PageParams,
}

#[orca_macros::object(eq)]
pub struct ForgeRunner {
    #[orca(description = "Id the forge assigned the runner at registration.")]
    pub runner_id: i64,
    pub name: String,
    pub activity: RunnerActivity,
    #[orca(default)]
    pub labels: Vec<String>,
}

#[orca_macros::seam(
    description = "Reads and edits a forge's repositories, change requests, issues, releases, CI runs and runners.",
    domain = "forge",
    register = register_host,
    deregister = deregister_host,
)]
pub trait ForgeHost: Send + Sync {
    fn name(&self) -> &str;

    fn list_repos(&self, query: RepoQuery) -> BoxFuture<'_, Result<Page<ForgeRepo>>>;

    fn list_changes(&self, query: ChangeQuery) -> BoxFuture<'_, Result<Page<ChangeSummary>>>;

    fn list_issues(&self, query: IssueQuery) -> BoxFuture<'_, Result<Page<ForgeIssue>>>;

    fn open_issue(&self, draft: IssueDraft) -> BoxFuture<'_, Result<ForgeIssue>>;

    fn set_issue_state(&self, change: IssueStateChange) -> BoxFuture<'_, Result<ForgeIssue>>;

    fn list_releases(&self, query: ReleaseQuery) -> BoxFuture<'_, Result<Page<ReleaseState>>>;

    fn list_runs(&self, query: RunQuery) -> BoxFuture<'_, Result<Page<CiRun>>>;

    fn list_runners(&self, query: RunnerQuery) -> BoxFuture<'_, Result<Page<ForgeRunner>>>;
}

impl crate::host_registry::Named for dyn ForgeHost {
    fn host_name(&self) -> &str {
        self.name()
    }
}

static GLOBAL: crate::host_registry::HostRegistry<dyn ForgeHost> =
    crate::host_registry::HostRegistry::new("forge", "no forge registered; install a forge plugin");

pub fn register_host(host: Arc<dyn ForgeHost>) {
    GLOBAL.register(host);
}

pub fn hosts() -> Vec<Arc<dyn ForgeHost>> {
    GLOBAL.all()
}

pub fn deregister_host(name: &str) -> bool {
    GLOBAL.deregister(name)
}

pub fn select_host(name: Option<&str>) -> Result<Arc<dyn ForgeHost>> {
    GLOBAL.select(name)
}

fn decode<T: serde::de::DeserializeOwned>(
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<T, JsonRpcValue> {
    serde_json::from_value(args).map_err(|e| op_error(format!("decode {op} args: {e}")))
}

pub async fn dispatch_op(
    host: &dyn ForgeHost,
    op: &str,
    args: JsonRpcValue,
) -> std::result::Result<JsonRpcValue, JsonRpcValue> {
    match op {
        ForgeHostSeam::LIST_REPOS => encode_reply(
            &host
                .list_repos(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::LIST_CHANGES => encode_reply(
            &host
                .list_changes(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::LIST_ISSUES => encode_reply(
            &host
                .list_issues(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::OPEN_ISSUE => encode_reply(
            &host
                .open_issue(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::SET_ISSUE_STATE => encode_reply(
            &host
                .set_issue_state(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::LIST_RELEASES => encode_reply(
            &host
                .list_releases(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        ForgeHostSeam::LIST_RUNS => {
            encode_reply(&host.list_runs(decode(op, args)?).await.map_err(op_failed)?)
        }
        ForgeHostSeam::LIST_RUNNERS => encode_reply(
            &host
                .list_runners(decode(op, args)?)
                .await
                .map_err(op_failed)?,
        ),
        other => Err(op_error(format!("unknown forge op: {other}"))),
    }
}

#[cfg(feature = "in-process")]
pub use crate::backend_thunk::InvokeThunk;

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(&'static str);

    fn issue(repo_url: String, number: u64, state: IssueState) -> ForgeIssue {
        ForgeIssue {
            url: format!("{repo_url}/issues/{number}"),
            issue: IssueRef { repo_url, number },
            title: "t".to_owned(),
            state,
            labels: Vec::new(),
        }
    }

    impl ForgeHost for Fixed {
        fn name(&self) -> &str {
            self.0
        }

        fn list_repos(&self, query: RepoQuery) -> BoxFuture<'_, Result<Page<ForgeRepo>>> {
            Box::pin(async move {
                let repo = ForgeRepo {
                    repo_url: format!("{}/o/r", query.forge_url),
                    full_name: "o/r".to_owned(),
                    default_branch: "main".to_owned(),
                    visibility: RepoVisibility::Private,
                    archived: false,
                };
                Ok(Page::from_slice(vec![repo], &query.page))
            })
        }

        fn list_changes(&self, query: ChangeQuery) -> BoxFuture<'_, Result<Page<ChangeSummary>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn list_issues(&self, query: IssueQuery) -> BoxFuture<'_, Result<Page<ForgeIssue>>> {
            Box::pin(async move {
                let open = issue(query.repo_url, 1, IssueState::Open);
                Ok(Page::from_slice(vec![open], &query.page))
            })
        }

        fn open_issue(&self, draft: IssueDraft) -> BoxFuture<'_, Result<ForgeIssue>> {
            Box::pin(async move { Ok(issue(draft.repo_url, 2, IssueState::Open)) })
        }

        fn set_issue_state(&self, change: IssueStateChange) -> BoxFuture<'_, Result<ForgeIssue>> {
            Box::pin(async move {
                Ok(issue(
                    change.issue.repo_url,
                    change.issue.number,
                    change.state,
                ))
            })
        }

        fn list_releases(&self, query: ReleaseQuery) -> BoxFuture<'_, Result<Page<ReleaseState>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn list_runs(&self, query: RunQuery) -> BoxFuture<'_, Result<Page<CiRun>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }

        fn list_runners(&self, query: RunnerQuery) -> BoxFuture<'_, Result<Page<ForgeRunner>>> {
            Box::pin(async move { Ok(Page::from_slice(Vec::new(), &query.page)) })
        }
    }

    #[tokio::test]
    async fn issue_ops_round_trip_through_the_op_wire() {
        let host = Fixed("forge-wire");
        let page = dispatch_op(
            &host,
            ForgeHostSeam::LIST_ISSUES,
            serde_json::json!({ "repoUrl": "https://g/o/r" }),
        )
        .await
        .unwrap();
        let page: Page<ForgeIssue> = serde_json::from_value(page).unwrap();
        assert_eq!(page.items.len(), 1);
        let closed = dispatch_op(
            &host,
            ForgeHostSeam::SET_ISSUE_STATE,
            serde_json::json!({ "repoUrl": "https://g/o/r", "number": 1, "state": "closed" }),
        )
        .await
        .unwrap();
        let closed: ForgeIssue = serde_json::from_value(closed).unwrap();
        assert_eq!(closed.state, IssueState::Closed);
        assert!(
            dispatch_op(&host, "nope", serde_json::json!({}))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn repo_listing_defaults_its_filters_and_page() {
        let page = dispatch_op(
            &Fixed("forge-repos"),
            ForgeHostSeam::LIST_REPOS,
            serde_json::json!({ "forgeUrl": "https://g" }),
        )
        .await
        .unwrap();
        let page: Page<ForgeRepo> = serde_json::from_value(page).unwrap();
        assert_eq!(page.items[0].repo_url, "https://g/o/r");
    }

    #[test]
    fn a_lone_forge_is_selected_and_a_named_one_must_exist() {
        register_host(Arc::new(Fixed("forge-select")));
        assert_eq!(
            select_host(Some("forge-select")).unwrap().name(),
            "forge-select"
        );
        assert!(select_host(Some("forge-missing")).is_err());
        assert!(deregister_host("forge-select"));
        assert!(!deregister_host("forge-select"));
    }
}
