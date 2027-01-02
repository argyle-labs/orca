use anyhow::Result;
use contract::api::Mutation;
use contract::approval::{ApprovalDecision, ApprovalRequest, ApprovalState, ApprovalVerdict};
use contract::paging::Page;
use contract::resource::{NoStore, Query, Resource, ResourceDecl};
use contract::step_up::Factor;
use contract::transport::FreshFactors;
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "Where an approval request stands."
)]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Executed,
}

impl From<ApprovalState> for ApprovalStatus {
    fn from(state: ApprovalState) -> Self {
        match state {
            ApprovalState::Pending => Self::Pending,
            ApprovalState::Approved => Self::Approved,
            ApprovalState::Denied => Self::Denied,
            ApprovalState::Expired => Self::Expired,
            ApprovalState::Executed => Self::Executed,
        }
    }
}

#[orca::object(
    args,
    copy,
    eq,
    rename_all = "snake_case",
    description = "The decision a patch records."
)]
pub enum ApprovalChoice {
    Approve,
    Deny,
}

impl From<ApprovalChoice> for ApprovalVerdict {
    fn from(decision: ApprovalChoice) -> Self {
        match decision {
            ApprovalChoice::Approve => Self::Approve,
            ApprovalChoice::Deny => Self::Deny,
        }
    }
}

#[orca::object(
    description = "A request to run a high-risk action, decided by someone other than its requester.",
    filter(name = ApprovalFilter, description = "Which approvals a list returns."),
    sort(name = ApprovalSortKey, description = "What an approval list is ordered by."),
    resource = "approvals",
    view(group = Overview, order = 4),
    verbs(list, get, patch(step_up)),
)]
pub struct Approval {
    #[orca(sort(default))]
    pub id: String,
    #[orca(filter, search)]
    pub tool: String,
    #[orca(search)]
    pub target_summary: String,
    pub plan_summary: String,
    #[orca(filter)]
    pub state: ApprovalStatus,
    #[orca(filter)]
    pub requester_user_id: String,
    pub expires_at: i64,
    #[orca(optional)]
    pub decided_by: Option<String>,
}

impl From<ApprovalRequest> for Approval {
    fn from(req: ApprovalRequest) -> Self {
        Self {
            id: req.id,
            tool: req.tool,
            target_summary: req.target_summary,
            plan_summary: req.plan_summary,
            state: req.state.into(),
            requester_user_id: req.requester_user_id,
            expires_at: req.expires_at,
            decided_by: req.decided_by,
        }
    }
}

#[orca::object(args, no_default, description = "Address an approval by its id.")]
pub struct ApprovalKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(args, copy, default, description = "Decide an approval.")]
pub struct ApprovalChanges {
    #[arg(long)]
    #[orca(optional)]
    pub decision: Option<ApprovalChoice>,
}

fn fresh_factor(ctx: &ToolCtx) -> Factor {
    if !ctx.step_up() {
        return Factor::None;
    }
    ctx.service::<FreshFactors>()
        .ok()
        .and_then(|fresh| fresh.factor)
        .unwrap_or(Factor::None)
}

fn decision_of(
    key: &ApprovalKey,
    decision: ApprovalChoice,
    ctx: &ToolCtx,
) -> Result<ApprovalDecision> {
    let Some(caller) = ctx.verified_caller() else {
        return Err(
            OrcaError::unauthorized("deciding an approval needs a signed-in caller").into(),
        );
    };
    Ok(ApprovalDecision {
        request_id: key.id.clone(),
        verdict: decision.into(),
        decided_by: caller.user_id.clone(),
        factor: fresh_factor(ctx),
    })
}

impl Resource for Approval {
    type Item = Self;
    type Filter = ApprovalFilter;
    type SortKey = ApprovalSortKey;
    type Store = NoStore;
    type Key = ApprovalKey;
    type Draft = ApprovalKey;
    type Changes = ApprovalChanges;

    fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            Self::require(contract::resource::Method::List)?;
            let all = db::pool::Db::process().read(|conn| db::approvals::list(conn, None))?;
            contract::paging::paged::<Self>(all.into_iter().map(Self::from).collect(), &query)
        })
    }

    fn get(key: ApprovalKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move {
            db::pool::Db::process()
                .read(|conn| db::approvals::get(conn, &key.id))?
                .map(Self::from)
                .ok_or_else(|| OrcaError::not_found(format!("no approval `{}`", key.id)).into())
        })
    }

    fn patch(
        key: ApprovalKey,
        changes: ApprovalChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let Some(decision) = changes.decision else {
                return Err(OrcaError::invalid_field("decision", "give approve or deny"));
            };
            let d = decision_of(&key, decision, ctx)?;
            if ctx.dry_run() {
                return Ok(Mutation::planned(
                    Self::TOOLS.patch.name,
                    "approvals",
                    &key.id,
                    format!("approval `{}` would be decided: {decision:?}", key.id),
                    "patch",
                ));
            }
            let now = utils::time::now_millis_since_epoch();
            let decided = db::pool::Db::process()
                .write(|conn| db::approvals::decide(conn, &d, now))
                .map_err(|e| OrcaError::forbidden(e.to_string()))?;
            Ok(Mutation::Applied {
                value: decided.into(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use contract::approval::NewApproval;
    use contract::risk::Risk;

    use super::*;

    fn ctx(user: &str, step_up: bool) -> ToolCtx {
        let mut ctx = ToolCtx::new(Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )));
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: user.to_owned(),
            username: user.to_owned(),
            role: "admin".to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx.set_step_up(step_up);
        ctx.register_service(FreshFactors {
            step_up,
            second_factor: step_up,
            factor: step_up.then_some(Factor::Webauthn),
        });
        ctx
    }

    fn opened() -> String {
        let req = ApprovalRequest::open(
            NewApproval {
                correlation_id: utils::id::new(),
                tool: "releases.promote".into(),
                action: None,
                args_hash: "h".into(),
                risk: Risk::High,
                requester_user_id: "requester".into(),
                target_summary: "t".into(),
                plan_summary: "p".into(),
            },
            utils::time::now_millis_since_epoch(),
            60_000,
        );
        db::pool::Db::process()
            .write(|conn| db::approvals::open_or_reuse(conn, &req))
            .unwrap()
            .id
    }

    async fn approve(id: &str, ctx: &ToolCtx) -> Result<Mutation<Approval>> {
        Approval::patch(
            ApprovalKey { id: id.to_owned() },
            ApprovalChanges {
                decision: Some(ApprovalChoice::Approve),
            },
            ctx,
        )
        .await
    }

    #[test]
    fn a_patch_decides_only_for_another_stepped_up_user() {
        let dir = tempfile::tempdir().unwrap();
        db::with_thread_db_path(&dir.path().join("t.db"), || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(async {
                    let id = opened();
                    assert!(approve(&id, &ctx("requester", true)).await.is_err());
                    assert!(approve(&id, &ctx("other", false)).await.is_err());
                    let Ok(Mutation::Applied { value }) = approve(&id, &ctx("other", true)).await
                    else {
                        panic!("another stepped-up user approves");
                    };
                    assert_eq!(value.state, ApprovalStatus::Approved);
                    assert_eq!(value.decided_by.as_deref(), Some("other"));
                    let stored = db::pool::Db::process()
                        .read(|conn| db::approvals::get(conn, &id))
                        .unwrap()
                        .unwrap();
                    assert_eq!(stored.decided_factor, Some(Factor::Webauthn));
                });
        });
    }

    #[test]
    fn the_approval_verbs_are_declared() {
        assert!(Approval::declares(contract::resource::Method::Patch));
        assert!(Approval::declares(contract::resource::Method::List));
    }
}
