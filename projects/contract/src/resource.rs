use anyhow::Result;
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::ToolCtx;
use crate::api::{BulkWave, IsEmpty, ListQuery, Mutation};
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
}

impl Method {
    pub const ALL: [Self; 6] = [
        Self::List,
        Self::Get,
        Self::Create,
        Self::Patch,
        Self::BulkPatch,
        Self::Delete,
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
        }
    }

    #[must_use]
    pub const fn http(self) -> &'static str {
        match self {
            Self::List | Self::Get => "get",
            Self::Create => "post",
            Self::Patch | Self::BulkPatch => "patch",
            Self::Delete => "delete",
        }
    }

    #[must_use]
    pub const fn writes(self) -> bool {
        matches!(
            self,
            Self::Create | Self::Patch | Self::BulkPatch | Self::Delete
        )
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ToolDecl {
    pub name: &'static str,
    pub summary: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct ResourceTools {
    pub list: ToolDecl,
    pub get: ToolDecl,
    pub create: ToolDecl,
    pub patch: ToolDecl,
    pub bulk_patch: ToolDecl,
    pub delete: ToolDecl,
}

impl ResourceTools {
    #[must_use]
    pub const fn of(&self, method: Method) -> ToolDecl {
        match method {
            Method::List => self.list,
            Method::Get => self.get,
            Method::Create => self.create,
            Method::Patch => self.patch,
            Method::BulkPatch => self.bulk_patch,
            Method::Delete => self.delete,
        }
    }
}

pub trait ResourceDecl: Sized + Send + Sync + 'static {
    const NAME: &'static str;
    const SINGLETON: bool;
    const METHODS: &'static [Method];
    const TOOLS: ResourceTools;

    #[must_use]
    fn declares(method: Method) -> bool {
        match method {
            Method::BulkPatch => !Self::SINGLETON && Self::METHODS.contains(&Method::Patch),
            _ => Self::METHODS.contains(&method),
        }
    }

    fn require(method: Method) -> Result<ToolDecl> {
        if Self::declares(method) {
            return Ok(Self::TOOLS.of(method));
        }
        Err(
            crate::OrcaError::invalid(format!("{} does not support {}", Self::NAME, method.verb()))
                .with_code("method.undeclared")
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

pub trait Resource: ResourceDecl {
    type Item: ResourceData;
    type Filter: ResourceData + clap::Args + Default + IsEmpty;
    type SortKey: ResourceData + clap::ValueEnum;
    type Key: ResourceData + clap::Args;
    type Draft: ResourceData + clap::Args;
    type Changes: ResourceData + clap::Args;

    fn list(_query: Query<Self>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Page<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::List)) })
    }

    fn get(_key: Self::Key, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Self::Item>> {
        Box::pin(async { Err(missing::<Self>(Method::Get)) })
    }

    fn create(_draft: Self::Draft, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Mutation<Self::Item>>> {
        Box::pin(async { Err(missing::<Self>(Method::Create)) })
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

    fn select(_filter: Self::Filter, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<String>>> {
        Box::pin(async { Err(missing::<Self>(Method::BulkPatch)) })
    }

    fn order(ids: Vec<String>, _ctx: &ToolCtx) -> BoxFuture<'_, Result<Vec<BulkWave>>> {
        Box::pin(async { Ok(vec![BulkWave { ids, limit: None }]) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPlanRecord {
    pub id: String,
    pub resource: String,
    pub owner: String,
    pub changes: String,
    pub ids: Vec<String>,
    pub max_concurrent: Option<u32>,
    pub expires_at_ms: i64,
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
