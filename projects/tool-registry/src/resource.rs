use std::collections::BTreeMap;
use std::io::Write as _;
use std::marker::PhantomData;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use clap::{ArgMatches, Command};
use contract::api::Mutation;
use contract::paging::Page;
use contract::resource::{Method, Query, Resource};
use contract::{OrcaTool, OrcaToolDef, ToolCtx};
use schemars::{JsonSchema, Schema, SchemaGenerator};

use crate::ToolDispatcher;
use crate::cli::{CliOp, CliRunFuture};

#[derive::orca_struct(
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

pub trait ResourceTool: OrcaTool {
    type Of: Resource;
    const METHOD: Method;
}

macro_rules! resource_tool {
    ($tool:ident, $method:ident, $args:ty, $output:ty, |$a:ident, $ctx:ident| $run:expr) => {
        #[derive(Debug)]
        pub struct $tool<R>(PhantomData<fn() -> R>);

        impl<R: Resource> OrcaToolDef for $tool<R> {
            const ID: &'static str = R::TOOLS.of(Method::$method).name;
            const NAME: &'static str = R::TOOLS.of(Method::$method).name;
            const DESCRIPTION: &'static str = R::TOOLS.of(Method::$method).summary;
            const REQUIRED_ROLE: &'static str = if Method::$method.writes() {
                "admin"
            } else {
                "any"
            };
            const DRY_RUN_AWARE: bool = Method::$method.writes();
            const RISK: contract::Risk = if Method::$method.writes() {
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
                $run.await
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
    PatchTool,
    Patch,
    PatchArgs<R::Key, R::Changes>,
    Mutation<R::Item>,
    |args, ctx| R::patch(args.key, args.changes, ctx)
);
resource_tool!(DeleteTool, Delete, R::Key, Mutation<R::Item>, |key, ctx| {
    R::delete(key, ctx)
});

fn cli_build<T: ResourceTool>() -> Command
where
    T::Args: clap::Args,
{
    crate::cli::build_op::<T>(T::METHOD.verb(), T::DESCRIPTION)
}

fn cli_render<T: ResourceTool>(out: T::Output) {
    let text = serde_json::to_value(out)
        .and_then(|value| serde_json::to_string_pretty(&value))
        .unwrap_or_else(|e| format!("<unserializable output: {e}>"));
    writeln!(std::io::stdout().lock(), "{text}").ok();
}

fn cli_run<T: ResourceTool>(
    m: &ArgMatches,
    ctx: Arc<ToolCtx>,
    dispatcher: &'static ToolDispatcher,
) -> CliRunFuture
where
    T::Args: clap::FromArgMatches,
{
    crate::cli::run_op::<T>(m, ctx, dispatcher, cli_render::<T>)
}

#[must_use]
pub const fn cli_op<T: ResourceTool>() -> CliOp
where
    T::Args: clap::Args,
{
    CliOp {
        domain: <T::Of as contract::resource::ResourceDecl>::NAME,
        verb: T::METHOD.verb(),
        summary: T::DESCRIPTION,
        build: cli_build::<T>,
        run: cli_run::<T>,
    }
}

#[derive(Debug)]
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

#[derive(Debug, Clone, Copy)]
pub struct RestRoute {
    pub tool: &'static str,
    pub summary: &'static str,
    pub resource: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub item: bool,
    pub schemas: fn(&mut SchemaGenerator) -> (Schema, Schema),
    pub call: RestCall,
}

inventory::collect!(RestRoute);

pub fn rest_routes() -> impl Iterator<Item = &'static RestRoute> {
    inventory::iter::<RestRoute>.into_iter()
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
    rest_routes()
        .map(|route| route.tool)
        .find(|tool| mcp_name(tool) == name)
}

fn route_schemas<T: ResourceTool>(generator: &mut SchemaGenerator) -> (Schema, Schema) {
    (
        generator.subschema_for::<T::Args>(),
        generator.subschema_for::<T::Output>(),
    )
}

const ID_FIELD: &str = "id";

fn rest_call<'a, T: ResourceTool>(
    request: RestRequest,
    ctx: &'a ToolCtx,
    dispatcher: &'static ToolDispatcher,
) -> utils::BoxFuture<'a, Result<Vec<u8>>> {
    Box::pin(async move {
        let mut args: serde_json::Map<String, _> = if request.body.is_empty() {
            serde_json::Map::new()
        } else {
            serde_json::from_slice(&request.body).map_err(|e| {
                contract::OrcaError::invalid(format!("the request body is not a JSON object: {e}"))
                    .with_code("args.invalid")
            })?
        };
        if let Some(id) = request.id {
            args.insert(ID_FIELD.to_owned(), id.into());
        }
        for (key, raw) in request.query {
            let value = serde_json::from_str(&raw).unwrap_or_else(|_| raw.clone().into());
            match key.split_once('.') {
                Some((group, field)) => {
                    let nested = args
                        .entry(group.to_owned())
                        .or_insert_with(|| serde_json::Map::new().into());
                    if let Some(obj) = nested.as_object_mut() {
                        obj.insert(field.to_owned(), value);
                    }
                }
                None => {
                    args.insert(key, value);
                }
            }
        }
        let mut out = (dispatcher.dispatch)(T::NAME, serde_json::to_value(args)?.into(), ctx)
            .await?
            .0;
        if let Some(obj) = out.as_object_mut() {
            obj.remove(contract::plan::DRY_RUN_FIELD);
        }
        let typed: T::Output = serde_json::from_value(out)
            .map_err(|e| anyhow::anyhow!("decode {} output: {e}", T::NAME))?;
        serde_json::to_vec(&typed).map_err(|e| anyhow::anyhow!("encode {} output: {e}", T::NAME))
    })
}

#[must_use]
pub const fn rest_route<T: ResourceTool>(path: &'static str, item: bool) -> RestRoute {
    RestRoute {
        tool: T::NAME,
        summary: T::DESCRIPTION,
        resource: <T::Of as contract::resource::ResourceDecl>::NAME,
        method: T::METHOD,
        path,
        item,
        schemas: route_schemas::<T>,
        call: rest_call::<T>,
    }
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiInfo {
    pub title: String,
    pub version: String,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiParameter {
    pub name: String,
    #[orca(rename = "in")]
    pub location: String,
    pub required: bool,
    #[orca(optional)]
    pub style: Option<String>,
    #[orca(optional)]
    pub explode: Option<bool>,
    pub schema: Schema,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiMedia {
    pub schema: Schema,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiBody {
    pub required: bool,
    pub content: BTreeMap<String, OpenApiMedia>,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiResponse {
    pub description: String,
    pub content: BTreeMap<String, OpenApiMedia>,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiOperation {
    pub operation_id: String,
    pub summary: String,
    pub tags: Vec<String>,
    #[orca(default, skip_if = "Vec::is_empty")]
    pub parameters: Vec<OpenApiParameter>,
    #[orca(optional)]
    pub request_body: Option<OpenApiBody>,
    pub responses: BTreeMap<String, OpenApiResponse>,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiComponents {
    pub schemas: BTreeMap<String, Schema>,
}

#[derive::orca_struct(serialize_only, no_schema)]
pub struct OpenApiDocument {
    pub openapi: String,
    pub info: OpenApiInfo,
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

const JSON: &str = "application/json";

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
        style: None,
        explode: None,
        schema,
    }
}

fn operation(route: &RestRoute, generator: &mut SchemaGenerator) -> OpenApiOperation {
    let (args, output) = (route.schemas)(generator);
    let error = schema_of::<contract::api::Error>(generator);
    let mut parameters = Vec::new();
    if route.item {
        parameters.push(parameter(
            ID_FIELD,
            "path",
            true,
            schema_of::<String>(generator),
        ));
    }
    let request_body = if matches!(route.method, Method::Create | Method::Patch) {
        Some(OpenApiBody {
            required: true,
            content: json_content(args),
        })
    } else {
        parameters.push(OpenApiParameter {
            style: Some("form".to_owned()),
            explode: Some(true),
            ..parameter("query", "query", false, args)
        });
        None
    };
    if route.method.writes() {
        parameters.push(parameter(
            contract::plan::DRY_RUN_FIELD,
            "query",
            false,
            schema_of::<bool>(generator),
        ));
    }
    OpenApiOperation {
        operation_id: route.tool.to_owned(),
        summary: route.summary.to_owned(),
        tags: vec![route.resource.to_owned()],
        parameters,
        request_body,
        responses: BTreeMap::from([
            (
                "200".to_owned(),
                OpenApiResponse {
                    description: route.summary.to_owned(),
                    content: json_content(output),
                },
            ),
            (
                "default".to_owned(),
                OpenApiResponse {
                    description: "The request failed.".to_owned(),
                    content: json_content(error),
                },
            ),
        ]),
    }
}

pub const SINCE_EXTENSION: &str = "x-orca-since";
pub const SENSITIVE_EXTENSION: &str = "x-orca-sensitive";
const API_VERSION: &str = "v1";

fn hint_fields(schema: &mut Schema) {
    let Some(properties) = schema.get_mut("properties").and_then(|p| p.as_object_mut()) else {
        return;
    };
    for field in properties.values_mut() {
        let Some(field) = field.as_object_mut() else {
            continue;
        };
        field
            .entry(SINCE_EXTENSION)
            .or_insert_with(|| API_VERSION.into());
        let sensitive = field.contains_key(contract::SECRET_EXTENSION);
        field
            .entry(SENSITIVE_EXTENSION)
            .or_insert_with(|| sensitive.into());
    }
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
            .insert(route.method.http().to_owned(), op);
    }
    let schemas = generator
        .take_definitions(true)
        .into_iter()
        .filter_map(|(name, schema)| Schema::try_from(schema).ok().map(|s| (name, s)))
        .map(|(name, mut schema)| {
            hint_fields(&mut schema);
            (name, schema)
        })
        .collect();
    OpenApiDocument {
        openapi: "3.1.0".to_owned(),
        info: OpenApiInfo {
            title: "orca".to_owned(),
            version: utils::build_info::version().to_owned(),
        },
        paths,
        components: OpenApiComponents { schemas },
    }
}

#[macro_export]
macro_rules! orca_resource {
    (@path singleton $name:literal) => { concat!("/v1/", $name) };
    (@path collection $name:literal) => { concat!("/v1/", $name, "/{id}") };
    (@item singleton) => { false };
    (@item collection) => { true };
    (@register $kind:ident $ty:ty, $name:literal, list) => {
        $crate::orca_resource!(@submit $ty, ListTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, create) => {
        $crate::orca_resource!(@submit $ty, CreateTool, concat!("/v1/", $name), false);
    };
    (@register $kind:ident $ty:ty, $name:literal, get) => {
        $crate::orca_resource!(@submit $ty, GetTool, $crate::orca_resource!(@path $kind $name), $crate::orca_resource!(@item $kind));
    };
    (@register $kind:ident $ty:ty, $name:literal, patch) => {
        $crate::orca_resource!(@submit $ty, PatchTool, $crate::orca_resource!(@path $kind $name), $crate::orca_resource!(@item $kind));
    };
    (@register $kind:ident $ty:ty, $name:literal, delete) => {
        $crate::orca_resource!(@submit $ty, DeleteTool, $crate::orca_resource!(@path $kind $name), $crate::orca_resource!(@item $kind));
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
    (@method get) => { $crate::contract::resource::Method::Get };
    (@method create) => { $crate::contract::resource::Method::Create };
    (@method patch) => { $crate::contract::resource::Method::Patch };
    (@method delete) => { $crate::contract::resource::Method::Delete };
    ($kind:ident $ty:ty = $name:literal, [$($method:ident),+ $(,)?]) => {
        impl $crate::contract::resource::ResourceDecl for $ty {
            const NAME: &'static str = $name;
            const SINGLETON: bool = !$crate::orca_resource!(@item $kind);
            const METHODS: &'static [$crate::contract::resource::Method] =
                &[$($crate::orca_resource!(@method $method)),+];
            const TOOLS: $crate::contract::resource::ResourceTools =
                $crate::contract::resource::ResourceTools {
                    list: $crate::contract::resource::ToolDecl {
                        name: concat!($name, ".list"),
                        summary: concat!("List ", $name, ": paged, searchable, filterable and sortable."),
                    },
                    get: $crate::contract::resource::ToolDecl {
                        name: concat!($name, ".get"),
                        summary: concat!("Read ", $name, "."),
                    },
                    create: $crate::contract::resource::ToolDecl {
                        name: concat!($name, ".create"),
                        summary: concat!("Create ", $name, "; `dryRun` returns the plan."),
                    },
                    patch: $crate::contract::resource::ToolDecl {
                        name: concat!($name, ".patch"),
                        summary: concat!("Set fields of ", $name, "; `dryRun` returns the plan."),
                    },
                    delete: $crate::contract::resource::ToolDecl {
                        name: concat!($name, ".delete"),
                        summary: concat!("Delete ", $name, "; `dryRun` returns the plan."),
                    },
                };
        }
        $( $crate::orca_resource!(@register $kind $ty, $name, $method); )+
    };
}
