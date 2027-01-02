use std::collections::{BTreeMap, BTreeSet};
use std::marker::PhantomData;
use std::sync::OnceLock;
use utils::json::JsonRpcValue;

use anyhow::Result;
use async_trait::async_trait;
use contract::api::ListQuery;
use contract::paging::{Page, PageParams};
use contract::resource::{
    ChangeOp, ChangeSignal, Method, Query, Resource, ResourceStore, Sortable, Watchable,
};
use contract::{OrcaError, OrcaTool, OrcaToolDef, ToolCtx};
use futures::SinkExt;
use futures::channel::mpsc;
use utils::BoxFuture;

use crate::resource::ResourceTool;

pub const LOCAL: &str = "local";

#[derive(Debug, Clone, Copy)]
pub struct FederationSource {
    pub local_mesh: fn() -> Option<String>,
    pub readable: fn(&'static str) -> Vec<String>,
    pub rows: fn(&'static str, &str) -> Vec<JsonRpcValue>,
    pub forward: FederatedForward,
}

pub type FederatedForward = fn(
    String,
    &'static str,
    Method,
    String,
    JsonRpcValue,
) -> BoxFuture<'static, Result<JsonRpcValue>>;

static SOURCE: OnceLock<FederationSource> = OnceLock::new();

pub fn set_source(source: FederationSource) {
    if SOURCE.set(source).is_err() {
        tracing::warn!("the federation source is already set");
    }
}

#[must_use]
pub fn local_mesh() -> String {
    SOURCE
        .get()
        .and_then(|s| (s.local_mesh)())
        .unwrap_or_else(|| LOCAL.to_owned())
}

#[orca_macros::object(description = "A row tagged with the mesh it lives in.")]
#[schemars(rename = "Tagged_for_{T}")]
pub struct Tagged<T> {
    #[orca(description = "The row's home mesh; writes go there.")]
    pub mesh: String,
    #[orca(flatten)]
    pub row: T,
}

#[orca_macros::object(
    args,
    description = "A list across every mesh the caller can see, or one mesh by `mesh`."
)]
#[schemars(rename = "FederatedQuery_for_{F}_and_{S}")]
pub struct FederatedQuery<
    F: clap::Args + Default,
    S: clap::ValueEnum + Clone + Send + Sync + 'static,
> {
    #[command(flatten)]
    #[orca(flatten)]
    pub query: ListQuery<F, S>,
    #[arg(long)]
    #[orca(optional, description = "Only rows whose home is this mesh.")]
    pub mesh: Option<String>,
}

#[orca_macros::object(eq, no_schema)]
struct MeshCursor {
    mesh: String,
    #[orca(optional)]
    inner: Option<String>,
}

impl MeshCursor {
    fn encode(&self) -> String {
        utils::encoding::base64url_encode(
            serde_json::to_string(self).unwrap_or_default().as_bytes(),
        )
    }

    fn decode(raw: &str) -> Result<Self> {
        let bad = || OrcaError::invalid_field("cursor", "not a cursor from this list");
        let bytes = utils::encoding::base64url_decode(raw).map_err(|_| bad())?;
        serde_json::from_slice(&bytes).map_err(|_| bad())
    }
}

#[must_use]
pub fn meshes(resource: &'static str, wanted: Option<&str>) -> Vec<String> {
    let mut all = vec![local_mesh()];
    if let Some(source) = SOURCE.get() {
        let mut remote = (source.readable)(resource);
        remote.sort();
        all.extend(remote);
    }
    all.retain(|m| wanted.is_none_or(|w| w == m));
    all
}

fn remote_items<R: Resource>(mesh: &str) -> Vec<R::Item> {
    SOURCE
        .get()
        .map(|s| (s.rows)(R::NAME, mesh))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect()
}

async fn mesh_page<R: Resource>(
    mesh: &str,
    query: Query<R>,
    ctx: &ToolCtx,
) -> Result<Page<R::Item>> {
    if mesh == local_mesh() {
        return R::list(query, ctx).await;
    }
    contract::paging::paged::<R>(remote_items::<R>(mesh), &query)
}

pub async fn list<R: Resource>(
    args: FederatedQuery<R::Filter, R::SortKey>,
    ctx: &ToolCtx,
) -> Result<Page<Tagged<R::Item>>> {
    let meshes = meshes(R::NAME, args.mesh.as_deref());
    let limit = PageParams {
        limit: args.query.limit,
        ..PageParams::default()
    }
    .effective_limit();
    let start = args
        .query
        .cursor
        .as_deref()
        .map(MeshCursor::decode)
        .transpose()?;
    let first = start
        .as_ref()
        .and_then(|c| meshes.iter().position(|m| *m == c.mesh))
        .unwrap_or_default();
    let mut inner = start.and_then(|c| c.inner);
    let mut items = Vec::new();
    let mut next = None;
    for (i, mesh) in meshes.iter().enumerate().skip(first) {
        if items.len() >= limit {
            next = Some(MeshCursor {
                mesh: mesh.clone(),
                inner: None,
            });
            break;
        }
        let mut query = args.query.clone();
        query.cursor = inner.take();
        query.limit = u32::try_from(limit - items.len()).ok();
        let page = mesh_page::<R>(mesh, query, ctx).await?;
        items.extend(page.items.into_iter().map(|row| Tagged {
            mesh: mesh.clone(),
            row,
        }));
        if let Some(cursor) = page.next_cursor {
            next = Some(MeshCursor {
                mesh: mesh.clone(),
                inner: Some(cursor),
            });
            break;
        }
        if i + 1 == meshes.len() {
            break;
        }
    }
    Ok(Page::keyset(items, next.map(|c| c.encode()), None))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub id: String,
    pub op: ChangeOp,
    pub value: Option<JsonRpcValue>,
}

pub type RowSender = mpsc::Sender<RowChange>;
pub type WatchRows = fn(ToolCtx, RowSender) -> BoxFuture<'static, Result<()>>;
pub type CallHome = fn(Method, JsonRpcValue, ToolCtx) -> BoxFuture<'static, Result<JsonRpcValue>>;

#[derive(Debug, Clone, Copy)]
pub struct FederatedResource {
    pub name: &'static str,
    pub watch: Option<WatchRows>,
    pub call: CallHome,
}

inventory::collect!(FederatedResource);

#[must_use]
pub fn federated(name: &str) -> Option<&'static FederatedResource> {
    inventory::iter::<FederatedResource>
        .into_iter()
        .find(|r| r.name == name)
}

#[must_use]
pub fn watched(name: &str) -> bool {
    federated(name).is_some_and(|r| r.watch.is_some())
}

#[must_use]
pub fn diff(
    seen: &mut BTreeMap<String, String>,
    rows: Vec<(String, JsonRpcValue)>,
    reset: bool,
) -> Vec<RowChange> {
    let mut out = Vec::new();
    if reset {
        seen.clear();
        out.push(RowChange {
            id: String::new(),
            op: ChangeOp::Resync,
            value: None,
        });
    }
    let mut present = BTreeSet::new();
    for (id, value) in rows {
        let text = value.to_string();
        if seen.get(&id) != Some(&text) {
            seen.insert(id.clone(), text);
            out.push(RowChange {
                id: id.clone(),
                op: ChangeOp::Upsert,
                value: Some(value),
            });
        }
        present.insert(id);
    }
    let gone: Vec<String> = seen
        .keys()
        .filter(|id| !present.contains(*id))
        .cloned()
        .collect();
    for id in gone {
        seen.remove(&id);
        out.push(RowChange {
            id,
            op: ChangeOp::Delete,
            value: None,
        });
    }
    out
}

async fn rows<R: Resource>(ctx: &ToolCtx) -> Result<Vec<(String, JsonRpcValue)>> {
    let (items, _) = <R::Store as ResourceStore<R::Item>>::all(ctx).await?;
    items
        .iter()
        .map(|item| {
            Ok((
                <R::SortKey as Sortable<R::Item>>::id_of(item),
                serde_json::to_value(item)?,
            ))
        })
        .collect()
}

#[must_use]
pub fn watch<R: Watchable>(ctx: ToolCtx, mut out: RowSender) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let mut feed = R::changes();
        let mut seen = BTreeMap::new();
        let mut reset = true;
        loop {
            for change in diff(&mut seen, rows::<R>(&ctx).await?, reset) {
                if out.send(change).await.is_err() {
                    return Ok(());
                }
            }
            reset = match feed.next().await {
                ChangeSignal::Changed => false,
                ChangeSignal::Lagged => true,
                ChangeSignal::Closed => return Ok(()),
            };
        }
    })
}

#[must_use]
pub fn call<R: Resource>(
    method: Method,
    args: JsonRpcValue,
    ctx: ToolCtx,
) -> BoxFuture<'static, Result<JsonRpcValue>> {
    Box::pin(async move {
        R::require(method)?;
        Ok(match method {
            Method::Create => {
                serde_json::to_value(R::create(serde_json::from_value(args)?, &ctx).await?)?
            }
            Method::Patch => {
                let args: crate::resource::PatchArgs<R::Key, R::Changes> =
                    serde_json::from_value(args)?;
                serde_json::to_value(R::patch(args.key, args.changes, &ctx).await?)?
            }
            Method::Delete => {
                let args: crate::resource::DeleteArgs<R::Key, R::DeleteOptions> =
                    serde_json::from_value(args)?;
                serde_json::to_value(R::delete_with(args.key, args.options, &ctx).await?)?
            }
            Method::List | Method::Get | Method::BulkPatch | Method::Upsert => {
                return Err(OrcaError::invalid(format!(
                    "{} {} does not go to a home mesh",
                    R::NAME,
                    method.verb()
                ))
                .into());
            }
        })
    })
}

#[must_use]
pub const fn registration<R: Resource>(watch: Option<WatchRows>) -> FederatedResource {
    FederatedResource {
        name: R::NAME,
        watch,
        call: call::<R>,
    }
}

#[orca_macros::object(
    args,
    description = "A write, sent to the row's home mesh when `mesh` names another mesh."
)]
#[schemars(rename = "Homed_for_{A}")]
pub struct HomedArgs<A: clap::Args> {
    #[command(flatten)]
    #[orca(flatten)]
    pub args: A,
    #[arg(long)]
    #[orca(optional, description = "The row's home mesh; this mesh when absent.")]
    pub mesh: Option<String>,
}

#[derive(Debug)]
pub struct Homed<T>(PhantomData<fn() -> T>);

impl<T: ResourceTool> OrcaToolDef for Homed<T>
where
    T::Args: clap::Args,
{
    const ID: &'static str = T::ID;
    const NAME: &'static str = T::NAME;
    const DESCRIPTION: &'static str = T::DESCRIPTION;
    const REMOTE_OK: bool = T::REMOTE_OK;
    const REQUIRED_ROLE: &'static str = T::REQUIRED_ROLE;
    const REQUIRES_STEP_UP: bool = T::REQUIRES_STEP_UP;
    const REQUIRES_SECOND_FACTOR: bool = T::REQUIRES_SECOND_FACTOR;
    const DRY_RUN_AWARE: bool = T::DRY_RUN_AWARE;
    const RISK: contract::Risk = T::RISK;
    type Args = HomedArgs<T::Args>;
    type Output = T::Output;
}

#[async_trait]
impl<T: ResourceTool> OrcaTool for Homed<T>
where
    T::Args: clap::Args,
{
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output> {
        let Some(home) = args.mesh.filter(|m| *m != local_mesh()) else {
            return T::run(args.args, ctx).await;
        };
        if ctx.dry_run() {
            return Err(OrcaError::invalid_field(
                "mesh",
                format!("orca cannot plan a change on mesh `{home}`; nothing was changed"),
            ));
        }
        let forward = SOURCE.get().map(|s| s.forward).ok_or_else(|| {
            OrcaError::unavailable("this mesh has no federation").with_code("federation.not_linked")
        })?;
        let user = ctx.caller().map(|c| c.user_id).unwrap_or_default();
        let name = <T::Of as contract::resource::ResourceDecl>::NAME;
        let reply = forward(
            home,
            name,
            T::METHOD,
            user,
            serde_json::to_value(&args.args)?,
        )
        .await?;
        Ok(serde_json::from_value(reply)?)
    }
}

impl<T: ResourceTool> ResourceTool for Homed<T>
where
    T::Args: clap::Args,
{
    type Of = T::Of;
    const METHOD: Method = T::METHOD;
}

#[derive(Debug)]
pub struct FederatedListTool<R>(PhantomData<fn() -> R>);

impl<R: Resource> OrcaToolDef for FederatedListTool<R> {
    const ID: &'static str = R::TOOLS.list.name;
    const NAME: &'static str = R::TOOLS.list.name;
    const DESCRIPTION: &'static str = R::TOOLS.list.summary;
    const REQUIRED_ROLE: &'static str = R::READ_ROLE;
    const RISK: contract::Risk = contract::Risk::Low;
    type Args = FederatedQuery<R::Filter, R::SortKey>;
    type Output = Page<Tagged<R::Item>>;
}

#[async_trait]
impl<R: Resource> OrcaTool for FederatedListTool<R> {
    async fn run(args: Self::Args, ctx: &ToolCtx) -> Result<Self::Output> {
        R::require(Method::List)?;
        list::<R>(args, ctx).await
    }
}

impl<R: Resource> ResourceTool for FederatedListTool<R> {
    type Of = R;
    const METHOD: Method = Method::List;
}
