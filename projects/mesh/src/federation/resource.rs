use anyhow::Result;
use contract::api::Mutation;
use contract::paging::{Page, PageParams};
use contract::resource::{
    ChangeFeed, Listed, Resource, ResourceDecl, ResourceStore, SubList, SubResource,
    SubResourceDecl, Watchable,
};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;
use utils::time::Timestamp;

use super::invite::{self, FederationHandshake, ISSUED};
use super::link::{Link, LinkState};
use super::scope::{DEFAULT_SCOPES, GrantScope, parse_scope};
use super::wire::{self, FederationFrame};
use super::{registry, rows};

#[orca::object(
    copy,
    eq,
    default,
    rename_all = "snake_case",
    description = "Whether a linked mesh answers over its federation routes."
)]
pub enum LinkHealth {
    Ok,
    #[default]
    Pending,
    Down,
}

#[orca::object(
    aliases = camel,
    description = "This mesh or a mesh linked to it. Each keeps its own CA, roster, raft group and admins; a link only carries scoped, signed grants each way.",
    filter(name = MeshFilterArgs, description = "Which meshes a list returns."),
    sort(name = MeshSortKey, description = "What a mesh list is ordered by."),
    resource = "meshes",
    view(group = Access, order = 6, columns = ["name", "state", "health"]),
    verbs(list, get, create(step_up), patch(step_up), delete(step_up), watch),
    sublist(grants = GrantView),
    sub(invite = MeshInvite),
    step_up(invite),
)]
pub struct MeshView {
    #[orca(search)]
    pub id: String,
    #[orca(sort(default, ci), search)]
    pub name: String,
    #[orca(filter)]
    pub state: LinkState,
    pub health: LinkHealth,
    #[orca(optional)]
    pub link_id: Option<String>,
    pub ca_fp: String,
    #[orca(description = "What the other mesh may do here.")]
    pub granted: Vec<GrantScope>,
    #[orca(description = "What this mesh may do on the other mesh.")]
    pub received: Vec<GrantScope>,
}

#[orca::object(args, no_default, description = "Address a mesh by its id.")]
pub struct MeshKey {
    #[arg(long)]
    pub id: String,
}

#[orca::object(
    args,
    no_default,
    description = "Link to another mesh with its invite token."
)]
pub struct MeshLinkDraft {
    #[arg(long)]
    #[orca(description = "A one-time token from the other mesh's `meshes/{id}/invite`.")]
    pub token: String,
}

#[orca::object(
    args,
    default,
    description = "Approve a link, or change the scopes granted to the other mesh."
)]
pub struct MeshLinkChanges {
    #[arg(long)]
    #[orca(
        optional,
        description = "`true` approves the link and signs this mesh's grant; read-only scopes when `granted` is absent."
    )]
    pub approve: Option<bool>,
    #[arg(long = "scope", value_parser = parse_scope, action = clap::ArgAction::Append)]
    #[orca(
        optional,
        description = "Repeatable `verb:resource`, e.g. `read:workloads`."
    )]
    pub granted: Option<Vec<GrantScope>>,
}

#[orca::object(
    args,
    default,
    description = "Routes the other mesh dials to reach this mesh's federation endpoint."
)]
pub struct InviteArgs {
    #[arg(long = "route", action = clap::ArgAction::Append)]
    #[orca(default)]
    pub routes: Vec<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "The other mesh's CA fingerprint, from its `meshes` link code. The invite opens only to that CA."
    )]
    pub expected_ca_fp: Option<String>,
    #[arg(long)]
    #[orca(
        optional,
        description = "Revoke the unredeemed invite with this nonce instead of making one."
    )]
    pub revoke: Option<String>,
}

#[orca::object(description = "A one-time link invite. Hand it to an admin of the other mesh.")]
pub struct InviteToken {
    pub nonce: String,
    pub token: String,
    #[orca(optional, description = "Absent on a revoked invite.")]
    pub expires_at: Option<Timestamp>,
    pub revoked: bool,
}

#[orca::object(aliases = camel, description = "A scoped grant on a link: who granted it, to whom, and what.")]
pub struct GrantView {
    pub grantor: String,
    pub grantee: String,
    pub scopes: Vec<GrantScope>,
    pub issued_at: Timestamp,
}

fn view(link: &Link) -> MeshView {
    let state = link.state();
    MeshView {
        id: link.remote.mesh_id.clone(),
        name: link
            .remote
            .mesh_name
            .clone()
            .unwrap_or_else(|| link.remote.mesh_id.clone()),
        state,
        health: match state {
            LinkState::Active if super::admitted_peers().iter().any(|p| p.link_id == link.id) => {
                LinkHealth::Ok
            }
            LinkState::Revoked => LinkHealth::Down,
            LinkState::Active
            | LinkState::Local
            | LinkState::AwaitingLocal
            | LinkState::AwaitingRemote => LinkHealth::Pending,
        },
        link_id: Some(link.id.clone()),
        ca_fp: link.remote.ca_fp.clone(),
        granted: link.granted().to_vec(),
        received: link.received().to_vec(),
    }
}

fn local_view() -> Result<MeshView> {
    let own = super::local_anchor(Vec::new())?;
    Ok(MeshView {
        name: own.mesh_name.clone().unwrap_or_else(|| own.mesh_id.clone()),
        id: own.mesh_id,
        state: LinkState::Local,
        health: LinkHealth::Ok,
        link_id: None,
        ca_fp: own.ca_fp,
        granted: Vec::new(),
        received: Vec::new(),
    })
}

fn all() -> Result<Vec<MeshView>> {
    let mut out = vec![local_view()?];
    out.extend(registry::read(|r| r.links().map(view).collect::<Vec<_>>())?);
    Ok(out)
}

fn find(id: &str) -> Result<MeshView> {
    all()?.into_iter().find(|m| m.id == id).ok_or_else(|| {
        OrcaError::not_found(format!("no mesh has the id `{id}`"))
            .with_code("meshes.not_found")
            .into()
    })
}

fn link_of(reg: &registry::FederationRegistry, mesh_id: &str) -> Result<String> {
    reg.by_mesh(mesh_id).map(|l| l.id.clone()).ok_or_else(|| {
        OrcaError::not_found(format!("no live link to mesh `{mesh_id}`"))
            .with_code("meshes.not_found")
            .into()
    })
}

fn approved_or_default(link: &Link) -> Vec<GrantScope> {
    if link.outbound.is_some() {
        link.granted().to_vec()
    } else {
        DEFAULT_SCOPES.to_vec()
    }
}

fn planned<T>(tool: &str, id: &str, summary: String) -> Mutation<T> {
    Mutation::planned(tool, MeshView::NAME, id, summary, "create")
}

fn sign_and_send(
    reg: &mut registry::FederationRegistry,
    mesh_id: &str,
    scopes: Vec<GrantScope>,
) -> Result<(super::link::TrustAnchor, FederationFrame)> {
    super::scope::ensure_watchable(&scopes)?;
    let key = super::signing_key()?;
    let link = reg.get_mut(&link_of(reg, mesh_id)?)?;
    link.approve(scopes, &key)?;
    registry::record_grant(link, false)?;
    let grant = link
        .outbound
        .clone()
        .ok_or_else(|| anyhow::anyhow!("the grant was not signed"))?;
    Ok((link.remote.clone(), FederationFrame::Grant(Box::new(grant))))
}

impl Watchable for MeshView {
    fn changes() -> Box<dyn ChangeFeed> {
        db::changes::changes(&[rows::LINKS, rows::GRANTS])
    }
}

impl ResourceStore<Self> for MeshView {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<Self>>> {
        Box::pin(async move { Ok((all()?, Vec::new())) })
    }
}

impl Resource for MeshView {
    type Item = Self;
    type Filter = MeshFilterArgs;
    type SortKey = MeshSortKey;
    type Store = Self;
    type Key = MeshKey;
    type Draft = MeshLinkDraft;
    type Changes = MeshLinkChanges;

    fn get(key: MeshKey, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self>> {
        Box::pin(async move { find(&key.id) })
    }

    fn create(draft: MeshLinkDraft, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let now = utils::time::now_secs_since_epoch();
            let invite = invite::open(&draft.token, now)?;
            let mesh_id = invite.anchor.mesh_id.clone();
            if ctx.dry_run() {
                let summary = format!("this mesh would start a link to mesh `{mesh_id}`");
                return Ok(planned(Self::TOOLS.create.name, &mesh_id, summary));
            }
            let own = super::local_anchor(Vec::new())?;
            anyhow::ensure!(own.mesh_id != mesh_id, "a mesh cannot link to itself");
            let link = Link::new(utils::id::new(), own.mesh_id.clone(), invite.anchor.clone());
            let handshake = FederationHandshake {
                link_id: link.id.clone(),
                nonce: invite.nonce,
                anchor: own,
            };
            registry::write(|reg| {
                if reg.by_mesh(&mesh_id).is_some() {
                    return Err(
                        OrcaError::conflict(format!("mesh `{mesh_id}` is already linked"))
                            .with_code("meshes.conflict")
                            .into(),
                    );
                }
                rows::insert_link(&link)?;
                reg.insert(link.clone());
                Ok(())
            })?;
            wire::send(
                &invite.anchor,
                FederationFrame::Handshake(Box::new(handshake)),
            )
            .await?;
            Ok(Mutation::Applied {
                value: find(&mesh_id)?,
            })
        })
    }

    fn patch(
        key: MeshKey,
        changes: MeshLinkChanges,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let approving = changes.approve == Some(true);
            if !approving && changes.granted.is_none() {
                let current = find(&key.id)?;
                return Ok(Mutation::unchanged(Self::TOOLS.patch.name, current, ctx));
            }
            if ctx.dry_run() {
                let summary = format!("mesh `{}` would be granted {:?}", key.id, changes.granted);
                return Ok(planned(Self::TOOLS.patch.name, &key.id, summary));
            }
            let (to, frame) = registry::write(|reg| {
                let link = reg.get(&link_of(reg, &key.id)?)?;
                if link.outbound.is_none() && !approving {
                    return Err(OrcaError::invalid_field(
                        "approve",
                        "approve the link before changing its scopes",
                    ));
                }
                let scopes = changes
                    .granted
                    .clone()
                    .unwrap_or_else(|| approved_or_default(link));
                sign_and_send(reg, &key.id, scopes)
            })?;
            wire::send(&to, frame).await?;
            Ok(Mutation::Applied {
                value: find(&key.id)?,
            })
        })
    }

    fn delete(key: MeshKey, ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self>>> {
        Box::pin(async move {
            let current = find(&key.id)?;
            if ctx.dry_run() {
                let summary = format!("the link to mesh `{}` would be revoked", key.id);
                return Ok(planned(Self::TOOLS.delete.name, &key.id, summary));
            }
            let (to, link_id) = registry::write(|reg| {
                let link = reg.get_mut(&link_of(reg, &key.id)?)?;
                link.revoke();
                rows::revoke(&link.id)?;
                Ok((link.remote.clone(), link.id.clone()))
            })?;
            super::fill::forget(&key.id);
            if let Err(e) = wire::send(&to, FederationFrame::Revoke { link_id }).await {
                tracing::warn!(mesh = %key.id, error = %e, "the other mesh was not told of the revocation");
            }
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MeshInvite;

impl SubResource for MeshInvite {
    type Of = MeshView;
    type Body = InviteArgs;
    type Output = InviteToken;

    fn post(
        key: MeshKey,
        body: InviteArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<InviteToken>>> {
        Box::pin(async move {
            if let Some(nonce) = body.revoke {
                return revoke_invite(Self::TOOL.name, &key.id, nonce, ctx);
            }
            let expected = body
                .expected_ca_fp
                .filter(|fp| !fp.trim().is_empty())
                .ok_or_else(|| {
                    OrcaError::invalid_field(
                        "expected_ca_fp",
                        "the other mesh's CA fingerprint is required",
                    )
                })?;
            let own = super::local_anchor(body.routes)?;
            anyhow::ensure!(key.id == own.mesh_id, "invites are made by this mesh only");
            if own.routes.is_empty() {
                return Err(OrcaError::invalid_field(
                    "routes",
                    "at least one federation route is required",
                ));
            }
            if ctx.dry_run() {
                return Ok(planned(
                    Self::TOOL.name,
                    &key.id,
                    "a one-time link invite would be made".to_owned(),
                ));
            }
            let now = utils::time::now_secs_since_epoch();
            let (issued, expired) = {
                let mut ledger = ISSUED
                    .lock()
                    .map_err(|_| anyhow::anyhow!("invite ledger is poisoned"))?;
                let expired = ledger.prune(now);
                (ledger.issue(own, expected, now), expired)
            };
            for nonce in &expired {
                invite::close_window(nonce);
            }
            crate::federation_transport::open_invite_window(
                &issued.nonce,
                &issued.expected_ca_fp,
                issued.expires_at,
            );
            Ok(Mutation::Applied {
                value: InviteToken {
                    token: invite::seal(&issued, &super::signing_key()?)?,
                    nonce: issued.nonce,
                    expires_at: Some(Timestamp::at_unix_seconds(issued.expires_at)),
                    revoked: false,
                },
            })
        })
    }
}

fn revoke_invite(
    tool: &str,
    mesh_id: &str,
    nonce: String,
    ctx: &ToolCtx,
) -> Result<Mutation<InviteToken>> {
    if ctx.dry_run() {
        return Ok(planned(
            tool,
            mesh_id,
            format!("invite `{nonce}` would be revoked"),
        ));
    }
    let revoked = ISSUED
        .lock()
        .map_err(|_| anyhow::anyhow!("invite ledger is poisoned"))?
        .revoke(&nonce);
    invite::close_window(&nonce);
    Ok(Mutation::Applied {
        value: InviteToken {
            nonce,
            token: String::new(),
            expires_at: None,
            revoked,
        },
    })
}

impl SubList for GrantView {
    type Of = MeshView;
    type Item = Self;
    const READ_ROLE: &'static str = "admin";

    fn list(key: MeshKey, page: PageParams, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self>>> {
        Box::pin(async move {
            let grants = registry::read(|reg| {
                reg.by_mesh(&key.id)
                    .map(|l| {
                        [&l.outbound, &l.inbound]
                            .into_iter()
                            .flatten()
                            .map(|g| Self {
                                grantor: g.body.grantor.clone(),
                                grantee: g.body.grantee.clone(),
                                scopes: g.body.scopes.clone(),
                                issued_at: Timestamp::at_unix_seconds(g.body.issued_at),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })?;
            Ok(Page::from_slice(grants, &page))
        })
    }
}
