use std::future::Future;

use anyhow::Result;
use contract::api::{Mutation, Singleton};
use contract::paging::{Page, PageParams};
use contract::resource::{
    ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubList, SubResource,
    SubResourceDecl, Watchable,
};
use contract::{OrcaError, ToolCtx};
use serde::Serialize;
use serde::de::DeserializeOwned;
use system::remediation::{POLICY_KEY, RemediationPolicy};
use system::system_id::SystemId;
use utils::BoxFuture;

use crate::discovery::MeshIdentity;
use crate::{
    CallOrigin, MeshCreateAction, MeshCreateArgs, MeshCreateOutput, MeshInstance, MeshPeerDto,
    MeshTierAction, MeshTierArgs, MeshUpdateAction, MeshUpdateArgs, MeshUpdateOutput,
    PromotionGrant, SystemFilter, SystemSortKey,
};

#[orca::object(args, no_default, description = "Address a system by its id.")]
pub struct SystemKey {
    #[arg(long)]
    pub id: SystemId,
}

#[orca::object(
    args,
    copy,
    default,
    description = "How a system leaves: on a delete of this system's own id, what else it wipes."
)]
pub struct SystemRemoval {
    #[arg(long, value_enum)]
    #[orca(
        optional,
        description = "`secrets` also wipes the secrets; `all` also wipes every plugin and credential table."
    )]
    pub wipe: Option<crate::cli::LeaveWipe>,
}

#[orca::object(
    args,
    copy,
    eq,
    default,
    rename_all = "lowercase",
    description = "Whether a system holds mesh trust: a `secure` member signs grants and rotates the mesh CA."
)]
pub enum SystemTier {
    Secure,
    #[default]
    Insecure,
}

#[orca::object(
    eq,
    args,
    default,
    description = "The system fields to set; every omitted field is left as it is."
)]
pub struct SystemChanges {
    #[arg(long)]
    #[orca(
        optional,
        role = "super-admin",
        description = "`secure` promotes the system with a mesh-CA-signed grant; `insecure` demotes it. Runs on a secure member."
    )]
    pub tier: Option<SystemTier>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Whether this system's repairs ask first (`notify`, the default) or run on their own (`auto_fix`, `auto_fix_notify`)."
    )]
    pub remediation: Option<RemediationPolicy>,
    #[arg(long, value_parser = contract::api::parse_json::<crate::power::policy::PowerConfig>)]
    #[orca(
        optional,
        description = "This system's power policy: idle sleep and wake-on-LAN. It layers over the mesh-wide policy."
    )]
    pub power: Option<crate::power::policy::PowerConfig>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Whether this system advertises a mesh id and fingerprint over mDNS. Off unless set; applies on restart."
    )]
    pub mdns: Option<bool>,
    #[arg(long, value_delimiter = ',')]
    #[orca(
        optional,
        description = "The ids of the routes the mesh port binds, from `transport.dialable_routes`, e.g. `tailscale_v4:100.64.0.9`."
    )]
    pub mesh_routes: Option<Vec<String>>,
    #[arg(long)]
    #[orca(
        optional,
        role = "super-admin",
        description = "Mesh-wide lifetime of node certificates in hours, 1 to 48 (default 12). Signed by a CA holder and replicated, so it runs on a secure member."
    )]
    pub leaf_lifetime_hours: Option<u32>,
    #[arg(long)]
    #[orca(
        optional,
        role = "super-admin",
        description = "Mesh-wide days a system may stay offline and still re-enrol on its own, 1 to 365 (default 90). Runs on a secure member."
    )]
    pub max_offline_days: Option<u16>,
}

#[orca::object(
    args,
    no_default,
    description = "Join this system to a mesh with a join token."
)]
pub struct SystemJoin {
    #[arg(long)]
    #[orca(description = "The inviter to dial: host or `host:port`.")]
    pub addr: String,
    #[arg(long)]
    #[orca(description = "A single-use token from the inviter's `systems/{id}/join_token`.")]
    pub token: String,
    #[arg(long)]
    #[orca(optional)]
    pub port: Option<u16>,
}

#[orca::object(
    args,
    no_default,
    description = "Complete an out-of-band offer by its code."
)]
pub struct AcceptBody {
    #[arg(long)]
    #[orca(description = "The 6-character pairing code printed on the inviter.")]
    pub code: String,
}

#[orca::object(args, no_default, description = "Rejoin a mesh through a CA holder.")]
pub struct RejoinBody {
    #[arg(long)]
    #[orca(description = "The CA holder that issued `token`.")]
    pub addr: String,
    #[arg(long)]
    pub token: String,
}

#[orca::object(
    args,
    default,
    description = "Clear stuck outbound offers to a joiner."
)]
pub struct CancelOfferBody {
    #[arg(long)]
    #[orca(
        optional,
        description = "The joiner's address; the id picks one when several share it."
    )]
    pub addr: Option<String>,
}

#[orca::object(
    args,
    default,
    description = "Accept a mesh-CA-signed promotion grant."
)]
pub struct GrantBody {
    #[arg(skip)]
    #[orca(optional)]
    pub grant: Option<PromotionGrant>,
}

fn store_remediation(policy: RemediationPolicy) -> Result<()> {
    settings::set(POLICY_KEY, policy.as_str())?;
    crate::roster_facts::refresh();
    Ok(())
}

pub(crate) fn is_local(id: &SystemId) -> bool {
    id.as_str() == system::host_identity::machine_id()
}

async fn patched(
    key: &SystemKey,
    args: utils::json::JsonRpcValue,
    summary: String,
    ctx: &ToolCtx,
    change: impl Future<Output = Result<()>>,
) -> Result<Mutation<MeshInstance>> {
    let tool = MeshInstance::TOOLS.patch.name;
    if !is_local(&key.id) {
        return forward(&key.id, tool, args, ctx).await;
    }
    applied(tool, &key.id, summary, ctx, async {
        change.await?;
        system(key.id.as_str(), ctx).await
    })
    .await
}

fn store_transport(conn: &rusqlite::Connection, transport: &SystemChanges) -> Result<()> {
    if let Some(on) = transport.mdns {
        crate::mdns::set_enabled(on)?;
    }
    if let Some(ids) = &transport.mesh_routes {
        crate::mesh_listener::set_marked_mesh_routes(conn, ids)?;
    }
    Ok(())
}

pub(crate) async fn applied<T>(
    tool: &str,
    id: &SystemId,
    summary: String,
    ctx: &ToolCtx,
    run: impl Future<Output = Result<T>>,
) -> Result<Mutation<T>> {
    if ctx.dry_run() {
        return Ok(Mutation::planned(
            tool,
            MeshInstance::NAME,
            id.as_str(),
            summary,
            "create",
        ));
    }
    Ok(Mutation::Applied { value: run.await? })
}

pub(crate) async fn on_system<S: SubResourceDecl, T: DeserializeOwned>(
    key: SystemKey,
    body: impl Serialize,
    summary: String,
    ctx: &ToolCtx,
    run: impl Future<Output = Result<T>>,
) -> Result<Mutation<T>> {
    if is_local(&key.id) {
        return applied(S::TOOL.name, &key.id, summary, ctx, run).await;
    }
    forward(&key.id, S::TOOL.name, serde_json::to_value(body)?, ctx).await
}

pub(crate) async fn forward<T: DeserializeOwned>(
    id: &SystemId,
    tool: &str,
    args: utils::json::JsonRpcValue,
    ctx: &ToolCtx,
) -> Result<T> {
    let args = forwarded_args(id, args, ctx);
    let reply = crate::exec::exec(id.as_str(), tool, args, CallOrigin::of(ctx), None).await?;
    let result = if ctx.dry_run() {
        orca::tool_registry::require_dry_run_marked(tool, reply.result)?
    } else {
        reply.result
    };
    Ok(serde_json::from_value(result)?)
}

fn forwarded_args(
    id: &SystemId,
    mut args: utils::json::JsonRpcValue,
    ctx: &ToolCtx,
) -> utils::json::JsonRpcValue {
    if let Some(fields) = args.as_object_mut() {
        fields.insert("id".to_owned(), id.as_str().into());
        if ctx.dry_run() {
            fields.insert(contract::plan::DRY_RUN_FIELD.to_owned(), true.into());
        }
    }
    args
}

fn update(action: MeshUpdateAction, id: Option<SystemId>) -> MeshUpdateArgs {
    MeshUpdateArgs {
        action,
        id,
        ..MeshUpdateArgs::default()
    }
}

fn find(members: Vec<MeshInstance>, id: &str) -> Result<MeshInstance> {
    members.into_iter().find(|m| m.id == id).ok_or_else(|| {
        OrcaError::not_found(format!("no system has the id `{id}`"))
            .with_code("systems.not_found")
            .into()
    })
}

async fn system(id: &str, ctx: &ToolCtx) -> Result<MeshInstance> {
    find(crate::visible_systems(ctx, true).await?.members, id)
}

impl Watchable for MeshInstance {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(&["mesh_peers"])
    }
}

impl ResourceStore<Self> for MeshInstance {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((crate::systems_roster(ctx).await?.members, Vec::new())) })
    }
}

impl SystemChanges {
    fn one_by_one(self) -> Vec<Self> {
        [
            Self {
                remediation: self.remediation,
                ..Self::default()
            },
            Self {
                mdns: self.mdns,
                mesh_routes: self.mesh_routes,
                ..Self::default()
            },
            Self {
                leaf_lifetime_hours: self.leaf_lifetime_hours,
                ..Self::default()
            },
            Self {
                max_offline_days: self.max_offline_days,
                ..Self::default()
            },
            Self {
                power: self.power,
                ..Self::default()
            },
            Self {
                tier: self.tier,
                ..Self::default()
            },
        ]
        .into_iter()
        .filter(|change| *change != Self::default())
        .collect()
    }
}

fn both(earlier: Mutation<MeshInstance>, later: Mutation<MeshInstance>) -> Mutation<MeshInstance> {
    match (earlier, later) {
        (Mutation::Plan { mut plan }, Mutation::Plan { plan: later }) => {
            plan.summary = format!("{}; {}", plan.summary, later.summary);
            Mutation::Plan { plan }
        }
        (_, later) => later,
    }
}

async fn patch_one(
    key: &SystemKey,
    changes: SystemChanges,
    ctx: &ToolCtx,
) -> Result<Mutation<MeshInstance>> {
    if let Some(policy) = changes.remediation {
        let summary = format!("system `{}` repairs would follow {policy:?}", key.id);
        let args = serde_json::json!({ "remediation": policy });
        return patched(key, args, summary, ctx, async { store_remediation(policy) }).await;
    }
    if changes.mdns.is_some() || changes.mesh_routes.is_some() {
        let transport = SystemChanges {
            mdns: changes.mdns,
            mesh_routes: changes.mesh_routes,
            ..SystemChanges::default()
        };
        let summary = format!("system `{}` would change its mesh transport", key.id);
        let args = serde_json::to_value(&transport)?;
        return patched(key, args, summary, ctx, async {
            db::pool::with_pooled_or_open(|conn| store_transport(conn, &transport))?;
            crate::mesh_listener::routes_changed();
            Ok(())
        })
        .await;
    }
    if let Some(hours) = changes.leaf_lifetime_hours {
        let summary = format!("mesh certificates would live {hours} hours");
        let args = serde_json::json!({ "leaf_lifetime_hours": hours });
        return patched(key, args, summary, ctx, async {
            crate::cert_rotation::set_leaf_lifetime(hours)
        })
        .await;
    }
    if let Some(days) = changes.max_offline_days {
        let summary = format!("systems offline over {days} days would need a join token");
        let args = serde_json::json!({ "max_offline_days": days });
        return patched(key, args, summary, ctx, async {
            crate::cert_rotation::set_max_offline(days)
        })
        .await;
    }
    if let Some(power) = changes.power {
        let summary = format!("system `{}` would follow a new power policy", key.id);
        return applied(
            MeshInstance::TOOLS.patch.name,
            &key.id,
            summary,
            ctx,
            async {
                crate::power::policy::set(&key.id, &power, ctx)?;
                system(key.id.as_str(), ctx).await
            },
        )
        .await;
    }
    let Some(tier) = changes.tier else {
        return Ok(Mutation::unchanged(
            MeshInstance::TOOLS.patch.name,
            system(key.id.as_str(), ctx).await?,
            ctx,
        ));
    };
    let summary = format!("system `{}` would become {tier:?}", key.id);
    applied(
        MeshInstance::TOOLS.patch.name,
        &key.id,
        summary,
        ctx,
        async {
            let action = match tier {
                SystemTier::Secure => MeshTierAction::Promote,
                SystemTier::Insecure => MeshTierAction::Demote,
            };
            let id = (tier == SystemTier::Secure || !is_local(&key.id)).then(|| key.id.clone());
            crate::mesh_tier_update(MeshTierArgs { action, id }, ctx).await?;
            system(key.id.as_str(), ctx).await
        },
    )
    .await
}

impl Resource for MeshInstance {
    type Item = Self;
    type Filter = SystemFilter;
    type SortKey = SystemSortKey;
    type Store = Self;
    type Key = SystemKey;
    type Draft = SystemJoin;
    type Changes = SystemChanges;
    const DELETE_ROLE: &'static str = "super-admin";

    fn patch_role(changes: &SystemChanges) -> &'static str {
        changes.required_role().unwrap_or(Self::WRITE_ROLE)
    }

    fn get(key: SystemKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { system(key.id.as_str(), ctx).await })
    }

    fn create(draft: SystemJoin, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let local: SystemId = system::host_identity::machine_id().parse()?;
            let summary = format!("this system would join the mesh through `{}`", draft.addr);
            applied(Self::TOOLS.create.name, &local, summary, ctx, async {
                crate::mesh_create(
                    MeshCreateArgs {
                        action: MeshCreateAction::Join,
                        addr: Some(draft.addr),
                        port: draft.port,
                        token: Some(draft.token),
                        ..MeshCreateArgs::default()
                    },
                    ctx,
                )
                .await?;
                system(local.as_str(), ctx).await
            })
            .await
        })
    }

    fn delete_with(
        key: SystemKey,
        removal: SystemRemoval,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = system(key.id.as_str(), ctx).await?;
            let summary = if is_local(&key.id) {
                "this system would leave the mesh".to_owned()
            } else {
                format!("`{}` would be removed from the mesh", current.label)
            };
            applied(
                Self::TOOLS.delete.name,
                &key.id,
                summary,
                ctx,
                Box::pin(async {
                    crate::cert_rotation::revoke_system(key.id.as_str(), ctx).await?;
                    if is_local(&key.id) {
                        crate::cli::cmd_mesh_leave(removal.wipe.unwrap_or_default()).await?;
                    } else {
                        crate::exec::leave_peer(key.id.as_str()).await?;
                    }
                    Ok(current)
                }),
            )
            .await
        })
    }

    fn patch(
        key: SystemKey,
        changes: SystemChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let mut done = None;
            for change in changes.one_by_one() {
                let next = patch_one(&key, change, ctx).await?;
                done = Some(match done {
                    Some(earlier) => both(earlier, next),
                    None => next,
                });
            }
            match done {
                Some(done) => Ok(done),
                None => Ok(Mutation::unchanged(
                    Self::TOOLS.patch.name,
                    system(key.id.as_str(), ctx).await?,
                    ctx,
                )),
            }
        })
    }
}

#[orca::object(
    description = "A mesh founded on this system: its id, and this system as the first secure member."
)]
pub struct MeshFounding {
    pub mesh_id: String,
    pub founder: String,
    pub hostname: String,
}

#[derive(Debug, Clone, Copy)]
pub struct MeshInit;

impl SubResource for MeshInit {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = MeshFounding;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: SystemKey,
        body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshFounding>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would found a mesh and hold its CA", key.id);
            on_system::<Self, _>(key, &body, summary, ctx, async { found() }).await
        })
    }
}

pub fn found() -> Result<MeshFounding> {
    let pki = crate::pki_dir();
    let founder = system::host_identity::machine_id().to_owned();
    pki::init_mesh_ca(&pki, &founder)?;
    pki::load_or_init_bootstrap_cert(&pki)?;
    let mesh_id = utils::id::new();
    db::pool::with_pooled_or_open(|conn| {
        db::mesh::set_secure(conn, true)?;
        db::mesh::set_mesh_id(conn, &mesh_id)
    })?;
    crate::discovery::membership_changed(&pki)?;
    Ok(MeshFounding {
        mesh_id,
        founder,
        hostname: system::host_identity::hostname().to_owned(),
    })
}

async fn listed_here<T: DeserializeOwned, E: Into<anyhow::Error>>(
    key: SystemKey,
    tool: &str,
    page: PageParams,
    ctx: &ToolCtx,
    local: fn() -> std::result::Result<Vec<T>, E>,
) -> Result<Page<T>> {
    if !is_local(&key.id) {
        let args = serde_json::json!({ "limit": page.limit, "cursor": page.cursor });
        return forward(&key.id, tool, args, ctx).await;
    }
    Ok(Page::from_slice(local().map_err(Into::into)?, &page))
}

impl SubList for crate::MeshDiscoveryRowDto {
    type Of = MeshInstance;
    type Item = Self;
    const READ_ROLE: &'static str = MeshInstance::READ_ROLE;

    fn list(key: SystemKey, page: PageParams, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(listed_here(
            key,
            Self::TOOL.name,
            page,
            ctx,
            crate::exec::discover,
        ))
    }
}

impl SubList for crate::MeshPendingOfferDto {
    type Of = MeshInstance;
    type Item = Self;
    const READ_ROLE: &'static str = MeshInstance::READ_ROLE;

    fn list(key: SystemKey, page: PageParams, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(listed_here(
            key,
            Self::TOOL.name,
            page,
            ctx,
            crate::exec::pending,
        ))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Forget;

impl SubResource for Forget {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = crate::MeshForgetOutput;

    fn post(
        key: SystemKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<crate::MeshForgetOutput>>> {
        Box::pin(async move {
            let summary = format!("`{}` would be forgotten on every member", key.id);
            let id = key.id.to_string();
            applied(Self::TOOL.name, &key.id, summary, ctx, async move {
                crate::cert_rotation::revoke_system(&id, ctx).await?;
                crate::exec::forget(&id).await
            })
            .await
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Rotate the mesh CA on a secure member. The old CA stays trusted for the overlap while every member renews onto the new one."
)]
pub struct RotateCaBody {
    #[arg(long)]
    #[orca(description = "Why the CA is rotated; kept in the audit log.")]
    pub reason: String,
    #[arg(long)]
    #[orca(
        optional,
        description = "Days the old CA stays trusted, 1 to 90 (default 30)."
    )]
    pub overlap_days: Option<u8>,
}

const DEFAULT_CA_OVERLAP_DAYS: u8 = 30;

#[derive(Debug, Clone, Copy)]
pub struct RotateCa;

impl SubResource for RotateCa {
    type Of = MeshInstance;
    type Body = RotateCaBody;
    type Output = MeshInstance;
    const REQUIRED_ROLE: &'static str = "super-admin";
    const SENSITIVE: bool = true;

    fn reason(body: &RotateCaBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: SystemKey,
        body: RotateCaBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshInstance>>> {
        Box::pin(async move {
            let summary = format!("the mesh CA would be rotated on `{}`", key.id);
            let overlap = i64::from(body.overlap_days.unwrap_or(DEFAULT_CA_OVERLAP_DAYS));
            let id = key.id.clone();
            Box::pin(on_system::<Self, _>(key, &body, summary, ctx, async move {
                crate::cli::rotate_mesh_ca(overlap).await?;
                system(id.as_str(), ctx).await
            }))
            .await
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Replace this system's identity key; every member re-pins it before the old key is dropped."
)]
pub struct RotateIdentityBody {
    #[arg(long)]
    #[orca(description = "Why the identity key is rotated; kept in the audit log.")]
    pub reason: String,
}

#[derive(Debug, Clone, Copy)]
pub struct RotateIdentity;

impl SubResource for RotateIdentity {
    type Of = MeshInstance;
    type Body = RotateIdentityBody;
    type Output = MeshInstance;
    const REQUIRED_ROLE: &'static str = "super-admin";
    const SENSITIVE: bool = true;

    fn reason(body: &RotateIdentityBody) -> Option<&str> {
        Some(&body.reason)
    }

    fn post(
        key: SystemKey,
        body: RotateIdentityBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshInstance>>> {
        Box::pin(async move {
            let summary = format!("the identity key of `{}` would be rotated", key.id);
            let id = key.id.clone();
            Box::pin(on_system::<Self, _>(key, &body, summary, ctx, async move {
                crate::re_enroll::rotate_identity(ctx).await?;
                system(id.as_str(), ctx).await
            }))
            .await
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Move the identity pin of `subject` to a new key; only `subject` itself may call it."
)]
pub struct RepinBody {
    #[arg(long)]
    pub subject: SystemId,
    #[arg(long)]
    pub identity_fp: String,
}

pub(crate) const REPIN_TOOL: &str = <Repin as SubResourceDecl>::TOOL.name;

#[derive(Debug, Clone, Copy)]
pub struct Repin;

impl SubResource for Repin {
    type Of = MeshInstance;
    type Body = RepinBody;
    type Output = MeshInstance;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: SystemKey,
        body: RepinBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshInstance>>> {
        Box::pin(async move {
            let summary = format!("`{}` would re-pin `{}`", key.id, body.subject);
            let id = key.id.clone();
            let (subject, fp) = (body.subject.clone(), body.identity_fp.clone());
            on_system::<Self, _>(key, &body, summary, ctx, async move {
                crate::re_enroll::repin(ctx, subject.as_str(), &fp)?;
                system(id.as_str(), ctx).await
            })
            .await
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Revoke every mesh certificate issued to `subject`; runs on a CA holder."
)]
pub struct RevokeBody {
    #[arg(long)]
    pub subject: SystemId,
}

pub(crate) const REVOKE_TOOL: &str = <Revoke as SubResourceDecl>::TOOL.name;

#[derive(Debug, Clone, Copy)]
pub struct Revoke;

impl SubResource for Revoke {
    type Of = MeshInstance;
    type Body = RevokeBody;
    type Output = MeshInstance;
    const REQUIRED_ROLE: &'static str = "super-admin";

    fn post(
        key: SystemKey,
        body: RevokeBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshInstance>>> {
        Box::pin(async move {
            let summary = format!("`{}` would be revoked by `{}`", body.subject, key.id);
            let (id, subject) = (key.id.clone(), body.subject.clone());
            on_system::<Self, _>(key, &body, summary, ctx, async move {
                crate::cert_rotation::revoke_here(subject.as_str())?;
                system(id.as_str(), ctx).await
            })
            .await
        })
    }
}

#[orca::object(
    args,
    no_default,
    description = "Restart a service this system's init system manages."
)]
pub struct RestartBody {
    #[arg(long)]
    #[orca(description = "The service as the init system spells it, e.g. `act_runner`.")]
    pub service: String,
}

#[orca::object(description = "What a service restart ran and whether it worked.")]
pub struct ServiceRestart {
    pub service: String,
    #[orca(description = "The service manager that ran it.")]
    pub init: String,
    #[orca(description = "The commands run, in order.")]
    pub steps: Vec<String>,
    pub restarted: bool,
    #[orca(optional, description = "Why not, when `restarted` is false.")]
    pub error: Option<String>,
}

fn restart_here(service: &str) -> Result<ServiceRestart> {
    let service = service.trim();
    anyhow::ensure!(!service.is_empty(), "a service name is required");
    let init = system::supervisor::detect_init();
    let plan = system::supervisor::restart_plan(init, service);
    anyhow::ensure!(!plan.is_empty(), "cannot restart services under {init:?}");
    let mut steps = Vec::with_capacity(plan.len());
    let mut error = None;
    for (i, argv) in plan.iter().enumerate() {
        steps.push(argv.join(" "));
        if let Some(e) = system::supervisor::run_step(argv)
            && i + 1 == plan.len()
        {
            error = Some(e);
        }
    }
    Ok(ServiceRestart {
        service: service.to_owned(),
        init: format!("{init:?}"),
        steps,
        restarted: error.is_none(),
        error,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct Restart;

impl SubResource for Restart {
    type Of = MeshInstance;
    type Body = RestartBody;
    type Output = ServiceRestart;

    fn post(
        key: SystemKey,
        body: RestartBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<ServiceRestart>>> {
        Box::pin(async move {
            let summary = format!("`{}` would be restarted on {}", body.service, key.id);
            let service = body.service.clone();
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                async move { restart_here(&service) },
            )
            .await
        })
    }
}

#[orca::object(
    aliases = camel,
    verbatim,
    description = "A joined member as the answering system holds it. The answering system's own row carries its `mesh` identity."
)]
pub struct MeshRosterEntry {
    #[orca(flatten)]
    pub peer: MeshPeerDto,
    #[orca(optional)]
    pub mesh: Option<MeshIdentity>,
}

impl SubList for MeshRosterEntry {
    type Of = MeshInstance;
    type Item = Self;
    const READ_ROLE: &'static str = "any";

    fn list(key: SystemKey, page: PageParams, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            if !is_local(&key.id) {
                let args = serde_json::json!({ "limit": page.limit, "cursor": page.cursor });
                return forward(&key.id, Self::TOOL.name, args, ctx).await;
            }
            let roster = crate::exec::list_lite().await?;
            let mesh = crate::discovery::own_mesh();
            let mut entries: Vec<Self> = crate::with_trust_wire(roster.rows, roster.legacy)
                .into_iter()
                .map(|peer| Self {
                    mesh: peer.local.then(|| mesh.clone()).flatten(),
                    peer,
                })
                .collect();
            entries.sort_by(|a, b| a.peer.peer_id.cmp(&b.peer.peer_id));
            Ok(Page::from_slice(entries, &page))
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Accept;

impl SubResource for Accept {
    type Of = MeshInstance;
    type Body = AcceptBody;
    type Output = MeshCreateOutput;

    fn post(
        key: SystemKey,
        body: AcceptBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshCreateOutput>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would accept the offer", key.id);
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                Box::pin(crate::mesh_create(
                    MeshCreateArgs {
                        action: MeshCreateAction::Accept,
                        code: Some(body.code.clone()),
                        ..MeshCreateArgs::default()
                    },
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct JoinToken;

impl SubResource for JoinToken {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would issue a join token", key.id);
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    update(MeshUpdateAction::JoinToken, None),
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Rejoin;

impl SubResource for Rejoin {
    type Of = MeshInstance;
    type Body = RejoinBody;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        body: RejoinBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would rejoin the mesh", key.id);
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    MeshUpdateArgs {
                        addr: Some(body.addr.clone()),
                        token: Some(body.token.clone()),
                        ..update(MeshUpdateAction::Rejoin, None)
                    },
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Recover;

impl SubResource for Recover {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("the departed flag of `{}` would be cleared", key.id);
            applied(
                Self::TOOL.name,
                &key.id,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    update(MeshUpdateAction::Recover, Some(key.id.clone())),
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Unpin;

impl SubResource for Unpin {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        _body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("the identity pin of `{}` would be dropped", key.id);
            applied(
                Self::TOOL.name,
                &key.id,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    update(MeshUpdateAction::Unpin, Some(key.id.clone())),
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CancelOffer;

impl SubResource for CancelOffer {
    type Of = MeshInstance;
    type Body = CancelOfferBody;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        body: CancelOfferBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("outbound offers to `{}` would be cleared", key.id);
            applied(
                Self::TOOL.name,
                &key.id,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    MeshUpdateArgs {
                        addr: body.addr,
                        ..update(MeshUpdateAction::CancelOffer, Some(key.id.clone()))
                    },
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Grant;

impl SubResource for Grant {
    type Of = MeshInstance;
    type Body = GrantBody;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        body: GrantBody,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would accept the promotion grant", key.id);
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    MeshUpdateArgs {
                        secure: Some(true),
                        grant: body.grant.clone(),
                        ..update(MeshUpdateAction::Settings, None)
                    },
                    ctx,
                )),
            )
            .await
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RequireBound;

impl SubResource for RequireBound {
    type Of = MeshInstance;
    type Body = Singleton;
    type Output = MeshUpdateOutput;

    fn post(
        key: SystemKey,
        body: Singleton,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshUpdateOutput>>> {
        Box::pin(async move {
            let summary = format!("system `{}` would require identity-bound certs", key.id);
            on_system::<Self, _>(
                key,
                &body,
                summary,
                ctx,
                Box::pin(crate::mesh_update(
                    update(MeshUpdateAction::RequireBound, None),
                    ctx,
                )),
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use contract::OrcaToolDef;
    use orca::tool_registry::resource::{DeleteTool, SubListTool, SubPostTool};

    fn local_key() -> SystemKey {
        let dir = tempfile::tempdir().unwrap();
        drop(system::host_identity::init(dir.path()));
        SystemKey {
            id: system::host_identity::machine_id().parse().unwrap(),
        }
    }

    fn ctx() -> ToolCtx {
        ToolCtx::new(std::sync::Arc::new(contract::config::Config::under(
            std::path::Path::new("/tmp"),
        )))
    }

    #[test]
    fn a_dry_run_stays_a_dry_run_on_another_system() {
        let id: SystemId = local_key().id;
        let args = || serde_json::json!({ "mdns": true });
        let mut dry = ctx();
        dry.set_dry_run(true);
        assert_eq!(forwarded_args(&id, args(), &dry)["dryRun"], true);
        assert!(forwarded_args(&id, args(), &ctx()).get("dryRun").is_none());
    }

    #[test]
    fn a_patch_makes_every_change_it_names() {
        let changes = SystemChanges {
            mdns: Some(true),
            tier: Some(SystemTier::Secure),
            ..SystemChanges::default()
        };
        let each = changes.one_by_one();
        assert_eq!(each.len(), 2);
        assert_eq!((each[0].mdns, each[1].mdns), (Some(true), None));
        assert!(SystemChanges::default().one_by_one().is_empty());
    }

    #[test]
    fn founding_and_leaving_a_mesh_need_super_admin() {
        assert_eq!(
            <SubPostTool<MeshInit> as OrcaToolDef>::REQUIRED_ROLE,
            "super-admin"
        );
        assert_eq!(MeshInstance::DELETE_ROLE, "super-admin");
    }

    #[test]
    fn only_a_delete_takes_a_wipe() {
        fn flags<A: clap::Args>() -> Vec<String> {
            A::augment_args(clap::Command::new("t"))
                .get_arguments()
                .map(|a| a.get_id().to_string())
                .collect()
        }
        assert!(!flags::<SystemKey>().contains(&"wipe".to_owned()));
        assert!(
            flags::<<DeleteTool<MeshInstance> as OrcaToolDef>::Args>().contains(&"wipe".to_owned())
        );
    }

    #[test]
    fn discovered_and_offers_are_as_visible_as_the_list() {
        assert_eq!(
            <SubListTool<crate::MeshDiscoveryRowDto> as OrcaToolDef>::REQUIRED_ROLE,
            MeshInstance::READ_ROLE
        );
        assert_eq!(
            <SubListTool<crate::MeshPendingOfferDto> as OrcaToolDef>::REQUIRED_ROLE,
            MeshInstance::READ_ROLE
        );
    }

    #[tokio::test]
    async fn discovered_pages_the_candidates_this_system_saw() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let key = local_key();
            let page = PageParams::default();
            let empty = crate::MeshDiscoveryRowDto::list(key.clone(), page.clone(), &ctx())
                .await
                .unwrap();
            assert!(empty.items.is_empty());
            db::pool::with_pooled_or_open(|conn| {
                db::mesh::upsert_discovery(
                    conn,
                    db::mesh::DiscoveredPeer {
                        pubkey_fp: "fp-1",
                        peer_id: None,
                        hostname: "host-x",
                        addr: "10.0.0.7",
                        port: 12002,
                        state: "unclaimed",
                        can_invite: true,
                    },
                )
            })
            .unwrap();
            let found = crate::MeshDiscoveryRowDto::list(key, page, &ctx())
                .await
                .unwrap();
            assert_eq!(found.items.len(), 1);
            assert_eq!(found.items[0].hostname, "host-x");
        })
        .await;
    }

    #[tokio::test]
    async fn offers_pages_the_inbound_offers_awaiting_accept() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        db::with_db_path(tmp.path().to_path_buf(), async move {
            let key = local_key();
            db::pool::with_pooled_or_open(|conn| {
                db::mesh::insert_pending_offer(
                    conn,
                    db::mesh::NewPendingOffer {
                        offer_id: "offer-in",
                        direction: "in",
                        peer_pubkey_fp: "fp-in",
                        peer_hostname: "host-in",
                        peer_addr: "10.0.0.8",
                        peer_port: 12002,
                        code_hash: "hash-in",
                        mesh_ca_cert_pem: None,
                        inviter_peer_id: Some("inviter-1"),
                        mesh_id: Some("mesh-1"),
                        ttl_secs: 3600,
                        code_plain: None,
                        candidate_addrs: &[],
                    },
                )
            })
            .unwrap();
            let offers = crate::MeshPendingOfferDto::list(key, PageParams::default(), &ctx())
                .await
                .unwrap();
            assert_eq!(offers.items.len(), 1);
            assert_eq!(offers.items[0].offer_id, "offer-in");
        })
        .await;
    }
}
