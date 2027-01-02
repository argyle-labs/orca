use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use clap::{ArgMatches, Command};
use contract::api::{BulkFilter, BulkItem, BulkOutcome, BulkResult, IsEmpty, Mutation, parse_json};
use contract::paging::Page;
use contract::plan::{ExecutionPlan, PlannedChange};
use contract::resource::{
    BulkPlanRecord, BulkPlanRow, Change, ChangeSink, Method, Query, Resource, ResourceDecl,
    RevealOutcome, SubGet, SubList, SubResource, SubResourceAudit, SubResourceDecl, WatchSnapshots,
    Watchable,
};
use contract::{OrcaError, OrcaTool, OrcaToolDef, ToolCtx};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use utils::id::Id;
use utils::json::{JsonRpcObject, JsonRpcValue, JsonSchemaDoc};

use crate::ToolDispatcher;
use crate::cli::{CliOp, CliRunFuture, OutputFormat};

mod edit;
mod query;

pub use crate::federation::FederatedListTool;

#[orca_macros::object(
    args,
    description = "The arguments of a PATCH: which rows, and the fields to set on them."
)]
#[schemars(rename = "PatchArgs_for_{K}_and_{C}")]
pub struct PatchArgs<K: clap::Args, C: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub key: K,
    #[command(flatten)]
    #[orca(flatten)]
    pub changes: C,
}

fn describe_by_body<B: JsonSchema>(args: &mut Schema) {
    args.remove("description");
    let body = B::json_schema(&mut SchemaGenerator::default());
    let has_fields = body
        .get("properties")
        .and_then(JsonSchemaDoc::as_object)
        .is_some_and(|fields| !fields.is_empty());
    if has_fields && let Some(description) = body.get("description") {
        args.insert("description".to_owned(), description.clone());
    }
}

#[orca_macros::object(args)]
#[schemars(
    rename = "PostArgs_for_{K}_and_{B}",
    transform = describe_by_body::<B>
)]
pub struct PostArgs<K: clap::Args, B: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub key: K,
    #[command(flatten)]
    #[orca(flatten)]
    pub body: B,
}

#[orca_macros::object(
    args,
    description = "The arguments of a DELETE: which row, and how to remove it."
)]
#[schemars(rename = "DeleteArgs_for_{K}_and_{O}")]
pub struct DeleteArgs<K: clap::Args, O: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub key: K,
    #[command(flatten)]
    #[orca(flatten)]
    pub options: O,
}

#[orca_macros::object(
    args,
    description = "The arguments of a sub-resource list: which row, and the page of its sub-items."
)]
#[schemars(rename = "SubListArgs_for_{K}")]
pub struct SubListArgs<K: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub key: K,
    #[arg(long)]
    #[orca(
        optional,
        description = "Cursor from the previous page's `nextCursor`; omit for the first page."
    )]
    pub cursor: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(contract::paging::MAX_LIMIT)))]
    #[orca(optional, description = "Rows per page, 1 to 200; 50 when omitted.")]
    pub limit: Option<u32>,
}

#[orca_macros::object(
    args,
    description = "The arguments of a sub-resource get: which row, and the query of the sub-item."
)]
#[schemars(rename = "SubGetArgs_for_{K}_and_{Q}")]
pub struct SubGetArgs<K: clap::Args, Q: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub key: K,
    #[command(flatten)]
    #[orca(flatten)]
    pub query: Q,
}

#[orca_macros::object(
    args,
    description = "The arguments of a bulk PATCH: a filter and the changes to plan, or the `planId` of a plan to apply."
)]
#[schemars(rename = "BulkPatchArgs_for_{F}_and_{C}")]
#[orca(bound(deserialize = "F: serde::de::DeserializeOwned"))]
pub struct BulkPatchArgs<
    F: clap::Args + Default,
    C: serde::de::DeserializeOwned + Clone + Send + Sync + 'static,
> {
    #[command(flatten)]
    #[orca(default)]
    pub filter: BulkFilter<F>,
    #[arg(long, value_parser = parse_json::<C>)]
    #[orca(
        optional,
        description = "The fields to set on every matched row; needed to plan."
    )]
    pub changes: Option<C>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Apply this plan; the filter and changes are taken from it."
    )]
    pub plan_id: Option<Id>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    #[orca(
        optional,
        description = "The most rows patched at once; 8 when omitted, and never more than 8."
    )]
    pub max_concurrent: Option<u32>,
}

pub const BULK_PLAN_TTL: std::time::Duration = std::time::Duration::from_mins(10);

pub const MAX_CONCURRENT: u32 = 8;

const READS_AT_ONCE: usize = 8;

pub type BulkPlanLookup =
    fn(String, &'static str, String) -> utils::BoxFuture<'static, Result<Option<BulkPlanRecord>>>;

#[derive(Debug, Clone, Copy)]
pub struct BulkPlanStore {
    pub save: fn(BulkPlanRecord) -> utils::BoxFuture<'static, Result<()>>,
    pub take: BulkPlanLookup,
    pub peek: BulkPlanLookup,
}

inventory::collect!(BulkPlanStore);

fn bulk_plan_store() -> Result<&'static BulkPlanStore> {
    inventory::iter::<BulkPlanStore>
        .into_iter()
        .next()
        .ok_or_else(|| OrcaError::unavailable("no bulk plan store is linked").into())
}

#[derive(Debug, Clone, Copy)]
pub struct SubResourceAuditStore {
    pub tool: &'static str,
    pub record: fn(SubResourceAudit) -> utils::BoxFuture<'static, Result<()>>,
}

inventory::collect!(SubResourceAuditStore);

fn sub_resource_audit_store<S: SubResource>() -> Result<&'static SubResourceAuditStore> {
    inventory::iter::<SubResourceAuditStore>
        .into_iter()
        .find(|store| store.tool == S::TOOL.name)
        .ok_or_else(|| {
            OrcaError::unavailable(format!("no audit store is linked for {}", S::TOOL.name)).into()
        })
}

fn plan_owner(ctx: &ToolCtx) -> Result<String> {
    ctx.verified_caller()
        .map(|caller| caller.user_id.clone())
        .ok_or_else(|| {
            OrcaError::unauthorized("a bulk patch plan needs a verified caller")
                .with_code(contract::ErrorCode::AuthRequired)
                .into()
        })
}

async fn bulk_patch<R: Resource>(
    args: BulkPatchArgs<R::Filter, R::Changes>,
    ctx: &ToolCtx,
) -> Result<Mutation<BulkResult<R::Item>>> {
    let owner = plan_owner(ctx)?;
    match args.plan_id {
        Some(plan_id) if ctx.dry_run() => preview_bulk_plan::<R>(plan_id, owner, ctx).await,
        Some(plan_id) => apply_bulk_plan::<R>(plan_id, owner, ctx).await,
        None => plan_bulk_patch::<R>(args, owner, ctx).await,
    }
}

async fn plan_bulk_patch<R: Resource>(
    args: BulkPatchArgs<R::Filter, R::Changes>,
    owner: String,
    ctx: &ToolCtx,
) -> Result<Mutation<BulkResult<R::Item>>> {
    if args.filter.is_empty() && !args.filter.all {
        return Err(OrcaError::invalid(format!(
            "a bulk patch of {} needs a filter, or `filter.all=true` to match every row",
            R::NAME
        ))
        .with_code(contract::ErrorCode::FilterRequired)
        .into());
    }
    let Some(changes) = args.changes.clone() else {
        return Err(OrcaError::invalid("a bulk patch plan needs `changes`")
            .with_code(contract::ErrorCode::ChangesRequired)
            .into());
    };
    R::check_bulk_changes(&changes)?;
    let mut frozen = serde_json::to_value(&changes)?;
    let carries_secrets =
        crate::secret_args::strip(&schemars::schema_for!(R::Changes).to_value(), &mut frozen);
    let ids = R::select(args.filter.fields.clone(), ctx).await?;
    let (rows, planned) = plan_rows::<R>(&ids, &changes, ctx).await;
    let plan_id = Id::mint();
    let expires_at_ms = utils::time::now_millis_since_epoch()
        .saturating_add(i64::try_from(BULK_PLAN_TTL.as_millis()).unwrap_or(i64::MAX));
    let record = BulkPlanRecord {
        id: plan_id.as_str().to_owned(),
        resource: R::NAME.to_owned(),
        owner,
        changes: frozen.to_string(),
        rows,
        max_concurrent: Some(
            args.max_concurrent
                .map_or(MAX_CONCURRENT, |n| n.min(MAX_CONCURRENT)),
        ),
        expires_at_ms,
    };
    (bulk_plan_store()?.save)(record.clone()).await?;
    let inputs = if carries_secrets {
        contract::JsonAny::default()
    } else {
        serde_json::to_value(&args)?.into()
    };
    Ok(bulk_plan::<R>(&record, plan_id, inputs, planned))
}

async fn plan_rows<R: Resource>(
    ids: &[String],
    changes: &R::Changes,
    ctx: &ToolCtx,
) -> (Vec<BulkPlanRow>, Vec<PlannedChange>) {
    let mut rows = Vec::with_capacity(ids.len());
    let mut planned = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(READS_AT_ONCE) {
        let targets = chunk.iter().map(|id| edit::EditTarget::by_id::<R>(id, ctx));
        for (id, target) in chunk.iter().zip(futures::future::join_all(targets).await) {
            let fields = target.fields(changes, edit::Omitted::Kept);
            planned.push(target.change::<R>(fields));
            rows.push(BulkPlanRow {
                id: id.clone(),
                revision: target.into_revision(),
            });
        }
    }
    (rows, planned)
}

fn bulk_revision(rows: &[BulkPlanRow]) -> Option<String> {
    let text = serde_json::to_string(rows).ok()?;
    Some(utils::hash::sha256_hex(text.as_bytes()))
}

async fn preview_bulk_plan<R: Resource>(
    plan_id: Id,
    owner: String,
    ctx: &ToolCtx,
) -> Result<Mutation<BulkResult<R::Item>>> {
    let mut record = frozen_plan::<R>(bulk_plan_store()?.peek, plan_id.clone(), owner).await?;
    let changes: R::Changes = serde_json::from_str(&record.changes)?;
    let ids: Vec<String> = record.rows.into_iter().map(|row| row.id).collect();
    let (rows, planned) = plan_rows::<R>(&ids, &changes, ctx).await;
    record.rows = rows;
    let args = serde_json::json!({ "planId": record.id });
    Ok(bulk_plan::<R>(&record, plan_id, args.into(), planned))
}

fn bulk_plan<R: Resource>(
    record: &BulkPlanRecord,
    plan_id: Id,
    inputs: contract::JsonAny,
    planned: Vec<PlannedChange>,
) -> Mutation<BulkResult<R::Item>> {
    let mut plan = ExecutionPlan::generic(R::TOOLS.bulk_patch.name, inputs).detailed(
        format!("{} {} rows would be patched", record.rows.len(), R::NAME),
        planned,
    );
    plan.plan_id = Some(plan_id);
    plan.expires_at = Some(utils::time::Timestamp::at_unix_millis(record.expires_at_ms));
    plan.revision = bulk_revision(&record.rows);
    plan.how_to_execute = format!("send `{{\"planId\"}}` to {}", R::TOOLS.bulk_patch.name);
    Mutation::Plan {
        plan: Box::new(plan),
    }
}

async fn frozen_plan<R: Resource>(
    lookup: BulkPlanLookup,
    plan_id: Id,
    owner: String,
) -> Result<BulkPlanRecord> {
    lookup(plan_id.into_string(), R::NAME, owner)
        .await?
        .ok_or_else(|| {
            OrcaError::not_found("the bulk patch plan is unknown or expired")
                .with_code(contract::ErrorCode::PlanTokenExpired)
                .into()
        })
}

async fn apply_bulk_plan<R: Resource>(
    plan_id: Id,
    owner: String,
    ctx: &ToolCtx,
) -> Result<Mutation<BulkResult<R::Item>>> {
    let record = frozen_plan::<R>(bulk_plan_store()?.take, plan_id, owner).await?;
    let changes: R::Changes = serde_json::from_str(&record.changes)?;
    let ids: Vec<String> = record.rows.iter().map(|row| row.id.clone()).collect();
    let (now, _) = plan_rows::<R>(&ids, &changes, ctx).await;
    if let Some((changed, _)) = record.rows.iter().zip(&now).find(|(then, now)| then != now) {
        return Err(OrcaError::conflict(format!(
            "`{}` changed after this was planned; plan again",
            changed.id
        ))
        .with_code(contract::ErrorCode::PlanStale)
        .into());
    }
    let cap = record
        .max_concurrent
        .unwrap_or(MAX_CONCURRENT)
        .min(MAX_CONCURRENT);
    let mut items = Vec::with_capacity(ids.len());
    let mut failure: Option<String> = None;
    for wave in R::order(ids, ctx).await? {
        let width = wave.limit.map_or(cap, |limit| limit.min(cap)).max(1);
        for chunk in wave
            .ids
            .chunks(usize::try_from(width).unwrap_or(usize::MAX))
        {
            if let Some(caused_by) = &failure {
                items.extend(chunk.iter().map(|id| BulkItem {
                    id: id.clone(),
                    result: BulkOutcome::Skipped {
                        reason: format!("`{caused_by}` failed before this row ran"),
                        caused_by: caused_by.clone(),
                    },
                }));
                continue;
            }
            let results = futures::future::join_all(
                chunk
                    .iter()
                    .map(|id| patch_one::<R>(id, changes.clone(), ctx)),
            )
            .await;
            failure = results
                .iter()
                .find(|item| matches!(item.result, BulkOutcome::Failed { .. }))
                .map(|item| item.id.clone());
            items.extend(results);
        }
    }
    Ok(Mutation::Applied {
        value: BulkResult { items },
    })
}

async fn patch_one<R: Resource>(id: &str, changes: R::Changes, ctx: &ToolCtx) -> BulkItem<R::Item> {
    let outcome: Result<R::Item> = async {
        let address = serde_json::Map::from_iter([(ID_FIELD.to_owned(), id.into())]);
        let key = serde_json::from_value(address.into())?;
        match R::patch(key, changes, ctx).await? {
            Mutation::Applied { value } => Ok(value),
            Mutation::Plan { .. } | Mutation::Unknown => Err(OrcaError::internal(format!(
                "{} patch of `{id}` did not apply",
                R::NAME
            ))
            .into()),
        }
    }
    .await;
    BulkItem {
        id: id.to_owned(),
        result: outcome.map_or_else(
            |e| BulkOutcome::Failed {
                error: contract::api::ApiError::from(&e)
                    .for_role(ctx.caller().map(|caller| caller.role).as_deref()),
            },
            |value| BulkOutcome::Applied { value },
        ),
    }
}

pub trait ResourceTool: OrcaTool {
    type Of: Resource;
    const METHOD: Method;
    const DOMAIN: &'static str = <Self::Of as ResourceDecl>::NAME;
}

macro_rules! resource_tool {
    ($tool:ident, $method:ident, $args:ty, $output:ty, |$a:ident, $ctx:ident| $run:expr) => {
        #[derive(Debug)]
        pub struct $tool<R>(PhantomData<fn() -> R>);

        impl<R: Resource> OrcaToolDef for $tool<R> {
            const ID: &'static str = R::TOOLS.of(Method::$method).name;
            const NAME: &'static str = R::TOOLS.of(Method::$method).name;
            const DESCRIPTION: &'static str = R::TOOLS.of(Method::$method).summary;
            const REQUIRED_ROLE: &'static str = match Method::$method {
                Method::Create => R::CREATE_ROLE,
                Method::Delete => R::DELETE_ROLE,
                Method::Patch | Method::BulkPatch | Method::Upsert => R::WRITE_ROLE,
                Method::List | Method::Get => R::READ_ROLE,
            };
            const REMOTE_OK: bool =
                Method::$method.addresses_a_system(R::SYSTEM_SCOPED, R::ON_SYSTEM);
            const DRY_RUN_AWARE: bool = Method::$method.writes();
            const REQUIRES_STEP_UP: bool = Method::$method.within(R::STEP_UP);
            const REQUIRES_SECOND_FACTOR: bool = Method::$method.within(R::SECOND_FACTOR);
            const RISK: contract::Risk = if Method::$method.within(R::STEP_UP) {
                contract::Risk::High
            } else if Method::$method.writes() {
                contract::Risk::Medium
            } else {
                contract::Risk::Low
            };
            type Args = $args;
            type Output = $output;
        }

        #[async_trait]
        impl<R: Resource> OrcaTool for $tool<R> {
            async fn run($a: Self::Args, $ctx: &ToolCtx) -> Result<Self::Output> {
                R::require(Method::$method)?;
                let out = $run.await?;
                if Method::$method.writes() && !$ctx.dry_run() {
                    contract::resource::writes::announce(R::NAME);
                }
                Ok(out)
            }
        }

        impl<R: Resource> ResourceTool for $tool<R> {
            type Of = R;
            const METHOD: Method = Method::$method;
        }
    };
}

resource_tool!(ListTool, List, Query<R>, Page<R::Item>, |query, ctx| {
    R::list(query, ctx)
});
resource_tool!(GetTool, Get, R::Key, R::Item, |key, ctx| R::get(key, ctx));
resource_tool!(
    CreateTool,
    Create,
    R::Draft,
    Mutation<R::Item>,
    |draft, ctx| R::create(draft, ctx)
);
resource_tool!(
    UpsertTool,
    Upsert,
    R::Draft,
    Mutation<R::Item>,
    |draft, ctx| async move {
        if !ctx.dry_run() {
            return R::upsert(draft, ctx).await;
        }
        let target = edit::EditTarget::read::<R>(&serde_json::to_value(&draft)?, ctx).await;
        let fields = target.fields(&draft, edit::Omitted::Cleared);
        Ok(target.describe::<R>(R::upsert(draft, ctx).await?, fields))
    }
);
resource_tool!(
    PatchTool,
    Patch,
    PatchArgs<R::Key, R::Changes>,
    Mutation<R::Item>,
    |args, ctx| async move {
        authorize_patch::<R>(&args.changes, ctx)?;
        if !ctx.dry_run() {
            return R::patch(args.key, args.changes, ctx).await;
        }
        let target = edit::EditTarget::read::<R>(&serde_json::to_value(&args.key)?, ctx).await;
        let fields = target.fields(&args.changes, edit::Omitted::Kept);
        Ok(target.describe::<R>(R::patch(args.key, args.changes, ctx).await?, fields))
    }
);
resource_tool!(
    BulkPatchTool,
    BulkPatch,
    BulkPatchArgs<R::Filter, R::Changes>,
    Mutation<BulkResult<R::Item>>,
    |args, ctx| async move {
        if let Some(changes) = &args.changes {
            authorize_patch::<R>(changes, ctx)?;
        }
        bulk_patch::<R>(args, ctx).await
    }
);
resource_tool!(
    DeleteTool,
    Delete,
    DeleteArgs<R::Key, R::DeleteOptions>,
    Mutation<R::Item>,
    |args, ctx| async move {
        if !ctx.dry_run() {
            return R::delete_with(args.key, args.options, ctx).await;
        }
        let target = edit::EditTarget::read::<R>(&serde_json::to_value(&args.key)?, ctx).await;
        let planned = R::delete_with(args.key, args.options, ctx).await?;
        Ok(target.describe::<R>(planned, Vec::new()))
    }
);

const fn sub_addresses_a_system<R: ResourceDecl, S: SubResourceDecl>() -> bool {
    (R::SYSTEM_SCOPED || S::ON_SYSTEM) && !S::LOCAL_ONLY
}

#[derive(Debug)]
pub struct SubPostTool<S>(PhantomData<fn() -> S>);

impl<S: SubResource> OrcaToolDef for SubPostTool<S> {
    const ID: &'static str = S::TOOL.name;
    const NAME: &'static str = S::TOOL.name;
    const DESCRIPTION: &'static str = S::TOOL.summary;
    const REMOTE_OK: bool = sub_addresses_a_system::<S::Of, S>();
    const REQUIRED_ROLE: &'static str = S::REQUIRED_ROLE;
    const SENSITIVE: bool = S::SENSITIVE;
    const REQUIRES_STEP_UP: bool = S::STEP_UP;
    const REQUIRES_SECOND_FACTOR: bool = S::SECOND_FACTOR;
    const DRY_RUN_AWARE: bool = true;
    const RISK: contract::Risk = if S::STEP_UP {
        contract::Risk::High
    } else {
        contract::Risk::Medium
    };
    type Args = PostArgs<<S::Of as Resource>::Key, S::Body>;
    type Output = Mutation<S::Output>;

    fn preview(dry_run: Self::Output) -> Option<ExecutionPlan> {
        match dry_run {
            Mutation::Applied { value } => S::preview(&value),
            Mutation::Plan { plan } => Some(*plan),
            Mutation::Unknown => None,
        }
    }
}

async fn posted<S: SubResource>(
    args: <SubPostTool<S> as OrcaToolDef>::Args,
    ctx: &ToolCtx,
) -> Result<Mutation<S::Output>> {
    let out = S::post(args.key, args.body, ctx).await?;
    if !ctx.dry_run() {
        contract::resource::writes::announce(<S::Of as ResourceDecl>::NAME);
    }
    Ok(out)
}

#[async_trait]
impl<S: SubResource> OrcaTool for SubPostTool<S> {
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output> {
        if !S::SENSITIVE {
            return posted::<S>(args, ctx).await;
        }
        let reason = S::reason(&args.body)
            .filter(|reason| !reason.trim().is_empty())
            .ok_or_else(|| {
                OrcaError::invalid(format!("{} needs a `reason`", S::TOOL.name))
                    .with_code(contract::ErrorCode::ArgsInvalid)
                    .with_field("reason")
            })?
            .to_owned();
        let id = keyed_id(&args.key);
        let posted = match authorize_reveal::<S>(ctx) {
            Ok(()) => posted::<S>(args, ctx).await,
            Err(refused) => Err(refused),
        };
        if !ctx.dry_run() {
            (sub_resource_audit_store::<S>()?.record)(SubResourceAudit {
                tool: S::TOOL.name.to_owned(),
                id,
                actor: ctx.audit_actor(),
                reason,
                outcome: reveal_outcome(posted.as_ref().err()),
                at_ms: utils::time::now_millis_since_epoch(),
            })
            .await?;
        }
        Ok(match posted? {
            Mutation::Plan { mut plan } => {
                plan.inputs = contract::JsonAny::default();
                Mutation::Plan { plan }
            }
            other @ (Mutation::Applied { .. } | Mutation::Unknown) => other,
        })
    }
}

fn reveal_outcome(error: Option<&anyhow::Error>) -> RevealOutcome {
    match error.map(|e| e.downcast_ref::<OrcaError>().map(|e| e.kind)) {
        None => RevealOutcome::Allowed,
        Some(Some(contract::ErrorKind::Forbidden | contract::ErrorKind::Unauthorized)) => {
            RevealOutcome::Denied
        }
        Some(_) => RevealOutcome::Error,
    }
}

fn authorize_patch<R: Resource>(changes: &R::Changes, ctx: &ToolCtx) -> Result<()> {
    let needed = R::patch_role(changes);
    if needed == R::WRITE_ROLE {
        return Ok(());
    }
    let allowed = ctx
        .relay_caller()
        .is_some_and(|caller| contract::roles::satisfies(&caller.role, needed));
    if allowed {
        return Ok(());
    }
    Err(contract::refusal::denied(
        R::TOOLS.patch.name,
        &format!("these changes need role '{needed}'"),
    )
    .with_code(contract::ErrorCode::AuthForbidden)
    .into())
}

fn authorize_reveal<S: SubResource>(ctx: &ToolCtx) -> Result<()> {
    let allowed = ctx
        .relay_caller()
        .is_some_and(|caller| admits(S::REVEALS, S::REQUIRED_ROLE, &caller.role));
    if !allowed {
        return Err(
            contract::refusal::denied(S::TOOL.name, "this caller's role may not reveal")
                .with_code(contract::ErrorCode::AuthForbidden)
                .into(),
        );
    }
    Ok(())
}

fn admits(reveals: bool, required_role: &str, role: &str) -> bool {
    if reveals {
        contract::roles::grants(role, contract::roles::Capability::Reveal)
    } else {
        contract::roles::satisfies(role, required_role)
    }
}

fn keyed_id<K: serde::Serialize>(key: &K) -> String {
    serde_json::to_value(key)
        .ok()
        .and_then(|value| value.get(ID_FIELD)?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl<S: SubResource> ResourceTool for SubPostTool<S> {
    type Of = S::Of;
    const METHOD: Method = Method::Create;
    const DOMAIN: &'static str = S::DOMAIN;
}

#[derive(Debug)]
pub struct SubListTool<S>(PhantomData<fn() -> S>);

impl<S: SubList> OrcaToolDef for SubListTool<S> {
    const ID: &'static str = S::TOOL.name;
    const NAME: &'static str = S::TOOL.name;
    const DESCRIPTION: &'static str = S::TOOL.summary;
    const REMOTE_OK: bool = sub_addresses_a_system::<<S as SubList>::Of, S>();
    const REQUIRED_ROLE: &'static str = <S as SubList>::READ_ROLE;
    const DRY_RUN_AWARE: bool = false;
    const RISK: contract::Risk = contract::Risk::Low;
    type Args = SubListArgs<<<S as SubList>::Of as Resource>::Key>;
    type Output = Page<S::Item>;
}

#[async_trait]
impl<S: SubList> OrcaTool for SubListTool<S> {
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output> {
        let page = contract::paging::PageParams {
            limit: args.limit,
            cursor: args.cursor,
        };
        S::list(args.key, page, ctx).await
    }
}

impl<S: SubList> ResourceTool for SubListTool<S> {
    type Of = <S as SubList>::Of;
    const METHOD: Method = Method::List;
    const DOMAIN: &'static str = S::DOMAIN;
}

#[derive(Debug)]
pub struct SubGetTool<S>(PhantomData<fn() -> S>);

impl<S: SubGet> OrcaToolDef for SubGetTool<S> {
    const ID: &'static str = S::TOOL.name;
    const NAME: &'static str = S::TOOL.name;
    const DESCRIPTION: &'static str = S::TOOL.summary;
    const REMOTE_OK: bool = sub_addresses_a_system::<<S as SubGet>::Of, S>();
    const REQUIRED_ROLE: &'static str = <S as SubGet>::READ_ROLE;
    const DRY_RUN_AWARE: bool = false;
    const RISK: contract::Risk = contract::Risk::Low;
    type Args = SubGetArgs<<<S as SubGet>::Of as Resource>::Key, S::Query>;
    type Output = S::Output;
}

#[async_trait]
impl<S: SubGet> OrcaTool for SubGetTool<S> {
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output> {
        S::get(args.key, args.query, ctx).await
    }
}

impl<S: SubGet> ResourceTool for SubGetTool<S> {
    type Of = <S as SubGet>::Of;
    const METHOD: Method = Method::Get;
    const DOMAIN: &'static str = S::DOMAIN;
}

fn cli_build<T: ResourceTool>() -> Command
where
    T::Args: clap::Args,
{
    stdin_fields::<T>().fold(
        crate::cli::build_op::<T>(T::METHOD.verb(), T::DESCRIPTION),
        |cmd, stdin| {
            cmd.arg(
                clap::Arg::new(stdin.flag)
                    .long(stdin.flag)
                    .action(clap::ArgAction::SetTrue)
                    .help("Read this value from stdin, keeping it out of argv; preferred."),
            )
        },
    )
}

fn stdin_fields<T: ResourceTool>() -> impl Iterator<Item = &'static contract::resource::StdinField>
{
    let schema = schemars::schema_for!(T::Args).to_value();
    <T::Of as Resource>::STDIN_FIELDS
        .iter()
        .filter(move |stdin| {
            schema
                .get("properties")
                .and_then(|properties| properties.get(stdin.field))
                .is_some()
        })
}

fn parse_with_stdin<T: ResourceTool>(m: &ArgMatches) -> Result<T::Args>
where
    T::Args: clap::FromArgMatches,
{
    let args = crate::cli::parse_op_args::<T>(m)?;
    fill_from_stdin::<T>(m, args, &mut std::io::stdin().lock())
}

fn fill_from_stdin<T: ResourceTool>(
    m: &ArgMatches,
    args: T::Args,
    src: &mut impl std::io::Read,
) -> Result<T::Args> {
    let piped: Vec<_> = stdin_fields::<T>()
        .filter(|stdin| m.get_flag(stdin.flag))
        .collect();
    let [stdin] = piped.as_slice() else {
        if piped.is_empty() {
            return Ok(args);
        }
        anyhow::bail!("stdin can feed only one field; pass one `--*-stdin` flag");
    };
    let mut fields = serde_json::to_value(&args)?;
    if fields.get(stdin.field).is_some_and(|v| !v.is_null()) {
        anyhow::bail!("pass `{}` or `--{}`, not both", stdin.field, stdin.flag);
    }
    let mut buf = String::new();
    src.read_to_string(&mut buf)
        .map_err(|e| anyhow::anyhow!("read `{}` from stdin: {e}", stdin.field))?;
    let value = buf.strip_suffix('\n').unwrap_or(&buf);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if value.is_empty() {
        anyhow::bail!("`--{}` got empty stdin; pipe the value in", stdin.flag);
    }
    if let Some(obj) = fields.as_object_mut() {
        obj.insert(stdin.field.to_owned(), value.into());
    }
    Ok(serde_json::from_value(fields)?)
}

fn cli_render<T: ResourceTool>(out: T::Output, format: OutputFormat) {
    let value = serde_json::to_value(out)
        .unwrap_or_else(|e| format!("<unserializable output: {e}>").into());
    crate::cli::print(&value, format).ok();
}

fn cli_run<T: ResourceTool>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    dispatcher: &'static ToolDispatcher,
) -> CliRunFuture
where
    T::Args: clap::FromArgMatches,
{
    let follow_up = match T::METHOD {
        Method::Create => <T::Of as Resource>::CREATE_FOLLOW_UP,
        Method::List
        | Method::Get
        | Method::Patch
        | Method::BulkPatch
        | Method::Delete
        | Method::Upsert => None,
    };
    match follow_up {
        Some(follow_up) if ctx.peer().is_none() && !m.get_flag(contract::plan::DRY_RUN_FIELD) => {
            run_with_follow_up::<T>(m, ctx, dispatcher, follow_up)
        }
        _ => {
            crate::cli::run_op_with::<T>(m, ctx, dispatcher, cli_render::<T>, parse_with_stdin::<T>)
        }
    }
}

fn run_with_follow_up<T: ResourceTool>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    dispatcher: &'static ToolDispatcher,
    follow_up: contract::resource::FollowUp,
) -> CliRunFuture
where
    T::Args: clap::FromArgMatches,
{
    let m = m.clone();
    Box::pin(async move {
        let format = crate::cli::output_format(&m);
        let args = serde_json::to_value(parse_with_stdin::<T>(&m)?)?;
        let first = (dispatcher.post_local_daemon)(T::NAME, args.clone().into(), &ctx)
            .await?
            .0;
        let Some(prompt) = first.pointer(follow_up.prompt).filter(|p| !p.is_null()) else {
            crate::cli::print(&first, format)?;
            return Ok(());
        };
        crate::cli::print(prompt, format)?;
        let next = follow_up_args(args, &first, follow_up.carry)?;
        let second = (dispatcher.post_local_daemon)(T::NAME, next.into(), &ctx)
            .await?
            .0;
        crate::cli::print(&second, format)?;
        Ok(())
    })
}

fn follow_up_args(
    mut args: JsonRpcValue,
    first: &JsonRpcValue,
    carry: &[contract::resource::Carry],
) -> Result<JsonRpcValue> {
    let obj = args
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("follow-up arguments must be an object"))?;
    for c in carry {
        let value = first.pointer(c.from).ok_or_else(|| {
            anyhow::anyhow!("the first result has no `{}` to continue with", c.from)
        })?;
        obj.insert(c.into.to_owned(), value.clone());
    }
    Ok(args)
}

#[must_use]
pub const fn cli_op<T: ResourceTool>() -> CliOp
where
    T::Args: clap::Args,
{
    CliOp {
        domain: T::DOMAIN,
        verb: T::METHOD.verb(),
        summary: T::DESCRIPTION,
        build: cli_build::<T>,
        run: cli_run::<T>,
    }
}

fn watch_build<R: Watchable>() -> Command
where
    Query<R>: clap::Args,
{
    crate::cli::build_op::<ListTool<R>>(WATCH_VERB, WATCH_SUMMARY)
}

fn watch_run<R: Watchable>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    _: &'static ToolDispatcher,
) -> CliRunFuture
where
    Query<R>: clap::FromArgMatches,
{
    let m = m.clone();
    Box::pin(async move {
        if ctx.peer().is_some() {
            anyhow::bail!(
                "`{} {WATCH_VERB}` streams from the local daemon only; drop `--peer`",
                R::NAME
            );
        }
        let format = crate::cli::output_format(&m);
        let query = crate::cli::parse_op_args::<ListTool<R>>(&m)?;
        let mut call = v1_call(ListTool::<R>::NAME, serde_json::to_value(query)?)?;
        call.query.push((WATCH_FIELD.to_owned(), true.to_string()));
        let client = crate::cli::daemon_client()
            .ok_or_else(|| anyhow::anyhow!("no daemon client installed for {}", R::NAME))?;
        let mut frames = |frame: Vec<u8>| -> Result<()> {
            let change: JsonRpcValue = serde_json::from_slice(&frame)?;
            crate::cli::print(&change, format)?;
            Ok(())
        };
        client
            .watch(
                &crate::cli::DaemonEndpoint::for_ctx(&ctx),
                call,
                &mut frames,
            )
            .await
    })
}

const WATCH_VERB: &str = "watch";

const WATCH_SUMMARY: &str = "Stream every change to the rows a query matches, as it happens.";

#[must_use]
pub const fn watch_cli_op<R: Watchable>() -> CliOp
where
    Query<R>: clap::Args,
{
    CliOp {
        domain: <R as ResourceDecl>::NAME,
        verb: WATCH_VERB,
        summary: WATCH_SUMMARY,
        build: watch_build::<R>,
        run: watch_run::<R>,
    }
}

#[derive(Debug, Clone)]
pub struct V1Call {
    pub method: Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<JsonRpcValue>,
}

pub fn v1_call(tool: &str, args: JsonRpcValue) -> Result<V1Call> {
    let route = rest_routes()
        .find(|route| route.tool == tool)
        .ok_or_else(|| {
            OrcaError::not_found(format!("{tool} has no /v1 operation"))
                .with_code(contract::ErrorCode::ToolUnknown)
        })?;
    let mut args: JsonRpcObject = match args {
        JsonRpcValue::Object(fields) => fields,
        JsonRpcValue::Null => JsonRpcObject::new(),
        other @ (JsonRpcValue::Bool(_)
        | JsonRpcValue::Number(_)
        | JsonRpcValue::String(_)
        | JsonRpcValue::Array(_)) => {
            anyhow::bail!("{tool} takes an object of arguments, not {other}")
        }
    };
    let path = if route.item {
        let id = args
            .remove(ID_FIELD)
            .and_then(|id| id.as_str().map(utils::url::encode))
            .ok_or_else(|| {
                OrcaError::invalid(format!("{tool} needs an `{ID_FIELD}`"))
                    .with_code(contract::ErrorCode::ArgsInvalid)
                    .with_field(ID_FIELD)
            })?;
        route.path.replace(&format!("{{{ID_FIELD}}}"), &id)
    } else {
        route.path.to_owned()
    };
    Ok(if route.method.writes() {
        V1Call {
            method: route.method,
            path,
            query: Vec::new(),
            body: Some(args.into()),
        }
    } else {
        V1Call {
            method: route.method,
            path,
            query: query::encode(&args),
            body: None,
        }
    })
}

#[derive(Debug, Clone)]
pub struct RestRequest {
    pub id: Option<String>,
    pub query: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub type RestCall = for<'a> fn(
    RestRequest,
    &'a ToolCtx,
    &'static ToolDispatcher,
) -> utils::BoxFuture<'a, Result<Vec<u8>>>;

pub trait FrameSink: Send {
    fn send(&mut self, frame: Vec<u8>) -> utils::BoxFuture<'_, bool>;
}

pub trait WatchCaller: Send + Sync {
    fn current(&self) -> utils::BoxFuture<'_, Result<ToolCtx>>;
}

pub type RestWatch = for<'a> fn(
    RestRequest,
    &'a dyn WatchCaller,
    &'static ToolDispatcher,
    &'a mut dyn FrameSink,
) -> utils::BoxFuture<'a, Result<()>>;

#[derive(Debug, Clone, Copy)]
pub struct RestRoute {
    pub tool: &'static str,
    pub summary: &'static str,
    pub resource: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub item: bool,
    pub sensitive: bool,
    pub requirement: crate::ToolRequirement<'static>,
    pub needs: crate::Needs,
    pub schemas: fn(&mut SchemaGenerator) -> (Schema, Schema),
    pub call: RestCall,
}

impl RestRoute {
    #[must_use]
    pub fn is_own(&self) -> bool {
        self.tool
            .strip_prefix(self.resource)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|verb| !verb.contains('.'))
    }
}

inventory::collect!(RestRoute);

#[derive(Debug, Clone, Copy)]
pub struct RestWatchRoute {
    pub path: &'static str,
    pub watch: RestWatch,
    pub frame: fn(&mut SchemaGenerator) -> Schema,
}

inventory::collect!(RestWatchRoute);

#[must_use]
pub fn watch_route(path: &str) -> Option<&'static RestWatchRoute> {
    inventory::iter::<RestWatchRoute>
        .into_iter()
        .find(|route| route.path == path)
}

#[must_use]
pub const fn rest_watch_route<R: Watchable>(path: &'static str) -> RestWatchRoute {
    RestWatchRoute {
        path,
        watch: rest_watch::<R>,
        frame: frame_schema::<R>,
    }
}

fn frame_schema<R: Watchable>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<Change<R::Item>>()
}

impl RestRoute {
    #[must_use]
    pub fn watched(&self) -> Option<&'static RestWatchRoute> {
        match self.method {
            Method::List => watch_route(self.path),
            Method::Get => watch_route(self.path.strip_suffix("/{id}")?),
            Method::Create
            | Method::Patch
            | Method::BulkPatch
            | Method::Upsert
            | Method::Delete => None,
        }
    }
}

pub fn rest_routes() -> impl Iterator<Item = &'static RestRoute> {
    inventory::iter::<RestRoute>.into_iter()
}

#[must_use]
pub fn is_write_tool(name: &str) -> bool {
    rest_routes().any(|route| route.tool == name && route.method.writes())
}

#[must_use]
pub fn is_resource_tool(name: &str) -> bool {
    rest_routes().any(|route| route.tool == name)
}

#[must_use]
pub fn mcp_name(tool: &str) -> String {
    tool.replace('.', "_")
}

#[must_use]
pub fn from_mcp_name(name: &str) -> Option<&'static str> {
    static BY_MCP_NAME: std::sync::LazyLock<std::collections::HashMap<String, &'static str>> =
        std::sync::LazyLock::new(|| {
            rest_routes()
                .map(|route| (mcp_name(route.tool), route.tool))
                .collect()
        });
    BY_MCP_NAME.get(name).copied()
}

fn route_schemas<T: ResourceTool>(generator: &mut SchemaGenerator) -> (Schema, Schema) {
    (
        generator.subschema_for::<T::Args>(),
        generator.subschema_for::<T::Output>(),
    )
}

pub(crate) const ID_FIELD: &str = "id";

pub const WATCH_FIELD: &str = "watch";

pub const SESSION_ENDED: u16 = 4401;

pub const SESSION_ENDED_REASON: &str = "the session is no longer valid; sign in again";

fn rest_args<T: ResourceTool>(request: RestRequest) -> Result<JsonRpcValue> {
    let mut args: serde_json::Map<String, _> = if request.body.is_empty() {
        serde_json::Map::new()
    } else {
        serde_json::from_slice(&request.body).map_err(|e| {
            OrcaError::invalid(format!("the request body is not a JSON object: {e}"))
                .with_code(contract::ErrorCode::ArgsInvalid)
        })?
    };
    query::merge::<T::Args>(
        &mut args,
        request.query,
        request.id.is_some().then_some(ID_FIELD),
    )?;
    if let Some(id) = request.id {
        args.insert(ID_FIELD.to_owned(), id.into());
    }
    Ok(args.into())
}

fn rest_call<'a, T: ResourceTool>(
    request: RestRequest,
    ctx: &'a ToolCtx,
    dispatcher: &'static ToolDispatcher,
) -> utils::BoxFuture<'a, Result<Vec<u8>>> {
    Box::pin(async move {
        let args = rest_args::<T>(request)?;
        let mut out = (dispatcher.dispatch)(T::NAME, args.into(), ctx).await?.0;
        if let Some(obj) = out.as_object_mut() {
            obj.remove(contract::plan::DRY_RUN_FIELD);
        }
        let typed: T::Output = serde_json::from_value(out)
            .map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))?;
        serde_json::to_vec(&typed).map_err(|e| anyhow::anyhow!("encode {} output: {e}", T::NAME))
    })
}

struct EncodedFrames<'s>(&'s mut dyn FrameSink);

impl<T: serde::Serialize + Send + 'static> ChangeSink<T> for EncodedFrames<'_> {
    fn send(&mut self, change: Change<T>) -> utils::BoxFuture<'_, bool> {
        Box::pin(async move {
            match serde_json::to_vec(&change) {
                Ok(frame) => self.0.send(frame).await,
                Err(_) => false,
            }
        })
    }
}

struct ListedSnapshots<'a, R> {
    caller: &'a dyn WatchCaller,
    dispatcher: &'static ToolDispatcher,
    of: PhantomData<fn() -> R>,
}

impl<R: Resource> ListedSnapshots<'_, R> {
    async fn every_row(&self) -> Result<Vec<R::Item>> {
        let ctx = self.caller.current().await?;
        let mut rows = Vec::new();
        let mut cursor = None;
        loop {
            let page_query = Query::<R> {
                cursor,
                limit: Some(contract::paging::MAX_LIMIT),
                ..every_row_of::<R>()
            };
            let out = (self.dispatcher.dispatch)(
                ListTool::<R>::NAME,
                serde_json::to_value(&page_query)?.into(),
                &ctx,
            )
            .await?
            .0;
            let page: Page<R::Item> = serde_json::from_value(out)
                .map_err(|e| anyhow::anyhow!("decode {} output: {e}", ListTool::<R>::NAME))?;
            rows.extend(page.items);
            cursor = page.next_cursor;
            if cursor.is_none() {
                return Ok(rows);
            }
        }
    }
}

impl<R: Resource> WatchSnapshots<R::Item> for ListedSnapshots<'_, R> {
    fn snapshot(&mut self) -> utils::BoxFuture<'_, Result<Vec<R::Item>>> {
        Box::pin(self.every_row())
    }
}

struct ItemSnapshots<'a, R> {
    of: ListedSnapshots<'a, R>,
    id: String,
}

impl<R: Resource> ItemSnapshots<'_, R> {
    async fn row(&self) -> Result<Vec<R::Item>> {
        let ctx = self.of.caller.current().await?;
        let key = serde_json::json!({ ID_FIELD: self.id });
        let read = (self.of.dispatcher.dispatch)(GetTool::<R>::NAME, key.into(), &ctx).await;
        match read {
            Ok(item) => Ok(vec![serde_json::from_value(item.0).map_err(|e| {
                anyhow::anyhow!("decode {} output: {e}", GetTool::<R>::NAME)
            })?]),
            Err(e) if is_not_found(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }
}

fn is_not_found(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<OrcaError>()
        .is_some_and(|e| e.kind == contract::ErrorKind::NotFound)
}

impl<R: Resource> WatchSnapshots<R::Item> for ItemSnapshots<'_, R> {
    fn snapshot(&mut self) -> utils::BoxFuture<'_, Result<Vec<R::Item>>> {
        Box::pin(self.row())
    }
}

fn every_row_of<R: Resource>() -> Query<R> {
    Query::<R> {
        cursor: None,
        limit: None,
        q: None,
        filter: R::Filter::default(),
        sort: None,
    }
}

fn rest_watch<'a, R: Watchable>(
    request: RestRequest,
    caller: &'a dyn WatchCaller,
    dispatcher: &'static ToolDispatcher,
    frames: &'a mut dyn FrameSink,
) -> utils::BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let mut snapshots = ListedSnapshots::<R> {
            caller,
            dispatcher,
            of: PhantomData,
        };
        if let Some(id) = request.id {
            let mut item = ItemSnapshots { of: snapshots, id };
            let query = every_row_of::<R>();
            return contract::resource::watch::<R>(query, &mut item, &mut EncodedFrames(frames))
                .await;
        }
        let query: Query<R> = serde_json::from_value(rest_args::<ListTool<R>>(request)?)?;
        contract::resource::watch::<R>(query, &mut snapshots, &mut EncodedFrames(frames)).await
    })
}

#[must_use]
pub const fn rest_route<T: ResourceTool>(path: &'static str, item: bool) -> RestRoute {
    RestRoute {
        tool: T::NAME,
        summary: T::DESCRIPTION,
        resource: <T::Of as ResourceDecl>::NAME,
        method: T::METHOD,
        path,
        item,
        sensitive: T::SENSITIVE,
        requirement: crate::ToolRequirement::new(T::REQUIRED_ROLE, T::DATA_MUTATION),
        needs: crate::Needs::of::<T>(),
        schemas: route_schemas::<T>,
        call: rest_call::<T>,
    }
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiInfo {
    pub title: String,
    pub version: String,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiServer {
    pub url: String,
    pub description: String,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiTag {
    pub name: String,
    #[orca(optional)]
    pub description: Option<String>,
    #[orca(rename = "x-orca-view", optional)]
    pub view: Option<contract::view::ResourceView>,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiSecurityScheme {
    #[orca(rename = "type")]
    pub kind: String,
    #[orca(optional)]
    pub scheme: Option<String>,
    #[orca(rename = "in", optional)]
    pub location: Option<String>,
    #[orca(optional)]
    pub name: Option<String>,
}

pub type OpenApiSecurity = Vec<BTreeMap<String, Vec<String>>>;

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiParameter {
    pub name: String,
    #[orca(rename = "in")]
    pub location: String,
    pub required: bool,
    #[orca(optional)]
    pub description: Option<String>,
    pub schema: Schema,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiMedia {
    pub schema: Schema,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiBody {
    pub required: bool,
    pub content: BTreeMap<String, OpenApiMedia>,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiResponse {
    pub description: String,
    pub content: BTreeMap<String, OpenApiMedia>,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiOperation {
    pub operation_id: String,
    pub summary: String,
    pub description: String,
    pub tags: Vec<String>,
    pub security: OpenApiSecurity,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub parameters: Vec<OpenApiParameter>,
    #[orca(optional)]
    pub request_body: Option<OpenApiBody>,
    pub responses: BTreeMap<String, OpenApiResponse>,
    #[orca(rename = "x-orca-sensitive", default, skip_if = "std::ops::Not::not")]
    pub sensitive: bool,
    #[orca(flatten)]
    pub needs: crate::Needs,
    #[orca(rename = "x-orca-watch", default, skip_if = "std::ops::Not::not")]
    pub watch: bool,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiComponents {
    pub schemas: BTreeMap<String, Schema>,
    pub security_schemes: BTreeMap<String, OpenApiSecurityScheme>,
}

#[orca_macros::object(serialize_only, no_schema)]
pub struct OpenApiDocument {
    pub openapi: String,
    pub info: OpenApiInfo,
    pub servers: Vec<OpenApiServer>,
    pub security: OpenApiSecurity,
    pub tags: Vec<OpenApiTag>,
    pub paths: BTreeMap<String, BTreeMap<String, OpenApiOperation>>,
    pub components: OpenApiComponents,
}

impl OpenApiDocument {
    #[must_use]
    pub fn has_operation(&self, path: &str, method: &str) -> bool {
        self.paths
            .get(path)
            .is_some_and(|ops| ops.contains_key(method))
    }
}

const JSON: &str = utils::mime::ContentType::Json.as_str();

fn json_content(schema: Schema) -> BTreeMap<String, OpenApiMedia> {
    BTreeMap::from([(JSON.to_owned(), OpenApiMedia { schema })])
}

fn schema_of<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<T>()
}

fn parameter(name: &str, location: &str, required: bool, schema: Schema) -> OpenApiParameter {
    OpenApiParameter {
        name: name.to_owned(),
        location: location.to_owned(),
        required,
        description: None,
        schema,
    }
}

pub const BEARER_SCHEME: &str = "bearerToken";
pub const SESSION_SCHEME: &str = "sessionCookie";
const SESSION_COOKIE: &str = "orca_session";
const QUERY_ARGS: &str = "query";
pub const ERROR_COMPONENT: &str = "Error";

#[must_use]
pub fn security() -> OpenApiSecurity {
    [BEARER_SCHEME, SESSION_SCHEME]
        .into_iter()
        .map(|scheme| BTreeMap::from([(scheme.to_owned(), Vec::new())]))
        .collect()
}

fn security_schemes() -> BTreeMap<String, OpenApiSecurityScheme> {
    BTreeMap::from([
        (
            BEARER_SCHEME.to_owned(),
            OpenApiSecurityScheme {
                kind: "http".to_owned(),
                scheme: Some("bearer".to_owned()),
                location: None,
                name: None,
            },
        ),
        (
            SESSION_SCHEME.to_owned(),
            OpenApiSecurityScheme {
                kind: "apiKey".to_owned(),
                scheme: None,
                location: Some("cookie".to_owned()),
                name: Some(SESSION_COOKIE.to_owned()),
            },
        ),
    ])
}

#[must_use]
pub fn error_responses(error: &Schema) -> BTreeMap<String, OpenApiResponse> {
    ["4XX", "5XX"]
        .into_iter()
        .map(|status| {
            (
                status.to_owned(),
                OpenApiResponse {
                    description:
                        "OrcaError: a stable code, a message, and the actions that resolve it."
                            .to_owned(),
                    content: json_content(error.clone()),
                },
            )
        })
        .collect()
}

fn operation(route: &RestRoute, generator: &mut SchemaGenerator) -> OpenApiOperation {
    let (args, output) = (route.schemas)(generator);
    let error = schema_of::<contract::api::ApiError>(generator);
    let mut parameters = Vec::new();
    if route.item {
        parameters.push(parameter(
            ID_FIELD,
            "path",
            true,
            schema_of::<String>(generator),
        ));
    }
    let request_body = if matches!(
        route.method,
        Method::Create | Method::Patch | Method::BulkPatch | Method::Upsert
    ) {
        Some(OpenApiBody {
            required: true,
            content: json_content(args),
        })
    } else {
        parameters.push(parameter(QUERY_ARGS, "query", false, args));
        None
    };
    let watched = route.watched();
    let watch = watched.is_some();
    if watch {
        parameters.push(parameter(
            WATCH_FIELD,
            "query",
            false,
            schema_of::<bool>(generator),
        ));
    }
    if route.method.writes() {
        parameters.push(parameter(
            contract::plan::DRY_RUN_FIELD,
            "query",
            false,
            schema_of::<bool>(generator),
        ));
    }
    let mut responses = error_responses(&error);
    responses.insert(
        "200".to_owned(),
        OpenApiResponse {
            description: route.summary.to_owned(),
            content: json_content(output),
        },
    );
    if let Some(watched) = watched {
        responses.insert(
            "101".to_owned(),
            OpenApiResponse {
                description: format!(
                    "With `{WATCH_FIELD}=true`, a WebSocket; each text message is one of these frames. Close code {SESSION_ENDED} means the session is no longer valid: sign in again."
                ),
                content: json_content((watched.frame)(generator)),
            },
        );
    }
    OpenApiOperation {
        operation_id: mcp_name(route.tool),
        summary: route.summary.to_owned(),
        description: route.summary.to_owned(),
        tags: vec![route.resource.to_owned()],
        security: security(),
        parameters,
        request_body,
        sensitive: route.sensitive,
        needs: route.needs,
        watch,
        responses,
    }
}

#[must_use]
pub fn reference(component: &str) -> Schema {
    Schema::try_from(serde_json::json!({ "$ref": format!("{COMPONENTS}{component}") }))
        .unwrap_or_else(|_| Schema::from(true))
}

fn component_name(schema: &JsonSchemaDoc) -> Option<&str> {
    schema.get("$ref")?.as_str()?.strip_prefix(COMPONENTS)
}

fn resolved<'s>(schemas: &'s BTreeMap<String, Schema>, schema: &'s Schema) -> &'s Schema {
    component_name(schema.as_value())
        .and_then(|name| schemas.get(name))
        .unwrap_or(schema)
}

fn query_parameters(schemas: &BTreeMap<String, Schema>, args: &Schema) -> Vec<OpenApiParameter> {
    let object = resolved(schemas, args);
    let required: Vec<&str> = object
        .get("required")
        .and_then(JsonSchemaDoc::as_array)
        .map(|names| names.iter().filter_map(JsonSchemaDoc::as_str).collect())
        .unwrap_or_default();
    object
        .get("properties")
        .and_then(JsonSchemaDoc::as_object)
        .into_iter()
        .flatten()
        .map(|(name, field)| {
            let field = Schema::try_from(field.clone()).unwrap_or_else(|_| Schema::from(true));
            let field = resolved(schemas, &field).clone();
            OpenApiParameter {
                description: field
                    .get("description")
                    .and_then(JsonSchemaDoc::as_str)
                    .map(str::to_owned),
                ..parameter(name, "query", required.contains(&name.as_str()), field)
            }
        })
        .collect()
}

fn patch_body(schemas: &mut BTreeMap<String, Schema>, body: &mut OpenApiBody) {
    let Some(media) = body.content.get_mut(JSON) else {
        return;
    };
    let Some(name) = component_name(media.schema.as_value()).map(str::to_owned) else {
        return;
    };
    let Some(mut changes) = schemas.get(&name).cloned() else {
        return;
    };
    changes.remove("required");
    if let Some(properties) = changes
        .get_mut("properties")
        .and_then(JsonSchemaDoc::as_object_mut)
    {
        properties.remove(ID_FIELD);
    }
    let component = format!("{name}_changes");
    media.schema = reference(&component);
    schemas.insert(component, changes);
}

fn item_description(schemas: &BTreeMap<String, Schema>, op: &OpenApiOperation) -> Option<String> {
    let output = &op.responses.get("200")?.content.get(JSON)?.schema;
    let output = resolved(schemas, output);
    let item = output
        .get("properties")
        .and_then(|p| p.get("items"))
        .and_then(|items| items.get("items"))
        .and_then(component_name)
        .and_then(|name| schemas.get(name))
        .unwrap_or(output);
    item.get("description")
        .and_then(JsonSchemaDoc::as_str)
        .map(str::to_owned)
}

fn complete(
    schemas: &mut BTreeMap<String, Schema>,
    paths: &mut BTreeMap<String, BTreeMap<String, OpenApiOperation>>,
) -> Vec<OpenApiTag> {
    let mut tags: BTreeMap<String, Option<String>> = BTreeMap::new();
    for op in paths.values_mut().flat_map(BTreeMap::values_mut) {
        if let Some(at) = op.parameters.iter().position(|p| p.name == QUERY_ARGS) {
            let args = op.parameters.remove(at);
            let mut expanded = query_parameters(schemas, &args.schema);
            expanded.retain(|query| !op.parameters.iter().any(|known| known.name == query.name));
            op.parameters.splice(at..at, expanded);
        }
        if op.operation_id.ends_with("_patch")
            && let Some(body) = op.request_body.as_mut()
        {
            patch_body(schemas, body);
        }
        let described = item_description(schemas, op);
        if let Some(description) = described.clone() {
            op.description = description;
        }
        for tag in &op.tags {
            let entry = tags.entry(tag.clone()).or_default();
            if entry.is_none() {
                entry.clone_from(&described);
            }
        }
    }
    tags.into_iter()
        .map(|(name, description)| OpenApiTag {
            name,
            description,
            view: None,
        })
        .collect()
}

pub use utils::extension::{SENSITIVE_EXTENSION, SINCE_EXTENSION};
const COMPONENTS: &str = "#/components/schemas/";
include!(concat!(env!("OUT_DIR"), "/since_entries.rs"));

pub type SinceBaseline = BTreeMap<String, String>;

#[must_use]
pub fn recorded_since() -> SinceBaseline {
    SINCE_ENTRIES
        .iter()
        .map(|&(path, since)| (path.to_owned(), since.to_owned()))
        .collect()
}

fn tag_value<'v>(variant: &'v JsonSchemaDoc, tag: &str) -> Option<&'v str> {
    let required = variant.get("required")?.as_array()?;
    if !required.iter().any(|name| name == tag) {
        return None;
    }
    variant.get("properties")?.get(tag)?.get("const")?.as_str()
}

fn tag_of(variants: &[JsonSchemaDoc]) -> Option<String> {
    variants
        .first()?
        .get("properties")?
        .as_object()?
        .keys()
        .find(|tag| {
            variants
                .iter()
                .all(|variant| tag_value(variant, tag).is_some())
        })
        .cloned()
}

fn discriminate(name: &str, schema: &mut Schema) -> Vec<(String, Schema)> {
    let Some(variants) = schema
        .get("oneOf")
        .and_then(JsonSchemaDoc::as_array)
        .cloned()
    else {
        return Vec::new();
    };
    let Some(tag) = tag_of(&variants) else {
        return Vec::new();
    };
    let mut mapping = serde_json::Map::new();
    let mut references = Vec::new();
    let mut hoisted = Vec::new();
    for variant in variants {
        let value = tag_value(&variant, &tag).unwrap_or_default().to_owned();
        let component = format!("{name}_{value}");
        let reference = format!("{COMPONENTS}{component}");
        mapping.insert(value, reference.clone().into());
        references.push(serde_json::json!({ "$ref": reference }));
        if let Ok(variant) = Schema::try_from(variant) {
            hoisted.push((component, variant));
        }
    }
    schema.insert("oneOf".to_owned(), references.into());
    schema.insert(
        "discriminator".to_owned(),
        serde_json::json!({ "propertyName": tag, "mapping": mapping }),
    );
    hoisted
}

fn field_objects(schema: &mut Schema) -> Vec<&mut serde_json::Map<String, JsonSchemaDoc>> {
    let Some(object) = schema.as_object_mut() else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    for (key, value) in object.iter_mut() {
        match (key.as_str(), value) {
            ("properties", JsonSchemaDoc::Object(properties)) => fields.push(properties),
            ("oneOf" | "anyOf", JsonSchemaDoc::Array(variants)) => fields.extend(
                variants
                    .iter_mut()
                    .filter_map(|variant| variant.get_mut("properties")?.as_object_mut()),
            ),
            _ => {}
        }
    }
    fields
}

fn release_version<'a>() -> &'a str {
    let version = utils::build_info::version();
    version
        .split_once('-')
        .map_or(version, |(release, _)| release)
}

fn hint_fields(name: &str, schema: &mut Schema, since: &SinceBaseline) {
    for properties in field_objects(schema) {
        for (field_name, field) in properties.iter_mut() {
            let Some(field) = field.as_object_mut() else {
                continue;
            };
            let version = since
                .get(&format!("{name}.{field_name}"))
                .map_or_else(release_version, String::as_str);
            field.insert(SINCE_EXTENSION.to_owned(), version.into());
            let sensitive = field.contains_key(contract::SECRET_EXTENSION);
            field
                .entry(SENSITIVE_EXTENSION)
                .or_insert_with(|| sensitive.into());
        }
    }
}

#[must_use]
pub fn field_paths(document: &OpenApiDocument) -> SinceBaseline {
    document
        .components
        .schemas
        .iter()
        .flat_map(|(name, schema)| {
            let mut schema = schema.clone();
            field_objects(&mut schema)
                .into_iter()
                .flat_map(|properties| {
                    properties
                        .iter()
                        .map(|(field, hints)| {
                            let since = hints
                                .get(SINCE_EXTENSION)
                                .and_then(JsonSchemaDoc::as_str)
                                .unwrap_or_else(release_version);
                            (format!("{name}.{field}"), since.to_owned())
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

#[must_use]
pub fn openapi() -> OpenApiDocument {
    let mut settings = schemars::generate::SchemaSettings::draft2020_12();
    settings.definitions_path = "/components/schemas".into();
    let mut generator = settings.into_generator();
    let mut paths: BTreeMap<String, BTreeMap<String, OpenApiOperation>> = BTreeMap::new();
    for route in rest_routes() {
        let op = operation(route, &mut generator);
        paths
            .entry(route.path.to_owned())
            .or_default()
            .insert(route.method.http().as_str().to_owned(), op);
    }
    generator.subschema_for::<contract::view::ViewsDocument>();
    let mut schemas: BTreeMap<String, Schema> = generator
        .take_definitions(true)
        .into_iter()
        .filter_map(|(name, schema)| Schema::try_from(schema).ok().map(|s| (name, s)))
        .collect();
    let hoisted: Vec<(String, Schema)> = schemas
        .iter_mut()
        .flat_map(|(name, schema)| discriminate(name, schema))
        .collect();
    schemas.extend(hoisted);
    let since = recorded_since();
    for (name, schema) in &mut schemas {
        hint_fields(name, schema, &since);
    }
    let tags = complete(&mut schemas, &mut paths);
    let mut document = OpenApiDocument {
        openapi: "3.1.0".to_owned(),
        info: OpenApiInfo {
            title: "orca".to_owned(),
            version: contract::API_VERSION.to_owned(),
        },
        servers: vec![OpenApiServer {
            url: "/".to_owned(),
            description: "The orca member that served this document.".to_owned(),
        }],
        security: security(),
        tags,
        paths,
        components: OpenApiComponents {
            schemas,
            security_schemes: security_schemes(),
        },
    };
    attach_views(&mut document);
    document
}

fn attach_views(document: &mut OpenApiDocument) {
    let mut views = crate::views::views(document).views;
    for tag in &mut document.tags {
        tag.view = views.remove(&tag.name);
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __orca_resource {
    (@path singleton $name:literal) => { concat!("/v1/", $name) };
    (@path collection $name:literal) => { concat!("/v1/", $name, "/{id}") };
    (@item singleton) => { false };
    (@item collection) => { true };
    (@register $kind:ident $ty:ty, $name:literal, list) => {
        $crate::__orca_resource!(@submit $ty, ListTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, federated_list) => {
        $crate::__orca_resource!(@submit $ty, FederatedListTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, federated_create) => {
        $crate::__orca_resource!(@submit_homed $ty, CreateTool, concat!("/v1/", $name), false);
    };
    (@register collection $ty:ty, $name:literal, federated_patch) => {
        $crate::__orca_resource!(@submit_homed $ty, PatchTool, concat!("/v1/", $name, "/{id}"), true);
        $crate::__orca_resource!(@submit $ty, BulkPatchTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, federated_delete) => {
        $crate::__orca_resource!(@submit_homed $ty, DeleteTool, $crate::__orca_resource!(@path $kind $name), $crate::__orca_resource!(@item $kind));
    };
    (@register $kind:ident $ty:ty, $name:literal, create) => {
        $crate::__orca_resource!(@submit $ty, CreateTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, get) => {
        $crate::__orca_resource!(@submit $ty, GetTool, $crate::__orca_resource!(@path $kind $name), $crate::__orca_resource!(@item $kind));
    };
    (@register singleton $ty:ty, $name:literal, patch) => {
        $crate::__orca_resource!(@submit $ty, PatchTool, concat!("/v1/", $name), false);
    };
    (@register collection $ty:ty, $name:literal, patch) => {
        $crate::__orca_resource!(@submit $ty, PatchTool, concat!("/v1/", $name, "/{id}"), true);
        $crate::__orca_resource!(@submit $ty, BulkPatchTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, upsert) => {
        $crate::__orca_resource!(@submit $ty, UpsertTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, delete) => {
        $crate::__orca_resource!(@submit $ty, DeleteTool, $crate::__orca_resource!(@path $kind $name), $crate::__orca_resource!(@item $kind));
    };
    (@submit_homed $ty:ty, $tool:ident, $path:expr, $item:expr) => {
        $crate::inventory::submit! {
            $crate::ToolRegistration::of::<$crate::federation::Homed<$crate::resource::$tool<$ty>>>()
        }
        $crate::inventory::submit! {
            $crate::resource::cli_op::<$crate::federation::Homed<$crate::resource::$tool<$ty>>>()
        }
        $crate::inventory::submit! {
            $crate::resource::rest_route::<$crate::federation::Homed<$crate::resource::$tool<$ty>>>($path, $item)
        }
    };
    (@submit $ty:ty, $tool:ident, $path:expr, $item:expr) => {
        $crate::inventory::submit! {
            $crate::ToolRegistration::of::<$crate::resource::$tool<$ty>>()
        }
        $crate::inventory::submit! {
            $crate::resource::cli_op::<$crate::resource::$tool<$ty>>()
        }
        $crate::inventory::submit! {
            $crate::resource::rest_route::<$crate::resource::$tool<$ty>>($path, $item)
        }
    };
    (@method list) => { $crate::contract::resource::Method::List };
    (@method federated_list) => { $crate::contract::resource::Method::List };
    (@method federated_create) => { $crate::contract::resource::Method::Create };
    (@method federated_patch) => { $crate::contract::resource::Method::Patch };
    (@method federated_delete) => { $crate::contract::resource::Method::Delete };
    (@method get) => { $crate::contract::resource::Method::Get };
    (@method create) => { $crate::contract::resource::Method::Create };
    (@method patch) => { $crate::contract::resource::Method::Patch };
    (@method delete) => { $crate::contract::resource::Method::Delete };
    (@method upsert) => { $crate::contract::resource::Method::Upsert };
    ($kind:ident $ty:ty = $name:literal, [$($method:ident),+ $(,)?] $(, step_up [$($up:ident),*])? $(, second_factor [$($factor:ident),*])?) => {
        $crate::__orca_resource!($kind $ty = $name, [$($method),+] $(, step_up [$($up),*])? $(, second_factor [$($factor),*])?, delete_options [$crate::contract::api::Singleton]);
    };
    ($kind:ident $ty:ty = $name:literal, [$($method:ident),+ $(,)?] $(, step_up [$($up:ident),*])? $(, second_factor [$($factor:ident),*])?, delete_options [$options:ty] $(, system_scoped = $system_scoped:literal, on_system [$($on_system:ident),*])?) => {
        impl $crate::contract::resource::ResourceDecl for $ty {
            type DeleteOptions = $options;
            const NAME: &'static str = $name;
            const STEP_UP: &'static [$crate::contract::resource::Method] =
                &[$($($crate::__orca_resource!(@method $up)),*)?];
            const SECOND_FACTOR: &'static [$crate::contract::resource::Method] =
                &[$($($crate::__orca_resource!(@method $factor)),*)?];
            $(
                const SYSTEM_SCOPED: bool = $system_scoped;
                const ON_SYSTEM: &'static [$crate::contract::resource::Method] =
                    &[$($crate::__orca_resource!(@method $on_system)),*];
            )?
            const SINGLETON: bool = !$crate::__orca_resource!(@item $kind);
            const METHODS: &'static [$crate::contract::resource::Method] =
                &[$($crate::__orca_resource!(@method $method)),+];
            const TOOLS: $crate::contract::resource::ResourceTools =
                $crate::contract::resource::ResourceTools {
                    list: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".list"),
                        summary: concat!("List ", $name, ": paged, searchable, filterable and sortable."),
                    },
                    get: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".get"),
                        summary: concat!("Read ", $name, "."),
                    },
                    create: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".create"),
                        summary: concat!("Create ", $name, "; `dryRun` returns the plan."),
                    },
                    patch: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".patch"),
                        summary: concat!("Set fields of ", $name, "; `dryRun` returns the plan."),
                    },
                    bulk_patch: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".bulk_patch"),
                        summary: concat!("Plan a PATCH of every ", $name, " a filter matches, then apply the plan by `planId`."),
                    },
                    delete: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".delete"),
                        summary: concat!("Delete ", $name, "; `dryRun` returns the plan."),
                    },
                    upsert: $crate::contract::resource::ResourceToolName {
                        name: concat!($name, ".upsert"),
                        summary: concat!("Create or replace ", $name, " by its natural key; `dryRun` returns the plan."),
                    },
                };
        }
        $( $crate::__orca_resource!(@register $kind $ty, $name, $method); )+
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __orca_watch {
    ($ty:ty = $name:literal) => {
        $crate::inventory::submit! {
            $crate::resource::rest_watch_route::<$ty>(concat!("/v1/", $name))
        }
        $crate::inventory::submit! {
            $crate::resource::watch_cli_op::<$ty>()
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __orca_subresource {
    ($ty:ty = $parent:literal / $sub:literal) => {
        $crate::__orca_subresource!($ty = $parent / $sub, step_up = false, second_factor = false);
    };
    ($ty:ty = $parent:literal / $sub:literal, step_up = $step_up:literal, second_factor = $second_factor:literal $(, on_system = $on_system:literal, local_only = $local_only:literal)?) => {
        impl $crate::contract::resource::SubResourceDecl for $ty {
            const DOMAIN: &'static str = concat!($parent, ".", $sub);
            const TOOL: $crate::contract::resource::ResourceToolName =
                $crate::contract::resource::ResourceToolName {
                    name: concat!($parent, ".", $sub, ".create"),
                    summary: concat!("Record one of the ", $sub, " of ", $parent, " by `id`."),
                };
            const STEP_UP: bool = $step_up;
            const SECOND_FACTOR: bool = $second_factor;
            $(
                const ON_SYSTEM: bool = $on_system;
                const LOCAL_ONLY: bool = $local_only;
            )?
        }
        $crate::__orca_resource!(@submit $ty, SubPostTool, concat!("/v1/", $parent, "/{id}/", $sub), true);
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __orca_sublist {
    ($ty:ty = $parent:literal / $sub:literal $(, on_system = $on_system:literal, local_only = $local_only:literal)?) => {
        impl $crate::contract::resource::SubResourceDecl for $ty {
            const DOMAIN: &'static str = concat!($parent, ".", $sub);
            const TOOL: $crate::contract::resource::ResourceToolName =
                $crate::contract::resource::ResourceToolName {
                    name: concat!($parent, ".", $sub, ".list"),
                    summary: concat!("List the ", $sub, " of one of ", $parent, " by `id`, paged."),
                };
            $(
                const ON_SYSTEM: bool = $on_system;
                const LOCAL_ONLY: bool = $local_only;
            )?
        }
        $crate::__orca_resource!(@submit $ty, SubListTool, concat!("/v1/", $parent, "/{id}/", $sub), true);
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __orca_subget {
    ($ty:ty = $parent:literal / $sub:literal $(, on_system = $on_system:literal, local_only = $local_only:literal)?) => {
        impl $crate::contract::resource::SubResourceDecl for $ty {
            const DOMAIN: &'static str = concat!($parent, ".", $sub);
            const TOOL: $crate::contract::resource::ResourceToolName =
                $crate::contract::resource::ResourceToolName {
                    name: concat!($parent, ".", $sub, ".get"),
                    summary: concat!("Get one of the ", $sub, " of one of ", $parent, " by `id`."),
                };
            $(
                const ON_SYSTEM: bool = $on_system;
                const LOCAL_ONLY: bool = $local_only;
            )?
        }
        $crate::__orca_resource!(@submit $ty, SubGetTool, concat!("/v1/", $parent, "/{id}/", $sub), true);
    };
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use contract::api::{BulkWave, NoSortKey, Singleton};
    use contract::resource::{ResourceDecl, SubResourceDecl};
    use utils::BoxFuture;

    use super::*;

    #[test]
    fn no_since_entry_carries_the_placeholder_version() {
        let placeholders: Vec<String> = recorded_since()
            .into_iter()
            .filter(|(_, since)| since == "0.0.0")
            .map(|(path, _)| path)
            .collect();
        assert!(
            placeholders.is_empty(),
            "spec/since entries stamped 0.0.0: {placeholders:?}"
        );
    }

    static PLANS: Mutex<Vec<BulkPlanRecord>> = Mutex::new(Vec::new());
    static RUNNING: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);

    fn save(plan: BulkPlanRecord) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move {
            PLANS.lock().map_err(|e| anyhow::anyhow!("{e}"))?.push(plan);
            Ok(())
        })
    }

    fn find(
        id: String,
        resource: &'static str,
        owner: String,
        consume: bool,
    ) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
        Box::pin(async move {
            let mut plans = PLANS.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
            let found = plans
                .iter()
                .position(|p| p.id == id && p.resource == resource && p.owner == owner)
                .map(|at| {
                    if consume {
                        plans.remove(at)
                    } else {
                        plans[at].clone()
                    }
                });
            drop(plans);
            Ok(found)
        })
    }

    fn take(
        id: String,
        resource: &'static str,
        owner: String,
    ) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
        find(id, resource, owner, true)
    }

    fn peek(
        id: String,
        resource: &'static str,
        owner: String,
    ) -> BoxFuture<'static, Result<Option<BulkPlanRecord>>> {
        find(id, resource, owner, false)
    }

    inventory::submit! {
        BulkPlanStore { save, take, peek }
    }

    #[orca_macros::object(
        description = "A test lamp.",
        resource = "lamp",
        verbs(list, get, patch, watch),
        sub(flashes = LampFlash),
        sublist(glows = LampGlows),
        subget(shades = LampShade),
    )]
    pub(super) struct Lamp {
        pub(super) id: String,
        pub(super) on: bool,
    }

    #[orca_macros::object(
        description = "A test bulb, listed across meshes.",
        resource = "bulb",
        federated,
        verbs(list, get, patch(step_up, second_factor))
    )]
    pub(super) struct Bulb {
        pub(super) id: String,
    }

    impl Resource for Bulb {
        type Item = Lamp;
        type Filter = LampFilter;
        type SortKey = NoSortKey;
        type Store = contract::resource::NoStore;
        type Key = LampKey;
        type Draft = Singleton;
        type Changes = LampChanges;

        fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Lamp>>> {
            Box::pin(async move {
                let bulb = Self {
                    id: "l1".to_owned(),
                };
                let local = vec![Lamp {
                    id: bulb.id,
                    on: true,
                }];
                contract::paging::paged::<Self>(local, &query)
            })
        }
    }

    fn federated_query(
        mesh: Option<&str>,
    ) -> crate::federation::FederatedQuery<LampFilter, NoSortKey> {
        crate::federation::FederatedQuery {
            query: contract::api::ListQuery {
                cursor: None,
                limit: None,
                q: None,
                filter: LampFilter::default(),
                sort: None,
            },
            mesh: mesh.map(str::to_owned),
        }
    }

    fn forward_stub(
        mesh: String,
        resource: &'static str,
        method: Method,
        user: String,
        _args: JsonRpcValue,
    ) -> BoxFuture<'static, Result<JsonRpcValue>> {
        Box::pin(async move {
            if mesh != "b" || resource != "bulb" || method != Method::Patch {
                return Err(OrcaError::forbidden("not granted").into());
            }
            Ok(serde_json::to_value(Mutation::Applied {
                value: Lamp { id: user, on: true },
            })?)
        })
    }

    fn federation_source() -> crate::federation::FederationSource {
        crate::federation::FederationSource {
            local_mesh: || Some("a".to_owned()),
            readable: |_| vec!["b".to_owned()],
            rows: |_, mesh| {
                if mesh == "b" {
                    vec![serde_json::json!({ "id": "r1", "on": false, "mesh": "b" })]
                } else {
                    Vec::new()
                }
            },
            forward: forward_stub,
        }
    }

    fn homed_patch(mesh: &str) -> crate::federation::HomedArgs<PatchArgs<LampKey, LampChanges>> {
        crate::federation::HomedArgs {
            args: PatchArgs {
                key: LampKey {
                    id: "r1".to_owned(),
                },
                changes: LampChanges {
                    on: Some(true),
                    fail: None,
                    pin: None,
                },
            },
            mesh: Some(mesh.to_owned()),
        }
    }

    #[tokio::test]
    async fn an_edit_lists_its_fields_and_only_names_a_secret_one() {
        let key = serde_json::json!({ "id": "a" });
        let target = edit::EditTarget::read::<Lamp>(&key, &crate::test_ctx()).await;
        let changes = LampChanges {
            on: Some(true),
            fail: None,
            pin: Some("1234".to_owned()),
        };
        let fields = target.fields(&changes, edit::Omitted::Kept);
        assert_eq!(
            serde_json::to_value(fields).unwrap(),
            serde_json::json!([
                { "field": "on", "after": true },
                { "field": "pin", "secret": true }
            ])
        );
    }

    #[tokio::test]
    async fn a_write_to_another_mesh_goes_to_its_home_mesh() {
        type Homed = crate::federation::Homed<PatchTool<Bulb>>;
        crate::federation::set_source(federation_source());
        let ctx = crate::test_ctx().with_auth(contract::CallerIdentity {
            user_id: "u1".to_owned(),
            username: "u1".to_owned(),
            role: "admin".to_owned(),
            can_mutate: true,
            tool_domain: None,
        });
        let applied = <Homed as OrcaTool>::run(homed_patch("b"), &ctx)
            .await
            .unwrap();
        assert!(matches!(&applied, Mutation::Applied { value } if value.id == "u1"));
        let mut dry = ctx.clone();
        dry.set_dry_run(true);
        let refused = <Homed as OrcaTool>::run(homed_patch("b"), &dry)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("nothing was changed"),
            "{refused}"
        );
        assert!(
            <Homed as OrcaTool>::run(homed_patch("c"), &ctx)
                .await
                .is_err()
        );
        let local = <Homed as OrcaTool>::run(homed_patch("a"), &ctx)
            .await
            .unwrap_err();
        assert!(local.to_string().contains("patch"), "{local}");
    }

    #[test]
    fn a_watch_diff_sends_a_resync_then_only_changes() {
        use crate::federation::RowChange;
        use contract::resource::ChangeOp;
        let mut seen = BTreeMap::new();
        let rows = |v: u8| vec![("w1".to_owned(), serde_json::json!({ "v": v }))];
        let ops = |changes: Vec<RowChange>| changes.into_iter().map(|c| c.op).collect::<Vec<_>>();
        assert_eq!(
            ops(crate::federation::diff(&mut seen, rows(1), true)),
            [ChangeOp::Resync, ChangeOp::Upsert]
        );
        assert!(crate::federation::diff(&mut seen, rows(1), false).is_empty());
        assert_eq!(
            ops(crate::federation::diff(&mut seen, rows(2), false)),
            [ChangeOp::Upsert]
        );
        assert_eq!(
            ops(crate::federation::diff(&mut seen, Vec::new(), false)),
            [ChangeOp::Delete]
        );
    }

    #[tokio::test]
    async fn a_federated_list_tags_rows_with_their_mesh_and_filters_by_mesh() {
        crate::federation::set_source(federation_source());
        let ctx = crate::test_ctx();
        let all = crate::federation::list::<Bulb>(federated_query(None), &ctx)
            .await
            .unwrap();
        let tagged: Vec<(String, String)> = all
            .items
            .iter()
            .map(|t| (t.mesh.clone(), t.row.id.clone()))
            .collect();
        assert_eq!(
            tagged,
            [
                ("a".to_owned(), "l1".to_owned()),
                ("b".to_owned(), "r1".to_owned())
            ]
        );
        let only_b = crate::federation::list::<Bulb>(federated_query(Some("b")), &ctx)
            .await
            .unwrap();
        assert_eq!(only_b.items.len(), 1);
        assert_eq!(only_b.items[0].mesh, "b");
        let mut paged = federated_query(None);
        paged.query.limit = Some(1);
        let first = crate::federation::list::<Bulb>(paged.clone(), &ctx)
            .await
            .unwrap();
        assert_eq!(first.items[0].row.id, "l1");
        paged.query.cursor = first.next_cursor;
        let second = crate::federation::list::<Bulb>(paged, &ctx).await.unwrap();
        assert_eq!(second.items[0].row.id, "r1");
        assert!(rest_routes().any(|r| r.tool == "bulb.list"));
        let body = serde_json::to_value(&all.items[1]).unwrap();
        assert_eq!(body["mesh"], "b");
        assert_eq!(body["id"], "r1");
    }

    #[test]
    fn a_verb_declares_step_up_and_a_second_factor() {
        const { assert!(<PatchTool<Bulb> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(<PatchTool<Bulb> as OrcaToolDef>::REQUIRES_SECOND_FACTOR) };
        const { assert!(<BulkPatchTool<Bulb> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(!<GetTool<Bulb> as OrcaToolDef>::REQUIRES_STEP_UP) };
        const { assert!(!<GetTool<Bulb> as OrcaToolDef>::REQUIRES_SECOND_FACTOR) };
        const { assert!(!<PatchTool<Lamp> as OrcaToolDef>::REQUIRES_STEP_UP) };
    }

    #[orca_macros::object(args, default, description = "Filter lamps.")]
    pub(super) struct LampFilter {
        #[arg(long)]
        #[orca(optional)]
        pub(super) room: Option<String>,
        #[arg(long)]
        #[orca(optional)]
        pub(super) on: Option<bool>,
    }

    impl IsEmpty for LampFilter {
        fn is_empty(&self) -> bool {
            self.room.is_none() && self.on.is_none()
        }
    }

    impl contract::resource::Filterable<Lamp> for LampFilter {
        fn matches(&self, lamp: &Lamp) -> bool {
            self.on.is_none_or(|on| on == lamp.on)
        }
    }

    #[orca_macros::object(args, description = "Address a lamp.")]
    pub(super) struct LampKey {
        #[arg(long)]
        pub(super) id: String,
    }

    #[orca_macros::object(args, description = "Change a lamp.")]
    pub(super) struct LampChanges {
        #[arg(long)]
        #[orca(optional)]
        pub(super) on: Option<bool>,
        #[arg(long)]
        #[orca(optional)]
        pub(super) fail: Option<String>,
        #[arg(long)]
        #[orca(optional)]
        #[schemars(extend("x-orca-secret" = true))]
        pub(super) pin: Option<String>,
    }

    impl Resource for Lamp {
        type Item = Self;
        type Filter = LampFilter;
        type SortKey = NoSortKey;
        type Store = contract::resource::NoStore;
        type Key = LampKey;
        type Draft = Singleton;
        type Changes = LampChanges;
        const STDIN_FIELDS: &'static [contract::resource::StdinField] =
            &[contract::resource::StdinField {
                field: "pin",
                flag: "pin-stdin",
            }];

        fn patch(
            key: LampKey,
            changes: LampChanges,
            _ctx: &ToolCtx,
        ) -> BoxFuture<'_, Result<Mutation<Self>>> {
            Box::pin(async move {
                let counted = changes.on == Some(true);
                if counted {
                    let now = RUNNING.fetch_add(1, Ordering::SeqCst) + 1;
                    PEAK.fetch_max(now, Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    RUNNING.fetch_sub(1, Ordering::SeqCst);
                }
                if changes.fail.as_deref() == Some(key.id.as_str()) {
                    return Err(OrcaError::conflict("the lamp is stuck").into());
                }
                Ok(Mutation::Applied {
                    value: Self {
                        id: key.id,
                        on: changes.on.unwrap_or(false),
                    },
                })
            })
        }

        fn list(query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
            Box::pin(async move {
                let lamps = vec![Self {
                    id: "a".to_owned(),
                    on: true,
                }];
                contract::paging::paged::<Self>(lamps, &query)
            })
        }

        fn select(_filter: LampFilter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
            Box::pin(async { Ok(["a", "b", "c", "d"].map(str::to_owned).to_vec()) })
        }

        fn order(ids: Vec<String>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<BulkWave>>> {
            Box::pin(async move {
                let (members, rest): (Vec<_>, Vec<_>) = ids.into_iter().partition(|id| id == "d");
                Ok(vec![
                    BulkWave {
                        ids: rest,
                        limit: None,
                    },
                    BulkWave {
                        ids: members,
                        limit: Some(1),
                    },
                ])
            })
        }
    }

    struct EveryTick;

    impl contract::resource::ChangeFeed for EveryTick {
        fn next(&mut self) -> BoxFuture<'_, contract::resource::ChangeSignal> {
            Box::pin(async { contract::resource::ChangeSignal::Changed })
        }
    }

    impl Watchable for Lamp {
        fn changes() -> Box<dyn contract::resource::ChangeFeed> {
            Box::new(EveryTick)
        }
    }

    struct SessionFor {
        refreshes: AtomicUsize,
        valid_for: usize,
    }

    impl WatchCaller for SessionFor {
        fn current(&self) -> BoxFuture<'_, Result<ToolCtx>> {
            Box::pin(async move {
                if self.refreshes.fetch_add(1, Ordering::SeqCst) < self.valid_for {
                    Ok(as_role("read", false))
                } else {
                    Err(OrcaError::unauthorized("the session was revoked").into())
                }
            })
        }
    }

    #[derive(Default)]
    struct Frames {
        received: Vec<Vec<u8>>,
        wanted: usize,
    }

    impl FrameSink for Frames {
        fn send(&mut self, frame: Vec<u8>) -> BoxFuture<'_, bool> {
            self.received.push(frame);
            Box::pin(async move { self.received.len() < self.wanted })
        }
    }

    async fn watched(valid_for: usize, wanted: usize) -> (Result<()>, Frames) {
        let caller = SessionFor {
            refreshes: AtomicUsize::new(0),
            valid_for,
        };
        let mut frames = Frames {
            wanted,
            ..Frames::default()
        };
        let request = RestRequest {
            id: None,
            query: Vec::new(),
            body: Vec::new(),
        };
        let result =
            rest_watch::<Lamp>(request, &caller, &crate::INVENTORY_DISPATCHER, &mut frames).await;
        (result, frames)
    }

    #[tokio::test]
    async fn a_watch_streams_the_listed_rows_to_an_authorized_caller() {
        let (result, frames) = watched(usize::MAX, 1).await;
        assert!(result.is_ok(), "{result:?}");
        let change: JsonRpcValue = serde_json::from_slice(&frames.received[0]).unwrap();
        assert_eq!(change["value"]["id"], "a");
    }

    #[tokio::test]
    async fn a_revoked_session_ends_the_watch_at_its_next_refresh() {
        let (result, frames) = watched(1, usize::MAX).await;
        let error = result.unwrap_err();
        assert_eq!(
            error.downcast_ref::<OrcaError>().map(|e| e.kind),
            Some(contract::ErrorKind::Unauthorized)
        );
        let ready: JsonRpcValue = serde_json::from_slice(&frames.received[1]).unwrap();
        assert_eq!((frames.received.len(), &ready["op"]), (2, &"ready".into()));
    }

    #[test]
    fn every_list_is_watchable() {
        for route in rest_routes().filter(|r| matches!(r.method, Method::List) && !r.item) {
            if route
                .tool
                .rsplit_once('.')
                .is_some_and(|(_, verb)| verb == "list")
                && route.tool.matches('.').count() == 1
            {
                assert!(
                    watch_route(route.path).is_some(),
                    "{} is not watchable",
                    route.tool
                );
            }
        }
        assert!(watch_route("/v1/bulb").is_some());
    }

    #[orca_macros::object(args, description = "Why a lamp is flashed.")]
    pub(super) struct LampFlashBody {
        #[arg(long)]
        pub(super) reason: String,
    }

    #[orca_macros::object(description = "One flash of a lamp.")]
    pub(super) struct LampFlash {
        pub(super) id: String,
        pub(super) reason: String,
    }

    impl SubResource for LampFlash {
        type Of = Lamp;
        type Body = LampFlashBody;
        type Output = Self;
        const REQUIRED_ROLE: &'static str = "super-admin";
        const SENSITIVE: bool = true;

        fn reason(body: &LampFlashBody) -> Option<&str> {
            Some(&body.reason)
        }

        fn post(
            key: LampKey,
            body: LampFlashBody,
            ctx: &ToolCtx,
        ) -> BoxFuture<'_, Result<Mutation<Self>>> {
            Box::pin(async move {
                if ctx.dry_run() {
                    let plan = ExecutionPlan::generic(
                        Self::TOOL.name,
                        serde_json::to_value(&body)?.into(),
                    );
                    return Ok(Mutation::Plan {
                        plan: Box::new(plan),
                    });
                }
                Ok(Mutation::Applied {
                    value: Self {
                        id: key.id,
                        reason: body.reason,
                    },
                })
            })
        }
    }

    static AUDITS: Mutex<Vec<SubResourceAudit>> = Mutex::new(Vec::new());

    fn audit(entry: SubResourceAudit) -> BoxFuture<'static, Result<()>> {
        Box::pin(async move {
            AUDITS
                .lock()
                .map_err(|e| anyhow::anyhow!("{e}"))?
                .push(entry);
            Ok(())
        })
    }

    inventory::submit! {
        SubResourceAuditStore { tool: LampFlash::TOOL.name, record: audit }
    }

    fn audits_of(reason: &str) -> Vec<SubResourceAudit> {
        AUDITS
            .lock()
            .map(|audits| {
                audits
                    .iter()
                    .filter(|a| a.reason == reason)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    fn flash(reason: &str) -> PostArgs<LampKey, LampFlashBody> {
        PostArgs {
            key: LampKey { id: "a".to_owned() },
            body: LampFlashBody {
                reason: reason.to_owned(),
            },
        }
    }

    fn as_role(role: &str, mcp: bool) -> ToolCtx {
        let mut ctx = crate::test_ctx();
        ctx.set_verified_caller(Some(contract::CallerIdentity {
            user_id: "u1".to_owned(),
            username: "u1".to_owned(),
            role: role.to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx.set_via_mcp(mcp);
        ctx
    }

    fn args(changes: Option<LampChanges>, all: bool) -> BulkPatchArgs<LampFilter, LampChanges> {
        BulkPatchArgs {
            filter: BulkFilter {
                fields: LampFilter::default(),
                all,
            },
            changes,
            plan_id: None,
            max_concurrent: None,
        }
    }

    fn changes(on: bool, fail: Option<&str>) -> LampChanges {
        LampChanges {
            on: Some(on),
            fail: fail.map(str::to_owned),
            pin: None,
        }
    }

    fn caller(user: Option<&str>) -> ToolCtx {
        let mut ctx = crate::test_ctx();
        ctx.set_caller(None);
        ctx.set_verified_caller(user.map(|user| contract::CallerIdentity {
            user_id: user.to_owned(),
            username: user.to_owned(),
            role: "admin".to_owned(),
            can_mutate: true,
            tool_domain: None,
        }));
        ctx
    }

    fn owner() -> ToolCtx {
        caller(Some("u1"))
    }

    async fn planned(request: BulkPatchArgs<LampFilter, LampChanges>) -> ExecutionPlan {
        match bulk_patch::<Lamp>(request, &owner()).await {
            Ok(Mutation::Plan { plan }) => *plan,
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    async fn applied_as(plan: &ExecutionPlan, ctx: &ToolCtx) -> Result<Mutation<BulkResult<Lamp>>> {
        let mut request = args(None, false);
        request.plan_id.clone_from(&plan.plan_id);
        bulk_patch::<Lamp>(request, ctx).await
    }

    async fn applied(plan: &ExecutionPlan) -> Result<Vec<BulkItem<Lamp>>> {
        match applied_as(plan, &owner()).await? {
            Mutation::Applied { value } => Ok(value.items),
            other @ (Mutation::Plan { .. } | Mutation::Unknown) => {
                panic!("expected applied, got {other:?}")
            }
        }
    }

    fn frozen(plan: &ExecutionPlan) -> Option<BulkPlanRecord> {
        let id = plan.plan_id.as_ref()?.as_str().to_owned();
        PLANS.lock().ok()?.iter().find(|p| p.id == id).cloned()
    }

    fn code(err: &anyhow::Error) -> Option<String> {
        err.downcast_ref::<OrcaError>()
            .and_then(|e| e.code.as_ref().map(ToString::to_string))
    }

    #[test]
    fn collections_declare_bulk_patch() {
        assert!(Lamp::declares(Method::BulkPatch));
        assert_eq!(Lamp::TOOLS.bulk_patch.name, "lamp.bulk_patch");
        assert!(
            rest_routes().any(|r| r.tool == "lamp.bulk_patch" && r.path == "/v1/lamp" && !r.item)
        );
    }

    #[tokio::test]
    async fn an_empty_filter_is_refused_without_all() {
        let err = bulk_patch::<Lamp>(args(Some(changes(false, None)), false), &owner())
            .await
            .err();
        assert_eq!(
            err.as_ref().and_then(code).as_deref(),
            Some("filter.required")
        );
    }

    #[tokio::test]
    async fn the_plan_freezes_the_matched_ids() {
        let plan = planned(args(Some(changes(false, None)), true)).await;
        assert!(plan.plan_id.is_some());
        assert!(plan.expires_at.is_some());
        let targets: Vec<_> = plan.changes.iter().map(|c| c.target.as_str()).collect();
        assert_eq!(targets, ["lamp/a", "lamp/b", "lamp/c", "lamp/d"]);
    }

    #[tokio::test]
    async fn a_bulk_plan_never_carries_secret_values() {
        let mut request = args(Some(changes(true, None)), true);
        if let Some(changes) = request.changes.as_mut() {
            changes.pin = Some("1234".to_owned());
        }
        let plan = planned(request).await;
        assert_eq!(plan.inputs, contract::JsonAny::default());
        let record = frozen(&plan).map(|p| p.changes).unwrap_or_default();
        assert!(!record.contains("1234"), "{record}");
        assert!(!record.contains("pin"), "{record}");
        assert!(record.contains("\"on\":true"), "{record}");
    }

    fn patch_matches(argv: &[&str]) -> ArgMatches {
        cli_build::<PatchTool<Lamp>>()
            .try_get_matches_from(argv)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    fn filled(argv: &[&str], stdin: &[u8]) -> Result<PatchArgs<LampKey, LampChanges>> {
        let m = patch_matches(argv);
        let parsed = crate::cli::parse_op_args::<PatchTool<Lamp>>(&m)?;
        fill_from_stdin::<PatchTool<Lamp>>(&m, parsed, &mut &stdin[..])
    }

    #[test]
    fn a_stdin_flag_fills_its_secret_field_off_argv() {
        assert!(
            cli_build::<GetTool<Lamp>>()
                .get_arguments()
                .all(|arg| arg.get_id() != "pin-stdin")
        );
        let args = filled(&["patch", "--id", "a", "--pin-stdin"], b"1234\r\n").ok();
        assert_eq!(args.and_then(|a| a.changes.pin).as_deref(), Some("1234"));
        let untouched = filled(&["patch", "--id", "a", "--pin", "9"], b"ignored").ok();
        assert_eq!(untouched.and_then(|a| a.changes.pin).as_deref(), Some("9"));
        assert!(
            filled(
                &["patch", "--id", "a", "--pin", "9", "--pin-stdin"],
                b"1234"
            )
            .is_err()
        );
        assert!(filled(&["patch", "--id", "a", "--pin-stdin"], b"\n").is_err());
    }

    #[tokio::test]
    async fn applying_runs_waves_in_order_once() {
        let plan = planned(args(Some(changes(false, None)), true)).await;
        let items = applied(&plan).await.unwrap_or_default();
        let ids: Vec<_> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c", "d"]);
        assert!(
            items
                .iter()
                .all(|i| matches!(i.result, BulkOutcome::Applied { .. }))
        );
        let again = applied(&plan).await.err();
        assert_eq!(
            again.as_ref().and_then(code).as_deref(),
            Some("plan.expired")
        );
    }

    #[tokio::test]
    async fn a_failed_wave_skips_the_waves_after_it() {
        let plan = planned(args(Some(changes(false, Some("b"))), true)).await;
        let items = applied(&plan).await.unwrap_or_default();
        assert!(matches!(items[1].result, BulkOutcome::Failed { .. }));
        assert!(matches!(items[2].result, BulkOutcome::Applied { .. }));
        assert!(matches!(
            &items[3].result,
            BulkOutcome::Skipped { caused_by, .. } if caused_by == "b"
        ));
    }

    #[tokio::test]
    async fn max_concurrent_bounds_each_wave() {
        let mut request = args(Some(changes(true, None)), true);
        request.max_concurrent = Some(1);
        let plan = planned(request).await;
        let items = applied(&plan).await.unwrap_or_default();
        assert_eq!(items.len(), 4);
        assert_eq!(PEAK.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_filter_of_false_and_empty_values_is_not_empty() {
        let mut request = args(Some(changes(false, None)), false);
        request.filter.fields = LampFilter {
            room: Some(String::new()),
            on: Some(false),
        };
        assert!(planned(request).await.plan_id.is_some());
    }

    #[tokio::test]
    async fn a_dry_run_with_a_plan_id_leaves_the_plan() {
        let plan = planned(args(Some(changes(false, None)), true)).await;
        let mut ctx = owner();
        ctx.set_dry_run(true);
        let preview = applied_as(&plan, &ctx).await;
        assert!(matches!(
            preview,
            Ok(Mutation::Plan { plan: ref p }) if p.plan_id == plan.plan_id && p.changes.len() == 4
        ));
        assert_eq!(applied(&plan).await.unwrap_or_default().len(), 4);
    }

    #[tokio::test]
    async fn a_caller_without_an_identity_is_refused() {
        let err = bulk_patch::<Lamp>(args(Some(changes(false, None)), true), &caller(None))
            .await
            .err();
        assert_eq!(
            err.as_ref().and_then(code).as_deref(),
            Some("auth.required")
        );
    }

    #[tokio::test]
    async fn another_owner_cannot_take_the_plan() {
        let plan = planned(args(Some(changes(false, None)), true)).await;
        let err = applied_as(&plan, &caller(Some("u2"))).await.err();
        assert_eq!(err.as_ref().and_then(code).as_deref(), Some("plan.expired"));
        assert_eq!(applied(&plan).await.unwrap_or_default().len(), 4);
    }

    #[tokio::test]
    async fn max_concurrent_defaults_to_and_is_capped_at_eight() {
        let defaulted = planned(args(Some(changes(false, None)), true)).await;
        assert_eq!(
            frozen(&defaulted).and_then(|p| p.max_concurrent),
            Some(MAX_CONCURRENT)
        );
        let mut request = args(Some(changes(false, None)), true);
        request.max_concurrent = Some(100);
        let capped = planned(request).await;
        assert_eq!(
            frozen(&capped).and_then(|p| p.max_concurrent),
            Some(MAX_CONCURRENT)
        );
    }

    #[tokio::test]
    async fn a_failed_chunk_stops_the_rest_of_its_wave() {
        let mut request = args(Some(changes(false, Some("a"))), true);
        request.max_concurrent = Some(1);
        let plan = planned(request).await;
        let items = applied(&plan).await.unwrap_or_default();
        assert!(matches!(items[0].result, BulkOutcome::Failed { .. }));
        assert!(items[1..].iter().all(|item| matches!(
            &item.result,
            BulkOutcome::Skipped { caused_by, .. } if caused_by == "a"
        )));
    }

    fn echo<'a>(
        _tool: &'a str,
        args: contract::JsonAny,
        _ctx: &'a ToolCtx,
    ) -> BoxFuture<'a, Result<contract::JsonAny>> {
        Box::pin(async move { Ok(args) })
    }

    static ECHO: ToolDispatcher = ToolDispatcher {
        init: || Ok(()),
        dispatch: echo,
        post_local_daemon: echo,
        tool_manifest_json: String::new,
    };

    fn get_lamp(query: &[(&str, &str)]) -> BoxFuture<'static, Result<Vec<u8>>> {
        let request = RestRequest {
            id: Some("a".to_owned()),
            query: query
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            body: br#"{"on":true}"#.to_vec(),
        };
        Box::pin(async move { rest_call::<GetTool<Lamp>>(request, &owner(), &ECHO).await })
    }

    #[tokio::test]
    async fn a_query_id_cannot_override_the_path_id() {
        let err = get_lamp(&[("id", "b")]).await.err();
        assert_eq!(
            err.as_ref().and_then(code).as_deref(),
            Some("args.conflict")
        );
    }

    #[tokio::test]
    async fn a_query_key_cannot_override_the_body() {
        let err = get_lamp(&[("on", "false")]).await.err();
        assert_eq!(
            err.as_ref().and_then(code).as_deref(),
            Some("args.conflict")
        );
    }

    fn component<'s>(
        spec: &'s JsonSchemaDoc,
        at: &str,
        schema: &JsonSchemaDoc,
    ) -> &'s JsonSchemaDoc {
        let name = component_name(schema).unwrap_or_else(|| panic!("{at}: not a $ref: {schema}"));
        let found = &spec["components"]["schemas"][name];
        assert!(found.is_object(), "{name} is not a component");
        found
    }

    fn media(op: &JsonSchemaDoc, at: &str) -> JsonSchemaDoc {
        op[at]["content"][JSON]["schema"].clone()
    }

    #[test]
    fn every_v1_operation_is_complete() {
        let spec = serde_json::to_value(openapi()).unwrap_or_default();
        assert_eq!(spec["info"]["version"], contract::API_VERSION);
        assert!(spec["servers"].as_array().is_some_and(|s| !s.is_empty()));
        for scheme in [BEARER_SCHEME, SESSION_SCHEME] {
            assert!(
                spec["components"]["securitySchemes"][scheme].is_object(),
                "{scheme}"
            );
        }
        let tags: Vec<&str> = spec["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tag| tag["name"].as_str())
            .collect();
        let mut ids = std::collections::BTreeSet::new();
        let paths = spec["paths"].as_object().expect("paths");
        assert!(!paths.is_empty());
        for (path, ops) in paths {
            for (method, op) in ops.as_object().expect("operations") {
                let at = format!("{method} {path}");
                let tag = op["tags"][0]
                    .as_str()
                    .unwrap_or_else(|| panic!("{at}: no tag"));
                assert!(tags.contains(&tag), "{at}: tag {tag} is not declared");
                let id = op["operationId"].as_str().unwrap_or_default();
                assert!(id.starts_with(&format!("{tag}_")), "{at}: operationId {id}");
                assert!(
                    ids.insert(id.to_owned()),
                    "{at}: duplicate operationId {id}"
                );
                assert_operation_documented(&spec, &at, method, op);
                let route =
                    rest_routes().find(|r| r.path == path && r.method.http().as_str() == method);
                let route = route.unwrap_or_else(|| panic!("{at}: no route"));
                if matches!(route.method, Method::List) && !route.item {
                    assert_list_parameters(&at, op, route);
                }
            }
        }
    }

    fn assert_operation_documented(
        spec: &JsonSchemaDoc,
        at: &str,
        method: &str,
        op: &JsonSchemaDoc,
    ) {
        for field in ["summary", "description"] {
            assert!(
                op[field].as_str().is_some_and(|text| !text.is_empty()),
                "{at}: no {field}"
            );
        }
        assert!(
            op["security"].as_array().is_some_and(|s| !s.is_empty()),
            "{at}: no security"
        );
        for status in ["4XX", "5XX"] {
            let error = media(&op["responses"], status);
            assert_eq!(
                component_name(&error),
                Some(ERROR_COMPONENT),
                "{at}: {status} is not the error component"
            );
        }
        component(spec, at, &media(&op["responses"], "200"));
        if op["requestBody"].is_object() {
            let body = component(spec, at, &media(op, "requestBody"));
            assert!(
                method != "patch" || body.get("required").is_none(),
                "{at}: patch body has required fields"
            );
        }
    }

    fn assert_list_parameters(at: &str, op: &JsonSchemaDoc, route: &RestRoute) {
        let params: Vec<&str> = op["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["name"].as_str())
            .collect();
        for name in ["q", "limit", "cursor"] {
            assert!(params.contains(&name), "{at}: no {name} parameter");
        }
        for param in op["parameters"].as_array().into_iter().flatten() {
            let schema = &param["schema"];
            assert!(
                ["type", "enum", "anyOf", "oneOf", "const"]
                    .iter()
                    .any(|key| schema.get(key).is_some()),
                "{at}: parameter {} has no type",
                param["name"]
            );
        }
        assert_eq!(
            op["x-orca-watch"].as_bool().unwrap_or(false),
            route.watched().is_some(),
            "{at}: x-orca-watch"
        );
    }

    #[test]
    fn every_tagged_union_carries_a_discriminator() {
        let spec = serde_json::to_value(openapi()).unwrap_or_default();
        let schemas = &spec["components"]["schemas"];
        for (name, tag) in [
            ("Mutation_for_Lamp", "kind"),
            ("BulkOutcome_for_Lamp", "kind"),
            ("Confirmation", "kind"),
        ] {
            assert_eq!(
                schemas[name]["discriminator"]["propertyName"], tag,
                "{name}"
            );
        }
        let undiscriminated = schemas
            .as_object()
            .into_iter()
            .flatten()
            .find(|(_, schema)| {
                schema["oneOf"]
                    .as_array()
                    .is_some_and(|v| tag_of(v).is_some())
            });
        assert!(undiscriminated.is_none(), "{undiscriminated:?}");
        for (name, schema) in schemas.as_object().into_iter().flatten() {
            let Some(mapping) = schema["discriminator"]["mapping"].as_object() else {
                continue;
            };
            for reference in mapping.values().filter_map(JsonSchemaDoc::as_str) {
                let target = reference.strip_prefix(COMPONENTS).unwrap_or_default();
                assert!(
                    schemas[target].is_object(),
                    "{name} maps to missing {reference}"
                );
            }
        }
    }

    #[derive(Debug, Clone, Copy)]
    pub(super) struct LampGlows;

    impl SubList for LampGlows {
        type Of = Lamp;
        type Item = u32;

        fn list(
            key: LampKey,
            page: contract::paging::PageParams,
            _ctx: &ToolCtx,
        ) -> BoxFuture<'_, Result<Page<u32>>> {
            Box::pin(async move {
                let base = u32::try_from(key.id.len())?;
                Ok(Page::from_slice((base..base + 5).collect(), &page))
            })
        }
    }

    #[tokio::test]
    async fn a_sub_list_pages_under_its_parent_item() {
        let route = rest_routes().find(|r| r.path == "/v1/lamp/{id}/glows");
        assert_eq!(route.map(|r| r.tool), Some("lamp.glows.list"));
        assert!(route.is_some_and(|r| r.item && r.method == Method::List && !r.sensitive));
        assert_eq!(from_mcp_name("lamp_glows_list"), Some("lamp.glows.list"));
        assert!(
            inventory::iter::<CliOp>
                .into_iter()
                .any(|op| op.domain == "lamp.glows" && op.verb == "list")
        );
        let args = SubListArgs {
            key: LampKey { id: "ab".into() },
            cursor: None,
            limit: Some(2),
        };
        let page = SubListTool::<LampGlows>::run(args, &owner()).await.unwrap();
        assert_eq!(page.items, [2, 3]);
        assert!(page.next_cursor.is_some());
    }

    #[orca_macros::object(args, description = "Which shade of a lamp.")]
    pub(super) struct ShadeQuery {
        #[arg(long)]
        pub(super) tint: String,
    }

    #[orca_macros::object(description = "One shade of a lamp.")]
    pub(super) struct Shade {
        pub(super) name: String,
    }

    #[derive(Debug, Clone, Copy)]
    pub(super) struct LampShade;

    impl SubGet for LampShade {
        type Of = Lamp;
        type Query = ShadeQuery;
        type Output = Shade;

        fn get(key: LampKey, query: ShadeQuery, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Shade>> {
            Box::pin(async move {
                Ok(Shade {
                    name: format!("{}-{}", key.id, query.tint),
                })
            })
        }
    }

    #[tokio::test]
    async fn a_sub_get_reads_one_sub_item_under_its_parent_item() {
        let route = rest_routes().find(|r| r.path == "/v1/lamp/{id}/shades");
        assert_eq!(route.map(|r| r.tool), Some("lamp.shades.get"));
        assert!(route.is_some_and(|r| r.item && r.method == Method::Get && !r.method.writes()));
        assert_eq!(from_mcp_name("lamp_shades_get"), Some("lamp.shades.get"));
        assert!(
            inventory::iter::<CliOp>
                .into_iter()
                .any(|op| op.domain == "lamp.shades" && op.verb == "get")
        );
        let args = SubGetArgs {
            key: LampKey { id: "ab".into() },
            query: ShadeQuery { tint: "red".into() },
        };
        let shade = SubGetTool::<LampShade>::run(args, &owner()).await.unwrap();
        assert_eq!(shade.name, "ab-red");
    }

    fn flashes_route() -> Option<&'static RestRoute> {
        rest_routes().find(|r| r.path == "/v1/lamp/{id}/flashes")
    }

    #[test]
    fn a_post_is_described_by_its_body_and_never_by_its_key() {
        let flash = schemars::schema_for!(PostArgs<LampKey, LampFlashBody>);
        assert_eq!(
            flash.get("description"),
            Some(&"Why a lamp is flashed.".into())
        );
        let bare = schemars::schema_for!(PostArgs<LampKey, Singleton>);
        assert_eq!(bare.get("description"), None);
    }

    #[test]
    fn a_sub_resource_posts_under_its_parent_item() {
        let route = flashes_route();
        assert_eq!(route.map(|r| r.tool), Some("lamp.flashes.create"));
        assert!(route.is_some_and(|r| r.item && r.method == Method::Create && r.sensitive));
        assert_eq!(
            from_mcp_name("lamp_flashes_create"),
            Some("lamp.flashes.create")
        );
        assert!(
            inventory::iter::<CliOp>
                .into_iter()
                .any(|op| op.domain == "lamp.flashes" && op.verb == "create")
        );
    }

    #[test]
    fn a_sub_resource_carries_its_role_and_sensitivity() {
        assert_eq!(
            <SubPostTool<LampFlash> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        const { assert!(<SubPostTool<LampFlash> as OrcaToolDef>::SENSITIVE) };
        const { assert!(!<GetTool<Lamp> as OrcaToolDef>::SENSITIVE) };
    }

    #[test]
    fn only_sensitive_operations_are_marked_in_the_spec() {
        let spec = serde_json::to_value(openapi()).unwrap_or_default();
        let paths = &spec["paths"];
        let flash = &paths["/v1/lamp/{id}/flashes"]["post"];
        assert_eq!(flash[SENSITIVE_EXTENSION], true);
        assert_eq!(flash["requestBody"]["required"], true);
        assert!(
            paths["/v1/lamp/{id}"]["get"]
                .get(SENSITIVE_EXTENSION)
                .is_none()
        );
    }

    #[test]
    fn every_guarded_operation_is_marked_in_the_spec() {
        let spec = serde_json::to_value(openapi()).unwrap_or_default();
        for route in rest_routes() {
            let op = &spec["paths"][route.path][route.method.http().as_str()];
            for (flag, extension) in [
                (route.needs.step_up, utils::extension::STEP_UP_EXTENSION),
                (
                    route.needs.second_factor,
                    utils::extension::SECOND_FACTOR_EXTENSION,
                ),
            ] {
                assert_eq!(
                    op.get(extension).is_some(),
                    flag,
                    "{} {}: {extension}",
                    route.method.http().as_str(),
                    route.path
                );
            }
        }
    }

    #[tokio::test]
    async fn a_sensitive_post_is_audited_with_its_key_actor_and_reason() {
        let out =
            SubPostTool::<LampFlash>::run(flash("applied"), &as_role("super-admin", false)).await;
        assert!(matches!(
            out,
            Ok(Mutation::Applied { ref value }) if value.id == "a" && value.reason == "applied"
        ));
        let audits = audits_of("applied");
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].tool, "lamp.flashes.create");
        assert_eq!(audits[0].id, "a");
        assert_eq!(audits[0].actor, "u1");
        assert_eq!(audits[0].outcome, RevealOutcome::Allowed);
    }

    #[tokio::test]
    async fn a_sensitive_post_without_a_reason_is_refused_at_its_field() {
        let err = SubPostTool::<LampFlash>::run(flash("  "), &owner())
            .await
            .err();
        let field = err
            .as_ref()
            .and_then(|e| e.downcast_ref::<OrcaError>())
            .and_then(|e| e.field.clone());
        assert_eq!(field.as_deref(), Some("reason"));
        assert!(audits_of("  ").is_empty());
    }

    #[tokio::test]
    async fn a_dry_run_plans_without_auditing_or_echoing_the_body() {
        let mut ctx = as_role("super-admin", false);
        ctx.set_dry_run(true);
        let out = SubPostTool::<LampFlash>::run(flash("planned"), &ctx).await;
        assert!(matches!(
            out,
            Ok(Mutation::Plan { ref plan }) if plan.inputs.0.get("reason").is_none()
        ));
        assert!(audits_of("planned").is_empty());
    }

    #[test]
    fn a_sensitive_post_that_reveals_nothing_admits_its_required_role() {
        assert!(admits(false, "admin", "admin"));
        assert!(admits(false, "admin", "super-admin"));
        assert!(!admits(false, "admin", "member"));
        assert!(!admits(false, "admin", ""));
        assert!(!admits(true, "admin", "admin"));
        assert!(admits(true, "admin", "super-admin"));
    }

    #[tokio::test]
    async fn every_transport_refuses_a_sensitive_post_unless_the_role_may_reveal() {
        for (reason, mcp) in [("over-mcp", true), ("local", false)] {
            let err = SubPostTool::<LampFlash>::run(flash(reason), &as_role("admin", mcp))
                .await
                .err();
            assert_eq!(
                err.as_ref().and_then(code).as_deref(),
                Some("auth.forbidden")
            );
            let refused = audits_of(reason);
            assert_eq!(refused.len(), 1);
            assert_eq!(refused[0].outcome, RevealOutcome::Denied);
            let allowed =
                SubPostTool::<LampFlash>::run(flash(reason), &as_role("super-admin", mcp)).await;
            assert!(allowed.is_ok());
            assert_eq!(audits_of(reason).len(), 2);
        }
    }

    #[tokio::test]
    async fn a_sensitive_post_without_a_caller_is_refused() {
        let err = SubPostTool::<LampFlash>::run(flash("anonymous"), &caller(None))
            .await
            .err();
        assert_eq!(
            err.as_ref().and_then(code).as_deref(),
            Some("auth.forbidden")
        );
        assert!(!audits_of("anonymous")[0].actor.is_empty());
    }

    #[test]
    fn a_failed_post_is_audited_as_an_error_unless_refused() {
        let failed = anyhow::Error::from(OrcaError::not_found("gone"));
        let refused = anyhow::Error::from(OrcaError::forbidden("no"));
        assert_eq!(reveal_outcome(None), RevealOutcome::Allowed);
        assert_eq!(reveal_outcome(Some(&failed)), RevealOutcome::Error);
        assert_eq!(reveal_outcome(Some(&refused)), RevealOutcome::Denied);
    }

    #[tokio::test]
    async fn the_path_id_is_applied_last() {
        let out = get_lamp(&[]).await.unwrap_or_default();
        let lamp: Option<Lamp> = serde_json::from_slice(&out).ok();
        assert_eq!(lamp.map(|l| l.id).as_deref(), Some("a"));
    }
}
