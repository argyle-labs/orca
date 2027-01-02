use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ToolCtx;
use crate::api::{BulkWave, Finding, IsEmpty, ListQuery, Mutation};
use crate::paging::Page;
use utils::BoxFuture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    List,
    Get,
    Create,
    Patch,
    BulkPatch,
    Delete,
    Upsert,
}

impl Method {
    pub const ALL: [Self; 7] = [
        Self::List,
        Self::Get,
        Self::Create,
        Self::Patch,
        Self::BulkPatch,
        Self::Delete,
        Self::Upsert,
    ];

    #[must_use]
    pub const fn verb(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Get => "get",
            Self::Create => "create",
            Self::Patch => "patch",
            Self::BulkPatch => "bulk-patch",
            Self::Delete => "delete",
            Self::Upsert => "upsert",
        }
    }

    #[must_use]
    pub const fn http(self) -> HttpMethod {
        match self {
            Self::List | Self::Get => HttpMethod::Get,
            Self::Create => HttpMethod::Post,
            Self::Patch | Self::BulkPatch => HttpMethod::Patch,
            Self::Delete => HttpMethod::Delete,
            Self::Upsert => HttpMethod::Put,
        }
    }

    const fn same(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::List, Self::List)
                | (Self::Get, Self::Get)
                | (Self::Create, Self::Create)
                | (Self::Patch, Self::Patch)
                | (Self::BulkPatch, Self::BulkPatch)
                | (Self::Delete, Self::Delete)
                | (Self::Upsert, Self::Upsert)
        )
    }

    #[must_use]
    pub const fn within(self, methods: &[Self]) -> bool {
        let wanted = if matches!(self, Self::BulkPatch) {
            Self::Patch
        } else {
            self
        };
        let mut rest = methods;
        while let [first, tail @ ..] = rest {
            if first.same(wanted) {
                return true;
            }
            rest = tail;
        }
        false
    }

    #[must_use]
    pub const fn addresses_a_system(self, system_scoped: bool, on_system: &[Self]) -> bool {
        match self {
            Self::BulkPatch => false,
            Self::Get | Self::Patch | Self::Delete => system_scoped || self.within(on_system),
            Self::List | Self::Create | Self::Upsert => self.within(on_system),
        }
    }

    #[must_use]
    pub const fn writes(self) -> bool {
        matches!(
            self,
            Self::Create | Self::Patch | Self::BulkPatch | Self::Delete | Self::Upsert
        )
    }
}

#[orca_macros::object(copy, eq, no_schema, rename_all = "lowercase")]
pub enum HttpMethod {
    Get,
    Post,
    Patch,
    Put,
    Delete,
    Any,
}

#[derive(Debug, Clone, Copy)]
pub struct ResourceToolName {
    pub name: &'static str,
    pub summary: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ResourceTools {
    pub list: ResourceToolName,
    pub get: ResourceToolName,
    pub create: ResourceToolName,
    pub patch: ResourceToolName,
    pub bulk_patch: ResourceToolName,
    pub delete: ResourceToolName,
    pub upsert: ResourceToolName,
}

impl ResourceTools {
    #[must_use]
    pub const fn of(&self, method: Method) -> ResourceToolName {
        match method {
            Method::List => self.list,
            Method::Get => self.get,
            Method::Create => self.create,
            Method::Patch => self.patch,
            Method::BulkPatch => self.bulk_patch,
            Method::Delete => self.delete,
            Method::Upsert => self.upsert,
        }
    }
}

pub trait ResourceDecl: Sized + Send + Sync + 'static {
    type DeleteOptions: ResourceData + clap::Args;
    const NAME: &'static str;
    const SINGLETON: bool;
    const METHODS: &'static [Method];
    const TOOLS: ResourceTools;
    const STEP_UP: &'static [Method] = &[];
    const SECOND_FACTOR: &'static [Method] = &[];
    const SYSTEM_SCOPED: bool = false;
    const ON_SYSTEM: &'static [Method] = &[];

    #[must_use]
    fn declares(method: Method) -> bool {
        match method {
            Method::BulkPatch => !Self::SINGLETON && Self::METHODS.contains(&Method::Patch),
            Method::List
            | Method::Get
            | Method::Create
            | Method::Patch
            | Method::Delete
            | Method::Upsert => Self::METHODS.contains(&method),
        }
    }

    fn require(method: Method) -> Result<ResourceToolName> {
        if Self::declares(method) {
            return Ok(Self::TOOLS.of(method));
        }
        Err(
            crate::OrcaError::invalid(format!("{} does not support {}", Self::NAME, method.verb()))
                .with_code(crate::ErrorCode::MethodUndeclared)
                .into(),
        )
    }
}

pub trait ResourceData:
    Serialize + DeserializeOwned + JsonSchema + Clone + Send + Sync + 'static
{
}

impl<T> ResourceData for T where
    T: Serialize + DeserializeOwned + JsonSchema + Clone + Send + Sync + 'static
{
}

pub type Query<R> = ListQuery<<R as Resource>::Filter, <R as Resource>::SortKey>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StdinField {
    pub field: &'static str,
    pub flag: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowUp {
    pub prompt: &'static str,
    pub carry: &'static [Carry],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carry {
    pub from: &'static str,
    pub into: &'static str,
}

#[orca_macros::object(partial_eq, no_schema, verbatim)]
#[orca(untagged)]
pub enum ColumnValue {
    Null,
    Bool(bool),
    Integer(i64),
    Real(f64),
    Text(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnMatch {
    Equals(ColumnValue),
    Present(bool),
}

impl ColumnMatch {
    #[must_use]
    pub fn equals<V: Serialize>(wanted: &V) -> Option<Self> {
        let text = serde_json::to_string(wanted).ok()?;
        serde_json::from_str(&text).ok().map(Self::Equals)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortColumn {
    pub name: &'static str,
    pub folded: bool,
}

pub trait Filterable<T> {
    const SEARCH_COLUMNS: Option<&'static [&'static str]> = None;

    fn matches(&self, item: &T) -> bool;

    fn searched(_item: &T) -> Vec<&str> {
        Vec::new()
    }

    fn columns(&self) -> Option<Vec<(&'static str, ColumnMatch)>> {
        None
    }
}

pub trait Sortable<T>: Copy {
    const DEFAULT: Option<Self> = None;

    fn column(self) -> Option<SortColumn> {
        None
    }

    fn compare(self, a: &T, b: &T) -> Ordering;

    fn by_id(a: &T, b: &T) -> Ordering;

    fn id_of(item: &T) -> String;

    fn sort_values(self, item: &T) -> Result<Vec<crate::paging::SortValue>>;

    fn compare_values(self, item: &T, values: &[crate::paging::SortValue]) -> Option<Ordering>;

    fn id_value(item: &T) -> Result<crate::paging::SortValue>;

    fn compare_id(item: &T, id: &crate::paging::SortValue) -> Option<Ordering>;
}

pub trait FilterField<V> {
    fn filter_eq(&self, wanted: &V) -> bool;
}

impl<T: PartialEq> FilterField<T> for T {
    fn filter_eq(&self, wanted: &T) -> bool {
        self == wanted
    }
}

impl<T: PartialEq> FilterField<T> for Option<T> {
    fn filter_eq(&self, wanted: &T) -> bool {
        self.as_ref() == Some(wanted)
    }
}

impl FilterField<bool> for Option<String> {
    fn filter_eq(&self, wanted: &bool) -> bool {
        self.is_some() == *wanted
    }
}

pub trait SearchText {
    fn search_text(&self) -> &str;
}

impl SearchText for String {
    fn search_text(&self) -> &str {
        self
    }
}

impl SearchText for Option<String> {
    fn search_text(&self) -> &str {
        self.as_deref().unwrap_or_default()
    }
}

impl<R> SearchText for utils::id::Id<R> {
    fn search_text(&self) -> &str {
        self.as_str()
    }
}

pub type Listed<T> = (Vec<T>, Vec<Finding>);

pub trait ResourceStore<T>: Send + Sync + 'static {
    fn all(ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<T>>>;

    fn page<R: Resource<Item = T>>(
        query: Query<R>,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<T>>> {
        Box::pin(async move {
            let (items, findings) = Self::all(ctx).await?;
            Ok(crate::paging::paged::<R>(items, &query)?.with_findings(findings))
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoStore;

impl<T> ResourceStore<T> for NoStore {
    fn all(_ctx: &ToolCtx) -> BoxFuture<'_, Result<Listed<T>>> {
        Box::pin(async { Err(crate::OrcaError::invalid("this resource has no list").into()) })
    }
}

#[orca_macros::object(
    copy,
    eq,
    description = "What happened to a watched row: it changed, it was deleted, it stopped matching the query, the watcher fell behind and every row follows again, or every row that matches now has been sent."
)]
pub enum ChangeOp {
    Upsert,
    Delete,
    Leave,
    Resync,
    Ready,
}

#[orca_macros::object(
    description = "One frame of a `watch`: what happened to one row, in `cursor` order."
)]
#[schemars(rename = "Change_for_{T}")]
pub struct Change<T> {
    pub cursor: u64,
    pub op: ChangeOp,
    #[orca(
        optional,
        description = "The row's id; absent on `resync` and `ready`."
    )]
    pub id: Option<String>,
    #[orca(
        optional,
        description = "The row; absent on `delete`, `resync` and `ready`."
    )]
    pub value: Option<T>,
}

pub trait ChangeSink<T>: Send {
    fn send(&mut self, change: Change<T>) -> BoxFuture<'_, bool>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeSignal {
    Changed,
    Lagged,
    Closed,
}

pub trait ChangeFeed: Send {
    fn next(&mut self) -> BoxFuture<'_, ChangeSignal>;
}

#[cfg(feature = "in-process")]
#[derive(Debug)]
pub struct BroadcastChanges<T>(pub tokio::sync::broadcast::Receiver<T>);

#[cfg(feature = "in-process")]
impl<T: Clone + Send> ChangeFeed for BroadcastChanges<T> {
    fn next(&mut self) -> BoxFuture<'_, ChangeSignal> {
        Box::pin(async move {
            match self.0.recv().await {
                Ok(_) => {
                    while self.0.try_recv().is_ok() {}
                    ChangeSignal::Changed
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => ChangeSignal::Lagged,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => ChangeSignal::Closed,
            }
        })
    }
}

pub trait Watchable: Resource {
    #[must_use]
    fn changes() -> Box<dyn ChangeFeed> {
        writes::every_write()
    }
}

pub mod writes {
    use super::ChangeFeed;

    pub const MERGED: &str = "*";
    pub const SESSIONS: &str = "sessions";

    #[cfg(feature = "in-process")]
    const CAPACITY: usize = 256;

    #[cfg(feature = "in-process")]
    fn sender() -> &'static tokio::sync::broadcast::Sender<&'static str> {
        static SENDER: std::sync::OnceLock<tokio::sync::broadcast::Sender<&'static str>> =
            std::sync::OnceLock::new();
        SENDER.get_or_init(|| tokio::sync::broadcast::channel(CAPACITY).0)
    }

    #[cfg(feature = "in-process")]
    pub fn announce(entity: &'static str) {
        drop(sender().send(entity));
    }

    #[cfg(feature = "in-process")]
    #[must_use]
    pub fn subscribe() -> tokio::sync::broadcast::Receiver<&'static str> {
        sender().subscribe()
    }

    #[cfg(feature = "in-process")]
    #[must_use]
    pub fn every_write() -> Box<dyn ChangeFeed> {
        Box::new(super::BroadcastChanges(subscribe()))
    }

    #[cfg(feature = "in-process")]
    #[derive(Debug)]
    struct Named {
        entities: &'static [&'static str],
        rx: tokio::sync::broadcast::Receiver<&'static str>,
    }

    #[cfg(feature = "in-process")]
    impl Named {
        fn heard(
            &self,
            entity: &Result<&'static str, tokio::sync::broadcast::error::RecvError>,
        ) -> Option<super::ChangeSignal> {
            use tokio::sync::broadcast::error::RecvError;
            match entity {
                Ok(entity) => (*entity == MERGED || self.entities.contains(entity))
                    .then_some(super::ChangeSignal::Changed),
                Err(RecvError::Lagged(_)) => Some(super::ChangeSignal::Lagged),
                Err(RecvError::Closed) => Some(super::ChangeSignal::Closed),
            }
        }
    }

    #[cfg(feature = "in-process")]
    impl ChangeFeed for Named {
        fn next(&mut self) -> utils::BoxFuture<'_, super::ChangeSignal> {
            Box::pin(async move {
                let mut signal = None;
                while signal.is_none() {
                    let entity = self.rx.recv().await;
                    signal = self.heard(&entity);
                }
                signal.unwrap_or(super::ChangeSignal::Closed)
            })
        }
    }

    #[cfg(feature = "in-process")]
    #[must_use]
    pub fn of(entities: &'static [&'static str]) -> Box<dyn ChangeFeed> {
        Box::new(Named {
            entities,
            rx: subscribe(),
        })
    }

    #[cfg(not(feature = "in-process"))]
    #[must_use]
    pub fn every_write() -> Box<dyn ChangeFeed> {
        Box::new(Closed)
    }

    #[cfg(not(feature = "in-process"))]
    pub const fn announce(_entity: &'static str) {}

    #[cfg(not(feature = "in-process"))]
    #[must_use]
    pub fn of(_entities: &'static [&'static str]) -> Box<dyn ChangeFeed> {
        Box::new(Closed)
    }

    #[cfg(not(feature = "in-process"))]
    struct Closed;

    #[cfg(not(feature = "in-process"))]
    impl ChangeFeed for Closed {
        fn next(&mut self) -> utils::BoxFuture<'_, super::ChangeSignal> {
            Box::pin(async { super::ChangeSignal::Closed })
        }
    }
}

pub trait WatchSnapshots<T>: Send {
    fn snapshot(&mut self) -> BoxFuture<'_, Result<Vec<T>>>;
}

struct ResourceFeed<R> {
    declared: Box<dyn ChangeFeed>,
    written: Box<dyn ChangeFeed>,
    of: std::marker::PhantomData<fn() -> R>,
}

impl<R: Watchable> ResourceFeed<R> {
    const WRITTEN: &'static [&'static str] = &[R::NAME, writes::SESSIONS];

    fn open() -> Self {
        Self {
            declared: R::changes(),
            written: writes::of(Self::WRITTEN),
            of: std::marker::PhantomData,
        }
    }

    async fn next(&mut self) -> ChangeSignal {
        let mut declared = self.declared.next();
        let mut written = self.written.next();
        std::future::poll_fn(|cx| match declared.as_mut().poll(cx) {
            std::task::Poll::Pending => written.as_mut().poll(cx),
            ready @ std::task::Poll::Ready(_) => ready,
        })
        .await
    }
}

pub async fn watch<R: Watchable>(
    query: Query<R>,
    snapshots: &mut dyn WatchSnapshots<R::Item>,
    sink: &mut dyn ChangeSink<R::Item>,
) -> Result<()> {
    R::require(Method::List)?;
    let mut feed = ResourceFeed::<R>::open();
    let mut watched = Watched::default();
    let mut open = watched.send_all::<R>(&query, snapshots, sink).await?;
    while open {
        open = match feed.next().await {
            ChangeSignal::Changed => watched.refresh::<R>(&query, snapshots, sink).await?,
            ChangeSignal::Lagged => {
                watched.rows.clear();
                watched.emit(sink, ChangeOp::Resync, None, None).await
                    && watched.send_all::<R>(&query, snapshots, sink).await?
            }
            ChangeSignal::Closed => false,
        };
    }
    Ok(())
}

#[derive(Debug, Default)]
struct Watched {
    cursor: u64,
    rows: BTreeMap<String, String>,
}

impl Watched {
    async fn emit<T: Send>(
        &mut self,
        sink: &mut dyn ChangeSink<T>,
        op: ChangeOp,
        id: Option<String>,
        value: Option<T>,
    ) -> bool {
        self.cursor = self.cursor.saturating_add(1);
        sink.send(Change {
            cursor: self.cursor,
            op,
            id,
            value,
        })
        .await
    }

    async fn send_all<R: Resource>(
        &mut self,
        query: &Query<R>,
        snapshots: &mut dyn WatchSnapshots<R::Item>,
        sink: &mut dyn ChangeSink<R::Item>,
    ) -> Result<bool> {
        Ok(self.refresh::<R>(query, snapshots, sink).await?
            && self.emit(sink, ChangeOp::Ready, None, None).await)
    }

    async fn refresh<R: Resource>(
        &mut self,
        query: &Query<R>,
        snapshots: &mut dyn WatchSnapshots<R::Item>,
        sink: &mut dyn ChangeSink<R::Item>,
    ) -> Result<bool> {
        let items = snapshots.snapshot().await?;
        let mut present = BTreeSet::new();
        for item in items {
            let id = <R::SortKey as Sortable<R::Item>>::id_of(&item);
            present.insert(id.clone());
            if !crate::paging::admits::<R>(query, &item) {
                if self.rows.remove(&id).is_some()
                    && !self.emit(sink, ChangeOp::Leave, Some(id), Some(item)).await
                {
                    return Ok(false);
                }
                continue;
            }
            let row = serde_json::to_string(&item)?;
            if self.rows.get(&id) != Some(&row) {
                self.rows.insert(id.clone(), row);
                if !self
                    .emit(sink, ChangeOp::Upsert, Some(id), Some(item))
                    .await
                {
                    return Ok(false);
                }
            }
        }
        let gone: Vec<String> = self
            .rows
            .keys()
            .filter(|id| !present.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            self.rows.remove(&id);
            if !self.emit(sink, ChangeOp::Delete, Some(id), None).await {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub trait Resource: ResourceDecl {
    type Item: ResourceData;
    type Filter: ResourceData + clap::Args + Default + IsEmpty + Filterable<Self::Item>;
    type SortKey: ResourceData + clap::ValueEnum + Sortable<Self::Item>;
    type Store: ResourceStore<Self::Item>;
    type Key: ResourceData + clap::Args;
    type Draft: ResourceData + clap::Args;
    type Changes: ResourceData + clap::Args;
    const READ_ROLE: &'static str = "any";
    const WRITE_ROLE: &'static str = "admin";
    const CREATE_ROLE: &'static str = Self::WRITE_ROLE;
    const DELETE_ROLE: &'static str = Self::WRITE_ROLE;
    const STDIN_FIELDS: &'static [StdinField] = &[];
    const CREATE_FOLLOW_UP: Option<FollowUp> = None;

    fn patch_role(_changes: &Self::Changes) -> &'static str {
        Self::WRITE_ROLE
    }

    fn list(query: Query<Self>, ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self::Item>>> {
        Box::pin(async move {
            Self::require(Method::List)?;
            <Self::Store as ResourceStore<Self::Item>>::page::<Self>(query, ctx).await
        })
    }

    fn get(_key: Self::Key, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self::Item>> {
        Box::pin(async { Err(missing::<Self>(Method::Get)) })
    }

    fn create(_draft: Self::Draft, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::Create)) })
    }

    fn upsert(_draft: Self::Draft, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::Upsert)) })
    }

    fn patch(
        _key: Self::Key,
        _changes: Self::Changes,
        _ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::Patch)) })
    }

    fn delete(_key: Self::Key, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::Delete)) })
    }

    fn delete_with(
        key: Self::Key,
        _options: Self::DeleteOptions,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Self::delete(key, ctx)
    }

    fn check_bulk_changes(_changes: &Self::Changes) -> Result<()> {
        Ok(())
    }

    fn select(filter: Self::Filter, ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async move {
            Self::require(Method::BulkPatch)?;
            let (items, _) = <Self::Store as ResourceStore<Self::Item>>::all(ctx).await?;
            Ok(items
                .iter()
                .filter(|item| filter.matches(item))
                .map(<Self::SortKey as Sortable<Self::Item>>::id_of)
                .collect())
        })
    }

    #[must_use]
    fn placement(_id: &str) -> Placement {
        Placement::default()
    }

    #[must_use]
    fn order(ids: Vec<String>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<BulkWave>>> {
        Box::pin(async move { Ok(tree_order(ids, Self::placement, &raft_voters())) })
    }
}

pub trait SubResourceDecl: Sized + Send + Sync + 'static {
    const DOMAIN: &'static str;
    const TOOL: ResourceToolName;
    const STEP_UP: bool = false;
    const SECOND_FACTOR: bool = false;
    const ON_SYSTEM: bool = false;
    const LOCAL_ONLY: bool = false;
}

pub trait SubResource: SubResourceDecl {
    type Of: Resource;
    type Body: ResourceData + clap::Args;
    type Output: ResourceData;
    const REQUIRED_ROLE: &'static str = "admin";
    const SENSITIVE: bool = false;
    const REVEALS: bool = true;

    fn reason(_body: &Self::Body) -> Option<&str> {
        None
    }

    #[must_use]
    fn preview(_dry_run: &Self::Output) -> Option<crate::plan::ExecutionPlan> {
        None
    }

    fn post(
        key: <Self::Of as Resource>::Key,
        body: Self::Body,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Mutation<Self::Output>>>;
}

pub trait SubList: SubResourceDecl {
    type Of: Resource;
    type Item: ResourceData;
    const READ_ROLE: &'static str = "admin";

    fn list(
        key: <Self::Of as Resource>::Key,
        page: crate::paging::PageParams,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Page<Self::Item>>>;
}

pub trait SubGet: SubResourceDecl {
    type Of: Resource;
    type Query: ResourceData + clap::Args;
    type Output: ResourceData;
    const READ_ROLE: &'static str = "admin";

    fn get(
        key: <Self::Of as Resource>::Key,
        query: Self::Query,
        ctx: &ToolCtx,
    ) -> BoxFuture<'_, Result<Self::Output>>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Placement {
    pub parent: Option<utils::id::StoredId>,
    pub member: bool,
}

static RAFT_VOTERS: OnceLock<fn() -> Vec<String>> = OnceLock::new();

pub fn set_raft_voters(voters: fn() -> Vec<String>) {
    if RAFT_VOTERS.set(voters).is_err() {
        tracing::warn!("the raft voter source is already set");
    }
}

pub fn raft_voters() -> Vec<String> {
    RAFT_VOTERS.get().map(|voters| voters()).unwrap_or_default()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Leaf,
    Member,
    Voter,
}

pub fn tree_order(
    ids: Vec<String>,
    placement: impl Fn(&str) -> Placement,
    voters: &[String],
) -> Vec<BulkWave> {
    let placements: HashMap<String, Placement> =
        ids.iter().map(|id| (id.clone(), placement(id))).collect();
    let parent_in_set = |id: &str| {
        placements
            .get(id)
            .and_then(|p| p.parent.as_deref())
            .filter(|parent| placements.contains_key(*parent))
    };
    let depth = |id: &str| {
        std::iter::successors(parent_in_set(id), |parent| parent_in_set(parent))
            .take(placements.len())
            .count()
    };
    let mut groups: BTreeMap<(Rank, Reverse<usize>), Vec<String>> = BTreeMap::new();
    for id in ids {
        let rank = if voters.contains(&id) {
            Rank::Voter
        } else if placements.get(&id).is_some_and(|p| p.member) {
            Rank::Member
        } else {
            Rank::Leaf
        };
        groups
            .entry((rank, Reverse(depth(&id))))
            .or_default()
            .push(id);
    }
    groups
        .into_iter()
        .flat_map(|((rank, _), ids)| match rank {
            Rank::Voter => ids
                .into_iter()
                .map(|id| BulkWave {
                    ids: vec![id],
                    limit: Some(1),
                })
                .collect(),
            Rank::Leaf | Rank::Member => vec![BulkWave { ids, limit: None }],
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPlanRecord {
    pub id: String,
    pub resource: String,
    pub owner: String,
    pub changes: String,
    pub rows: Vec<BulkPlanRow>,
    pub max_concurrent: Option<u32>,
    pub expires_at_ms: i64,
}

#[orca_macros::object(
    eq,
    description = "One row a bulk plan froze, and its settable fields' fingerprint then."
)]
pub struct BulkPlanRow {
    pub id: String,
    #[orca(optional)]
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubResourceAudit {
    pub tool: String,
    pub id: String,
    pub actor: String,
    pub reason: String,
    pub outcome: RevealOutcome,
    pub at_ms: i64,
}

#[orca_macros::object(copy, eq, no_schema, rename_all = "lowercase")]
pub enum RevealOutcome {
    Allowed,
    Denied,
    Error,
}

fn missing<R: ResourceDecl>(method: Method) -> anyhow::Error {
    R::require(method).err().unwrap_or_else(|| {
        crate::OrcaError::internal(format!(
            "{} declares {} but does not implement it",
            R::NAME,
            method.verb()
        ))
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(ids: &[&str], limit: Option<u32>) -> BulkWave {
        BulkWave {
            ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            limit,
        }
    }

    fn placement(id: &str) -> Placement {
        let (parent, member) = match id {
            "app" => (Some("vm"), false),
            "vm" => (Some("host-a"), false),
            "host-a" | "host-b" | "voter-a" | "voter-b" => (None, true),
            _ => (None, false),
        };
        Placement {
            parent: parent.map(|p| utils::id::StoredId::stored(p.to_owned())),
            member,
        }
    }

    #[test]
    fn children_then_parents_then_members_then_voters_one_at_a_time() {
        let ids = [
            "voter-a", "host-a", "vm", "app", "host-b", "voter-b", "lone",
        ]
        .map(str::to_owned)
        .to_vec();
        let voters = ["voter-a", "voter-b"].map(str::to_owned).to_vec();
        assert_eq!(
            tree_order(ids, placement, &voters),
            vec![
                wave(&["app"], None),
                wave(&["vm"], None),
                wave(&["lone"], None),
                wave(&["host-a", "host-b"], None),
                wave(&["voter-a"], Some(1)),
                wave(&["voter-b"], Some(1)),
            ]
        );
    }

    #[test]
    fn with_no_tree_and_no_voters_everything_is_one_wave() {
        let ids = ["a", "b"].map(str::to_owned).to_vec();
        assert_eq!(
            tree_order(ids, |_| Placement::default(), &[]),
            vec![wave(&["a", "b"], None)]
        );
    }
}
