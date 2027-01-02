use anyhow::Result;
use contract::api::{Finding, Mutation};
use contract::approval::{ApprovalRequest, NewApproval};
use contract::paging::{Page, PageParams};
use contract::release_host::{
    ForgeRelease, ReleaseHost, ReleaseHostSeam, ReleasePromotion, ReleaseQuery, ReleaseStage,
    ReleaseState, promotion_args_hash,
};
use contract::remediation::ManualSteps;
use contract::resource::{NoStore, Query, Resource, ResourceDecl};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;

const APPROVAL_TTL_MS: i64 = 15 * 60 * 1000;

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Where a release stands on its forge."
)]
pub enum Stage {
    Draft,
    Prerelease,
    Stable,
}

impl From<ReleaseStage> for Stage {
    fn from(stage: ReleaseStage) -> Self {
        match stage {
            ReleaseStage::Draft => Self::Draft,
            ReleaseStage::Prerelease => Self::Prerelease,
            ReleaseStage::Stable => Self::Stable,
        }
    }
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The stage a patch moves a release to."
)]
pub enum Promotion {
    Prerelease,
    Stable,
}

impl From<Promotion> for ReleaseStage {
    fn from(to: Promotion) -> Self {
        match to {
            Promotion::Prerelease => Self::Prerelease,
            Promotion::Stable => Self::Stable,
        }
    }
}

#[orca::object(
    description = "One release of a repository on a registered release host.",
    filter(name = ReleaseFilter, description = "Which releases a list returns."),
    sort(name = ReleaseSortKey, description = "What a release list is ordered by."),
    resource = "releases",
    view(group = Operations, order = 2, primary = "tag"),
    verbs(list, get, patch),
)]
pub struct PluginRelease {
    pub id: String,
    #[orca(filter, sort, search)]
    pub host: String,
    #[orca(filter, search)]
    pub repo_url: String,
    #[orca(sort(default), search)]
    pub tag: String,
    #[orca(filter)]
    pub stage: Stage,
    pub assets: u32,
}

#[orca::object(
    args,
    no_default,
    description = "Address a release by host, repository and tag."
)]
pub struct ReleaseKey {
    #[arg(long)]
    #[orca(optional)]
    pub host: Option<String>,
    #[arg(long)]
    pub repo_url: String,
    #[arg(long)]
    pub tag: String,
}

#[orca::object(args, default, description = "Promote a release.")]
pub struct ReleaseChanges {
    #[arg(long)]
    #[orca(optional)]
    pub state: Option<Promotion>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The granted approval for this host, repository and tag; `stable` is refused without one."
    )]
    pub approval_id: Option<String>,
}

fn of_state(host: &str, state: ReleaseState) -> PluginRelease {
    PluginRelease {
        id: format!("{host}:{}@{}", state.release.repo_url, state.release.tag),
        host: host.to_owned(),
        stage: state.stage().into(),
        assets: state.assets,
        repo_url: state.release.repo_url,
        tag: state.release.tag,
    }
}

fn hosts_for(name: Option<&str>) -> Result<Vec<std::sync::Arc<dyn ReleaseHost>>> {
    match name {
        Some(name) => Ok(vec![contract::release_host::select_host(Some(name))?]),
        None => Ok(contract::release_host::hosts()),
    }
}

async fn pending_on(host: &dyn ReleaseHost, repo_url: &str) -> Result<Vec<PluginRelease>> {
    let mut releases = Vec::new();
    let mut cursor = None;
    loop {
        let page = host
            .list_pending(ReleaseQuery {
                repo_url: repo_url.to_owned(),
                page: PageParams {
                    limit: None,
                    cursor,
                },
            })
            .await?;
        releases.extend(page.items.into_iter().map(|s| of_state(host.name(), s)));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(releases),
        }
    }
}

async fn releases_of(
    repo_url: &str,
    hosts: &[std::sync::Arc<dyn ReleaseHost>],
) -> Result<Vec<PluginRelease>> {
    let answers =
        futures::future::join_all(hosts.iter().map(|host| pending_on(&**host, repo_url))).await;
    let mut releases = Vec::new();
    let mut refusals = Vec::new();
    for (host, answer) in hosts.iter().zip(answers) {
        match answer {
            Ok(found) => releases.extend(found),
            Err(e) => refusals.push(format!("{}: {e:#}", host.name())),
        }
    }
    if hosts.is_empty() {
        anyhow::bail!("no release host is registered");
    }
    if refusals.len() == hosts.len() {
        anyhow::bail!("{}", refusals.join("; "));
    }
    Ok(releases)
}

fn configured_repositories() -> Result<Vec<String>> {
    Ok(system::release_source::configured()?
        .iter()
        .map(|source| system::update::repo_web_url(source.api()))
        .collect())
}

fn unreadable(repo_url: &str, error: &anyhow::Error) -> Finding {
    contract::diagnostics::finding(
        "release-source-unreadable",
        repo_url,
        contract::diagnostics::Severity::Warn,
        format!("The releases of {repo_url} could not be read."),
        format!("{error:#}"),
    )
    .fix(ManualSteps::new("Make the release source readable").step(
        "Check the release source",
        "Install the plugin for its forge, and check that this system can reach it and has access.",
    ))
}

fn open_approval(host: &str, release: &ForgeRelease, ctx: &ToolCtx) -> Result<ApprovalRequest> {
    let Some(caller) = ctx.verified_caller() else {
        return Err(OrcaError::unauthorized(
            "publishing a release as stable needs a signed-in caller to request approval",
        )
        .into());
    };
    let now = utils::time::now_millis_since_epoch();
    let request = ApprovalRequest::open(
        NewApproval {
            correlation_id: utils::id::new(),
            tool: ReleaseHostSeam::PROMOTE.to_owned(),
            action: Some("stable".to_owned()),
            args_hash: promotion_args_hash(host, release),
            risk: contract::risk::Risk::High,
            requester_user_id: caller.user_id.clone(),
            target_summary: format!("{} {} on {host}", release.repo_url, release.tag),
            plan_summary: format!("publish {} as stable", release.tag),
        },
        now,
        APPROVAL_TTL_MS,
    );
    db::pool::Db::process().write(|conn| db::approvals::open_or_reuse(conn, &request))
}

impl Resource for PluginRelease {
    type Item = Self;
    type Filter = ReleaseFilter;
    type SortKey = ReleaseSortKey;
    type Store = NoStore;
    type Key = ReleaseKey;
    type Draft = ReleaseKey;
    type Changes = ReleaseChanges;

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            Self::require(contract::resource::Method::List)?;
            let hosts = hosts_for(query.filter.host.as_deref())?;
            let repositories = match &query.filter.repo_url {
                Some(repo_url) => vec![repo_url.clone()],
                None => configured_repositories()?,
            };
            let mut releases = Vec::new();
            let mut findings = Vec::new();
            for repo_url in &repositories {
                match releases_of(repo_url, &hosts).await {
                    Ok(found) => releases.extend(found),
                    Err(e) => findings.push(unreadable(repo_url, &e)),
                }
            }
            Ok(contract::paging::paged::<Self>(releases, &query)?.with_findings(findings))
        })
    }

    fn get(key: ReleaseKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            let host = contract::release_host::select_host(key.host.as_deref())?;
            let state = host
                .release(ForgeRelease {
                    repo_url: key.repo_url,
                    tag: key.tag,
                })
                .await?;
            Ok(of_state(host.name(), state))
        })
    }

    fn patch(
        key: ReleaseKey,
        changes: ReleaseChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let Some(to) = changes.state else {
                return Err(OrcaError::invalid_field(
                    "state",
                    "give the stage to promote to",
                ));
            };
            let host = contract::release_host::select_host(key.host.as_deref())?;
            let release = ForgeRelease {
                repo_url: key.repo_url,
                tag: key.tag,
            };
            let id = format!("{}:{}@{}", host.name(), release.repo_url, release.tag);
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    "releases",
                    &id,
                    format!("release `{id}` would be promoted to {to:?}"),
                    "patch",
                ));
            }
            if to == Promotion::Stable && changes.approval_id.is_none() {
                let request = open_approval(host.name(), &release, ctx)?;
                return Err(OrcaError::forbidden(format!(
                    "publishing release `{id}` as stable needs approval `{}`; approve it, then patch again with that approvalId",
                    request.id
                ))
                .into());
            }
            let state = contract::release_host::promote_on(
                Some(host.name()),
                ReleasePromotion {
                    release,
                    to: to.into(),
                    approval_id: changes.approval_id,
                },
            )
            .await?;
            Ok(Mutation::Applied {
                value: of_state(host.name(), state),
            })
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DbApprovalStore;

impl contract::release_host::ApprovalStore for DbApprovalStore {
    fn lookup(&self, id: &str) -> Result<Option<ApprovalRequest>> {
        db::pool::Db::process().read(|conn| db::approvals::get(conn, id))
    }

    fn consume(&self, id: &str, args_hash: &str) -> Result<ApprovalRequest> {
        let now = utils::time::now_millis_since_epoch();
        db::pool::Db::process().write(|conn| db::approvals::mark_executed(conn, id, args_hash, now))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use contract::approval::ApprovalState;
    use contract::release_host::{ApprovalFlow, set_approval_flow};

    use super::*;

    const HOST: &str = "releases-fixture";

    struct Fixture;

    impl ReleaseHost for Fixture {
        fn name(&self) -> &str {
            HOST
        }

        fn release(&self, release: ForgeRelease) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move {
                Ok(ReleaseState {
                    release,
                    prerelease: true,
                    draft: false,
                    assets: 1,
                })
            })
        }

        fn list_pending(&self, query: ReleaseQuery) -> BoxFuture<'_, Result<Page<ReleaseState>>> {
            Box::pin(async move {
                if !query.repo_url.starts_with("https://github.com/") {
                    anyhow::bail!("not a repository of this forge");
                }
                let release = ReleaseState {
                    release: ForgeRelease {
                        repo_url: query.repo_url.clone(),
                        tag: "v1.0.0-rc.1".to_owned(),
                    },
                    prerelease: true,
                    draft: false,
                    assets: 1,
                };
                Ok(Page::from_slice(vec![release], &query.page))
            })
        }

        fn promote(&self, promotion: ReleasePromotion) -> BoxFuture<'_, Result<ReleaseState>> {
            Box::pin(async move {
                Ok(ReleaseState {
                    release: promotion.release,
                    prerelease: false,
                    draft: false,
                    assets: 1,
                })
            })
        }
    }

    fn anonymous() -> ToolCtx {
        ToolCtx::new(Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )))
    }

    fn ctx() -> ToolCtx {
        let mut ctx = anonymous();
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: "requester".to_owned(),
            username: "requester".to_owned(),
            role: "admin".to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx
    }

    fn key(tag: &str) -> ReleaseKey {
        ReleaseKey {
            host: Some(HOST.to_owned()),
            repo_url: "https://g/o/r".to_owned(),
            tag: tag.to_owned(),
        }
    }

    async fn to_stable(tag: &str, approval_id: Option<&str>) -> Result<Mutation<PluginRelease>> {
        PluginRelease::patch(
            key(tag),
            ReleaseChanges {
                state: Some(Promotion::Stable),
                approval_id: approval_id.map(str::to_owned),
            },
            &ctx(),
        )
        .await
    }

    fn grant_pending() -> String {
        db::pool::Db::process()
            .write(|conn| {
                let pending = db::approvals::list(conn, Some(ApprovalState::Pending))?;
                let id = pending.last().map(|a| a.id.clone()).unwrap_or_default();
                conn.execute(
                    "UPDATE approval_requests SET state = 'approved' WHERE id = ?1",
                    [&id],
                )?;
                Ok(id)
            })
            .unwrap()
    }

    async fn listed(repo_url: Option<&str>) -> Page<PluginRelease> {
        let filter = ReleaseFilter {
            host: Some(HOST.to_owned()),
            repo_url: repo_url.map(str::to_owned),
            ..ReleaseFilter::default()
        };
        let query = Query::<PluginRelease> {
            cursor: None,
            limit: None,
            q: None,
            filter,
            sort: None,
        };
        PluginRelease::list(query, &anonymous()).await.unwrap()
    }

    #[test]
    fn a_list_reads_every_configured_source_and_reports_the_ones_it_cannot() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            contract::release_host::register_host(Arc::new(Fixture));
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    let page = listed(None).await;
                    assert_eq!(page.items.len(), 1);
                    assert!(page.items[0].repo_url.starts_with("https://github.com/"));
                    assert_eq!(page.findings.len(), 1, "{:?}", page.findings);
                    let unread = &page.findings[0];
                    assert!(unread.detail.contains("not a repository of this forge"));
                    assert!(!unread.remediation.is_empty());

                    let one = listed(Some("https://github.com/o/r")).await;
                    assert_eq!(one.items[0].repo_url, "https://github.com/o/r");
                    assert!(one.findings.is_empty());
                });
            contract::release_host::deregister_host(HOST);
        });
    }

    #[test]
    fn stable_needs_a_granted_matching_unused_approval() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            set_approval_flow(ApprovalFlow(Arc::new(DbApprovalStore)));
            contract::release_host::register_host(Arc::new(Fixture));
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    assert!(to_stable("v1.0.0", None).await.is_err());
                    let anon = PluginRelease::patch(
                        key("v9.0.0"),
                        ReleaseChanges {
                            state: Some(Promotion::Stable),
                            approval_id: None,
                        },
                        &anonymous(),
                    )
                    .await;
                    assert!(anon.is_err());
                    let pending = db::pool::Db::process()
                        .read(|conn| db::approvals::list(conn, Some(ApprovalState::Pending)))
                        .unwrap();
                    assert_eq!(pending.len(), 1, "an anonymous caller opens no approval");
                    assert!(pending.iter().all(|a| a.requester_user_id == "requester"));
                    let other_tag = grant_pending();
                    assert!(to_stable("v2.0.0", None).await.is_err());
                    let granted = grant_pending();
                    assert!(
                        to_stable("v2.0.0", Some(&other_tag)).await.is_err(),
                        "an approval for another tag is refused"
                    );
                    let Ok(Mutation::Applied { value }) = to_stable("v2.0.0", Some(&granted)).await
                    else {
                        panic!("a granted approval publishes");
                    };
                    assert_eq!(value.stage, Stage::Stable);
                    assert!(
                        to_stable("v2.0.0", Some(&granted)).await.is_err(),
                        "a used approval is refused"
                    );
                });
            contract::release_host::deregister_host(HOST);
        });
    }
}
