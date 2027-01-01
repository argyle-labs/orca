use anyhow::Result;
use contract::api::Mutation;
use contract::paging::{Page, PageParams};
use contract::resource::{
    ChangeFeed, Listed, Resource, ResourceStore, SubList, SubResource, SubResourceDecl, Watchable,
};
use contract::{OrcaError, ToolCtx};
use utils::BoxFuture;

use super::invite::{self, Handshake, ISSUED};
use super::link::{Link, LinkState};
use super::scope::{DEFAULT_SCOPES, Scope, parse_scope};
use super::wire::{self, Frame};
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
    verbs(list, get, create, patch, delete, watch),
    sublist(grants = GrantView),
    sub(invite = Invite, approve = Approve),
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
    pub granted: Vec<Scope>,
    #[orca(description = "What this mesh may do on the other mesh.")]
    pub received: Vec<Scope>,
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

#[orca::object(args, default, description = "The scopes to grant the other mesh.")]
pub struct MeshLinkChanges {
    #[arg(long = "scope", value_parser = parse_scope, action = clap::ArgAction::Append)]
    #[orca(
        optional,
        description = "Repeatable `verb:resource`, e.g. `read:workloads`."
    )]
    pub granted: Option<Vec<Scope>>,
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
}

#[orca::object(description = "A one-time link invite. Hand it to an admin of the other mesh.")]
pub struct InviteToken {
    pub token: String,
    pub expires_at: i64,
}

#[orca::object(
    args,
    default,
    description = "Approve a link and sign this mesh's grant to the other mesh."
)]
pub struct ApproveArgs {
    #[arg(long = "scope", value_parser = parse_scope, action = clap::ArgAction::Append)]
    #[orca(
        optional,
        description = "Repeatable `verb:resource`; read-only defaults when absent."
    )]
    pub scopes: Option<Vec<Scope>>,
}

#[orca::object(aliases = camel, description = "A scoped grant on a link: who granted it, to whom, and what.")]
pub struct GrantView {
    pub grantor: String,
    pub grantee: String,
    pub scopes: Vec<Scope>,
    pub issued_at: i64,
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

fn link_of(reg: &registry::Registry, mesh_id: &str) -> Result<String> {
    reg.by_mesh(mesh_id).map(|l| l.id.clone()).ok_or_else(|| {
        OrcaError::not_found(format!("no live link to mesh `{mesh_id}`"))
            .with_code("meshes.not_found")
            .into()
    })
}

fn planned<T>(tool: &str, id: &str, summary: String) -> Mutation<T> {
    Mutation::planned(tool, MeshView::NAME, id, summary, "create")
}

fn sign_and_send(
    reg: &mut registry::Registry,
    conn: &rusqlite::Connection,
    mesh_id: &str,
    scopes: Vec<Scope>,
) -> Result<(super::link::TrustAnchor, Frame)> {
    let key = super::signing_key()?;
    let link = reg.get_mut(&link_of(reg, mesh_id)?)?;
    link.approve(scopes, &key)?;
    registry::record_grant(conn, link, false)?;
    let grant = link
        .outbound
        .clone()
        .ok_or_else(|| anyhow::anyhow!("the grant was not signed"))?;
    Ok((link.remote.clone(), Frame::Grant(grant)))
}

impl Watchable for MeshView {
    fn changes() -> Box<dyn ChangeFeed> {
        db::replicate::changes(&[rows::LINKS, rows::GRANTS])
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
            let handshake = Handshake {
                link_id: link.id.clone(),
                nonce: invite.nonce,
                anchor: own,
            };
            registry::write(|conn, reg| {
                if reg.by_mesh(&mesh_id).is_some() {
                    return Err(
                        OrcaError::conflict(format!("mesh `{mesh_id}` is already linked"))
                            .with_code("meshes.conflict")
                            .into(),
                    );
                }
                rows::insert_link(conn, &link)?;
                reg.insert(link.clone());
                Ok(())
            })?;
            wire::send(&invite.anchor, Frame::Handshake(handshake)).await?;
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
            let Some(scopes) = changes.granted else {
                return Ok(Mutation::Applied {
                    value: find(&key.id)?,
                });
            };
            if ctx.dry_run() {
                let summary = format!("mesh `{}` would be granted {scopes:?}", key.id);
                return Ok(planned(Self::TOOLS.patch.name, &key.id, summary));
            }
            let (to, frame) = registry::write(|conn, reg| {
                let approved = reg.get(&link_of(reg, &key.id)?)?.outbound.is_some();
                anyhow::ensure!(approved, "approve the link before changing its scopes");
                sign_and_send(reg, conn, &key.id, scopes)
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
            let (to, link_id) = registry::write(|conn, reg| {
                let link = reg.get_mut(&link_of(reg, &key.id)?)?;
                link.revoke();
                rows::revoke(conn, &link.id)?;
                Ok((link.remote.clone(), link.id.clone()))
            })?;
            super::forget_remote(&key.id);
            if let Err(e) = wire::send(&to, Frame::Revoke { link_id }).await {
                tracing::warn!(mesh = %key.id, error = %e, "the other mesh was not told of the revocation");
            }
            Ok(Mutation::Applied { value: current })
        })
    }
}

#[derive(Debug)]
pub struct Invite;

impl SubResource for Invite {
    type Of = MeshView;
    type Body = InviteArgs;
    type Output = InviteToken;
    const SENSITIVE: bool = true;

    fn post(
        key: MeshKey,
        body: InviteArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<InviteToken>>> {
        Box::pin(async move {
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
            let issued = ISSUED
                .lock()
                .map_err(|_| anyhow::anyhow!("invite ledger is poisoned"))?
                .issue(own, now);
            Ok(Mutation::Applied {
                value: InviteToken {
                    token: invite::seal(&issued, &super::signing_key()?)?,
                    expires_at: issued.expires_at,
                },
            })
        })
    }
}

#[derive(Debug)]
pub struct Approve;

impl SubResource for Approve {
    type Of = MeshView;
    type Body = ApproveArgs;
    type Output = MeshView;
    const SENSITIVE: bool = true;

    fn post(
        key: MeshKey,
        body: ApproveArgs,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<MeshView>>> {
        Box::pin(async move {
            let scopes = body.scopes.unwrap_or_else(|| DEFAULT_SCOPES.to_vec());
            if ctx.dry_run() {
                let summary = format!(
                    "this mesh would approve the link to `{}` with {scopes:?}",
                    key.id
                );
                return Ok(planned(Self::TOOL.name, &key.id, summary));
            }
            let (to, frame) =
                registry::write(|conn, reg| sign_and_send(reg, conn, &key.id, scopes))?;
            wire::send(&to, frame).await?;
            Ok(Mutation::Applied {
                value: find(&key.id)?,
            })
        })
    }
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
                                issued_at: g.body.issued_at,
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })?;
            Ok(Page::from_slice(grants, &page))
        })
    }
}
