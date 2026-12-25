use std::sync::Arc;

use derive_tool::orca_tool;
use plugin_toolkit::media::{
    self, AddRequest, BlocklistRequest, Collection, CollectionKind, CollectionQuery, CollectionSet,
    DedupeRequest, ImportRequest, LibraryScanRequest, LibraryState, MaintenanceReport,
    MediaBackend, MediaCapability, MediaError, MediaIdentity, MediaMutation, Metadata, MetadataSet,
    ParityEntry, ParityRequest, QualityPolicy, ReleaseRef, RenumberRequest, RequestStatus, Scope,
    SeriesAuditRequest, SeriesGapReport, SkipRequest, WantedSearchRequest,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::media_tools::{parse_external_id, parse_media_type};

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(
    rename = "MediaBackendResult_{T}",
    description = "One backend's answer to a fanned-out media verb."
)]
pub struct MediaBackendResult<T> {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(description = "Non-fatal failure from this one backend.")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug)]
#[serde(rename_all = "camelCase")]
#[schemars(rename = "MediaFanOut_{T}")]
pub struct MediaFanOut<T> {
    pub media_type: String,
    #[schemars(
        description = "One row per backend asked. Empty is a legitimate answer: no backend of this type advertises the verb."
    )]
    pub results: Vec<MediaBackendResult<T>>,
}

fn targets(
    ty: media::MediaType,
    backend: Option<&str>,
    caps: &[MediaCapability],
) -> anyhow::Result<Vec<Arc<dyn MediaBackend>>> {
    let capable = |b: &Arc<dyn MediaBackend>| caps.iter().any(|c| b.supports(*c));
    if let Some(name) = backend {
        let b = media::backend(name, ty).ok_or_else(|| {
            anyhow::anyhow!(
                "no media backend `{name}` is registered for `{}`",
                ty.as_str()
            )
        })?;
        anyhow::ensure!(
            capable(&b),
            "`{name}` does not advertise `{}` for `{}`",
            caps.first().map_or("", MediaCapability::as_str),
            ty.as_str()
        );
        return Ok(vec![b]);
    }
    Ok(media::backends()
        .into_iter()
        .filter(|b| b.media_type() == ty && capable(b))
        .collect())
}

fn row<T>(b: &dyn MediaBackend, out: Result<T, MediaError>) -> MediaBackendResult<T> {
    let (result, error) = match out {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(e.to_string())),
    };
    MediaBackendResult {
        provider: b.name().to_owned(),
        result,
        error,
    }
}

macro_rules! fan_out {
    ($args:expr, [$($cap:ident),+], |$b:ident| $call:expr) => {{
        let ty = parse_media_type(&$args.media_type)?;
        let mut results = Vec::new();
        for backend in targets(ty, $args.backend.as_deref(), &[$(MediaCapability::$cap),+])? {
            let $b = backend.as_ref();
            results.push(row($b, $call.await));
        }
        Ok(MediaFanOut {
            media_type: ty.as_str().to_owned(),
            results,
        })
    }};
}

fn identity(ids: &[String], title: Option<String>) -> anyhow::Result<MediaIdentity> {
    anyhow::ensure!(
        !ids.is_empty() || title.is_some(),
        "name the item with at least one `--id <source>:<id>` or a `--title`"
    );
    Ok(MediaIdentity {
        title: title.unwrap_or_default(),
        year: None,
        external_ids: ids
            .iter()
            .map(|raw| parse_external_id(raw))
            .collect::<anyhow::Result<_>>()?,
        series: None,
    })
}

fn scope(
    library: Option<String>,
    path: Option<String>,
    ids: &[String],
    title: Option<String>,
) -> anyhow::Result<Scope> {
    Ok(match (library, path) {
        (Some(_), Some(_)) => anyhow::bail!("give `--library` or `--path`, not both"),
        (Some(l), None) => Scope::Library(l),
        (None, Some(p)) => Scope::Path(p),
        (None, None) if ids.is_empty() && title.is_none() => Scope::All,
        (None, None) => Scope::Item(identity(ids, title)?),
    })
}

fn require_backend(backend: Option<&str>, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        backend.is_some(),
        "{what} is backend-local: pass `--backend` to say whose it is"
    );
    Ok(())
}

fn parse_kind(s: &str) -> anyhow::Result<CollectionKind> {
    match s {
        "collection" => Ok(CollectionKind::Collection),
        "series" => Ok(CollectionKind::Series),
        "readlist" => Ok(CollectionKind::Readlist),
        other => Err(anyhow::anyhow!(
            "unknown collection kind `{other}` (expected one of: collection, series, readlist)"
        )),
    }
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaScopeArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(description = "Scope to one backend-local library/section. Requires `--backend`.")]
    pub library: Option<String>,
    #[arg(long)]
    #[orca(description = "Scope to one filesystem path.")]
    pub path: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "Scope to one item by external id `<source>:<id>`. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Scope to one item by title.")]
    pub title: Option<String>,
}

fn local_scope(args: &MediaScopeArgs) -> anyhow::Result<Scope> {
    if args.library.is_some() {
        require_backend(args.backend.as_deref(), "`--library`")?;
    }
    scope(
        args.library.clone(),
        args.path.clone(),
        &args.ids,
        args.title.clone(),
    )
}

#[orca_tool(
    id = "01a2ae58-9aa9-75a2-b013-7ea72a583e1e",
    domain = "media.library",
    verb = "scan",
    description = "Scan/refresh a library scope (whole library, one section, one path, or one item) on every server of the media type that advertises `scan`, or on `--backend` only."
)]
async fn media_library_scan(
    args: MediaScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MediaMutation>> {
    let req = LibraryScanRequest {
        scope: local_scope(&args)?,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Scan], |b| b.scan(&req))
}

#[orca_tool(
    id = "01a2ae58-9aaa-7ab3-b3a2-8181decd85d6",
    domain = "media.library",
    verb = "status",
    description = "What each server of the media type holds for a scope: item count and identity-keyed entries with the editions held."
)]
async fn media_library_status(
    args: MediaScopeArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<LibraryState>> {
    let s = local_scope(&args)?;
    fan_out!(args, [LibraryState], |b| b.library_state(&s))
}

#[orca_tool(
    id = "01a2ae58-9aab-7ab8-b376-49d23b3f51e3",
    domain = "media.library",
    verb = "dedupe",
    description = "Collapse duplicate copies of one identity within a scope. Each backend reports the changes it made, or under dry-run the changes it would make."
)]
async fn media_library_dedupe(
    args: MediaScopeArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MaintenanceReport>> {
    let req = DedupeRequest {
        scope: local_scope(&args)?,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Dedupe], |b| b.dedupe(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaCollectionListArgs {
    #[arg(long)]
    #[orca(description = "Media type whose servers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Return only this backend-local collection; requires `--backend`. Omit to list."
    )]
    pub collection: Option<String>,
    #[arg(long)]
    #[orca(description = "Only this kind: `collection`, `series` or `readlist`.")]
    pub kind: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9aac-77e2-b420-1243f2d8320e",
    domain = "media.collection",
    verb = "list",
    description = "Collections, series and reading lists each server holds, with identity-keyed ordered members."
)]
async fn media_collection_list(
    args: MediaCollectionListArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<Vec<Collection>>> {
    if args.collection.is_some() {
        require_backend(args.backend.as_deref(), "`--collection`")?;
    }
    let query = CollectionQuery {
        id: args.collection,
        kind: args.kind.as_deref().map(parse_kind).transpose()?,
    };
    fan_out!(args, [Collections], |b| b.collection_get(&query))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaCollectionSetArgs {
    #[arg(long)]
    #[orca(description = "Media type whose servers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Write only to this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(
        description = "Backend-local collection to update; requires `--backend`. Omit to create."
    )]
    pub collection: Option<String>,
    #[arg(long)]
    #[orca(description = "Collection display name.")]
    pub name: String,
    #[arg(long)]
    #[orca(description = "`collection`, `series` or `readlist`.")]
    pub kind: String,
    #[arg(long = "member")]
    #[orca(
        description = "Member by external id `<source>:<id>`, in order. Repeatable; the full ordered membership."
    )]
    pub member: Vec<String>,
}

#[orca_tool(
    id = "01a2ae58-9aad-792e-83d1-46faf3f5ece5",
    domain = "media.collection",
    verb = "set",
    description = "Create or replace a collection, series or reading list: its name, kind and full ordered membership, keyed by external id so it survives a re-scan."
)]
async fn media_collection_set(
    args: MediaCollectionSetArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MediaMutation>> {
    if args.collection.is_some() {
        require_backend(args.backend.as_deref(), "`--collection`")?;
    }
    let items = args
        .member
        .iter()
        .map(|m| identity(std::slice::from_ref(m), None))
        .collect::<anyhow::Result<_>>()?;
    let req = CollectionSet {
        collection: Collection {
            id: args.collection.unwrap_or_default(),
            name: args.name,
            kind: parse_kind(&args.kind)?,
            items,
        },
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Collections], |b| b.collection_set(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaItemArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "External id `<source>:<id>` of the item. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Title of the item.")]
    pub title: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9aae-7c6d-a6a2-50c35c3ff837",
    domain = "media.metadata",
    verb = "get",
    description = "An item's generic key/value metadata as each server holds it."
)]
async fn media_metadata_get(
    args: MediaItemArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<Metadata>> {
    let who = identity(&args.ids, args.title)?;
    fan_out!(args, [Metadata], |b| b.metadata_get(&who))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaMetadataSetArgs {
    #[arg(long)]
    #[orca(description = "Media type whose servers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Write only to this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "External id `<source>:<id>` of the item. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Title of the item.")]
    pub title: Option<String>,
    #[arg(long = "field")]
    #[orca(
        description = "Metadata field as `key=value` (`title`, `sort_title`, `series`, `series_index`, `summary`, …). Repeatable."
    )]
    pub field: Vec<String>,
}

#[orca_tool(
    id = "01a2ae58-9aaf-7020-a981-108f507730ae",
    domain = "media.metadata",
    verb = "set",
    description = "Set generic key/value metadata fields on an item; each server maps the keys onto its own fields."
)]
async fn media_metadata_set(
    args: MediaMetadataSetArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MediaMutation>> {
    let fields = args
        .field
        .iter()
        .map(|f| {
            f.split_once('=')
                .map(|(k, v)| (k.trim().to_owned(), v.to_owned()))
                .ok_or_else(|| anyhow::anyhow!("`--field` must be `key=value`, got `{f}`"))
        })
        .collect::<anyhow::Result<_>>()?;
    let req = MetadataSet {
        metadata: Metadata {
            identity: identity(&args.ids, args.title)?,
            fields,
        },
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Metadata], |b| b.metadata_set(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaWantArgs {
    #[arg(long)]
    #[orca(description = "Media type whose acquirers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "External id `<source>:<id>` of the item. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Title of the item.")]
    pub title: Option<String>,
    #[arg(long)]
    #[orca(description = "Search immediately instead of only monitoring.")]
    pub search_now: bool,
    #[arg(long = "prefer")]
    #[orca(description = "Preferred quality/format token, best first. Repeatable.")]
    pub prefer: Vec<String>,
    #[arg(long = "reject")]
    #[orca(description = "Quality/format token never to grab. Repeatable.")]
    pub reject: Vec<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab0-72dc-af2c-bc20781d0206",
    domain = "media.unit",
    verb = "want",
    description = "Mark an item wanted on every acquirer of the media type (or `--backend` only), under a quality/format policy. Returns each acquirer's edition-normalized status."
)]
async fn media_unit_want(
    args: MediaWantArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<RequestStatus>> {
    let req = AddRequest {
        identity: identity(&args.ids, args.title)?,
        quality: QualityPolicy {
            preferred: args.prefer,
            reject: args.reject,
            upgrade_until_met: false,
        },
        search_now: args.search_now,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Want], |b| b.want(&req))
}

#[orca_tool(
    id = "01a2ae58-9ab1-7a22-9aa9-360e8ea8460f",
    domain = "media.unit",
    verb = "skip",
    description = "Stop wanting an item on every acquirer of the media type (or `--backend` only). Already-held copies are kept."
)]
async fn media_unit_skip(
    args: MediaItemArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<RequestStatus>> {
    let req = SkipRequest {
        identity: identity(&args.ids, args.title)?,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Skip], |b| b.skip(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaOptionalItemArgs {
    #[arg(long)]
    #[orca(description = "Media type whose acquirers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "External id `<source>:<id>` of the item. Repeatable. Omit for all.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Title of the item. Omit for all.")]
    pub title: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab2-7038-8c38-278d74a58ecd",
    domain = "media.unit",
    verb = "import",
    description = "Import completed-but-unimported downloads on every acquirer of the media type (or `--backend` only), for one item or all."
)]
async fn media_unit_import(
    args: MediaOptionalItemArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MediaMutation>> {
    let req = ImportRequest {
        identity: if args.ids.is_empty() && args.title.is_none() {
            None
        } else {
            Some(identity(&args.ids, args.title)?)
        },
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [ImportTrigger], |b| b.import_trigger(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaBlocklistArgs {
    #[arg(long)]
    #[orca(description = "Media type whose acquirers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(description = "External id `<source>:<id>` of the item. Repeatable.")]
    pub ids: Vec<String>,
    #[arg(long)]
    #[orca(description = "Title of the item.")]
    pub title: Option<String>,
    #[arg(long)]
    #[orca(description = "Acquirer-local id of the bad release. Requires `--backend`.")]
    pub release: String,
    #[arg(long)]
    #[orca(description = "Release title, when known.")]
    pub release_title: Option<String>,
    #[arg(long)]
    #[orca(description = "Indexer/source of the release, when known.")]
    pub release_source: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab3-7d97-afb0-c9578fe2478e",
    domain = "media.unit",
    verb = "blocklist",
    description = "Blocklist a bad release for an item so it is never grabbed again, then re-search."
)]
async fn media_unit_blocklist(
    args: MediaBlocklistArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<RequestStatus>> {
    require_backend(args.backend.as_deref(), "`--release`")?;
    let req = BlocklistRequest {
        identity: identity(&args.ids, args.title)?,
        release: ReleaseRef {
            id: args.release,
            title: args.release_title,
            source: args.release_source,
        },
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Blocklist], |b| b.blocklist(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaTypeArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab4-718b-99d1-441fdfaac686",
    domain = "media.wanted",
    verb = "list",
    description = "Every item each acquirer of the media type currently wants, with its edition-normalized status."
)]
async fn media_wanted_list(
    args: MediaTypeArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<Vec<RequestStatus>>> {
    fan_out!(args, [WantedList], |b| b.wanted_list())
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaWantedSearchArgs {
    #[arg(long)]
    #[orca(description = "Media type whose acquirers are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "id")]
    #[orca(
        description = "Search only this item, by external id `<source>:<id>`. Repeatable, one item each. Omit for everything wanted."
    )]
    pub ids: Vec<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab5-78b2-9a66-38e247c691fc",
    domain = "media.wanted",
    verb = "search",
    role = "admin",
    execute_gated = true,
    description = "Run a search for wanted items on every acquirer of the media type (or `--backend` only): the listed items, or everything wanted."
)]
async fn media_wanted_search(
    args: MediaWantedSearchArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MediaMutation>> {
    let req = WantedSearchRequest {
        identities: args
            .ids
            .iter()
            .map(|i| identity(std::slice::from_ref(i), None))
            .collect::<anyhow::Result<_>>()?,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [WantedSearch], |b| b.wanted_search(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaSeriesArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long)]
    #[orca(description = "Series name (case-insensitive). Omit to audit every series.")]
    pub series: Option<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab6-77d3-861a-5f1b8098707c",
    domain = "media.series",
    verb = "audit",
    description = "Sequence gaps per series as each backend holds it: missing numbers, unnumbered entries, completeness. Any backend that contributes units is audited from them unless it supplies its own audit."
)]
async fn media_series_audit(
    args: MediaSeriesArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<Vec<SeriesGapReport>>> {
    let req = SeriesAuditRequest {
        series: args.series,
    };
    fan_out!(args, [SeriesAudit, Units], |b| b.series_audit(&req))
}

#[orca_tool(
    id = "01a2ae58-9ab7-7310-9748-c86c052bc935",
    domain = "media.series",
    verb = "renumber",
    description = "Rewrite a series' sequence numbers to the canonical order. Each backend reports the changes it made, or under dry-run the changes it would make."
)]
async fn media_series_renumber(
    args: MediaSeriesArgs,
    ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<MaintenanceReport>> {
    let req = RenumberRequest {
        series: args
            .series
            .ok_or_else(|| anyhow::anyhow!("`--series` is required"))?,
        dry_run: ctx.dry_run(),
    };
    fan_out!(args, [Renumber], |b| b.renumber(&req))
}

#[derive::orca_struct(args)]
#[serde(rename_all = "camelCase", default)]
#[derive(Debug)]
pub struct MediaParityArgs {
    #[arg(long)]
    #[orca(description = "Media type whose backends are asked.")]
    pub media_type: String,
    #[arg(long)]
    #[orca(description = "Ask only this backend. Omit to fan out to every capable backend.")]
    pub backend: Option<String>,
    #[arg(long = "format")]
    #[orca(
        description = "Format/quality token every item should exist in (`epub`, `m4b`, `1080p`). Repeatable. Omit for the backend's own full set."
    )]
    pub format: Vec<String>,
}

#[orca_tool(
    id = "01a2ae58-9ab8-7704-b270-7e7f51a56098",
    domain = "media.parity",
    verb = "audit",
    description = "Cross-format availability: per item, which formats each backend holds and which requested formats are missing."
)]
async fn media_parity_audit(
    args: MediaParityArgs,
    _ctx: &contract::ToolCtx,
) -> anyhow::Result<MediaFanOut<Vec<ParityEntry>>> {
    let req = ParityRequest {
        formats: args.format,
    };
    fan_out!(args, [Parity], |b| b.parity(&req))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_follows_the_locator_given() {
        assert_eq!(scope(None, None, &[], None).unwrap(), Scope::All);
        assert_eq!(
            scope(Some("7".into()), None, &[], None).unwrap(),
            Scope::Library("7".into())
        );
        assert_eq!(
            scope(None, Some("/m".into()), &[], None).unwrap(),
            Scope::Path("/m".into())
        );
        assert!(matches!(
            scope(None, None, &["isbn:1".into()], None).unwrap(),
            Scope::Item(i) if i.external_ids.len() == 1
        ));
        assert!(scope(Some("7".into()), Some("/m".into()), &[], None).is_err());
    }

    #[test]
    fn backend_local_ids_need_a_backend() {
        assert!(require_backend(None, "`--library`").is_err());
        assert!(require_backend(Some("b"), "`--library`").is_ok());
        let args = MediaScopeArgs {
            library: Some("7".into()),
            ..MediaScopeArgs::default()
        };
        assert!(local_scope(&args).is_err());
        assert_eq!(
            local_scope(&MediaScopeArgs {
                backend: Some("b".into()),
                ..args
            })
            .unwrap(),
            Scope::Library("7".into())
        );
    }

    #[test]
    fn identity_needs_a_locator() {
        assert!(identity(&[], None).is_err());
        assert!(identity(&["bad".into()], None).is_err());
        assert_eq!(identity(&[], Some("T".into())).unwrap().title, "T");
    }

    #[test]
    fn collection_kinds_parse() {
        for (s, k) in [
            ("collection", CollectionKind::Collection),
            ("series", CollectionKind::Series),
            ("readlist", CollectionKind::Readlist),
        ] {
            assert_eq!(parse_kind(s).unwrap(), k);
        }
        assert!(parse_kind("shelf").is_err());
    }
}
