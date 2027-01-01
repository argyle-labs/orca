use std::marker::PhantomData;
use std::sync::OnceLock;

use anyhow::Result;
use async_trait::async_trait;
use contract::api::ListQuery;
use contract::paging::{Page, PageParams};
use contract::resource::{Method, Query, Resource, ResourceStore, Sortable};
use contract::{OrcaError, OrcaTool, OrcaToolDef, ToolCtx};
use serde_json::Value;
use utils::BoxFuture;

use crate::resource::ResourceTool;

pub const LOCAL: &str = "local";

#[derive(Debug, Clone, Copy)]
pub struct FederationSource {
    pub local_mesh: fn() -> Option<String>,
    pub readable: fn(&'static str) -> Vec<String>,
    pub rows: fn(&'static str, &str) -> Vec<Value>,
}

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

#[orca_macros::object(
    eq,
    no_schema,
    description = "Where a federated page stopped: a mesh and its own cursor."
)]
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

pub type Snapshot = for<'a> fn(&'a ToolCtx) -> BoxFuture<'a, Result<Vec<(String, Value)>>>;

#[derive(Debug, Clone, Copy)]
pub struct FederatedResource {
    pub name: &'static str,
    pub snapshot: Snapshot,
}

inventory::collect!(FederatedResource);

#[must_use]
pub fn federated(name: &str) -> Option<&'static FederatedResource> {
    inventory::iter::<FederatedResource>
        .into_iter()
        .find(|r| r.name == name)
}

pub fn snapshot<R: Resource>(ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<(String, Value)>>> {
    Box::pin(async move {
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
    })
}

#[must_use]
pub const fn registration<R: Resource>() -> FederatedResource {
    FederatedResource {
        name: R::NAME,
        snapshot: snapshot::<R>,
    }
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
